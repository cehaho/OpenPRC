// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Tessellation 3D fortement compressée (`PRC_TYPE_TESS_3D_Compressed`, type 173).
//!
//! Les sommets sont des entiers quantifiés par la tolérance. Le premier triangle
//! est codé dans le repère du monde. Chaque suivant entre par l'arête gauche
//! (bit 2, traitée tout de suite) ou droite (bit 1, empilée). L'axe local va du
//! sommet d'indice le plus grand vers le plus petit.

use std::collections::{HashMap, HashSet};

use super::{ubits, Bits, TYPE_TESS_3D_COMPRESSED};
use crate::prc::{IndexSet, Polyhedron};

const MAX_ITEMS: usize = 4_000_000;

struct Huffman<'a> {
    data: &'a [u8],
    pos: usize,
    max_bits: usize,
}

impl<'a> Huffman<'a> {
    fn bit(&mut self) -> Result<u8, String> {
        if self.pos >= self.max_bits || self.pos / 8 >= self.data.len() {
            return Err("tableau de Huffman PRC tronqué".into());
        }
        let value = (self.data[self.pos / 8] >> (self.pos % 8)) & 1;
        self.pos += 1;
        Ok(value)
    }

    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let mut value = 0u32;
        for k in 0..n {
            value |= u32::from(self.bit()?) << k;
        }
        Ok(value)
    }
}

struct Node {
    left: Option<u32>,
    right: Option<u32>,
    leaf: Option<u32>,
}

fn limited(n: u32, label: &str) -> Result<usize, String> {
    let n = n as usize;
    if n > MAX_ITEMS {
        return Err(format!("{label} PRC trop grand ({n})"));
    }
    Ok(n)
}

fn i_bits(r: &mut Bits<'_>, width: u32) -> Result<i32, String> {
    if width == 0 || width > 32 {
        return Err(format!("entier PRC de largeur {width}"));
    }
    let negative = r.bit()? == 1;
    let magnitude = ubits(r, width - 1)? as i64;
    if magnitude > i32::MAX as i64 {
        if negative && magnitude == 1i64 << 31 {
            return Ok(i32::MIN);
        }
        return Err("entier PRC hors de 32 bits".into());
    }
    let value = magnitude as i32;
    Ok(if negative { value.wrapping_neg() } else { value })
}

fn uncompressed_u32(r: &mut Bits<'_>) -> Result<u32, String> {
    let b0 = u32::from(r.u8()?);
    let b1 = u32::from(r.u8()?);
    let b2 = u32::from(r.u8()?);
    let b3 = u32::from(r.u8()?);
    Ok(b0 | (b1 << 8) | (b2 << 16) | (b3 << 24))
}

fn read_f32(r: &mut Bits<'_>) -> Result<f32, String> {
    Ok(f32::from_le_bytes(uncompressed_u32(r)?.to_le_bytes()))
}

fn huffman(r: &mut Bits<'_>, value_bits: u32, word_count: usize) -> Result<Vec<u32>, String> {
    if value_bits == 0 || value_bits > 16 {
        return Err(format!("Huffman PRC sur {value_bits} bits"));
    }
    let mut packed = Vec::with_capacity(word_count * 4);
    for _ in 0..word_count {
        packed.extend(uncompressed_u32(r)?.to_le_bytes());
    }
    let last_bits = limited(r.uint()?, "queue de Huffman")? as u32;
    if last_bits > 32 {
        return Err("queue de Huffman PRC invalide".into());
    }
    let max_bits = word_count.saturating_sub(1).saturating_mul(32) + last_bits as usize;
    let mut h = Huffman {
        data: &packed,
        pos: 0,
        max_bits,
    };
    let nleaves = limited(h.bits(value_bits + 1)?, "feuilles de Huffman")?;
    let max_len = h.bits(8)?;
    if nleaves == 0 || max_len == 0 || max_len > 32 {
        return Err(format!(
            "arbre de Huffman PRC invalide (feuilles {nleaves}, longueur {max_len}, bits {value_bits}, mots {word_count})"
        ));
    }
    let mut leaves = Vec::with_capacity(nleaves);
    for index in 0..nleaves {
        let value = h.bits(value_bits)?;
        let len = h.bits(max_len)?;
        if len == 0 || len > 32 {
            return Err(format!(
                "code de Huffman PRC invalide (feuille {index}/{nleaves}, longueur {len}, champ {max_len}, valeur {value}, bits {value_bits})"
            ));
        }
        let code = h.bits(len)?;
        leaves.push((value, len, code));
    }
    let mut nodes = vec![Node {
        left: None,
        right: None,
        leaf: None,
    }];
    for (value, len, code) in leaves {
        let mut at = 0u32;
        for shift in (0..len).rev() {
            let bit = (code >> shift) & 1;
            let next = if bit == 0 {
                nodes[at as usize].left
            } else {
                nodes[at as usize].right
            };
            let next = if let Some(next) = next {
                next
            } else {
                let id = nodes.len() as u32;
                if nodes.len() > MAX_ITEMS {
                    return Err("arbre de Huffman PRC trop grand".into());
                }
                nodes.push(Node {
                    left: None,
                    right: None,
                    leaf: None,
                });
                if bit == 0 {
                    nodes[at as usize].left = Some(id);
                } else {
                    nodes[at as usize].right = Some(id);
                }
                id
            };
            at = next;
        }
        nodes[at as usize].leaf = Some(value);
    }
    let nvalues = limited(h.bits(32)?, "valeurs de Huffman")?;
    let mut out = Vec::with_capacity(nvalues);
    for _ in 0..nvalues {
        let mut at = 0u32;
        loop {
            let bit = h.bit()?;
            let next = if bit == 0 {
                nodes[at as usize].left
            } else {
                nodes[at as usize].right
            };
            let Some(next) = next else {
                return Err("code de Huffman PRC absent".into());
            };
            at = next;
            if let Some(value) = nodes[at as usize].leaf {
                out.push(value);
                break;
            }
        }
    }
    Ok(out)
}

