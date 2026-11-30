// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Générateur de maillage CLOD (ECMA-363 9.6.1) : déclaration, maillage de
//! base et continuations progressives (fractionnements de sommets).
//!
//! Le maillage « auteur » garde des faces indexées par attribut : chaque
//! coin d'une face a un indice de position, de normale, de couleurs et de
//! coordonnées de texture. Les continuations progressives ajoutent une
//! position à la fois ; l'ordre des lectures dépend de la topologie déjà
//! reconstruite, reproduite ici telle que le lecteur de référence d'Intel
//! la tient (ensembles triés par ordre décroissant, mises à jour des faces
//! appliquées après la lecture de la nouvelle position).

use super::bits::{BitReader, STATIC_FULL};

// Contextes du codeur arithmétique (IFXACContext.h).
const CTX_BASE_SHADING: u32 = 1;
const CTX_NUM_NEW_FACES: u32 = 1;
const CTX_ORIENTATION: u32 = 2;
const CTX_THIRD_INDEX_TYPE: u32 = 3;
const CTX_LOCAL_THIRD: u32 = 4;
const CTX_STAY_MOVE: u32 = 15;
const CTX_POSITION_SIGNS: u32 = 20;
const CTX_POSITION_MAG: [u32; 3] = [21, 22, 23];
const CTX_TEX_SPLIT_TYPE: u32 = 29;
const CTX_TEX_MAG: [u32; 4] = [33, 34, 35, 36];
const CTX_TEX_DUP: u32 = 39;
const CTX_NUM_LOCAL_NORMALS: u32 = 40;
const CTX_NORMAL_SIGNS: u32 = 41;
const CTX_NORMAL_MAG: [u32; 3] = [42, 43, 44];
const CTX_NORMAL_LOCAL_INDEX: u32 = 45;
const CTX_COLOR_SPLIT_TYPE: u32 = 55;
const CTX_COLOR_DUP: u32 = 56;
const CTX_COLOR_MAG: [u32; 4] = [60, 61, 62, 63];
const CTX_SHADING: u32 = 65;
const CTX_NEW_DIFFUSE_COUNT: u32 = 99;
const CTX_DIFFUSE_SIGN: u32 = 100;
const CTX_NEW_SPECULAR_COUNT: u32 = 101;
const CTX_SPECULAR_SIGN: u32 = 102;
const CTX_TEX_SIGN: u32 = 103;
/// Garder / changer, type, indices nouveau / local / global : diffuse,
/// spéculaire, texture.
const CTX_KEEP_CHANGE: [u32; 3] = [104, 109, 114];
const CTX_CHANGE_TYPE: [u32; 3] = [105, 110, 115];
const CTX_CHANGE_INDEX: [[u32; 3]; 3] = [[106, 107, 108], [111, 112, 113], [116, 117, 118]];
const CTX_COLOR_SPLIT_LOCAL: u32 = 119;
const CTX_COLOR_SPLIT_GLOBAL: u32 = 120;
const CTX_TEX_SPLIT_LOCAL: u32 = 121;
const CTX_TEX_SPLIT_GLOBAL: u32 = 122;
const CTX_NEW_TEX_COUNT: u32 = 123;

const ORIENT_LEFT: u8 = 1;
const ORIENT_RIGHT: u8 = 2;
const THIRD_LOCAL: u8 = 1;
const UPDATE_CHANGE: u8 = 1;
const UPDATE_NEW: u8 = 1;
const UPDATE_LOCAL: u8 = 2;
const PREDICT_NONE: u32 = 0;
const PREDICT_MOVE: u32 = 1;
const PREDICT_STAY: u32 = 2;
const PREDICT_MOVE2: u32 = 3;
const PREDICT_STAY2: u32 = 4;

/// Attributs supplémentaires d'une liste de shaders du maillage.
#[derive(Debug, Clone)]
pub struct Shading {
    pub diffuse: bool,
    pub specular: bool,
    /// Dimension des coordonnées de chaque couche de texture.
    pub layers: Vec<u32>,
}

/// Face du maillage, pour la sortie : identifiant de shading et indices.
#[derive(Debug, Clone, Copy)]
pub struct U3dFace {
    pub shading: u32,
    pub position: [u32; 3],
    pub normal: [u32; 3],
}

