// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Lecture d'un fichier U3D (ECMA-363 4e éd., « Universal 3D ») : blocs,
//! graphe de scène (nœuds groupe et modèle), maillages CLOD, shaders et
//! matériaux.
//!
//! Décodage écrit d'après la norme ; les points qu'elle laisse ouverts
//! suivent le lecteur de référence d'Intel (bibliothèque U3D, Apache 2.0).
//! Le résultat est neutre : `pdf3d-load` le convertit en modèle affichable.

pub mod bits;
mod clod;

use bits::BitReader;
use std::collections::HashMap;

pub use clod::{U3dFace, U3dMesh};

const BLOCK_FILE_HEADER: u32 = 0x0044_3355;
const BLOCK_MODIFIER_CHAIN: u32 = 0xFFFF_FF14;
const BLOCK_PRIORITY_UPDATE: u32 = 0xFFFF_FF15;
const BLOCK_GROUP_NODE: u32 = 0xFFFF_FF21;
const BLOCK_MODEL_NODE: u32 = 0xFFFF_FF22;
const BLOCK_LIGHT_NODE: u32 = 0xFFFF_FF23;
const BLOCK_VIEW_NODE: u32 = 0xFFFF_FF24;
const BLOCK_CLOD_DECLARATION: u32 = 0xFFFF_FF31;
const BLOCK_CLOD_BASE: u32 = 0xFFFF_FF3B;
const BLOCK_CLOD_PROGRESSIVE: u32 = 0xFFFF_FF3C;
const BLOCK_SHADING_MODIFIER: u32 = 0xFFFF_FF45;
const BLOCK_LIGHT_RESOURCE: u32 = 0xFFFF_FF51;
const BLOCK_VIEW_RESOURCE: u32 = 0xFFFF_FF52;
const BLOCK_LIT_TEXTURE_SHADER: u32 = 0xFFFF_FF53;
const BLOCK_MATERIAL: u32 = 0xFFFF_FF54;

/// Profil : aucune valeur compressée.
const PROFILE_NO_COMPRESSION: u32 = 0x4;
/// Profil : unités définies (facteur vers le mètre présent).
const PROFILE_UNITS: u32 = 0x8;

/// Matrice identité 4×4 en colonnes.
pub const IDENTITY: [f32; 16] = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

#[derive(Debug, Clone, PartialEq)]
pub enum U3dNodeKind {
    Group,
    /// Nœud modèle : ressource (maillage) et faces visibles (0 aucune,
    /// 1 avant, 2 arrière, 3 les deux).
    Model {
        resource: String,
        visibility: u32,
    },
    Light,
    View,
}

/// Nœud du graphe de scène : parents (nom vide = racine du monde) et
/// placement par rapport à chacun (4×4 en colonnes).
#[derive(Debug, Clone)]
pub struct U3dNode {
    pub name: String,
    pub kind: U3dNodeKind,
    pub parents: Vec<(String, [f32; 16])>,
    /// Listes de shaders du modificateur de rendu (une par identifiant de
    /// shading du maillage) ; vide sans modificateur.
    pub shader_lists: Vec<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct U3dMaterial {
    /// Champs présents (0x1 ambiante, 0x2 diffuse, 0x4 spéculaire,
    /// 0x8 émissive, 0x10 réflectivité, 0x20 opacité).
    pub attributes: u32,
    pub ambient: [f32; 3],
    pub diffuse: [f32; 3],
    pub specular: [f32; 3],
    pub emissive: [f32; 3],
    pub opacity: f32,
}

#[derive(Debug, Default)]
pub struct U3dScene {
    /// Unité du fichier en mètres, si le profil la définit.
    pub units_m: Option<f64>,
    pub nodes: Vec<U3dNode>,
    pub meshes: Vec<U3dMesh>,
    /// Shader → matériau.
    pub shaders: HashMap<String, String>,
    pub materials: HashMap<String, U3dMaterial>,
    /// Blocs ignorés (type → nombre) et erreurs de blocs non bloquantes.
    pub skipped: Vec<(u32, usize)>,
    pub errors: Vec<String>,
}

impl U3dScene {
    pub fn mesh(&self, name: &str) -> Option<&U3dMesh> {
        self.meshes.iter().find(|m| m.name == name)
    }