fn character_array(
    r: &mut Bits<'_>,
    value_bits: u32,
    has_compress_bit: bool,
    known_count: u32,
) -> Result<Vec<u8>, String> {
    let compressed = if has_compress_bit {
        r.bit()? == 1
    } else {
        known_count > 3
    };
    let size = limited(r.uint()?, "tableau de caractères")?;
    if size == 0 {
        return Ok(Vec::new());
    }
    if compressed {
        let values = huffman(r, value_bits, size)?;
        let mut out = Vec::with_capacity(values.len());
        for value in values {
            if value > 255 {
                return Err("caractère Huffman PRC hors octet".into());
            }
            out.push(value as u8);
        }
        Ok(out)
    } else {
        let mut out = Vec::with_capacity(size);
        for _ in 0..size {
            out.push(r.u8()?);
        }
        Ok(out)
    }
}

fn short_array(r: &mut Bits<'_>, value_bits: u32) -> Result<Vec<u32>, String> {
    let compressed = r.bit()? == 1;
    let size = limited(r.uint()?, "tableau de shorts")?;
    if size == 0 {
        return Ok(Vec::new());
    }
    if compressed {
        huffman(r, value_bits, size)
    } else {
        let mut out = Vec::with_capacity(size);
        for _ in 0..size {
            let low = u32::from(r.u8()?);
            let high = u32::from(r.u8()?);
            out.push(low | (high << 8));
        }
        Ok(out)
    }
}

fn integer_array(r: &mut Bits<'_>) -> Result<Vec<i32>, String> {
    let widths = character_array(r, 6, true, 0)?;
    let mut out = Vec::with_capacity(widths.len());
    for width in widths {
        out.push(i_bits(r, u32::from(width))?);
    }
    Ok(out)
}

fn width_delta(byte: u8) -> i32 {
    let signed = byte as i8;
    if signed >= 32 {
        (byte | 0xc0) as i8 as i32
    } else {
        i32::from(signed)
    }
}

fn indice_array(r: &mut Bits<'_>, has_compress_bit: bool, known_count: u32) -> Result<Vec<i32>, String> {
    let widths = character_array(r, 6, has_compress_bit, known_count)?;
    if widths.is_empty() {
        return Ok(Vec::new());
    }
    let mut width = width_delta(widths[0]);
    if !(1..=32).contains(&width) {
        return Err(format!("largeur d'indice PRC {width}"));
    }
    let mut previous = i_bits(r, width as u32)?;
    let mut out = Vec::with_capacity(widths.len());
    out.push(previous);
    for byte in widths.iter().skip(1) {
        width += width_delta(*byte);
        if !(1..=32).contains(&width) {
            return Err(format!("largeur d'indice PRC {width}"));
        }
        let delta = i64::from(i_bits(r, width as u32)?);
        let next = i64::from(previous) + delta;
        if next < i32::MIN as i64 || next > i32::MAX as i64 {
            return Err("indice PRC hors limites".into());
        }
        previous = next as i32;
        out.push(previous);
    }
    Ok(out)
}

fn bits_then_uint(r: &mut Bits<'_>) -> Result<u32, String> {
    let width = ubits(r, 5)?;
    ubits(r, width)
}

fn skip_texture(r: &mut Bits<'_>) -> Result<(), String> {
    let words = limited(r.uint()?, "texture PRC")?;
    let nbytes = words.checked_mul(4).ok_or("texture PRC trop grande")?;
    if nbytes > MAX_ITEMS {
        return Err("texture PRC trop grande".into());
    }
    for _ in 0..nbytes {
        r.u8()?;
    }
    r.uint()?;
    let nref = limited(r.uint()?, "références de texture")?;
    for _ in 0..nref {
        bits_then_uint(r)?;
    }
    r.double()?;
    let nparam = limited(r.uint()?, "paramètres de texture")?;
    for _ in 0..nparam {
        read_f32(r)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct V3 {
    x: f64,
    y: f64,
    z: f64,
}

impl V3 {
    fn zero() -> Self {
        Self { x: 0.0, y: 0.0, z: 0.0 }
    }

    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
            z: self.z + other.z,
        }
    }

    fn sub(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
            z: self.z - other.z,
        }
    }

    fn scale(self, factor: f64) -> Self {
        Self {
            x: self.x * factor,
            y: self.y * factor,
            z: self.z * factor,
        }
    }

    fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    fn cross(self, other: Self) -> Self {
        Self {
            x: self.y * other.z - self.z * other.y,
            y: self.z * other.x - self.x * other.z,
            z: self.x * other.y - self.y * other.x,
        }
    }

    fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    fn avg(self, other: Self) -> Self {
        self.add(other).scale(0.5)
    }
}

struct MeshData {
    origin: V3,
    deltas: Vec<V3>,
    edge_status: Vec<u8>,
    faces: Vec<u32>,
    is_ref: Vec<bool>,
    refs: Vec<u32>,
    normals: Normals,
    planar: Vec<bool>,
}

enum Normals {
    Recalculated(Vec<bool>),
    Stored {
        bits: Vec<bool>,
        angles: Vec<u32>,
        angle_bits: u32,
    },
}

const FRAME_EPS: f64 = 1.1920928955078125e-7;