/// Maillage auteur CLOD.
#[derive(Debug, Clone, Default)]
pub struct U3dMesh {
    pub name: String,
    pub exclude_normals: bool,
    pub shadings: Vec<Shading>,
    /// Tailles du maillage complet : faces, positions, normales.
    pub max_faces: u32,
    pub max_positions: u32,
    pub max_normals: u32,
    pub min_resolution: u32,
    pub final_max_resolution: u32,
    /// Inverses de quantification : position, normale, texture, diffuse,
    /// spéculaire.
    inverse_quant: [f32; 5],
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub diffuse_colors: Vec<[f32; 4]>,
    pub specular_colors: Vec<[f32; 4]>,
    pub texcoords: Vec<[f32; 4]>,
    pub face_shading: Vec<u32>,
    pub face_position: Vec<[u32; 3]>,
    pub face_normal: Vec<[u32; 3]>,
    face_diffuse: Vec<[u32; 3]>,
    face_specular: Vec<[u32; 3]>,
    /// Une table par couche de texture.
    face_tex: Vec<Vec<[u32; 3]>>,
    /// Faces de chaque position (ensembles triés par ordre décroissant).
    adjacency: Vec<Vec<u32>>,
    pub base_read: bool,
    pub progressive_blocks: usize,
}

impl U3dMesh {
    pub fn face_count(&self) -> usize {
        self.face_position.len()
    }

    pub fn face(&self, i: usize) -> U3dFace {
        U3dFace {
            shading: self.face_shading[i],
            position: self.face_position[i],
            normal: self.face_normal.get(i).copied().unwrap_or([0; 3]),
        }
    }

    /// Le maillage atteint-il la résolution finale annoncée ?
    pub fn complete(&self) -> bool {
        self.positions.len() as u32 >= self.final_max_resolution
    }

    fn shading(&self, id: u32) -> Result<&Shading, String> {
        self.shadings
            .get(id as usize)
            .ok_or_else(|| format!("shading {id} hors des {} déclarés", self.shadings.len()))
    }

    fn push_face(&mut self, shading: u32, position: [u32; 3]) {
        self.face_shading.push(shading);
        self.face_position.push(position);
        self.face_normal.push([0; 3]);
        self.face_diffuse.push([0; 3]);
        self.face_specular.push([0; 3]);
        for layer in &mut self.face_tex {
            layer.push([0; 3]);
        }
    }

    fn adjacent(&self, position: u32) -> &[u32] {
        self.adjacency.get(position as usize).map(Vec::as_slice).unwrap_or(&[])
    }

    fn adjacency_add(&mut self, position: u32, face: u32) {
        let p = position as usize;
        if p >= self.adjacency.len() {
            self.adjacency.resize_with(p + 1, Vec::new);
        }
        set_add(&mut self.adjacency[p], face);
    }

    /// Positions des faces de l'ensemble (ensemble décroissant).
    fn positions_of(&self, faces: &[u32]) -> Vec<u32> {
        let mut set = Vec::new();
        for &f in faces {
            for p in self.face_position[f as usize] {
                set_add(&mut set, p);
            }
        }
        set
    }

    /// Indices d'attribut (0 diffuse, 1 spéculaire, 2 + n texture n) des
    /// coins posés sur `position`, pour les faces qui portent l'attribut.
    fn attribute_set(&self, attribute: usize, position: u32) -> Vec<u32> {
        let mut set = Vec::new();
        for &f in self.adjacent(position) {
            let f = f as usize;
            let Some(shading) = self.shadings.get(self.face_shading[f] as usize) else {
                continue;
            };
            let table = match attribute {
                0 if shading.diffuse => &self.face_diffuse,
                1 if shading.specular => &self.face_specular,
                n if n >= 2 && shading.layers.len() > n - 2 => &self.face_tex[n - 2],
                _ => continue,
            };
            if let Some(corner) = self.face_position[f].iter().position(|&p| p == position) {
                set_add(&mut set, table[f][corner]);
            }
        }
        set
    }

    fn attribute_values(&self, attribute: usize) -> &[[f32; 4]] {
        match attribute {
            0 => &self.diffuse_colors,
            1 => &self.specular_colors,
            _ => &self.texcoords,
        }
    }