    /// Couleur RGBA du premier shader d'une liste : diffuse et opacité du
    /// matériau, si le matériau les donne.
    pub fn shader_color(&self, shader: &str) -> Option<[f32; 4]> {
        let material = self.materials.get(self.shaders.get(shader)?)?;
        if material.attributes & 0x2 == 0 {
            return None;
        }
        let alpha = if material.attributes & 0x20 != 0 {
            material.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let [r, g, b] = material.diffuse.map(|c| c.clamp(0.0, 1.0));
        Some([r, g, b, alpha])
    }
}

/// Un fichier U3D commence par le bloc d'en-tête `U3D\0`.
pub fn looks_like_u3d(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[..4] == BLOCK_FILE_HEADER.to_le_bytes()
}

/// Bloc brut : type, données, position dans le fichier.
struct Block<'a> {
    kind: u32,
    data: &'a [u8],
}

/// Blocs successifs de `bytes` à partir de `offset` ; `count` limite le
/// nombre lu (chaîne de modificateurs).
fn read_blocks(bytes: &[u8], mut offset: usize, count: Option<usize>) -> Result<(Vec<Block<'_>>, usize), String> {
    let mut out = Vec::new();
    let pad = |n: usize| (n + 3) & !3;
    while offset + 12 <= bytes.len() && count.is_none_or(|c| out.len() < c) {
        let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let (kind, size, meta) = (u32_at(offset), u32_at(offset + 4) as usize, u32_at(offset + 8) as usize);
        let start = offset + 12;
        let data = bytes
            .get(start..start.checked_add(size).ok_or("U3D : taille de bloc invalide")?)
            .ok_or_else(|| format!("U3D : bloc {kind:#x} hors du fichier (position {offset})"))?;
        out.push(Block { kind, data });
        offset = start + pad(size) + pad(meta);
    }
    if let Some(c) = count {
        if out.len() < c {
            return Err(format!(
                "U3D : chaîne de modificateurs tronquée ({}/{c} blocs)",
                out.len()
            ));
        }
    }
    Ok((out, offset))
}

/// Lecture en clair, octet par octet (en-têtes de chaînes).
struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let s = self
            .data
            .get(self.at..self.at + n)
            .ok_or("U3D : en-tête de chaîne tronqué")?;
        self.at += n;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<String, String> {
        let n = u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
}

/// Lit le fichier U3D entier.
pub fn read_u3d(bytes: &[u8]) -> Result<U3dScene, String> {
    if !looks_like_u3d(bytes) {
        return Err("U3D : en-tête absent".into());
    }
    let (blocks, _) = read_blocks(bytes, 0, None)?;
    let header = blocks.first().ok_or("U3D : fichier vide")?;
    let mut r = BitReader::new(header.data, false);
    let _major = r.read_u16()?;
    let _minor = r.read_u16()?;
    let profile = r.read_u32()?;
    let _declaration_size = r.read_u32()?;
    let _file_size = r.read_u64()?;
    let _encoding = r.read_u32()?;
    let mut scene = U3dScene::default();
    if profile & PROFILE_UNITS != 0 {
        scene.units_m = r.read_f64().ok().filter(|u| u.is_finite() && *u > 0.0);
    }
    let mut reader = SceneReader {
        scene,
        no_compression: profile & PROFILE_NO_COMPRESSION != 0,
        skipped: HashMap::new(),
    };
    for block in &blocks[1..] {
        reader.block(block, bytes)?;
    }
    reader.finish()
}

struct SceneReader {
    scene: U3dScene,
    no_compression: bool,
    skipped: HashMap<u32, usize>,
}

impl SceneReader {
    fn reader(&self, block: &Block<'_>) -> BitReader {
        BitReader::new(block.data, self.no_compression)
    }

    fn block(&mut self, block: &Block<'_>, file: &[u8]) -> Result<(), String> {
        let result = match block.kind {
            BLOCK_MODIFIER_CHAIN => return self.chain(block, file),
            BLOCK_GROUP_NODE | BLOCK_MODEL_NODE | BLOCK_LIGHT_NODE | BLOCK_VIEW_NODE => self.node(block),
            BLOCK_SHADING_MODIFIER => self.shading(block),
            BLOCK_CLOD_DECLARATION => self.clod_declaration(block),
            BLOCK_CLOD_BASE => self.clod_base(block),
            BLOCK_CLOD_PROGRESSIVE => self.clod_progressive(block),
            BLOCK_LIT_TEXTURE_SHADER => self.shader(block),
            BLOCK_MATERIAL => self.material(block),
            BLOCK_PRIORITY_UPDATE | BLOCK_LIGHT_RESOURCE | BLOCK_VIEW_RESOURCE => Ok(()),
            other => {
                *self.skipped.entry(other).or_default() += 1;
                Ok(())
            }
        };
        // Un bloc illisible n'empêche pas de lire les autres.
        if let Err(e) = result {
            if self.scene.errors.len() < 20 {
                self.scene.errors.push(format!("bloc {:#x} : {e}", block.kind));
            }
        }
        Ok(())
    }