/// Longueur du repère type 173, comme `FUN_00c951e8` : la somme des carrés est
/// arrondie en float32, puis la racine est le point fixe de Newton en double.
fn prc_length(v: V3) -> f64 {
    let sumsq = (v.x * v.x + v.y * v.y) + v.z * v.z;
    let sum_f = sumsq as f32;
    // Rejette aussi NaN, comme la bibliothèque d'origine.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    if !(sum_f > 0.0) {
        return 0.0;
    }
    let mut bits = sum_f.to_bits();
    let exp = (bits >> 23) & 0xff;
    if exp >= 0x80 {
        let e = exp - 0x7f;
        let e = e + (e >> 31);
        let mut seed = 0xff80_0000u32 & (e << 22);
        seed = seed.wrapping_add(0x3f80_0000) >> 23;
        bits = (bits & !(0xff << 23)) | ((seed & 0xff) << 23);
    }
    let target = f64::from(sum_f);
    let mut guess = f64::from(f32::from_bits(bits));
    if guess == 0.0 {
        return -1.0;
    }
    for _ in 0..100 {
        let next = 0.5 * (guess + target / guess);
        if next == guess {
            return guess;
        }
        guess = next;
    }
    -1.0
}

/// Normalisation de la lib : division par `prc_length` si elle atteint
/// FRAME_EPS, sinon `None` (l'appelant choisit le secours).
fn lib_unit(v: V3) -> Option<V3> {
    let length = prc_length(v);
    if length < FRAME_EPS {
        None
    } else {
        Some(V3 {
            x: v.x / length,
            y: v.y / length,
            z: v.z / length,
        })
    }
}

/// Cosinus de la lib (`FUN_00c966b8`) : réduction à [0, π/4], puis série de
/// Taylor ou sinus du complément. Pas la libm : il faut le même arrondi.
fn lib_cos(x: f64) -> f64 {
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    if x == 0.0 {
        return 1.0;
    }
    let mut x = x;
    while x > PI {
        x += -2.0 * PI;
    }
    while x < -PI {
        x += 2.0 * PI;
    }
    if x < 0.0 {
        x = -x;
    }
    let negate = x > FRAC_PI_2;
    if negate {
        x = PI - x;
    }
    let value = if x > FRAC_PI_4 {
        lib_sin(FRAC_PI_2 - x)
    } else {
        let t2 = x * x;
        let t4 = t2 * t2;
        ((t2 * -0.5 + 1.0) + t4 / 24.0) + (t2 * t4) / -720.0
    };
    if negate {
        -value
    } else {
        value
    }
}

/// Sinus de la lib (`FUN_00c967c0`), même schéma que `lib_cos`.
fn lib_sin(x: f64) -> f64 {
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    if x == 0.0 {
        return 0.0;
    }
    let mut x = x;
    while x > PI {
        x += -2.0 * PI;
    }
    while x < -PI {
        x += 2.0 * PI;
    }
    let negate = x < 0.0;
    if negate {
        x = -x;
    }
    if x > FRAC_PI_2 {
        x = PI - x;
    }
    let value = if x > FRAC_PI_4 {
        lib_cos(FRAC_PI_2 - x)
    } else {
        let x2 = x * x;
        let x3 = x * x2;
        let x5 = x2 * x3;
        let x7 = x2 * x5;
        ((x + x3 / -6.0) + x5 / 120.0) + x7 / -5040.0
    };
    if negate {
        -value
    } else {
        value
    }
}

/// Angle entre deux vecteurs (`FUN_00c950a8`) : renormalisés, produit
/// scalaire écrêté à ±0.999999999999, puis acos.
fn lib_angle(u: V3, v: V3) -> f64 {
    let (Some(u), Some(v)) = (lib_unit(u), lib_unit(v)) else {
        return f64::NAN;
    };
    let dot = u.dot(v);
    let dot = if dot > 0.999_999_999_999 {
        1.0
    } else if dot < -0.999_999_999_999 {
        -1.0
    } else {
        dot
    };
    dot.acos()
}

/// Repère de secours de `FUN_00c94eb0` : Z = X × Y monde, ou X × Z monde
/// si X est vertical. Y vaut alors l'axe monde, sans être recalculé.
fn lib_frame_fallback(x: V3) -> Option<(V3, V3)> {
    let x = lib_unit(x)?;
    let (zx, zy, zz) = (x.x * 0.0, x.z * 0.0, x.y * 0.0);
    let mut y = V3 { x: 0.0, y: 1.0, z: 0.0 };
    let mut z = V3 {
        x: zz - x.z,
        y: zy - zx,
        z: x.x - zz,
    };
    if z.x * z.x + z.y * z.y + z.z * z.z < 1e-12 {
        y = V3 { x: 0.0, y: 0.0, z: 1.0 };
        z = V3 {
            x: x.y - zy,
            y: zy - x.x,
            z: zx - zz,
        };
    }
    if (z.x * z.x + z.y * z.y + z.z * z.z).abs() < 1e-12 {
        return None;
    }
    Some((y, lib_unit(z).unwrap_or(z)))
}