    fn attribute_faces(&mut self, attribute: usize) -> &mut Vec<[u32; 3]> {
        match attribute {
            0 => &mut self.face_diffuse,
            1 => &mut self.face_specular,
            n => &mut self.face_tex[n - 2],
        }
    }

    /// Normale unitaire d'une face, `None` si elle est dégénérée.
    fn face_normal_vector(&self, face: u32) -> Option<[f32; 3]> {
        const EPS: f32 = 1e-7;
        let [a, b, c] = self.face_position[face as usize].map(|i| self.positions[i as usize]);
        let d1 = sub(b, a);
        let d2 = sub(c, a);
        let tiny = |v: [f32; 3]| v.iter().all(|x| x.abs() < EPS);
        if tiny(d1) || tiny(d2) {
            return None;
        }
        let n = cross(normalize(d1), normalize(d2));
        if tiny(n) {
            return None;
        }
        Some(normalize(n))
    }
}

/// Ajout dans un ensemble trié par ordre décroissant.
fn set_add(set: &mut Vec<u32>, value: u32) {
    if let Err(at) = set.binary_search_by(|p| value.cmp(p)) {
        set.insert(at, value);
    }
}

fn set_remove(set: &mut Vec<u32>, value: u32) {
    if let Ok(at) = set.binary_search_by(|p| value.cmp(p)) {
        set.remove(at);
    }
}

fn set_contains(set: &[u32], value: u32) -> bool {
    set.binary_search_by(|p| value.cmp(p)).is_ok()
}

fn member(set: &[u32], index: u32) -> Result<u32, String> {
    set.get(index as usize)
        .copied()
        .ok_or_else(|| format!("indice local {index} hors d'un ensemble de {}", set.len()))
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = dot(v, v).sqrt();
    if l > 0.0 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        v
    }
}

/// Interpolation sphérique de deux vecteurs unitaires (quaternions purs),
/// comme `IFXQuaternion::Interpolate`.
fn slerp(t: f32, from: [f32; 3], to: [f32; 3]) -> [f32; 3] {
    let mut cosom = dot(from, to);
    let to = if cosom < 0.0 {
        cosom = -cosom;
        [-to[0], -to[1], -to[2]]
    } else {
        to
    };
    let (s0, s1) = if 1.0 - cosom > 1e-6 {
        let omega = cosom.min(1.0).acos();
        let sinom = omega.sin();
        (((1.0 - t) * omega).sin() / sinom, (t * omega).sin() / sinom)
    } else {
        (1.0 - t, t)
    };
    [
        s0 * from[0] + s1 * to[0],
        s0 * from[1] + s1 * to[1],
        s0 * from[2] + s1 * to[2],
    ]
}

/// Taille annoncée raisonnable au regard des octets du bloc.
fn bounded(count: u32, limit: usize, what: &str) -> Result<usize, String> {
    if count as usize > limit {
        return Err(format!("{what} : {count} annoncés, trop pour le bloc"));
    }
    Ok(count as usize)
}

/// Déclaration (9.6.1.1).
pub fn read_declaration(r: &mut BitReader) -> Result<U3dMesh, String> {
    let name = r.read_string()?;
    let _chain_index = r.read_u32()?;
    let attributes = r.read_u32()?;
    let max_faces = r.read_u32()?;
    let max_positions = r.read_u32()?;
    let max_normals = r.read_u32()?;
    let _max_diffuse = r.read_u32()?;
    let _max_specular = r.read_u32()?;
    let _max_texcoords = r.read_u32()?;
    let shading_count = r.read_u32()?;
    let mut shadings = Vec::new();
    for _ in 0..bounded(shading_count, 1 << 16, "shadings")? {
        let attributes = r.read_u32()?;
        let layer_count = r.read_u32()?;
        let mut layers = Vec::new();
        for _ in 0..bounded(layer_count, 8, "couches de texture")? {
            layers.push(r.read_u32()?);
        }
        let _original_id = r.read_u32()?;
        shadings.push(Shading {
            diffuse: attributes & 1 != 0,
            specular: attributes & 2 != 0,
            layers,
        });
    }
    let min_resolution = r.read_u32()?;
    let final_max_resolution = r.read_u32()?;
    for _ in 0..3 {
        let _quality = r.read_u32()?;
    }
    let mut inverse_quant = [0f32; 5];
    for q in &mut inverse_quant {
        *q = r.read_f32()?;
    }
    // Paramètres de conversion vers le maillage de rendu, et squelette :
    // sans effet sur la géométrie lue ici.
    let layers = shadings.iter().map(|s| s.layers.len()).max().unwrap_or(0);
    Ok(U3dMesh {
        name,
        exclude_normals: attributes & 1 != 0,
        shadings,
        max_faces,
        max_positions,
        max_normals,
        min_resolution,
        final_max_resolution,
        inverse_quant,
        face_tex: vec![Vec::new(); layers],
        ..Default::default()
    })
}

