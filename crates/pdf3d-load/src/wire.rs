// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Format binaire du modèle pour la page du lecteur (P3D1).

use crate::Pdf3dModel;

/// Modèle binaire pour le lecteur web : `P3D1`, longueur de l'en-tête
/// (u32 LE), en-tête JSON, bourrage à 4 octets, puis les tableaux (petit
/// boutiste, chacun aligné sur 4). L'en-tête donne pour chaque tableau
/// `[décalage, nombre d'éléments]` depuis le début du bloc binaire.
pub fn encode_model(model: &Pdf3dModel, name: Option<&str>) -> Result<Vec<u8>, String> {
    let mut blob: Vec<u8> = Vec::new();
    let mut put = |bytes: &[u8], count: usize| -> serde_json::Value {
        let offset = blob.len();
        blob.extend_from_slice(bytes);
        while !blob.len().is_multiple_of(4) {
            blob.push(0);
        }
        serde_json::json!([offset, count])
    };
    let mut meshes = Vec::with_capacity(model.meshes.len());
    for mesh in &model.meshes {
        let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let u32s = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let u16s = |v: &[u16]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        meshes.push(serde_json::json!({
            "name": mesh.name,
            "colors": mesh.colors,
            "visible": mesh.visible,
            "node": mesh.node,
            "kind": mesh.kind,
            "positions": put(&f32s(&mesh.positions), mesh.positions.len()),
            "indices": put(&u32s(&mesh.indices), mesh.indices.len()),
            "normals": put(&f32s(&mesh.normals), mesh.normals.len()),
            "triangleColors": put(&u16s(&mesh.triangle_colors), mesh.triangle_colors.len()),
            "edges": put(&u32s(&mesh.edges), mesh.edges.len()),
            "triangleFaces": put(&u32s(&mesh.triangle_faces), mesh.triangle_faces.len()),
            "faces": mesh.faces,
            "volume": mesh.volume,
        }));
    }
    // Annotations : description dans l'en-tête, segments et triangles dans
    // le bloc binaire.
    let mut markups = Vec::with_capacity(model.markups.len());
    for markup in &model.markups {
        let f32s = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let groups: Vec<serde_json::Value> = markup
            .groups
            .iter()
            .map(|group| {
                serde_json::json!({
                    "frame": group.frame,
                    "origin": group.origin,
                    "color": group.color,
                    "lines": put(&f32s(&group.lines), group.lines.len()),
                    "triangles": put(&f32s(&group.triangles), group.triangles.len()),
                    "texts": group.texts,
                })
            })
            .collect();
        markups.push(serde_json::json!({
            "name": markup.name,
            "kind": markup.kind,
            "leader": markup.leader,
            "visible": markup.visible,
            "onTop": markup.on_top,
            "node": markup.node,
            "inView": markup.in_view,
            "owner": markup.owner,
            "groups": groups,
        }));
    }
    let header = serde_json::json!({
        "nodes": model.nodes,
        "meshes": meshes,
        "markups": markups,
        "views": model.views,
        "defaultView": model.default_view,
        "colorInfo": model.color_info,
        "brep": model.brep,
        "pending": model.pending,
        "rhino": model.rhino,
        "showSurfaces": model.show_surfaces,
        "unitMm": model.unit_mm,
        "annotations": model.annotations,
        "annotation": model.annotation,
        "unitReliable": model.unit_reliable,
        "name": name,
    });
    let mut out = encode_header(&header)?;
    out.extend_from_slice(&blob);
    Ok(out)
}

pub fn encode_header(header: &serde_json::Value) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(header).map_err(|err| err.to_string())?;
    let length = u32::try_from(json.len()).map_err(|_| "en-tête de modèle trop grand".to_string())?;
    let mut out = Vec::with_capacity(8 + json.len() + 3);
    out.extend_from_slice(b"P3D1");
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&json);
    while out.len() % 4 != 0 {
        out.push(b' ');
    }
    Ok(out)
}