/// Repère (X, Y, Z) des normales, `FUN_00c96110`, pour le plus petit indice,
/// le plus grand et le sommet. X est l'arête la plus proche de la
/// perpendiculaire à sa voisine, Z leur produit vectoriel ; la prédiction
/// inverse Z, puis Y = Z × X.
fn normal_frame(smaller: V3, larger: V3, apex: V3, prediction: bool) -> Option<(V3, V3, V3)> {
    use std::f64::consts::FRAC_PI_2;
    let along_larger = lib_unit(larger.sub(smaller))?;
    let along_apex = lib_unit(apex.sub(smaller))?;
    let along_edge = lib_unit(apex.sub(larger))?;
    let score = |angle: f64| (angle.abs() + -FRAC_PI_2).abs();
    let larger_apex = score(lib_angle(along_larger, along_apex));
    let edge_larger = score(lib_angle(along_edge, along_larger.scale(-1.0)));
    let apex_edge = score(lib_angle(along_apex.scale(-1.0), along_edge.scale(-1.0)));
    let (x, raw_z) = if larger_apex < edge_larger && larger_apex < apex_edge {
        (along_larger, along_larger.cross(along_apex))
    } else if edge_larger < apex_edge {
        (along_edge, along_edge.scale(-1.0).cross(along_larger))
    } else {
        (along_apex.scale(-1.0), along_apex.cross(along_edge))
    };
    let mut z = match lib_unit(raw_z) {
        Some(z) => z,
        None => lib_frame_fallback(x)?.1,
    };
    if prediction {
        z = z.scale(-1.0);
    }
    let y = match lib_unit(z.cross(x)) {
        Some(y) => y,
        None => {
            let (y, fallback_z) = lib_frame_fallback(x)?;
            z = fallback_z;
            y
        }
    };
    Some((x, y, z))
}

/// Normale d'un coin. Un sommet « multiple » chaîne plusieurs normales :
/// chaque nouveau coin en décode une ou recopie une normale libre de la chaîne.
struct CornerNode {
    normal: V3,
    prev: Option<usize>,
    next: Option<usize>,
    /// Indice lu pour une copie ; `None` pour une normale décodée (libre).
    copy: Option<u32>,
}

/// Normales stockées du type 173, comme `FUN_00c95dd8`. Le premier passage
/// sur un sommet lit le bit « multiple », la prédiction, deux signes et deux
/// angles. Un sommet non multiple garde cette normale ; un sommet multiple
/// lit à chaque coin un bit de copie, puis un indice de normale libre (la
/// plus récente vaut 0) ou une nouvelle normale.
struct StoredNormalCursor {
    bits: Vec<bool>,
    bit_at: usize,
    angles: Vec<u32>,
    angle_at: usize,
    levels: f64,
    nodes: Vec<CornerNode>,
    /// Par sommet : premier nœud de la chaîne et bit « multiple ».
    vertices: Vec<Option<(usize, bool)>>,
    face_normal: Vec<Option<V3>>,
}

impl StoredNormalCursor {
    fn new(bits: Vec<bool>, angles: Vec<u32>, angle_bits: u32) -> Self {
        Self {
            bits,
            bit_at: 0,
            angles,
            angle_at: 0,
            levels: f64::from((1u32 << angle_bits) - 1),
            nodes: Vec::new(),
            vertices: Vec::new(),
            face_normal: Vec::new(),
        }
    }

    fn bit(&mut self) -> Result<bool, String> {
        let value = *self.bits.get(self.bit_at).ok_or("bits de normales PRC épuisés")?;
        self.bit_at += 1;
        Ok(value)
    }

    fn angle_pair(&mut self) -> Result<(u32, u32), String> {
        let first = self
            .angles
            .get(self.angle_at)
            .copied()
            .ok_or("angles de normales PRC épuisés")?;
        let second = self
            .angles
            .get(self.angle_at + 1)
            .copied()
            .ok_or("angles de normales PRC épuisés")?;
        self.angle_at += 2;
        Ok((first, second))
    }

    /// Indice sur le plus petit nombre de bits couvrant `limit` (au moins un),
    /// bit de poids faible d'abord (`FUN_00c98a34`).
    fn index(&mut self, limit: i64) -> Result<u32, String> {
        let mut width = 1u32;
        let mut span = 1i64;
        while span < limit {
            span *= 2;
            width += 1;
            if width > 32 {
                return Err("index de normale PRC trop large".into());
            }
        }
        let mut value = 0u32;
        for shift in 0..width {
            if self.bit()? {
                value |= 1 << shift;
            }
        }
        Ok(value)
    }

    /// Nouvelle normale (`FUN_00c95b98`) : deux angles quantifiés sur π/2,
    /// deux signes et la prédiction, dans le repère du triangle.
    fn decode(&mut self, prediction: bool, smaller: V3, larger: V3, apex: V3) -> Result<V3, String> {
        let sign_x = self.bit()?;
        let sign_y = self.bit()?;
        let (azimuth, polar) = self.angle_pair()?;
        let Some((x, y, z)) = normal_frame(smaller, larger, apex, prediction) else {
            return Ok(V3::zero());
        };
        let half_pi = std::f64::consts::FRAC_PI_2;
        let azimuth = (f64::from(azimuth) * half_pi) / self.levels;
        let polar = (f64::from(polar) * half_pi) / self.levels;
        let mut along_x = lib_cos(azimuth) * lib_cos(polar);
        let mut along_y = lib_cos(polar) * lib_sin(azimuth);
        let along_z = lib_sin(polar);
        if sign_x {
            along_x = -along_x;
        }
        if sign_y {
            along_y = -along_y;
        }
        let normal = V3 {
            x: along_x * x.x + along_y * y.x + along_z * z.x,
            y: along_x * x.y + along_y * y.y + along_z * z.y,
            z: along_x * x.z + along_y * y.z + along_z * z.z,
        };
        Ok(lib_unit(normal).unwrap_or(normal))
    }

    fn push(&mut self, normal: V3, prev: Option<usize>, copy: Option<u32>) -> usize {
        self.nodes.push(CornerNode {
            normal,
            prev,
            next: None,
            copy,
        });
        self.nodes.len() - 1
    }

