// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Flux 3D U3D (ECMA-363) → modèle affichable : une instance de maillage
//! par chemin de nœuds jusqu'à la racine, placée dans la scène, colorée par
//! la couleur diffuse du matériau de son shader.

use crate::{clean_name, is_solid, transform_normals, transform_positions, validate_mesh};
use crate::{Pdf3dMesh, Pdf3dModel, Pdf3dNode};
use core_3d::u3d::{node_instances, read_u3d, U3dNodeKind, U3dScene};
use std::collections::HashMap;

pub use core_3d::u3d::looks_like_u3d;

pub(crate) fn model_from_u3d(data: &[u8]) -> Result<Pdf3dModel, String> {
    let scene = read_u3d(data)?;
    let mut nodes: Vec<Pdf3dNode> = Vec::new();
    let mut node_of_path: HashMap<Vec<usize>, u64> = HashMap::new();
    let mut meshes = Vec::new();
    let mut instances = 0usize;
    for (index, node) in scene.nodes.iter().enumerate() {
        let U3dNodeKind::Model { resource, visibility } = &node.kind else {
            continue;
        };
        let Some(mesh) = scene.mesh(resource) else { continue };
        if mesh.face_count() == 0 {
            continue;
        }
        let flat: Vec<f32> = mesh.positions.iter().flatten().copied().collect();
        let indices: Vec<u32> = mesh.face_position.iter().flatten().copied().collect();
        validate_mesh(&flat, &indices).map_err(|e| format!("U3D « {} » : {e}", mesh.name))?;
        // Couleur par identifiant de shading : premier shader de la liste
        // correspondante du nœud.
        let shading_colors: Vec<Option<[f32; 4]>> = (0..mesh.shadings.len())
            .map(|s| {
                node.shader_lists
                    .get(s)
                    .and_then(|list| list.first())
                    .and_then(|shader| scene.shader_color(shader))
            })
            .collect();
        let (colors, triangle_colors) = palette(&shading_colors, &mesh.face_shading);
        // Normales du fichier, une par coin.
        let corner_normals: Vec<f32> = if !mesh.exclude_normals
            && !mesh.normals.is_empty()
            && mesh
                .face_normal
                .iter()
                .flatten()
                .all(|&n| (n as usize) < mesh.normals.len())
        {
            mesh.face_normal
                .iter()
                .flatten()
                .flat_map(|&n| mesh.normals[n as usize])
                .collect()
        } else {
            Vec::new()
        };
        let solid = is_solid(&flat, &indices);
        for (path, matrix) in node_instances(&scene, index) {
            instances += 1;
            let id = tree_node(&scene, &path, &mut nodes, &mut node_of_path);
            let matrix = matrix.map(f64::from);
            let normals = if corner_normals.is_empty() {
                Vec::new()
            } else {
                transform_normals(&corner_normals, &matrix)
            };
            meshes.push(Pdf3dMesh {
                name: clean_name(&node.name),
                positions: transform_positions(&flat, &matrix),
                indices: indices.clone(),
                colors: colors.clone(),
                triangle_colors: triangle_colors.clone(),
                visible: *visibility != 0,
                normals,
                node: Some(id),
                kind: if solid { "solid" } else { "surface" }.into(),
                ..Default::default()
            });
        }
    }
    if meshes.is_empty() {
        let detail = scene.errors.first().map(|e| format!(" ({e})")).unwrap_or_default();
        return Err(format!("aucun maillage U3D décodé{detail}"));
    }
    let progressive = scene.meshes.iter().filter(|m| m.progressive_blocks > 0).count();
    let incomplete = scene.meshes.iter().filter(|m| !m.complete()).count();
    let triangles: usize = meshes.iter().map(|m| m.indices.len() / 3).sum();
    let mut color_info = format!(
        "U3D : {} nœuds, {} maillages ({progressive} progressifs, {incomplete} incomplets), {instances} instances, \
         {triangles} triangles, {} matériaux",
        scene.nodes.len(),
        scene.meshes.len(),
        scene.materials.len()
    );
    if !scene.skipped.is_empty() {
        let list: Vec<String> = scene.skipped.iter().map(|(t, n)| format!("{n}× {t:#x}")).collect();
        color_info += &format!(" · blocs non lus : {}", list.join(", "));
    }
    if !scene.errors.is_empty() {
        color_info += &format!(" · {} erreurs, dont {}", scene.errors.len(), scene.errors[0]);
    }
    Ok(Pdf3dModel {
        nodes,
        meshes,
        unit_mm: scene.units_m.map(|m| m * 1000.0),
        unit_reliable: scene.units_m.is_some(),
        color_info,
        // Le fichier dit quels maillages sont visibles : ouverts ou fermés,
        // ils sont montrés.
        show_surfaces: true,
        ..Default::default()
    })
}