    /// Chaîne de modificateurs (9.4.3) : en-tête puis blocs imbriqués.
    fn chain(&mut self, block: &Block<'_>, file: &[u8]) -> Result<(), String> {
        let mut c = Cursor {
            data: block.data,
            at: 0,
        };
        let _name = c.string()?;
        let _chain_type = c.u32()?;
        let attributes = c.u32()?;
        if attributes & 1 != 0 {
            c.take(16)?; // sphère englobante
        }
        if attributes & 2 != 0 {
            c.take(24)?; // boîte englobante
        }
        // Alignement sur 32 bits (le champ Data l'est déjà).
        c.at = (c.at + 3) & !3;
        let count = c.u32()? as usize;
        let inner = &block.data[c.at..];
        let (blocks, _) = read_blocks(inner, 0, Some(count))?;
        for b in &blocks {
            self.block(b, file)?;
        }
        Ok(())
    }

    /// Nœuds (9.5) : nom, parents et placements, ressource.
    fn node(&mut self, block: &Block<'_>) -> Result<(), String> {
        let mut r = self.reader(block);
        let name = r.read_string()?;
        let parent_count = r.read_u32()?;
        if parent_count > 1 << 16 {
            return Err(format!("nœud « {name} » : {parent_count} parents"));
        }
        let mut parents = Vec::with_capacity(parent_count as usize);
        for _ in 0..parent_count {
            let parent = r.read_string()?;
            let mut m = [0f32; 16];
            for v in &mut m {
                *v = r.read_f32()?;
            }
            parents.push((parent, m));
        }
        let kind = match block.kind {
            BLOCK_GROUP_NODE => U3dNodeKind::Group,
            BLOCK_MODEL_NODE => {
                let resource = r.read_string()?;
                let visibility = r.read_u32()?;
                U3dNodeKind::Model { resource, visibility }
            }
            BLOCK_LIGHT_NODE => U3dNodeKind::Light,
            _ => U3dNodeKind::View,
        };
        // Un nœud redéclaré (même nom) remplace le précédent.
        let node = U3dNode {
            name,
            kind,
            parents,
            shader_lists: Vec::new(),
        };
        match self.scene.nodes.iter_mut().find(|n| n.name == node.name) {
            Some(old) => {
                let lists = std::mem::take(&mut old.shader_lists);
                *old = node;
                old.shader_lists = lists;
            }
            None => self.scene.nodes.push(node),
        }
        Ok(())
    }

    /// Modificateur de rendu (9.7.5) : listes de shaders du nœud.
    fn shading(&mut self, block: &Block<'_>) -> Result<(), String> {
        let mut r = self.reader(block);
        let name = r.read_string()?;
        let _chain_index = r.read_u32()?;
        let attributes = r.read_u32()?;
        let list_count = r.read_u32()?;
        let mut lists = Vec::new();
        for _ in 0..list_count.min(1 << 16) {
            let n = r.read_u32()?;
            let mut list = Vec::new();
            for _ in 0..n.min(1 << 16) {
                list.push(r.read_string()?);
            }
            lists.push(list);
        }
        // Seul le rendu des maillages nous concerne.
        if attributes != 0 && attributes & 1 == 0 {
            return Ok(());
        }
        if let Some(node) = self.scene.nodes.iter_mut().find(|n| n.name == name) {
            node.shader_lists = lists;
        }
        Ok(())
    }

    /// Shader à texture éclairée (9.8.3) : seul le matériau est retenu.
    fn shader(&mut self, block: &Block<'_>) -> Result<(), String> {
        let mut r = self.reader(block);
        let name = r.read_string()?;
        let _attributes = r.read_u32()?;
        let _alpha_reference = r.read_f32()?;
        let _alpha_function = r.read_u32()?;
        let _blend_function = r.read_u32()?;
        let _render_passes = r.read_u32()?;
        let _channels = r.read_u32()?;
        let _alpha_channels = r.read_u32()?;
        let material = r.read_string()?;
        self.scene.shaders.insert(name, material);
        Ok(())
    }