    /// Normale du sommet `vertex` pour le triangle (plus petit indice, plus
    /// grand, sommet).
    fn corner(&mut self, vertex: u32, smaller: V3, larger: V3, apex: V3) -> Result<V3, String> {
        let slot = vertex as usize;
        if self.vertices.len() <= slot {
            self.vertices.resize(slot + 1, None);
        }
        let Some((head, multiple)) = self.vertices[slot] else {
            let multiple = self.bit()?;
            let prediction = self.bit()?;
            let normal = self.decode(prediction, smaller, larger, apex)?;
            let head = self.push(normal, None, None);
            self.vertices[slot] = Some((head, multiple));
            return Ok(normal);
        };
        if !multiple {
            return Ok(self.nodes[head].normal);
        }
        let is_copy = self.bit()?;
        let mut free = -1i64;
        let mut last = head;
        loop {
            if is_copy && self.nodes[last].copy.is_none() {
                free += 1;
            }
            match self.nodes[last].next {
                Some(next) => last = next,
                None => break,
            }
        }
        if !is_copy {
            let prediction = self.bit()?;
            let normal = self.decode(prediction, smaller, larger, apex)?;
            let created = self.push(normal, Some(last), None);
            self.nodes[last].next = Some(created);
            return Ok(normal);
        }
        let index = self.index(free)?;
        let created = self.push(V3::zero(), Some(last), Some(index));
        self.nodes[last].next = Some(created);
        let mut remain = i64::from(index) + 1;
        let mut source = created;
        while remain != 0 {
            source = self.nodes[source].prev.ok_or("copie de normale PRC hors chaîne")?;
            if self.nodes[source].copy.is_none() {
                remain -= 1;
            }
        }
        let normal = self.nodes[source].normal;
        self.nodes[created].normal = normal;
        Ok(normal)
    }

    /// Normales des trois coins dans l'ordre de la lib (plus petit indice de
    /// l'arête, plus grand, sommet). Une face plane n'en décode qu'une, au
    /// premier triangle, commune aux trois coins. La première est celle que
    /// la lib compare au produit vectoriel pour choisir gauche ou droite.
    fn reference(
        &mut self,
        head: u32,
        tail: u32,
        apex: u32,
        face: usize,
        planar: bool,
        points: &[V3],
    ) -> Result<[V3; 3], String> {
        let at = |index: u32| {
            points
                .get(index as usize)
                .copied()
                .ok_or("sommet de normale PRC absent")
        };
        let (smaller_index, larger_index) = if head < tail { (head, tail) } else { (tail, head) };
        let smaller = at(smaller_index)?;
        let larger = at(larger_index)?;
        let tip = at(apex)?;
        if self.face_normal.len() <= face {
            self.face_normal.resize(face + 1, None);
        }
        if planar {
            if let Some(normal) = self.face_normal[face] {
                return Ok([normal; 3]);
            }
            let normal = self.corner(smaller_index, smaller, larger, tip)?;
            self.face_normal[face] = Some(normal);
            return Ok([normal; 3]);
        }
        let first = self.corner(smaller_index, smaller, larger, tip)?;
        let second = self.corner(larger_index, smaller, larger, tip)?;
        let third = self.corner(apex, smaller, larger, tip)?;
        Ok([first, second, third])
    }
}

/// Test d'orientation de FUN_00c91c70 pour un triangle (S, L, sommet), S et
/// L étant les extrémités de plus petit et plus grand indice de l'arête :
/// vrai si ((sommet − milieu) × (L − S)) · n < 0. Calcul en double dans
/// l'ordre de la lib : sur un triangle dégénéré, le signe vient de l'arrondi.
fn lib_opposed(points: &[V3], smaller: u32, larger: u32, apex: u32, normal: V3) -> bool {
    let ps = points[smaller as usize];
    let pl = points[larger as usize];
    let edge = pl.sub(ps);
    let mid = V3 {
        x: (ps.x + pl.x) * 0.5,
        y: (ps.y + pl.y) * 0.5,
        z: (ps.z + pl.z) * 0.5,
    };
    let to_apex = points[apex as usize].sub(mid);
    to_apex.cross(edge).dot(normal) < 0.0
}

fn edge_key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Repère de secours de `FUN_00c90260` quand le sommet opposé est aligné sur
/// l'arête : N = axe × Y monde, ou axe × X monde si l'axe est vertical.
fn lib_edge_fallback(axis: V3) -> Option<V3> {
    let a = lib_unit(axis)?;
    let first = V3 {
        x: a.y * 0.0 - a.z,
        y: a.z * 0.0 - a.x * 0.0,
        z: a.x - a.y * 0.0,
    };
    if let Some(normal) = lib_unit(first) {
        return Some(normal);
    }
    lib_unit(V3 {
        x: a.y * 0.0 - a.z * 0.0,
        y: a.z - a.x * 0.0,
        z: a.x * 0.0 - a.y,
    })
}

/// Nouveau sommet du type 173 (FUN_00c91c70). Origine au milieu de l'arête,
/// X de l'extrémité de plus grand indice vers la plus petite, N = (opposé −
/// milieu) × X et B = N × X, inversés si B pointe vers l'opposé. Le record
/// est (X, B, N). Calcul en double dans l'ordre de la lib : les triangles
/// dégénérés tranchent sur le signe d'un arrondi.
fn place_apex(points: &[V3], tail: u32, head: u32, opposite: u32, record: V3) -> V3 {
    let (smaller, larger) = if head < tail { (head, tail) } else { (tail, head) };
    let small = points[smaller as usize];
    let large = points[larger as usize];
    let opposite = points[opposite as usize];
    let origin = V3 {
        x: (small.x + large.x) * 0.5,
        y: (small.y + large.y) * 0.5,
        z: (small.z + large.z) * 0.5,
    };
    let raw_axis = small.sub(large);
    let axis = lib_unit(raw_axis).unwrap_or(raw_axis);
    let to_opposite = opposite.sub(origin);
    let normal = match lib_unit(to_opposite.cross(axis)) {
        Some(normal) => normal,
        None => match lib_edge_fallback(axis) {
            Some(normal) => normal,
            None => return origin,
        },
    };
    let Some(binormal) = lib_unit(normal.cross(axis)) else {
        return origin;
    };
    let (binormal, normal) = if origin.sub(opposite).dot(binormal) > 0.0 {
        (binormal.scale(-1.0), normal.scale(-1.0))
    } else {
        (binormal, normal)
    };
    origin
        .add(axis.scale(record.x))
        .add(binormal.scale(record.y))
        .add(normal.scale(record.z))
}