/// Nœud de l'arbre affiché pour un chemin (racine d'abord) ; crée ses
/// ancêtres au besoin.
fn tree_node(
    scene: &U3dScene,
    path: &[usize],
    nodes: &mut Vec<Pdf3dNode>,
    node_of_path: &mut HashMap<Vec<usize>, u64>,
) -> u64 {
    let mut parent = None;
    for depth in 0..path.len() {
        let key = path[..=depth].to_vec();
        let id = match node_of_path.get(&key) {
            Some(id) => *id,
            None => {
                let id = nodes.len() as u64 + 1;
                let name = clean_name(&scene.nodes[path[depth]].name);
                nodes.push(Pdf3dNode {
                    id,
                    parent_id: parent,
                    name: if name.is_empty() {
                        format!("nœud {}", path[depth] + 1)
                    } else {
                        name
                    },
                });
                node_of_path.insert(key, id);
                id
            }
        };
        parent = Some(id);
    }
    parent.unwrap_or(0)
}

/// Palette des couleurs utilisées et indice par triangle (vide si un seul
/// coloris) ; aucune couleur si aucune n'est connue.
fn palette(shading_colors: &[Option<[f32; 4]>], face_shading: &[u32]) -> (Vec<Option<[f32; 4]>>, Vec<u16>) {
    let mut colors: Vec<Option<[f32; 4]>> = Vec::new();
    let mut slot_of: HashMap<u32, u16> = HashMap::new();
    let mut per_face = Vec::with_capacity(face_shading.len());
    for &s in face_shading {
        let slot = *slot_of.entry(s).or_insert_with(|| {
            let color = shading_colors.get(s as usize).copied().flatten();
            match colors.iter().position(|c| *c == color) {
                Some(i) => i as u16,
                None => {
                    colors.push(color);
                    (colors.len() - 1).min(u16::MAX as usize) as u16
                }
            }
        });
        per_face.push(slot);
    }
    if colors.iter().all(Option::is_none) {
        return (Vec::new(), Vec::new());
    }
    if colors.len() == 1 {
        return (colors, Vec::new());
    }
    (colors, per_face)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_collapses_one_color() {
        let red = Some([1.0, 0.0, 0.0, 1.0]);
        let (c, t) = palette(&[red, red], &[0, 1, 0]);
        assert_eq!(c, vec![red]);
        assert!(t.is_empty());
        let (c, t) = palette(&[red, None], &[1, 0]);
        assert_eq!(c, vec![None, red]);
        assert_eq!(t, vec![0, 1]);
    }

    #[test]
    fn not_u3d_is_refused() {
        assert!(model_from_u3d(b"PRC\0").is_err());
    }

    /// Champs d'un bloc écrits en clair (profil sans compression).
    #[derive(Default)]
    struct Data(Vec<u8>);

    impl Data {
        fn u32(mut self, v: u32) -> Self {
            self.0.extend(v.to_le_bytes());
            self
        }
        fn f32s(mut self, values: &[f32]) -> Self {
            for v in values {
                self.0.extend(v.to_le_bytes());
            }
            self
        }
        fn str(mut self, s: &str) -> Self {
            self.0.extend((s.len() as u16).to_le_bytes());
            self.0.extend(s.as_bytes());
            self
        }
        fn block(self, kind: u32) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend(kind.to_le_bytes());
            out.extend((self.0.len() as u32).to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(&self.0);
            while out.len() % 4 != 0 {
                out.push(0);
            }
            out
        }
    }

    const IDENTITY: [f32; 16] = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

    /// Tétraèdre rouge sous un groupe décalé de 10 en X, unités en mm.
    fn tetrahedron() -> Vec<u8> {
        let mut header = Data::default().u32(0).u32(0x4 | 0x8).u32(0);
        header.0.extend(0u64.to_le_bytes());
        header = header.u32(106);
        header.0.extend(0.001f64.to_le_bytes());
        let mut file = header.block(0x0044_3355);
        let mut moved = IDENTITY;
        moved[12] = 10.0;
        file.extend(
            Data::default()
                .str("groupe")
                .u32(1)
                .str("")
                .f32s(&moved)
                .block(0xFFFF_FF21),
        );
        // Chaîne du nœud : nœud modèle et modificateur de rendu.
        let model = Data::default()
            .str("pièce")
            .u32(1)
            .str("groupe")
            .f32s(&IDENTITY)
            .str("maillage")
            .u32(3)
            .block(0xFFFF_FF22);
        let shading = Data::default()
            .str("pièce")
            .u32(1)
            .u32(1)
            .u32(1)
            .u32(1)
            .str("shader")
            .block(0xFFFF_FF45);
        let mut chain = Data::default().str("pièce").u32(0).u32(0);
        while chain.0.len() % 4 != 0 {
            chain.0.push(0);
        }
        chain = chain.u32(2);
        chain.0.extend(model);
        chain.0.extend(shading);
        file.extend(chain.block(0xFFFF_FF14));
        file.extend(
            Data::default()
                .str("shader")
                .u32(1)
                .f32s(&[0.0])
                .u32(0)
                .u32(0)
                .u32(1)
                .u32(0)
                .u32(0)
                .str("mat")
                .block(0xFFFF_FF53),
        );
        file.extend(
            Data::default()
                .str("mat")
                .u32(0x3F)
                .f32s(&[0.1, 0.1, 0.1, 0.8, 0.1, 0.1, 0., 0., 0., 0., 0., 0., 0., 1.])
                .block(0xFFFF_FF54),
        );
        // Déclaration : sans normales, 4 faces, 4 positions, un shading.
        let declaration = Data::default()
            .str("maillage")
            .u32(0)
            .u32(1)
            .u32(4)
            .u32(4)
            .u32(0)
            .u32(0)
            .u32(0)
            .u32(0)
            .u32(1)
            .u32(0)
            .u32(0)
            .u32(0)
            .u32(4)
            .u32(4)
            .u32(0)
            .u32(0)
            .u32(0)
            .f32s(&[1.0; 8])
            .u32(0)
            .block(0xFFFF_FF31);
        file.extend(declaration);
        let mut base = Data::default()
            .str("maillage")
            .u32(0)
            .u32(4)
            .u32(4)
            .u32(0)
            .u32(0)
            .u32(0)
            .u32(0);
        base = base.f32s(&[0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1.]);
        for face in [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]] {
            base = base.u32(0);
            for p in face {
                base = base.u32(p);
            }
        }
        file.extend(base.block(0xFFFF_FF3B));
        file
    }

    #[test]
    fn a_uncompressed_tetrahedron_is_placed_and_colored() {
        let model = model_from_u3d(&tetrahedron()).expect("U3D");
        assert_eq!(model.meshes.len(), 1);
        let mesh = &model.meshes[0];
        assert_eq!(mesh.name, "pièce");
        assert_eq!(mesh.indices, vec![0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3]);
        assert_eq!(&mesh.positions[..6], &[10., 0., 0., 11., 0., 0.]);
        assert_eq!(mesh.kind, "solid");
        assert_eq!(mesh.colors, vec![Some([0.8, 0.1, 0.1, 1.0])]);
        assert_eq!(model.unit_mm, Some(1.0));
        let names: Vec<_> = model.nodes.iter().map(|n| (n.name.as_str(), n.parent_id)).collect();
        assert_eq!(names, vec![("groupe", None), ("pièce", Some(1))]);
    }
}