/// Inverse de [`encode_model`] : le modèle d'un corps `P3D1`, pour qu'un
/// modèle long à décoder (PDF sans maillage, géométrie exacte à mailler)
/// puisse être gardé sur disque. Les champs internes au décodage du PDF
/// (vues par annotation, chaînes de nœuds) n'y sont pas et restent vides.
pub fn decode_model(body: &[u8]) -> Result<Pdf3dModel, String> {
    let bad = || "modèle binaire illisible".to_string();
    if body.len() < 8 || &body[..4] != b"P3D1" {
        return Err(bad());
    }
    let length = u32::from_le_bytes([body[4], body[5], body[6], body[7]]) as usize;
    let json = body.get(8..8 + length).ok_or_else(bad)?;
    let blob = body.get((8 + length).next_multiple_of(4)..).ok_or_else(bad)?;
    let mut header: serde_json::Value = serde_json::from_slice(json).map_err(|err| err.to_string())?;

    // Tableaux du bloc binaire : `[décalage, nombre]` retiré de l'en-tête
    // (remplacé par un tableau vide) puis lu à part.
    fn take(value: &mut serde_json::Value, key: &str) -> Option<(usize, usize)> {
        let slot = value.get_mut(key)?;
        let pair = slot.as_array().filter(|a| a.len() == 2)?;
        let (offset, count) = (pair[0].as_u64()? as usize, pair[1].as_u64()? as usize);
        *slot = serde_json::Value::Array(Vec::new());
        Some((offset, count))
    }
    fn read<T, const N: usize>(
        blob: &[u8],
        span: Option<(usize, usize)>,
        from: fn([u8; N]) -> T,
    ) -> Result<Vec<T>, String> {
        let Some((offset, count)) = span else {
            return Ok(Vec::new());
        };
        let bytes = count
            .checked_mul(N)
            .and_then(|n| blob.get(offset..offset.checked_add(n)?))
            .ok_or_else(|| "modèle binaire tronqué".to_string())?;
        Ok(bytes.as_chunks::<N>().0.iter().map(|c| from(*c)).collect())
    }

    const MESH: [&str; 6] = [
        "positions",
        "indices",
        "normals",
        "triangleColors",
        "edges",
        "triangleFaces",
    ];
    let mesh_spans: Vec<[Option<(usize, usize)>; 6]> = header
        .get_mut("meshes")
        .and_then(|m| m.as_array_mut())
        .map(|meshes| meshes.iter_mut().map(|m| MESH.map(|key| take(m, key))).collect())
        .unwrap_or_default();
    let group_spans: Vec<Vec<[Option<(usize, usize)>; 2]>> = header
        .get_mut("markups")
        .and_then(|m| m.as_array_mut())
        .map(|markups| {
            markups
                .iter_mut()
                .map(|markup| {
                    markup
                        .get_mut("groups")
                        .and_then(|g| g.as_array_mut())
                        .map(|groups| {
                            groups
                                .iter_mut()
                                .map(|g| ["lines", "triangles"].map(|key| take(g, key)))
                                .collect()
                        })
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();

    let mut model: Pdf3dModel = serde_json::from_value(header).map_err(|err| err.to_string())?;
    for (mesh, [positions, indices, normals, colors, edges, faces]) in model.meshes.iter_mut().zip(mesh_spans) {
        mesh.positions = read(blob, positions, f32::from_le_bytes)?;
        mesh.indices = read(blob, indices, u32::from_le_bytes)?;
        mesh.normals = read(blob, normals, f32::from_le_bytes)?;
        mesh.triangle_colors = read(blob, colors, u16::from_le_bytes)?;
        mesh.edges = read(blob, edges, u32::from_le_bytes)?;
        mesh.triangle_faces = read(blob, faces, u32::from_le_bytes)?;
    }
    for (markup, spans) in model.markups.iter_mut().zip(group_spans) {
        for (group, [lines, triangles]) in markup.groups.iter_mut().zip(spans) {
            group.lines = read(blob, lines, f32::from_le_bytes)?;
            group.triangles = read(blob, triangles, f32::from_le_bytes)?;
        }
    }
    Ok(model)
}