fn note_edges(closed: &mut HashMap<(u32, u32), u32>, tri: [u32; 3]) {
    let [a, b, c] = tri;
    for (u, v) in [(a, b), (b, c), (c, a)] {
        *closed.entry(edge_key(u, v)).or_insert(0) += 1;
    }
}

struct Cursor<'a> {
    data: &'a MeshData,
    verts: Vec<V3>,
    point: usize,
    flag: usize,
    reference: usize,
}

impl<'a> Cursor<'a> {
    /// Sommet suivant : référence à un sommet déjà décodé si le drapeau le
    /// dit, sinon nouveau point placé par `place` à partir de son record.
    fn next_vertex(&mut self, place: impl FnOnce(&[V3], V3) -> V3) -> Result<u32, String> {
        let is_ref = self.data.is_ref.get(self.flag).copied().unwrap_or(false);
        self.flag += 1;
        if is_ref {
            let index = *self
                .data
                .refs
                .get(self.reference)
                .ok_or("référence de point PRC épuisée")?;
            self.reference += 1;
            if index as usize >= self.point {
                return Err("référence de point PRC pas encore décodée".into());
            }
            return Ok(index);
        }
        let record = *self
            .data
            .deltas
            .get(self.point)
            .ok_or("points compressés PRC épuisés")?;
        let index = self.point;
        let point = place(&self.verts, record);
        *self.verts.get_mut(index).ok_or("sommet compressé PRC hors tableau")? = point;
        self.point += 1;
        Ok(index as u32)
    }

    /// Triangle d'amorce : origine + record, puis premier sommet + record,
    /// puis milieu des deux premiers + record.
    fn seed(&mut self) -> Result<[u32; 3], String> {
        let origin = self.data.origin;
        let first = self.next_vertex(|_, record| record.add(origin))?;
        let second = self.next_vertex(|verts, record| record.add(verts[first as usize]))?;
        let third = self.next_vertex(|verts, record| record.add(verts[second as usize].avg(verts[first as usize])))?;
        Ok([first, second, third])
    }

    fn apex(&mut self, tail: u32, head: u32, opposite: u32) -> Result<u32, String> {
        self.next_vertex(|verts, record| place_apex(verts, tail, head, opposite, record))
    }
}