/// Maillage de base (9.6.1.2) : tableaux en clair, faces compressées.
pub fn read_base(r: &mut BitReader, mesh: &mut U3dMesh) -> Result<(), String> {
    let _chain_index = r.read_u32()?;
    let counts: Vec<u32> = (0..6).map(|_| r.read_u32()).collect::<Result<_, _>>()?;
    let [faces, positions, normals, diffuse, specular, texcoords] = counts[..] else {
        unreachable!()
    };
    // Chaque valeur en clair occupe 4 octets ; chaque face au moins un bit.
    let budget = r.remaining_bytes();
    let n_positions = bounded(positions, budget / 12, "positions")?;
    let n_normals = bounded(normals, budget / 12, "normales")?;
    let n_diffuse = bounded(diffuse, budget / 16, "couleurs diffuses")?;
    let n_specular = bounded(specular, budget / 16, "couleurs spéculaires")?;
    let n_tex = bounded(texcoords, budget / 16, "coordonnées de texture")?;
    let n_faces = bounded(faces, budget.saturating_mul(8), "faces")?;
    let mut vec3 = |n: usize| -> Result<Vec<[f32; 3]>, String> {
        (0..n)
            .map(|_| Ok([r.read_f32()?, r.read_f32()?, r.read_f32()?]))
            .collect()
    };
    mesh.positions = vec3(n_positions)?;
    mesh.normals = vec3(n_normals)?;
    let mut vec4 = |n: usize| -> Result<Vec<[f32; 4]>, String> {
        (0..n)
            .map(|_| Ok([r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?]))
            .collect()
    };
    mesh.diffuse_colors = vec4(n_diffuse)?;
    mesh.specular_colors = vec4(n_specular)?;
    mesh.texcoords = vec4(n_tex)?;
    mesh.face_shading.clear();
    mesh.face_position.clear();
    mesh.face_normal.clear();
    mesh.face_diffuse.clear();
    mesh.face_specular.clear();
    for layer in &mut mesh.face_tex {
        layer.clear();
    }
    mesh.adjacency.clear();
    let check = |index: u32, count: u32, what: &str| -> Result<u32, String> {
        if index < count {
            Ok(index)
        } else {
            Err(format!("indice de {what} {index} hors des {count}"))
        }
    };
    for f in 0..n_faces {
        let shading_id = r.read_compressed_u32(CTX_BASE_SHADING)?;
        let shading = mesh.shading(shading_id)?.clone();
        let mut position = [0u32; 3];
        let mut normal = [0u32; 3];
        let mut diffuse_face = [0u32; 3];
        let mut specular_face = [0u32; 3];
        let mut tex = vec![[0u32; 3]; shading.layers.len()];
        for corner in 0..3 {
            let p = r.read_compressed_u32(STATIC_FULL + positions)?;
            position[corner] = check(p, positions, "position")?;
            if !mesh.exclude_normals {
                let n = r.read_compressed_u32(STATIC_FULL + normals)?;
                normal[corner] = if normals > 0 { check(n, normals, "normale")? } else { 0 };
            }
            if shading.diffuse {
                diffuse_face[corner] = r.read_compressed_u32(STATIC_FULL + diffuse)?;
            }
            if shading.specular {
                specular_face[corner] = r.read_compressed_u32(STATIC_FULL + specular)?;
            }
            for layer in tex.iter_mut() {
                layer[corner] = r.read_compressed_u32(STATIC_FULL + texcoords)?;
            }
        }
        mesh.push_face(shading_id, position);
        mesh.face_normal[f] = normal;
        mesh.face_diffuse[f] = diffuse_face;
        mesh.face_specular[f] = specular_face;
        for (layer, t) in tex.into_iter().enumerate() {
            mesh.face_tex[layer][f] = t;
        }
        for p in position {
            mesh.adjacency_add(p, f as u32);
        }
    }
    mesh.base_read = true;
    Ok(())
}