    /// Matériau (9.8.4).
    fn material(&mut self, block: &Block<'_>) -> Result<(), String> {
        let mut r = self.reader(block);
        let name = r.read_string()?;
        let attributes = r.read_u32()? & 0x3F;
        let mut rgb = || -> Result<[f32; 3], String> { Ok([r.read_f32()?, r.read_f32()?, r.read_f32()?]) };
        let ambient = rgb()?;
        let diffuse = rgb()?;
        let specular = rgb()?;
        let emissive = rgb()?;
        let _reflectivity = r.read_f32()?;
        let opacity = r.read_f32()?;
        self.scene.materials.insert(
            name,
            U3dMaterial {
                attributes,
                ambient,
                diffuse,
                specular,
                emissive,
                opacity,
            },
        );
        Ok(())
    }

    fn clod_declaration(&mut self, block: &Block<'_>) -> Result<(), String> {
        let mut r = self.reader(block);
        let mesh = clod::read_declaration(&mut r)?;
        let name = mesh.name.clone();
        match self.scene.meshes.iter_mut().find(|m| m.name == name) {
            Some(old) => *old = mesh,
            None => self.scene.meshes.push(mesh),
        }
        Ok(())
    }

    fn mesh_mut(&mut self, name: &str) -> Result<&mut U3dMesh, String> {
        self.scene
            .meshes
            .iter_mut()
            .find(|m| m.name == name)
            .ok_or_else(|| format!("maillage « {name} » non déclaré"))
    }

    fn clod_base(&mut self, block: &Block<'_>) -> Result<(), String> {
        let mut r = self.reader(block);
        let name = r.read_string()?;
        let mesh = self.mesh_mut(&name)?;
        clod::read_base(&mut r, mesh)
    }

    fn clod_progressive(&mut self, block: &Block<'_>) -> Result<(), String> {
        let mut r = self.reader(block);
        let name = r.read_string()?;
        let mesh = self.mesh_mut(&name)?;
        clod::read_progressive(&mut r, mesh)
    }

    fn finish(mut self) -> Result<U3dScene, String> {
        let mut skipped: Vec<(u32, usize)> = self.skipped.into_iter().collect();
        skipped.sort_unstable();
        self.scene.skipped = skipped;
        Ok(self.scene)
    }
}

/// Matrice monde de chaque instance d'un nœud : une par chemin de parents
/// jusqu'à la racine (un nœud à deux parents apparaît deux fois). Renvoie
/// pour chaque instance la chaîne des nœuds (racine d'abord) et la matrice.
/// Bornée à `MAX_INSTANCES` par nœud ; un parent en cycle est ignoré.
pub fn node_instances(scene: &U3dScene, node: usize) -> Vec<(Vec<usize>, [f32; 16])> {
    let by_name: HashMap<&str, usize> = scene
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name.as_str(), i))
        .collect();
    let mut memo: HashMap<usize, Vec<(Vec<usize>, [f32; 16])>> = HashMap::new();
    let mut visiting = Vec::new();
    instances_of(scene, &by_name, node, &mut memo, &mut visiting)
}

const MAX_INSTANCES: usize = 4096;

fn instances_of(
    scene: &U3dScene,
    by_name: &HashMap<&str, usize>,
    node: usize,
    memo: &mut HashMap<usize, Vec<(Vec<usize>, [f32; 16])>>,
    visiting: &mut Vec<usize>,
) -> Vec<(Vec<usize>, [f32; 16])> {
    if let Some(done) = memo.get(&node) {
        return done.clone();
    }
    visiting.push(node);
    let n = &scene.nodes[node];
    let mut out = Vec::new();
    if n.parents.is_empty() {
        out.push((vec![node], IDENTITY));
    }
    for (parent, local) in &n.parents {
        match by_name.get(parent.as_str()) {
            Some(&p) if visiting.contains(&p) => {}
            Some(&p) if visiting.len() < 256 => {
                for (mut path, world) in instances_of(scene, by_name, p, memo, visiting) {
                    if out.len() >= MAX_INSTANCES {
                        break;
                    }
                    path.push(node);
                    out.push((path, multiply(&world, local)));
                }
            }
            // Parent vide (le monde) ou inconnu : à la racine.
            _ => out.push((vec![node], *local)),
        }
        out.truncate(MAX_INSTANCES);
    }
    visiting.pop();
    memo.insert(node, out.clone());
    out
}

/// Produit de matrices 4×4 en colonnes : `a × b`.
pub fn multiply(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut m = [0f32; 16];
    for c in 0..4 {
        for r in 0..4 {
            m[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    m
}