/// Maillage reconstruit, rang dans l'ordre de parcours de chaque triangle
/// gardé (celui des faces et des styles du flux) et normales des coins de
/// chaque triangle parcouru (dans l'ordre de ses sommets), si stockées.
fn reconstruct(data: &MeshData) -> Result<(Polyhedron, Vec<usize>, Vec<[V3; 3]>), String> {
    let ntri = data.faces.len();
    let npts = data.deltas.len();
    if ntri == 0 || npts == 0 {
        return Ok((empty_mesh(), Vec::new(), Vec::new()));
    }
    if data.edge_status.len() < ntri {
        return Err("statuts d'arêtes PRC incohérents".into());
    }
    let mut cursor = Cursor {
        data,
        verts: vec![V3::zero(); npts],
        point: 0,
        flag: 0,
        reference: 0,
    };
    let mut tris = Vec::with_capacity(ntri);
    let mut stack: Vec<(u32, u32, u32)> = Vec::new();
    // Arêtes déjà empilées : la lib marque l'arête et ne l'empile qu'une fois.
    let mut pushed: HashSet<(u32, u32)> = HashSet::new();
    let mut closed: HashMap<(u32, u32), u32> = HashMap::new();
    let mut stored = match &data.normals {
        Normals::Stored {
            bits,
            angles,
            angle_bits,
        } => Some(StoredNormalCursor::new(bits.clone(), angles.clone(), *angle_bits)),
        Normals::Recalculated(_) => None,
    };
    let seed = cursor.seed()?;
    tris.push(seed);
    note_edges(&mut closed, seed);
    let mut corner_normals: Vec<[V3; 3]> = Vec::with_capacity(ntri);
    let mut index = 0usize;
    while index < ntri {
        let [a, b, c] = tris[index];
        let status = data.edge_status[index];
        let (smaller, larger) = if a < b { (a, b) } else { (b, a) };
        // Gauche part de la queue `b`, droite de la tête `a`. La lib empile
        // l'arête (petit indice, sommet) sur le bit 1 et (grand indice,
        // sommet) sur le bit 0, ou l'inverse quand le triangle s'oppose à sa
        // normale (normales stockées) ou que son bit d'inversion est posé.
        let opposed = match (&data.normals, stored.as_mut()) {
            (_, Some(decoder)) => {
                let face = data.faces.get(index).copied().unwrap_or(0) as usize;
                let planar = data.planar.get(face).copied().unwrap_or(false);
                let [at_smaller, at_larger, at_apex] = decoder.reference(a, b, c, face, planar, &cursor.verts)?;
                // Ordre des sommets du triangle : tête `a`, queue `b`, sommet.
                corner_normals.push(if a < b {
                    [at_smaller, at_larger, at_apex]
                } else {
                    [at_larger, at_smaller, at_apex]
                });
                lib_opposed(&cursor.verts, smaller, larger, c, at_smaller)
            }
            (Normals::Recalculated(reversed), None) => reversed.get(index).copied().unwrap_or(false),
            _ => false,
        };
        let (mut left, mut right) = ((b, c, a), (c, a, b));
        if opposed != (b > a) {
            std::mem::swap(&mut left, &mut right);
        }
        if status & 1 != 0 && pushed.insert(edge_key(right.0, right.1)) {
            stack.push(right);
        }
        if status & 2 != 0 && pushed.insert(edge_key(left.0, left.1)) {
            stack.push(left);
        }
        let mut following = None;
        while let Some(candidate) = stack.pop() {
            if closed.get(&edge_key(candidate.0, candidate.1)).copied().unwrap_or(0) < 2 {
                following = Some(candidate);
                break;
            }
        }
        if index + 1 >= ntri {
            break;
        }
        // Flux épuisé : on garde les triangles déjà reconstruits.
        let tri = match following {
            Some((tail, head, opposite)) => cursor.apex(tail, head, opposite).map(|apex| [head, tail, apex]),
            None => cursor.seed(),
        };
        let Ok(tri) = tri else { break };
        tris.push(tri);
        note_edges(&mut closed, tri);
        index += 1;
    }
    if tris.is_empty() || cursor.point == 0 || cursor.point > npts {
        return Err(format!(
            "parcours type 173 incohérent ({}/{} points, {}/{} références)",
            cursor.point,
            npts,
            cursor.reference,
            data.refs.len()
        ));
    }
    if tris.iter().flatten().any(|index| *index as usize >= cursor.point) {
        return Err("indice de sommet compressé hors des points produits".into());
    }
    cursor.verts.truncate(cursor.point);
    let mut positions = Vec::with_capacity(cursor.point * 3);
    let mut triangles = Vec::with_capacity(tris.len() * 3);
    let mut minmax = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
    for point in &cursor.verts {
        for (axis, value) in [point.x, point.y, point.z].into_iter().enumerate() {
            if !value.is_finite() || value.abs() > 1.0e8 {
                return Err("sommet compressé PRC non fini".into());
            }
            let value = value as f32;
            positions.push(value);
            minmax[axis] = minmax[axis].min(value);
            minmax[axis + 3] = minmax[axis + 3].max(value);
        }
    }
    let mut kept = Vec::with_capacity(tris.len());
    for (rank, [a, b, c]) in tris.into_iter().enumerate() {
        if a != b && b != c && a != c {
            triangles.extend([a, b, c]);
            kept.push(rank);
        }
    }
    let mesh = Polyhedron {
        positions,
        minmax: Some(minmax),
        index_sets: vec![IndexSet {
            comp: 0,
            values: triangles,
        }],
    };
    Ok((mesh, kept, corner_normals))
}

fn empty_mesh() -> Polyhedron {
    Polyhedron {
        positions: Vec::new(),
        minmax: Some([0.0; 6]),
        index_sets: vec![IndexSet {
            comp: 0,
            values: Vec::new(),
        }],
    }
}

fn read_bools(r: &mut Bits<'_>, n: usize) -> Result<Vec<bool>, String> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(r.bit()? == 1);
    }
    Ok(out)
}