/// Indices d'attribut d'une nouvelle face hérités de la précédente.
#[derive(Default, Clone, Copy)]
struct Previous {
    split: u32,
    update: u32,
    third: u32,
}

/// Continuation progressive (9.6.1.3) : fractionnements de sommets de la
/// résolution de départ à celle de fin.
pub fn read_progressive(r: &mut BitReader, mesh: &mut U3dMesh) -> Result<(), String> {
    let _chain_index = r.read_u32()?;
    let start = r.read_u32()?;
    let end = r.read_u32()?;
    let current = mesh.positions.len() as u32;
    if start != current {
        return Err(format!(
            "continuation de la résolution {start}, maillage à {current} positions"
        ));
    }
    if end > mesh.final_max_resolution.max(mesh.max_positions) || end < start {
        return Err(format!("résolution de fin {end} hors de {}", mesh.final_max_resolution));
    }
    // Chaque fractionnement coûte des bits : borne contre un bloc corrompu.
    if (end - start) as usize > r.remaining_bytes().saturating_mul(8) + 1024 {
        return Err(format!(
            "{} fractionnements annoncés pour {} octets",
            end - start,
            r.remaining_bytes()
        ));
    }
    mesh.progressive_blocks += 1;
    // Dernières couleurs et coordonnées des nouvelles faces : remises à
    // zéro à chaque bloc.
    let mut previous = [Previous::default(); 3];
    for _ in start..end {
        split_vertex(r, mesh, &mut previous)?;
        if mesh.face_count() as u64 > mesh.max_faces as u64 + 16 {
            return Err(format!("plus de faces que les {} annoncées", mesh.max_faces));
        }
    }
    Ok(())
}

/// Mise à jour différée d'un coin de face : (attribut, face, coin, valeur) ;
/// attribut 0 diffuse, 1 spéculaire, 2 + n texture n, `usize::MAX` position.
type FaceUpdate = (usize, usize, usize, u32);
const POSITION: usize = usize::MAX;