pub fn read_3d_tess_compressed(r: &mut Bits<'_>) -> Result<super::TessRead, String> {
    let code = r.uint()?;
    if code != TYPE_TESS_3D_COMPRESSED {
        return Err(format!("tessellation compressée {code}"));
    }
    let _calculated = r.bit()?;
    let _has_faces = r.bit()?;
    let tolerance = r.double()?;
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err("tolérance de tessellation PRC invalide".into());
    }
    let origin = V3 {
        x: f64::from(read_f32(r)?),
        y: f64::from(read_f32(r)?),
        z: f64::from(read_f32(r)?),
    };
    let raw_points = integer_array(r)?;
    if raw_points.len() % 3 != 0 {
        return Err("points compressés PRC non multiples de 3".into());
    }
    let deltas = raw_points
        .chunks(3)
        .map(|c| V3 {
            x: f64::from(c[0]) * tolerance,
            y: f64::from(c[1]) * tolerance,
            z: f64::from(c[2]) * tolerance,
        })
        .collect::<Vec<_>>();
    let edge_status = character_array(r, 2, true, 0)?;
    let face_ids = indice_array(r, true, 0)?;
    if face_ids.iter().any(|id| *id < 0) {
        return Err("indice de face PRC négatif".into());
    }
    let faces = face_ids.iter().map(|id| *id as u32).collect::<Vec<_>>();
    let ntri = faces.len();
    let face_count = faces.iter().copied().max().map(|id| id as usize + 1).unwrap_or(0);
    let nflags = limited(r.uint()?, "drapeaux de référence")?;
    let is_ref = read_bools(r, nflags)?;
    let nref = is_ref.iter().filter(|flag| **flag).count() as u32;
    let refs = indice_array(r, false, nref)?
        .into_iter()
        .map(|index| {
            if index < 0 {
                Err("référence de point PRC négative".into())
            } else {
                Ok(index as u32)
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    let recalc = r.bit()? == 1;
    let mut planar = Vec::new();
    let normals = if recalc {
        let reversed_bits = read_bools(r, ntri)?;
        let _crease = r.double()?;
        let _flags = r.u8()?;
        Normals::Recalculated(reversed_bits)
    } else {
        let angle_bits = u32::from(r.u8()?);
        if angle_bits == 0 || angle_bits >= 16 {
            return Err(format!("quantification de normales PRC sur {angle_bits} bits"));
        }
        let nbits = limited(r.uint()?, "bits de normales")?;
        let bits = read_bools(r, nbits)?;
        let angles = short_array(r, angle_bits)?;
        planar = read_bools(r, face_count)?;
        Normals::Stored {
            bits,
            angles,
            angle_bits,
        }
    };
    let point_color = r.bit()? == 1;
    if point_color {
        let _on_face = read_bools(r, face_count)?;
        let _colors = character_array(r, 8, true, 0)?;
    }
    let multiple_lines = r.bit()? == 1;
    let multiple = if multiple_lines {
        read_bools(r, face_count)?
    } else {
        vec![false; face_count]
    };
    let lines = short_array(r, 16)?;
    let no_texture = r.bit()? == 1;
    if !no_texture {
        skip_texture(r)?;
        let all = r.bit()? == 1;
        if !all {
            let _has = read_bools(r, face_count)?;
        }
    }
    let behaviors = r.bit()? == 1;
    if behaviors {
        let _values = character_array(r, 8, true, 0)?;
    }
    let styles = triangle_styles(&faces, &multiple, &lines);
    // Diagnostic : faces, attributs graphiques lus et rejetés, couleurs par sommet.
    let rejected = lines.iter().any(|l| *l > 0) && styles.iter().all(|s| *s == 0);
    let note = format!(
        "173 faces {face_count} attributs {}{}{}{}",
        lines.len(),
        if multiple_lines { " multiples" } else { "" },
        if rejected { " rejetés" } else { "" },
        if point_color { " couleurs-sommets" } else { "" }
    );
    let data = MeshData {
        origin,
        deltas,
        edge_status,
        faces,
        is_ref,
        refs,
        normals,
        planar,
    };
    let (mesh, kept, corner_normals) = reconstruct(&data)?;
    let faces: Vec<u32> = kept
        .iter()
        .map(|rank| data.faces.get(*rank).copied().unwrap_or(0))
        .collect();
    let styles = kept
        .iter()
        .map(|rank| styles.get(*rank).copied().unwrap_or(0))
        .collect();
    // Normales des coins des triangles gardés ; aucune si l'une manque.
    let mut normals = Vec::with_capacity(kept.len() * 9);
    for rank in &kept {
        let Some(corners) = corner_normals.get(*rank) else {
            normals.clear();
            break;
        };
        for n in corners {
            let len = n.length();
            let len = if len > 0.0 { len } else { 1.0 };
            normals.extend([(n.x / len) as f32, (n.y / len) as f32, (n.z / len) as f32]);
        }
    }
    let edges = face_boundaries(&mesh, &faces);
    Ok(super::TessRead {
        mesh,
        styles,
        faces,
        face_count,
        normals,
        edges,
        note,
    })
}

/// Arêtes CAO du maillage compressé, qui n'en stocke pas : côtés de
/// triangle entre deux faces différentes, ou bords libres. Les sommets sont
/// partagés entre faces par le parcours, les indices suffisent.
fn face_boundaries(mesh: &Polyhedron, faces: &[u32]) -> Vec<u32> {
    let Some(set) = mesh.index_sets.first() else {
        return Vec::new();
    };
    let mut sides: HashMap<(u32, u32), (u32, u32)> = HashMap::new();
    let mut order = Vec::new();
    for (t, tri) in set.values.as_chunks::<3>().0.iter().enumerate() {
        let face = faces.get(t).copied().unwrap_or(0);
        for k in 0..3 {
            let key = edge_key(tri[k], tri[(k + 1) % 3]);
            match sides.get_mut(&key) {
                Some(entry) => {
                    entry.1 += 1;
                    if entry.0 != face {
                        entry.0 = u32::MAX;
                    }
                }
                None => {
                    sides.insert(key, (face, 1));
                    order.push(key);
                }
            }
        }
    }
    let mut edges = Vec::new();
    for key in order {
        let (face, count) = sides[&key];
        if face == u32::MAX || count == 1 {
            edges.extend([key.0, key.1]);
        }
    }
    edges
}

/// Style + 1 de chaque triangle (ordre de parcours) d'après le tableau des
/// attributs graphiques : une entrée par face, ou une par triangle pour une
/// face « multiple », faces dans l'ordre de leur indice. Comme dans les
/// tessellations non compressées, les valeurs sont déjà des styles + 1 :
/// 0 = pas de style, la face hérite de l'élément (les exports SolidWorks /
/// HOOPS écrivent 0 partout et portent les couleurs par l'arbre). Un tableau
/// qui ne correspond pas à ce schéma est ignoré (style hérité de l'élément).
fn triangle_styles(faces: &[u32], multiple: &[bool], lines: &[u32]) -> Vec<u32> {
    if lines.is_empty() {
        return vec![0; faces.len()];
    }
    if lines.len() == 1 {
        return vec![lines[0]; faces.len()];
    }
    let face_count = multiple.len();
    let mut per_face = vec![0usize; face_count];
    for face in faces {
        if let Some(count) = per_face.get_mut(*face as usize) {
            *count += 1;
        }
    }
    let mut start = Vec::with_capacity(face_count);
    let mut total = 0usize;
    for (face, count) in per_face.iter().enumerate() {
        start.push(total);
        total += if multiple[face] { *count } else { 1 };
    }
    if total != lines.len() {
        return vec![0; faces.len()];
    }
    let mut seen = vec![0usize; face_count];
    faces
        .iter()
        .map(|face| {
            let face = *face as usize;
            let Some(&at) = start.get(face) else { return 0 };
            let offset = if multiple[face] { seen[face] } else { 0 };
            seen[face] += 1;
            lines.get(at + offset).copied().unwrap_or(0)
        })
        .collect()
}