fn split_vertex(r: &mut BitReader, mesh: &mut U3dMesh, previous: &mut [Previous; 3]) -> Result<(), String> {
    let cur = mesh.positions.len() as u32;
    let iq = mesh.inverse_quant;

    // 1. Position fractionnée, ses faces et leurs autres positions.
    let split = r.read_compressed_u32(STATIC_FULL + cur)?;
    if cur > 0 && split >= cur {
        return Err(format!("position fractionnée {split} hors des {cur}"));
    }
    let split_faces: Vec<u32> = mesh.adjacent(split).to_vec();
    let mut position_set = mesh.positions_of(&split_faces);
    set_remove(&mut position_set, split);

    // 2. Nouvelles couleurs et coordonnées de texture : écart à la moyenne
    // des valeurs déjà portées par la position fractionnée.
    let mut counts_before = [0u32; 3];
    let specs = [
        (CTX_NEW_DIFFUSE_COUNT, CTX_DIFFUSE_SIGN, CTX_COLOR_MAG, iq[3]),
        (CTX_NEW_SPECULAR_COUNT, CTX_SPECULAR_SIGN, CTX_COLOR_MAG, iq[4]),
        (CTX_NEW_TEX_COUNT, CTX_TEX_SIGN, CTX_TEX_MAG, iq[2]),
    ];
    for (attribute, (count_ctx, sign_ctx, mag_ctx, quant)) in specs.into_iter().enumerate() {
        counts_before[attribute] = mesh.attribute_values(attribute).len() as u32;
        let n = r.read_compressed_u16(count_ctx)?;
        if n == 0 {
            continue;
        }
        let set = mesh.attribute_set(attribute, split);
        let values = mesh.attribute_values(attribute);
        let mut predicted = [0f32; 4];
        for &i in &set {
            let v = values.get(i as usize).copied().unwrap_or_default();
            for k in 0..4 {
                predicted[k] += v[k];
            }
        }
        if !set.is_empty() {
            for p in &mut predicted {
                *p /= set.len() as f32;
            }
        }
        for _ in 0..n {
            let signs = r.read_compressed_u8(sign_ctx)?;
            let mut v = [0f32; 4];
            for k in 0..4 {
                let mag = r.read_compressed_u32(mag_ctx[k])? as f32 * quant;
                v[k] = if signs & (1 << k) != 0 { -mag } else { mag } + predicted[k];
            }
            match attribute {
                0 => mesh.diffuse_colors.push(v),
                1 => mesh.specular_colors.push(v),
                _ => mesh.texcoords.push(v),
            }
        }
    }

    // 3. Nouvelles faces : position fractionnée, nouvelle position, troisième.
    let faces_before = mesh.face_count() as u32;
    let new_faces = r.read_compressed_u32(CTX_NUM_NEW_FACES)?;
    if new_faces as u64 > mesh.max_faces as u64 + 16 {
        return Err(format!("{new_faces} nouvelles faces"));
    }
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for _ in 0..new_faces {
        let shading = r.read_compressed_u32(CTX_SHADING)?;
        mesh.shading(shading)?;
        let orientation = r.read_compressed_u8(CTX_ORIENTATION)?;
        let third_type = r.read_compressed_u8(CTX_THIRD_INDEX_TYPE)?;
        let third = if third_type == THIRD_LOCAL {
            let local = r.read_compressed_u32(CTX_LOCAL_THIRD)?;
            member(&position_set, local)?
        } else {
            let global = r.read_compressed_u32(STATIC_FULL + cur)?;
            if global >= cur {
                return Err(format!("troisième position {global} hors des {cur}"));
            }
            set_add(&mut position_set, global);
            global
        };
        let face = match orientation {
            ORIENT_LEFT => {
                set_add(&mut left, third);
                [split, cur, third]
            }
            ORIENT_RIGHT => {
                set_add(&mut right, third);
                [cur, split, third]
            }
            o => return Err(format!("orientation de face {o} inconnue")),
        };
        mesh.push_face(shading, face);
    }

    // 4. Faces de la position fractionnée qui passent à la nouvelle
    // (« move ») ou restent ; contexte prédit par le voisinage.
    let mut move_faces = Vec::new();
    let (mut move_positions, mut stay_positions) = (Vec::new(), Vec::new());
    for &f in &split_faces {
        let [a, b, c] = mesh.face_position[f as usize];
        // Coins suivant la position fractionnée, dans l'ordre de la face.
        let (next, after) = if split == a {
            (b, c)
        } else if split == b {
            (c, a)
        } else if split == c {
            (a, b)
        } else {
            return Err(format!("face {f} sans la position {split}"));
        };
        let mut prediction = if set_contains(&right, next) {
            PREDICT_MOVE
        } else if set_contains(&right, after) || set_contains(&left, next) {
            PREDICT_STAY
        } else if set_contains(&left, after) {
            PREDICT_MOVE
        } else {
            PREDICT_NONE
        };
        if prediction == PREDICT_NONE && [a, b, c].iter().any(|&p| set_contains(&move_positions, p)) {
            prediction = PREDICT_MOVE2;
        }
        if prediction == PREDICT_NONE && [a, b, c].iter().any(|&p| set_contains(&stay_positions, p)) {
            prediction = PREDICT_STAY2;
        }
        let moves = r.read_compressed_u8(CTX_STAY_MOVE + prediction)? == 1;
        let target = if moves {
            set_add(&mut move_faces, f);
            &mut move_positions
        } else {
            &mut stay_positions
        };
        for p in [a, b, c] {
            set_add(target, p);
        }
        set_remove(target, split);
    }

    // 5. Mises à jour des faces déplacées : coin de position, et attributs
    // gardés ou changés.
    let mut updates: Vec<FaceUpdate> = Vec::new();
    for &f in &move_faces {
        let f = f as usize;
        let corner = mesh.face_position[f]
            .iter()
            .position(|&p| p == split)
            .ok_or("face déplacée sans la position fractionnée")?;
        updates.push((POSITION, f, corner, cur));
        let shading = mesh.shading(mesh.face_shading[f])?.clone();
        let attributes = [shading.diffuse, shading.specular]
            .into_iter()
            .enumerate()
            .filter(|(_, on)| *on)
            .map(|(a, _)| a)
            .chain((0..shading.layers.len()).map(|l| 2 + l));
        for attribute in attributes {
            let family = attribute.min(2);
            if r.read_compressed_u8(CTX_KEEP_CHANGE[family])? != UPDATE_CHANGE {
                continue;
            }
            let kind = r.read_compressed_u8(CTX_CHANGE_TYPE[family])?;
            let slot = match kind {
                UPDATE_NEW => 0,
                UPDATE_LOCAL => 1,
                _ => 2,
            };
            let index = r.read_compressed_u32(CTX_CHANGE_INDEX[family][slot])?;
            let value = match slot {
                0 => index + counts_before[family],
                1 => member(&mesh.attribute_set(attribute, split), index)?,
                _ => index,
            };
            updates.push((attribute, f, corner, value));
        }
    }

    // 6. Attributs des nouvelles faces : coins fractionné, nouveau, troisième.
    for j in 0..new_faces {
        let f = (faces_before + j) as usize;
        let face = mesh.face_position[f];
        let (split_corner, new_corner) = if face[0] == cur { (1, 0) } else { (0, 1) };
        let third = face[2];
        let shading = mesh.shading(mesh.face_shading[f])?.clone();
        let attributes = [shading.diffuse, shading.specular]
            .into_iter()
            .enumerate()
            .filter(|(_, on)| *on)
            .map(|(a, _)| a)
            .chain((0..shading.layers.len()).map(|l| 2 + l));
        for attribute in attributes {
            let texture = attribute >= 2;
            let (dup_ctx, type_ctx, local_ctx, global_ctx) = if texture {
                (
                    CTX_TEX_DUP,
                    CTX_TEX_SPLIT_TYPE,
                    CTX_TEX_SPLIT_LOCAL,
                    CTX_TEX_SPLIT_GLOBAL,
                )
            } else {
                (
                    CTX_COLOR_DUP,
                    CTX_COLOR_SPLIT_TYPE,
                    CTX_COLOR_SPLIT_LOCAL,
                    CTX_COLOR_SPLIT_GLOBAL,
                )
            };
            let prev = &mut previous[attribute.min(2)];
            let dup = r.read_compressed_u8(dup_ctx)?;
            let split_set = mesh.attribute_set(attribute, split);
            let pick = |r: &mut BitReader, set: &[u32]| -> Result<u32, String> {
                if r.read_compressed_u8(type_ctx)? == UPDATE_LOCAL {
                    let local = r.read_compressed_u32(local_ctx)?;
                    member(set, local)
                } else {
                    r.read_compressed_u32(global_ctx)
                }
            };
            let split_value = if dup & 1 == 0 { pick(r, &split_set)? } else { prev.split };
            let update_value = if dup & 2 == 0 {
                pick(r, &split_set)?
            } else {
                prev.update
            };
            let third_set = mesh.attribute_set(attribute, third);
            let third_value = if dup & 4 == 0 { pick(r, &third_set)? } else { prev.third };
            let mut corners = [0u32; 3];
            corners[split_corner] = split_value;
            corners[new_corner] = update_value;
            corners[2] = third_value;
            mesh.attribute_faces(attribute)[f] = corners;
            *prev = Previous {
                split: split_value,
                update: update_value,
                third: third_value,
            };
        }
    }

    // 7. Adjacence : faces déplacées vers la nouvelle position, nouvelles
    // faces sur leurs trois positions.
    for &f in &move_faces {
        set_remove(&mut mesh.adjacency[split as usize], f);
        mesh.adjacency_add(cur, f);
    }
    for j in 0..new_faces {
        let f = faces_before + j;
        for p in mesh.face_position[f as usize] {
            mesh.adjacency_add(p, f);
        }
    }
    if mesh.adjacency.len() <= cur as usize {
        mesh.adjacency.resize_with(cur as usize + 1, Vec::new);
    }

    // 8. Positions voisines de la nouvelle, avant la mise à jour des faces
    // déplacées (elles portent encore la position fractionnée).
    let new_face_set = mesh.adjacent(cur).to_vec();
    let new_position_set = mesh.positions_of(&new_face_set);

    // 9. Nouvelle position : écart à la position fractionnée.
    let predicted = if cur > 0 {
        mesh.positions[split as usize]
    } else {
        [0.0; 3]
    };
    let signs = r.read_compressed_u8(CTX_POSITION_SIGNS)?;
    let mut position = [0f32; 3];
    for k in 0..3 {
        let mag = r.read_compressed_u32(CTX_POSITION_MAG[k])? as f32 * iq[0];
        position[k] = if signs & (1 << k) != 0 { -mag } else { mag } + predicted[k];
    }
    mesh.positions.push(position);

    // 10. Mises à jour appliquées (passage à la résolution suivante).
    for &(attribute, f, corner, value) in &updates {
        if attribute == POSITION {
            mesh.face_position[f][corner] = value;
        } else {
            mesh.attribute_faces(attribute)[f][corner] = value;
        }
    }

    // 11. Normales des positions voisines : prédites par les normales des
    // faces, corrigées par une rotation.
    if !mesh.exclude_normals {
        let normals_before = mesh.normals.len() as u32;
        let mut new_normals: Vec<[f32; 3]> = Vec::new();
        for &p in &new_position_set {
            let faces = mesh.adjacent(p).to_vec();
            let local_count = r.read_compressed_u32(CTX_NUM_LOCAL_NORMALS)?;
            if local_count as usize > faces.len() + 16 {
                return Err(format!("{local_count} normales locales pour {} faces", faces.len()));
            }
            let face_normals: Vec<[f32; 3]> = faces.iter().filter_map(|&f| mesh.face_normal_vector(f)).collect();
            let mut predicted: Vec<[f32; 3]> = face_normals.first().copied().into_iter().collect();
            while (predicted.len() as u32) < local_count {
                let (mut farthest, mut index) = (1.0f32, 0usize);
                for (k, n) in face_normals.iter().enumerate() {
                    let closest = predicted.iter().map(|q| dot(*n, *q)).fold(-2.0f32, f32::max);
                    if closest < farthest {
                        farthest = closest;
                        index = k;
                    }
                }
                predicted.push(face_normals.get(index).copied().unwrap_or([0.0; 3]));
            }
            let mut contributions = vec![0u32; predicted.len()];
            for n in &face_normals {
                let mut best = (-2.0f32, None);
                for (l, q) in predicted.iter().enumerate() {
                    let d = dot(*n, *q);
                    if d > best.0 {
                        best = (d, Some(l));
                    }
                }
                if let Some(l) = best.1 {
                    let weight = 1.0 / (contributions[l] + 1) as f32;
                    predicted[l] = slerp(weight, predicted[l], *n);
                    contributions[l] += 1;
                }
            }
            let mut local = Vec::with_capacity(local_count as usize);
            for k in 0..local_count as usize {
                let signs = r.read_compressed_u8(CTX_NORMAL_SIGNS)?;
                let mut d = [0f32; 3];
                for (axis, value) in d.iter_mut().enumerate() {
                    let mag = r.read_compressed_u32(CTX_NORMAL_MAG[axis])? as f32 * iq[1];
                    *value = if signs & (2 << axis) != 0 { -mag } else { mag };
                }
                let w = (1.0 - dot(d, d).min(1.0)).sqrt();
                let w = if signs & 1 != 0 { -w } else { w };
                // Quaternion pur <0, q> × <w, d> : partie vectorielle.
                let q = predicted.get(k).copied().unwrap_or([0.0; 3]);
                local.push([
                    q[0] * w + q[1] * d[2] - q[2] * d[1],
                    q[1] * w + q[2] * d[0] - q[0] * d[2],
                    q[2] * w + q[0] * d[1] - q[1] * d[0],
                ]);
            }
            for &f in &faces {
                let best = r.read_compressed_u32(CTX_NORMAL_LOCAL_INDEX)?;
                let index = normals_before + new_normals.len() as u32 + best;
                let f = f as usize;
                if let Some(corner) = mesh.face_position[f].iter().position(|&q| q == p) {
                    mesh.face_normal[f][corner] = index;
                }
            }
            new_normals.extend(local);
        }
        mesh.normals.extend(new_normals);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_are_descending() {
        let mut s = Vec::new();
        for v in [3, 9, 1, 9, 5] {
            set_add(&mut s, v);
        }
        assert_eq!(s, vec![9, 5, 3, 1]);
        set_remove(&mut s, 5);
        assert_eq!(s, vec![9, 3, 1]);
        assert!(set_contains(&s, 1) && !set_contains(&s, 5));
    }

    #[test]
    fn slerp_halfway() {
        let v = slerp(0.5, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((v[0] - h).abs() < 1e-5 && (v[1] - h).abs() < 1e-5);
    }
}
