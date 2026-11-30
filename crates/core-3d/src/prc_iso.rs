// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Tessellation PRC ISO 14739 (bitstream MSB d'abord).
//!
//! Le flux 3D d'un PDF est un fichier PRC : en-tête non compressé, puis des
//! sections zlib. La section tessellation (type 305) porte les maillages
//! non compressés (`PRC_TYPE_TESS_3D`, 172) et fortement compressés (173).
//! Le bit `0x2` d'une face non compressée est une liste de
//! triangles : le tableau des tailles donne le nombre de triangles, et
//! chacun occupe six indices `{normale, point}` répétés trois fois.
//! L'indice point est un offset (`× 3`) dans les coordonnées.
//! `start_triangulated` est le début de la face dans le tableau d'indices.

use crate::prc::{IndexSet, Polyhedron};
use crate::prc_double_table::{DoubleCode, DOUBLE_CODES};

#[path = "prc_brep.rs"]
pub mod brep;
#[path = "prc_tess_compressed.rs"]
mod compressed;
#[path = "prc_markup.rs"]
pub mod markup;
#[path = "prc_tree.rs"]
pub mod tree;
#[path = "prc_write.rs"]
pub mod write;

const TYPE_TESS_3D: u32 = 172;
const TYPE_TESS_3D_COMPRESSED: u32 = 173;
const TYPE_TESS_FACE: u32 = 174;
const TYPE_TESS_3D_WIRE: u32 = 175;
const TYPE_TESS_MARKUP: u32 = 176;
const TYPE_TESS_SECTION: u32 = 305;
const TYPE_ATTRIBUTE: u32 = 201;
/// `kA3DTessFaceDataTriangle` : triangles isolés, 6 indices par triangle.
const FACE_TRIANGLE: u32 = 0x0002;
/// `kA3DTessFaceDataTriangleFan` : nombre d'éventails, puis points de chacun.
const FACE_FAN: u32 = 0x0004;
/// `kA3DTessFaceDataTriangleStripe`.
const FACE_STRIPE: u32 = 0x0008;
const FACE_KNOWN: u32 = FACE_TRIANGLE | FACE_FAN | FACE_STRIPE;

struct TessFace {
    flag: u32,
    start: usize,
    sizes: Vec<u32>,
    /// Arêtes de bord : départ dans `wire_indices` et tailles avec drapeaux.
    start_wire: usize,
    sizes_wire: Vec<u32>,
    vertex_colors: bool,
    /// Styles + 1 : un pour toute la face, ou un par entité (triangle,
    /// éventail, bande) ; vide si la face hérite du style de son élément.
    lines: Vec<u32>,
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Réserve pour `n` éléments comptés dans le fichier : au plus un par
    /// octet restant. Un compte forgé (u32::MAX) ne réserve pas des dizaines
    /// de Go ; s'il ment, la lecture échoue d'elle-même en fin de section.
    fn capacity(&self, n: u32) -> usize {
        (n as usize).min(self.data.len().saturating_sub(self.pos / 8))
    }

    fn bit(&mut self) -> Result<u8, String> {
        let nbits = self.data.len().saturating_mul(8);
        if self.pos >= nbits {
            return Err("bitstream PRC tronqué".into());
        }
        let byte = self.data[self.pos >> 3];
        let v = (byte >> (7 - (self.pos & 7))) & 1;
        self.pos += 1;
        Ok(v)
    }

    fn u8(&mut self) -> Result<u8, String> {
        let mut v = 0u8;
        for _ in 0..8 {
            v = (v << 1) | self.bit()?;
        }
        Ok(v)
    }

    fn uint(&mut self) -> Result<u32, String> {
        let mut result = 0u32;
        let mut count = 0u32;
        while self.bit()? == 1 {
            if count >= 4 {
                return Err("entier PRC sur plus de 4 octets".into());
            }
            result |= u32::from(self.u8()?) << (8 * count);
            count += 1;
        }
        Ok(result)
    }

    fn i32(&mut self) -> Result<i32, String> {
        let mut result = 0u32;
        let mut count = 0u32;
        while self.bit()? == 1 {
            if count >= 4 {
                return Err("entier signé PRC sur plus de 4 octets".into());
            }
            result |= u32::from(self.u8()?) << (8 * count);
            count += 1;
        }
        if count == 0 {
            return Ok(0);
        }
        let shift = (4 - count) * 8;
        Ok(((result << shift) as i32) >> shift)
    }

    fn string(&mut self) -> Result<String, String> {
        if self.bit()? == 0 {
            return Ok(String::new());
        }
        let n = self.uint()?;
        if n > 1_000_000 {
            return Err(format!("chaîne PRC trop longue ({n})"));
        }
        let mut buf = Vec::with_capacity(n as usize);
        for _ in 0..n {
            buf.push(self.u8()?);
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    fn double(&mut self) -> Result<f64, String> {
        let mut acc = 0u32;
        let mut found: Option<&DoubleCode> = None;
        let mut nbits = 0u8;
        for i in 1..=22 {
            acc = (acc << 1) | u32::from(self.bit()?);
            nbits = i;
            if let Some(entry) = lookup_double(i, acc) {
                found = Some(entry);
                break;
            }
        }
        let entry = found.ok_or_else(|| format!("double PRC illisible à l'octet {}", self.pos / 8))?;
        let mut buf = entry.le.to_le_bytes();
        if nbits == 2 && acc == 1 && entry.kind == 0 {
            return Ok(f64::from_le_bytes(buf));
        }
        if self.bit()? == 1 {
            buf[7] |= 0x80;
        } else {
            buf[7] &= 0x7f;
        }
        if entry.kind == 0 || self.bit()? == 0 {
            return Ok(f64::from_le_bytes(buf));
        }
        let mut nibble = 0u8;
        for _ in 0..4 {
            nibble = (nibble << 1) | self.bit()?;
        }
        buf[6] = (buf[6] & 0xf0) | nibble;
        let mut current: i32 = 5;
        let last = 0i32;
        while current >= last {
            if self.bit()? == 1 {
                buf[current as usize] = self.u8()?;
                current -= 1;
            } else {
                let offset = (u32::from(self.bit()?) << 2) | (u32::from(self.bit()?) << 1) | u32::from(self.bit()?);
                if offset == 0 {
                    let prev = buf[(current + 1) as usize];
                    while current >= last {
                        buf[current as usize] = prev;
                        current -= 1;
                    }
                    break;
                } else if offset == 6 {
                    let prev = buf[(current + 1) as usize];
                    let stop = last + 1;
                    while current >= stop {
                        buf[current as usize] = prev;
                        current -= 1;
                    }
                    buf[current as usize] = self.u8()?;
                    break;
                } else {
                    let src = current + offset as i32;
                    if !(0..=7).contains(&src) {
                        return Err("répétition d'octet PRC hors mantisse".into());
                    }
                    buf[current as usize] = buf[src as usize];
                    current -= 1;
                }
            }
        }
        Ok(f64::from_le_bytes(buf))
    }
}

fn lookup_double(nbits: u8, bits: u32) -> Option<&'static DoubleCode> {
    DOUBLE_CODES
        .binary_search_by_key(&(nbits, bits), |e| (e.nbits, e.bits))
        .ok()
        .map(|i| &DOUBLE_CODES[i])
}

fn content_base(r: &mut Bits<'_>, with_reference: bool) -> Result<(), String> {
    let nattr = r.uint()?;
    for _ in 0..nattr {
        let kind = r.uint()?;
        if kind != TYPE_ATTRIBUTE {
            return Err(format!("attribut PRC de type {kind}"));
        }
        if r.bit()? == 1 {
            r.uint()?;
        } else {
            r.string()?;
        }
        let nkeys = r.uint()?;
        for _ in 0..nkeys {
            if r.bit()? == 1 {
                r.uint()?;
            } else {
                r.string()?;
            }
            match r.uint()? {
                0 => {}
                1 => {
                    r.i32()?;
                }
                2 => {
                    r.double()?;
                }
                3 => {
                    r.uint()?;
                }
                4 => {
                    r.string()?;
                }
                other => return Err(format!("valeur d'attribut PRC {other}")),
            }
        }
    }
    if r.bit()? == 0 {
        r.string()?;
    }
    if with_reference {
        r.uint()?;
        r.uint()?;
        r.uint()?;
    }
    Ok(())
}

/// Entier non signé sur n bits (n ≤ 32), poids fort d'abord : champs des
/// B-rep et des tessellations compressés (FUN_00b644dc).
fn ubits(r: &mut Bits<'_>, n: u32) -> Result<u32, String> {
    if n > 32 {
        return Err(format!("champ PRC de {n} bits"));
    }
    let mut v = 0u64;
    for _ in 0..n {
        v = (v << 1) | u64::from(r.bit()?);
    }
    Ok(v as u32)
}

fn read_doubles(r: &mut Bits<'_>, n: u32) -> Result<Vec<f64>, String> {
    let mut out = Vec::with_capacity(r.capacity(n));
    for _ in 0..n {
        out.push(r.double()?);
    }
    Ok(out)
}

fn skip_uints(r: &mut Bits<'_>, n: u32) -> Result<(), String> {
    for _ in 0..n {
        r.uint()?;
    }
    Ok(())
}

/// Une face : drapeau de type, départ dans le tableau d'indices, tailles.
fn read_tess_face(r: &mut Bits<'_>) -> Result<TessFace, String> {
    let code = r.uint()?;
    if code != TYPE_TESS_FACE {
        return Err(format!("face de tessellation {code}, attendu {TYPE_TESS_FACE}"));
    }
    let nline = r.uint()?;
    let mut lines = Vec::with_capacity(r.capacity(nline));
    for _ in 0..nline {
        lines.push(r.uint()?);
    }
    let start_wire = r.uint()? as usize;
    let nwire = r.uint()?;
    let mut sizes_wire = Vec::with_capacity(r.capacity(nwire));
    for _ in 0..nwire {
        sizes_wire.push(r.uint()?);
    }
    let flag = r.uint()?;
    let start = r.uint()? as usize;
    let nsizes = r.uint()?;
    let mut sizes = Vec::with_capacity(r.capacity(nsizes));
    for _ in 0..nsizes {
        sizes.push(r.uint()?);
    }
    r.uint()?;
    let vertex_colors = r.bit()? == 1;
    if vertex_colors {
        r.bit()?;
        if r.bit()? == 0 {
            return Err("couleurs de face PRC non compressées".into());
        }
    }
    if nline != 0 {
        r.uint()?;
    }
    if flag & !FACE_KNOWN != 0 {
        return Err(format!("face PRC flag {flag:#x} non décodé"));
    }
    Ok(TessFace {
        flag,
        start,
        sizes,
        start_wire,
        sizes_wire,
        vertex_colors,
        lines,
    })
}

fn point_of(raw: u32, npts: usize) -> Result<u32, String> {
    if !raw.is_multiple_of(3) {
        return Err(format!("indice de point PRC {raw} non multiple de 3"));
    }
    let point = (raw / 3) as usize;
    if point >= npts {
        return Err(format!("indice de sommet {point} >= {npts}"));
    }
    Ok(point as u32)
}

/// Triangles déroulés d'une tessellation : sommets, style + 1 et indice de
/// normale (× 3, dans le tableau des normales) de chaque coin.
#[derive(Default)]
struct Expanded {
    triangles: Vec<u32>,
    styles: Vec<u32>,
    normals: Vec<u32>,
}

impl Expanded {
    /// Ajoute un triangle `[(point, normale); 3]` s'il n'est pas dégénéré.
    fn push(&mut self, style: u32, corners: [(u32, u32); 3]) {
        let [a, b, c] = corners;
        if a.0 != b.0 && b.0 != c.0 && a.0 != c.0 {
            self.triangles.extend([a.0, b.0, c.0]);
            self.normals.extend([a.1, b.1, c.1]);
            self.styles.push(style);
        }
    }
}

/// Déroule les triangles, éventails et bandes d'une face. Chaque coin est
/// stocké `{normale, point}` dans le tableau d'indices.
fn expand_face(face: &TessFace, indexes: &[u32], npts: usize, out: &mut Expanded) -> Result<(), String> {
    let mut size_at = 0usize;
    // Style de l'entité suivante : celui de la face, ou un par entité.
    let mut entity = 0usize;
    let mut next_style = || {
        let style = match face.lines.len() {
            0 => 0,
            1 => face.lines[0],
            _ => face.lines.get(entity).copied().unwrap_or(0),
        };
        entity += 1;
        style
    };
    let mut cursor = face.start;
    let take = |sizes: &[u32], at: &mut usize| -> Result<usize, String> {
        let value = *sizes.get(*at).ok_or("tailles de face PRC épuisées")?;
        *at += 1;
        Ok(value as usize)
    };
    let corner = |at: usize| -> Result<(u32, u32), String> { Ok((point_of(indexes[at + 1], npts)?, indexes[at])) };
    if face.flag & FACE_TRIANGLE != 0 {
        let ntri = take(&face.sizes, &mut size_at)?;
        for _ in 0..ntri {
            if cursor + 6 > indexes.len() {
                return Err("triangle PRC hors du tableau d'indices".into());
            }
            let corners = [corner(cursor)?, corner(cursor + 2)?, corner(cursor + 4)?];
            cursor += 6;
            out.push(next_style(), corners);
        }
    }
    for (flag, label) in [(FACE_FAN, "éventail"), (FACE_STRIPE, "bande")] {
        if face.flag & flag == 0 {
            continue;
        }
        let count = take(&face.sizes, &mut size_at)?;
        for _ in 0..count {
            let n = take(&face.sizes, &mut size_at)?;
            let span = n.checked_mul(2).ok_or_else(|| format!("{label} PRC trop grand"))?;
            if cursor + span > indexes.len() {
                return Err(format!("{label} PRC hors du tableau d'indices"));
            }
            let mut points = Vec::with_capacity(n);
            for k in 0..n {
                points.push(corner(cursor + k * 2)?);
            }
            cursor += span;
            let style = next_style();
            if flag == FACE_FAN {
                for i in 1..points.len().saturating_sub(1) {
                    out.push(style, [points[0], points[i], points[i + 1]]);
                }
            } else {
                for i in 0..points.len().saturating_sub(2) {
                    if i % 2 == 0 {
                        out.push(style, [points[i], points[i + 1], points[i + 2]]);
                    } else {
                        out.push(style, [points[i], points[i + 2], points[i + 1]]);
                    }
                }
            }
        }
    }
    if size_at != face.sizes.len() {
        return Err(format!(
            "tailles de face PRC non consommées ({size_at}/{})",
            face.sizes.len()
        ));
    }
    Ok(())
}

/// Arêtes de bord d'une face (ISO 14739-1 §8.8.6) : suites de points dans
/// `wire_indices`, taille sur 14 bits ; 0x4000 = arête à ne pas dessiner.
/// Renvoie des paires de sommets.
fn face_edges(face: &TessFace, wire: &[u32], npts: usize, out: &mut Vec<u32>) {
    let mut cursor = face.start_wire;
    for size in &face.sizes_wire {
        let n = (size & 0x3FFF) as usize;
        let hidden = size & 0x4000 != 0;
        let Some(points) = wire.get(cursor..cursor + n) else {
            return;
        };
        cursor += n;
        if hidden {
            continue;
        }
        let points: Vec<u32> = points.iter().filter_map(|p| point_of(*p, npts).ok()).collect();
        for pair in points.windows(2) {
            if pair[0] != pair[1] {
                out.extend([pair[0], pair[1]]);
            }
        }
    }
}

fn base_coords(r: &mut Bits<'_>) -> Result<Vec<f64>, String> {
    r.bit()?;
    let n = r.uint()?;
    read_doubles(r, n)
}

fn skip_wire_tess(r: &mut Bits<'_>) -> Result<(), String> {
    let code = r.uint()?;
    if code != TYPE_TESS_3D_WIRE {
        return Err(format!("wire tess {code}"));
    }
    base_coords(r)?;
    let n = r.uint()?;
    skip_uints(r, n)?;
    if r.bit()? == 1 {
        r.bit()?;
        r.bit()?;
        if r.bit()? == 0 {
            return Err("couleurs de filaire PRC non compressées".into());
        }
    }
    Ok(())
}

fn read_3d_tess(r: &mut Bits<'_>) -> Result<TessRead, String> {
    let code = r.uint()?;
    if code != TYPE_TESS_3D {
        return Err(format!("tessellation 3D {code}"));
    }
    let coords = base_coords(r)?;
    if coords.len() % 3 != 0 {
        return Err(format!("coordonnées PRC non multiples de 3 ({})", coords.len()));
    }
    let npts = coords.len() / 3;
    r.bit()?;
    r.bit()?;
    if r.bit()? == 1 {
        r.u8()?;
        r.double()?;
    }
    let nnorm = r.uint()?;
    let normal_coords = read_doubles(r, nnorm)?;
    let nw = r.uint()?;
    let mut wire = Vec::with_capacity(r.capacity(nw));
    for _ in 0..nw {
        wire.push(r.uint()?);
    }
    let nidx = r.uint()?;
    let mut indexes = Vec::with_capacity(r.capacity(nidx));
    for _ in 0..nidx {
        indexes.push(r.uint()?);
    }
    let nfaces = r.uint()?;
    let mut faces = Vec::with_capacity(r.capacity(nfaces));
    for _ in 0..nfaces {
        faces.push(read_tess_face(r)?);
    }
    let ntex = r.uint()?;
    read_doubles(r, ntex)?;

    let mut expanded = Expanded::default();
    let mut triangle_faces = Vec::new();
    let mut edges = Vec::new();
    for (index, face) in faces.iter().enumerate() {
        expand_face(face, &indexes, npts, &mut expanded)?;
        triangle_faces.resize(expanded.styles.len(), index as u32);
        face_edges(face, &wire, npts, &mut edges);
    }
    // Normale de chaque coin (unitaire) ; aucune si un indice sort du tableau.
    let mut corner_normals = Vec::with_capacity(expanded.normals.len() * 3);
    for index in &expanded.normals {
        let at = *index as usize;
        let Some(n) = normal_coords.get(at..at + 3) else {
            corner_normals.clear();
            break;
        };
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let len = if len > 0.0 { len } else { 1.0 };
        corner_normals.extend([(n[0] / len) as f32, (n[1] / len) as f32, (n[2] / len) as f32]);
    }
    let triangles = expanded.triangles;
    let styles = expanded.styles;

    let mut positions = Vec::with_capacity(coords.len());
    let mut minmax = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
    for (i, value) in coords.iter().enumerate() {
        if !value.is_finite() {
            return Err("coordonnée PRC non finie".into());
        }
        let v = *value as f32;
        positions.push(v);
        let axis = i % 3;
        minmax[axis] = minmax[axis].min(v);
        minmax[axis + 3] = minmax[axis + 3].max(v);
    }
    if npts == 0 {
        minmax = [0.0; 6];
    }
    let mesh = Polyhedron {
        positions,
        minmax: Some(minmax),
        index_sets: vec![IndexSet {
            comp: 0,
            values: triangles,
        }],
    };
    let note = format!(
        "172 faces {} stylées {} couleurs-sommets {}",
        faces.len(),
        faces.iter().filter(|f| !f.lines.is_empty()).count(),
        faces.iter().filter(|f| f.vertex_colors).count()
    );
    Ok(TessRead {
        mesh,
        styles,
        faces: triangle_faces,
        face_count: faces.len(),
        normals: corner_normals,
        edges,
        note,
    })
}

/// Table de schéma d'une structure de fichier (ISO 14739-1 §6.3 et §9) :
/// pour chaque type d'entité, les tokens qui décrivent les champs ajoutés
/// par les versions récentes, lus après les champs de base.
#[derive(Debug, Default, Clone)]
pub struct PrcSchema {
    pub types: std::collections::HashMap<u32, Vec<u32>>,
    /// Version de format du fichier (en-tête PRC), 0 si inconnue : un bloc
    /// de champs ajoutés dans une version que le fichier atteint déjà n'est
    /// pas relu par le schéma (le lecteur les lit à leur place).
    pub version: u32,
}

fn read_schema(r: &mut Bits<'_>) -> Result<PrcSchema, String> {
    let count = r.uint()?;
    if count > 10_000 {
        return Err("schéma PRC trop grand".into());
    }
    let mut schema = PrcSchema::default();
    for _ in 0..count {
        let kind = r.uint()?;
        let n = r.uint()?;
        if n > 100_000 {
            return Err("schéma PRC trop long".into());
        }
        let mut tokens = Vec::with_capacity(n as usize);
        for _ in 0..n {
            tokens.push(r.uint()?);
        }
        schema.types.insert(kind, tokens);
    }
    Ok(schema)
}

/// Exécution des tokens de schéma pour lire (et ignorer) les champs ajoutés.
struct SchemaRun<'t> {
    schema: &'t PrcSchema,
    tokens: &'t [u32],
    at: usize,
    values: std::collections::HashMap<u32, i64>,
    loop_index: i64,
}

impl<'t> SchemaRun<'t> {
    fn next(&mut self) -> Result<u32, String> {
        let token = *self.tokens.get(self.at).ok_or("schéma PRC tronqué")?;
        self.at += 1;
        Ok(token)
    }

    /// Exécute une instruction ; `skip` la parcourt sans lire le flux.
    fn instruction(&mut self, r: &mut Bits<'_>, skip: bool) -> Result<i64, String> {
        let token = self.next()?;
        let doubles = |r: &mut Bits<'_>, n: u32| -> Result<i64, String> {
            if !skip {
                read_doubles(r, n)?;
            }
            Ok(0)
        };
        match token {
            0 => Ok(if skip { 0 } else { i64::from(r.bit()?) }),
            1 => {
                if skip {
                    Ok(0)
                } else {
                    Ok(r.double()? as i64)
                }
            }
            2 => Ok(if skip { 0 } else { i64::from(r.u8()?) }),
            3 => Ok(if skip { 0 } else { i64::from(r.uint()?) }),
            4 => Ok(if skip { 0 } else { i64::from(r.i32()?) }),
            5 => {
                if !skip {
                    r.string()?;
                }
                Ok(0)
            }
            // Objet d'un type donné : les fichiers HOOPS l'emploient pour lire
            // une entité décrite elle-même par le schéma (types 801 et +).
            6 => {
                let kind = self.next()?;
                if !skip {
                    if kind == TYPE_MISC_REFERENCE_ON_PRC_BASE {
                        // Référence à une entité (table 128) : type, type de
                        // la cible, indicateur « même fichier », identifiant.
                        if r.uint()? != TYPE_MISC_REFERENCE_ON_PRC_BASE {
                            return Err("référence PRC attendue dans le schéma".into());
                        }
                        r.uint()?;
                        if r.bit()? == 0 {
                            skip_uuid(r)?;
                        }
                        r.uint()?;
                        return Ok(0);
                    }
                    if !self.schema.types.contains_key(&kind) {
                        return Err(format!("objet de schéma PRC de type {kind} non décrit"));
                    }
                    self.schema.skip_extra(kind, r)?;
                }
                Ok(0)
            }
            // Jeton propre aux fichiers HOOPS, suivi d'un argument, sans donnée.
            39 => {
                self.next()?;
                Ok(0)
            }
            7 | 9 => doubles(r, 2),
            8 => doubles(r, 3),
            10 => doubles(r, 4),
            11 => doubles(r, 6),
            15 => {
                let count = self.instruction(r, skip)?;
                self.repeat(r, skip, count)
            }
            16 => {
                let count = if skip { 0 } else { i64::from(r.uint()?) };
                self.repeat(r, skip, count)
            }
            17 => {
                let condition = self.instruction(r, skip)?;
                self.instruction(r, skip || condition == 0)?;
                if self.tokens.get(self.at) == Some(&18) {
                    self.at += 1;
                    self.instruction(r, skip || condition != 0)?;
                }
                Ok(0)
            }
            19 => {
                while self.tokens.get(self.at) != Some(&21) {
                    self.instruction(r, skip)?;
                }
                self.at += 1;
                Ok(0)
            }
            20 => {
                let version = self.next()?;
                let known = self.schema.version != 0 && version <= self.schema.version;
                while self.tokens.get(self.at) != Some(&21) {
                    self.instruction(r, skip || known)?;
                }
                self.at += 1;
                Ok(0)
            }
            22 => {
                let index = self.next()?;
                self.values.insert(index, 0);
                Ok(0)
            }
            23 | 24 => {
                let index = self.next()?;
                let value = self.instruction(r, skip)?;
                self.values.insert(index, value);
                Ok(0)
            }
            25 => {
                let index = self.next()?;
                Ok(self.values.get(&index).copied().unwrap_or(0))
            }
            26 => Ok(i64::from(self.next()?)),
            27 => Ok(self.loop_index),
            29..=38 => {
                let a = self.instruction(r, skip)?;
                let b = self.instruction(r, skip)?;
                Ok(match token {
                    29 => a.saturating_mul(b),
                    30 => {
                        if b == 0 {
                            0
                        } else {
                            a / b
                        }
                    }
                    31 => a.saturating_add(b),
                    32 => a.saturating_sub(b),
                    33 => i64::from(a < b),
                    34 => i64::from(a <= b),
                    35 => i64::from(a > b),
                    36 => i64::from(a >= b),
                    37 => i64::from(a == b),
                    _ => i64::from(a != b),
                })
            }
            other => Err(format!("token de schéma PRC {other} non pris en charge")),
        }
    }

    fn repeat(&mut self, r: &mut Bits<'_>, skip: bool, count: i64) -> Result<i64, String> {
        let body = self.at;
        let saved = self.loop_index;
        if skip || count <= 0 {
            self.instruction(r, true)?;
        } else {
            for i in 0..count.min(1_000_000) {
                self.at = body;
                self.loop_index = i;
                self.instruction(r, false)?;
            }
        }
        self.loop_index = saved;
        Ok(0)
    }
}

impl PrcSchema {
    /// Lit les champs ajoutés au type `kind`, s'il en a.
    fn skip_extra(&self, kind: u32, r: &mut Bits<'_>) -> Result<(), String> {
        let Some(tokens) = self.types.get(&kind) else {
            return Ok(());
        };
        let mut run = SchemaRun {
            schema: self,
            tokens,
            at: 0,
            values: std::collections::HashMap::new(),
            loop_index: 0,
        };
        while run.at < tokens.len() {
            run.instruction(r, false)?;
        }
        Ok(())
    }
}

/// Table de schéma en tête de la section globale.
pub fn read_prc_schema(section: &[u8]) -> Result<PrcSchema, String> {
    read_schema(&mut Bits::new(section))
}

const TYPE_GLOBALS: u32 = 303;
const TYPE_GRAPH_STYLE: u32 = 701;
const TYPE_GRAPH_MATERIAL: u32 = 702;
const TYPE_GRAPH_TEXTURE_APPLICATION: u32 = 711;
const TYPE_GRAPH_LINE_PATTERN: u32 = 721;

/// Couleur RGBA (0 à 1) de chaque style des globales PRC (ISO 14739-1
/// 8.3.5.2 et 8.5.3). Un style renvoie à une couleur RGB ou à un matériau
/// (couleur diffuse et son alpha), plus une transparence éventuelle. `None`
/// pour un style sans couleur lisible.
pub fn read_prc_styles(section: &[u8]) -> Result<Vec<Option<[f32; 4]>>, String> {
    read_globals_with(section, read_globals_styles)
}

/// Tableau des couleurs RGB des globales (couleurs des annotations).
pub fn read_prc_colors(section: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    read_globals_with(section, |r, _| read_globals_colors(r))
}

/// Lit les globales avec `read`, juste après la table de schéma.
fn read_globals_with<T>(
    section: &[u8],
    read: impl Fn(&mut Bits<'_>, &PrcSchema) -> Result<T, String>,
) -> Result<T, String> {
    // La section commence par la table de schéma, puis les globales.
    let mut r = Bits::new(section);
    let schema = read_schema(&mut r)?;
    read(&mut r, &schema)
}

/// Début des globales jusqu'au tableau des couleurs compris.
fn read_globals_colors(r: &mut Bits<'_>) -> Result<Vec<[f32; 3]>, String> {
    let kind = r.uint()?;
    if kind != TYPE_GLOBALS {
        return Err(format!("section PRC {kind}, attendu globales {TYPE_GLOBALS}"));
    }
    content_base(r, false)?;
    let files = r.uint()?;
    for _ in 0..files {
        skip_uuid(r)?;
    }
    r.double()?;
    r.double()?;
    r.string()?;
    let fonts = r.uint()?;
    for _ in 0..fonts {
        r.string()?;
        r.uint()?;
        let keys = r.uint()?;
        for _ in 0..keys {
            r.uint()?;
            r.u8()?;
        }
    }
    let ncolors = r.uint()?;
    if ncolors as usize > r.data.len() {
        return Err("trop de couleurs PRC".into());
    }
    let mut colors = Vec::with_capacity(ncolors as usize);
    for _ in 0..ncolors {
        let rgb = [r.double()?, r.double()?, r.double()?];
        colors.push(rgb.map(|c| c.clamp(0.0, 1.0) as f32));
    }
    Ok(colors)
}

fn read_globals_styles(r: &mut Bits<'_>, schema: &PrcSchema) -> Result<Vec<Option<[f32; 4]>>, String> {
    // Champs ajoutés par le schéma : après la base commune (type 1), puis à
    // la fin de chaque entité.
    let base = |r: &mut Bits<'_>| -> Result<(), String> {
        content_base(r, true)?;
        schema.skip_extra(1, r)
    };
    let colors = read_globals_colors(r)?;
    if r.uint()? != 0 {
        return Err("images PRC dans les globales : non lues".into());
    }
    if r.uint()? != 0 {
        return Err("textures PRC dans les globales : non lues".into());
    }
    // Les indices de couleur visent le tableau plat des composantes RGB :
    // la couleur k commence à l'indice 3k (vérifié sur les exemples publics).
    let color = |biased: u32| {
        let index = biased.checked_sub(1)? as usize;
        if !index.is_multiple_of(3) {
            return None;
        }
        colors.get(index / 3).copied()
    };
    // Matériau : couleur diffuse et son alpha. Une application de texture
    // renvoie à un matériau générique (indice + 1).
    let nmaterials = r.uint()?;
    let mut materials: Vec<Option<[f32; 4]>> = Vec::with_capacity(r.capacity(nmaterials));
    let mut texture_generic = Vec::new();
    for slot in 0..nmaterials as usize {
        match r.uint()? {
            TYPE_GRAPH_MATERIAL => {
                base(r)?;
                let _ambient = r.uint()?;
                let diffuse = r.uint()?;
                let _emissive = r.uint()?;
                let _specular = r.uint()?;
                r.double()?;
                let _ambient_alpha = r.double()?;
                let diffuse_alpha = r.double()?;
                r.double()?;
                r.double()?;
                schema.skip_extra(TYPE_GRAPH_MATERIAL, r)?;
                materials.push(color(diffuse).map(|[cr, cg, cb]| [cr, cg, cb, diffuse_alpha.clamp(0.0, 1.0) as f32]));
            }
            TYPE_GRAPH_TEXTURE_APPLICATION => {
                base(r)?;
                let generic = r.uint()?;
                r.uint()?;
                r.uint()?;
                r.uint()?;
                schema.skip_extra(TYPE_GRAPH_TEXTURE_APPLICATION, r)?;
                materials.push(None);
                texture_generic.push((slot, generic));
            }
            other => return Err(format!("matériau PRC de type {other}")),
        }
    }
    for (slot, generic) in texture_generic {
        materials[slot] = generic
            .checked_sub(1)
            .and_then(|i| materials.get(i as usize).copied().flatten());
    }
    let npatterns = r.uint()?;
    for _ in 0..npatterns {
        if r.uint()? != TYPE_GRAPH_LINE_PATTERN {
            return Err("motif de ligne PRC attendu".into());
        }
        base(r)?;
        let n = r.uint()?;
        read_doubles(r, n)?;
        r.double()?;
        r.bit()?;
        schema.skip_extra(TYPE_GRAPH_LINE_PATTERN, r)?;
    }
    let nstyles = r.uint()?;
    let mut styles = Vec::with_capacity(r.capacity(nstyles));
    for _ in 0..nstyles {
        if r.uint()? != TYPE_GRAPH_STYLE {
            return Err("style PRC attendu".into());
        }
        base(r)?;
        r.double()?;
        r.bit()?;
        r.uint()?;
        let is_material = r.bit()? == 1;
        let biased = r.uint()?;
        let transparency = if r.bit()? == 1 { Some(r.u8()?) } else { None };
        // Trois paramètres optionnels (rendu, puis deux réservés).
        for _ in 0..3 {
            if r.bit()? == 1 {
                r.u8()?;
            }
        }
        schema.skip_extra(TYPE_GRAPH_STYLE, r)?;
        let base = if is_material {
            biased
                .checked_sub(1)
                .and_then(|i| materials.get(i as usize).copied().flatten())
        } else {
            color(biased).map(|[cr, cg, cb]| [cr, cg, cb, 1.0])
        };
        styles.push(base.map(|mut rgba| {
            if let Some(t) = transparency {
                rgba[3] = f32::from(t) / 255.0;
            }
            rgba
        }));
    }
    Ok(styles)
}

const TYPE_RI_BREP_MODEL: u32 = 232;
const TYPE_RI_POLY_BREP_MODEL: u32 = 237;

/// Graphique complet : style + 1 et champ de comportement (affichage,
/// héritages, suppression ; ISO 14739-1 table 33).
fn read_graphics_full(r: &mut Bits<'_>) -> Result<Option<(u32, u16)>, String> {
    if r.bit()? == 1 {
        return Ok(None);
    }
    r.uint()?;
    let style = r.uint()?;
    let low = r.u8()?;
    let high = r.u8()?;
    Ok(Some((style, u16::from(low) | (u16::from(high) << 8))))
}

fn readable_name(name: &str) -> bool {
    name.len() <= 200 && !name.chars().any(|c| c.is_control() || c == '\u{fffd}')
}

const TYPE_MISC_ENTITY_REFERENCE: u32 = 203;
const TYPE_MISC_REFERENCE_ON_PRC_BASE: u32 = 205;
const TYPE_MISC_REFERENCE_ON_TOPOLOGY: u32 = 206;

#[derive(Debug, Clone)]
pub enum ReferenceTarget {
    None,
    /// Entité de base (élément de représentation…) par identifiant unique.
    Entity(u32),
    /// Entité topologique : contexte, corps et indices (face).
    Topology {
        context: usize,
        body: usize,
        indices: Vec<u32>,
    },
}

#[derive(Debug, Clone)]
pub struct EntityReference {
    /// Style + 1 de la surcharge ; `None` si le graphique est « identique ».
    pub style: Option<u32>,
    /// Comportement de la surcharge (affichage…), s'il est donné.
    pub behaviour: Option<u16>,
    pub target: ReferenceTarget,
}

/// Référence d'entité d'une occurrence : graphique (surcharge de couleur)
/// et cible.
/// Données de référence (ISO 14739-1 §8.4.10.2) : entité par identifiant
/// unique (205) ou élément topologique (206).
fn read_reference_data(r: &mut Bits<'_>) -> Result<ReferenceTarget, String> {
    let mut target = ReferenceTarget::None;
    match r.uint()? {
        TYPE_MISC_REFERENCE_ON_PRC_BASE => {
            let kind = r.uint()?;
            if kind > 1000 {
                return Err("type de cible PRC invalide".into());
            }
            if r.bit()? == 0 {
                skip_uuid(r)?;
            }
            target = ReferenceTarget::Entity(r.uint()?);
        }
        TYPE_MISC_REFERENCE_ON_TOPOLOGY => {
            let kind = r.uint()?;
            if !(140..=160).contains(&kind) {
                return Err("type topologique PRC invalide".into());
            }
            if r.bit()? == 1 {
                if r.bit()? == 0 {
                    skip_uuid(r)?;
                }
                let context = r.uint()? as usize;
                let body = r.uint()? as usize;
                let n = r.uint()?;
                if n > 16 || context > 10_000 || body > 1_000_000 {
                    return Err("cible topologique PRC hors bornes".into());
                }
                let mut indices = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    indices.push(r.uint()?);
                }
                target = ReferenceTarget::Topology { context, body, indices };
            }
        }
        _ => return Err("cible de référence PRC inconnue".into()),
    }
    Ok(target)
}

fn read_entity_reference_at(
    r: &mut Bits<'_>,
    schema: &PrcSchema,
    style_count: usize,
) -> Result<EntityReference, String> {
    if r.uint()? != TYPE_MISC_ENTITY_REFERENCE {
        return Err("référence d'entité PRC attendue".into());
    }
    if let Some(name) = read_own_name(r, true)? {
        if !readable_name(&name) {
            return Err("nom de référence PRC illisible".into());
        }
    }
    schema.skip_extra(1, r)?;
    let graphics = read_graphics_full(r)?;
    let style = graphics.map(|(s, _)| s);
    let behaviour = graphics.map(|(_, b)| b);
    if style.is_some_and(|s| s as usize > style_count) {
        return Err("style de référence PRC hors table".into());
    }
    schema.skip_extra(2, r)?;
    if r.uint()? > 10_000 {
        return Err("repère de référence PRC hors bornes".into());
    }
    let target = if r.bit()? == 1 {
        read_reference_data(r)?
    } else {
        ReferenceTarget::None
    };
    Ok(EntityReference {
        style,
        behaviour,
        target,
    })
}

const TYPE_EXTRA_GEOMETRY: u32 = 307;
const TYPE_TOPO_FACE: u32 = 149;
const TYPE_TOPO_SINGLE_WIRE_BODY_COMPRESS: u32 = 155;
const TYPE_TOPO_BREP_DATA_COMPRESS: u32 = 156;

/// Styles (+ 1, 0 sans graphique) des faces B-rep de chaque contexte
/// topologique, lus dans la géométrie extra (ISO 14739-1 §8.3.9) : faces
/// dans l'ordre corps → connexe → coque → face. Le graphique « identique »
/// reprend le précédent de la liste.
/// Type de chaque corps, par contexte topologique, d'après le résumé de la
/// géométrie extra (section 4).
pub fn read_prc_body_types(section: &[u8], schema: &PrcSchema) -> Result<Vec<Vec<u32>>, String> {
    let mut r = Bits::new(section);
    if r.uint()? != TYPE_EXTRA_GEOMETRY {
        return Err("géométrie extra PRC attendue".into());
    }
    content_base(&mut r, false)?;
    schema.skip_extra(1, &mut r)?;
    let contexts = r.uint()?;
    if contexts > 100_000 {
        return Err("trop de contextes topologiques PRC".into());
    }
    let mut out = Vec::with_capacity(contexts as usize);
    for _ in 0..contexts {
        let bodies = r.uint()?;
        let mut types = Vec::new();
        for _ in 0..bodies {
            let body_type = r.uint()?;
            if matches!(
                body_type,
                TYPE_TOPO_BREP_DATA_COMPRESS | TYPE_TOPO_SINGLE_WIRE_BODY_COMPRESS | TYPE_TESS_3D_COMPRESSED
            ) {
                r.double()?;
            }
            types.push(body_type);
        }
        // Graphiques des éléments : non gardés ici.
        for _ in 0..r.uint()? {
            r.uint()?;
            for _ in 0..r.uint()? {
                if r.bit()? == 1 && r.bit()? == 0 {
                    r.uint()?;
                    r.uint()?;
                    r.u8()?;
                    r.u8()?;
                }
            }
        }
        out.push(types);
    }
    Ok(out)
}

pub fn read_prc_face_styles(section: &[u8], schema: &PrcSchema) -> Result<Vec<Vec<u32>>, String> {
    let mut r = Bits::new(section);
    let kind = r.uint()?;
    if kind != TYPE_EXTRA_GEOMETRY {
        return Err(format!(
            "section PRC {kind}, attendu géométrie extra {TYPE_EXTRA_GEOMETRY}"
        ));
    }
    content_base(&mut r, false)?;
    schema.skip_extra(1, &mut r)?;
    let contexts = r.uint()?;
    if contexts > 100_000 {
        return Err("trop de contextes topologiques PRC".into());
    }
    let mut out = Vec::with_capacity(contexts as usize);
    for _ in 0..contexts {
        let bodies = r.uint()?;
        for _ in 0..bodies {
            let body_type = r.uint()?;
            if matches!(
                body_type,
                TYPE_TOPO_BREP_DATA_COMPRESS | TYPE_TOPO_SINGLE_WIRE_BODY_COMPRESS | TYPE_TESS_3D_COMPRESSED
            ) {
                r.double()?;
            }
        }
        let treat_types = r.uint()?;
        let mut faces = Vec::new();
        for _ in 0..treat_types {
            let element_type = r.uint()?;
            let n = r.uint()?;
            if n > 10_000_000 {
                return Err("trop d'éléments graphiques PRC".into());
            }
            let mut current = 0u32;
            let mut styles = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let mut style = 0;
                if r.bit()? == 1 {
                    if r.bit()? == 1 {
                        style = current;
                    } else {
                        r.uint()?;
                        style = r.uint()?;
                        r.u8()?;
                        r.u8()?;
                        current = style;
                    }
                }
                styles.push(style);
            }
            if element_type == TYPE_TOPO_FACE {
                faces = styles;
            }
        }
        out.push(faces);
    }
    Ok(out)
}

const TYPE_TREE_SECTION: u32 = 304;
const TYPE_PART: u32 = 311;
const TYPE_OCCURRENCE: u32 = 310;
const TYPE_SET: u32 = 239;

/// Nom porté par l'entité. `None` si le fichier répète le nom précédent :
/// un candidat isolé n'a alors pas de nom vérifiable.
fn read_own_name(r: &mut Bits<'_>, with_reference: bool) -> Result<Option<String>, String> {
    let nattr = r.uint()?;
    if nattr > 256 {
        return Err("trop d'attributs PRC".into());
    }
    for _ in 0..nattr {
        if r.uint()? != TYPE_ATTRIBUTE {
            return Err("attribut PRC inattendu".into());
        }
        if r.bit()? == 1 {
            r.uint()?;
        } else {
            let title = r.string()?;
            if title.len() > 120 {
                return Err("titre d'attribut PRC trop long".into());
            }
        }
        let nkeys = r.uint()?;
        if nkeys > 256 {
            return Err("trop de clés d'attribut PRC".into());
        }
        for _ in 0..nkeys {
            if r.bit()? == 1 {
                r.uint()?;
            } else if r.string()?.len() > 120 {
                return Err("clé d'attribut PRC trop longue".into());
            }
            match r.uint()? {
                0 => {}
                1 => {
                    r.i32()?;
                }
                2 => {
                    r.double()?;
                }
                3 => {
                    r.uint()?;
                }
                4 => {
                    if r.string()?.len() > 200 {
                        return Err("valeur d'attribut PRC trop longue".into());
                    }
                }
                _ => return Err("valeur d'attribut PRC inconnue".into()),
            }
        }
    }
    let name = if r.bit()? == 0 { Some(r.string()?) } else { None };
    if with_reference {
        r.uint()?;
        r.uint()?;
        r.uint()?;
    }
    Ok(name)
}

fn skip_uuid(r: &mut Bits<'_>) -> Result<(), String> {
    for _ in 0..4 {
        r.uint()?;
    }
    Ok(())
}

/// Maillage de la section tessellation, avec son indice dans cette section
/// (référencé par les éléments de l'arbre) et le style + 1 de chaque
/// triangle (0 : style hérité de l'élément).
/// Maillage lu, avec pour chaque triangle son style + 1 et sa face.
pub(crate) struct TessRead {
    pub(crate) mesh: Polyhedron,
    pub(crate) styles: Vec<u32>,
    pub(crate) faces: Vec<u32>,
    pub(crate) face_count: usize,
    /// Normale unitaire de chaque coin (9 valeurs par triangle), ou vide.
    pub(crate) normals: Vec<f32>,
    /// Arêtes CAO : paires d'indices de sommets.
    pub(crate) edges: Vec<u32>,
    pub(crate) note: String,
}

pub struct PrcMesh {
    pub mesh: Polyhedron,
    pub tessellation: usize,
    pub triangle_styles: Vec<u32>,
    /// Face de la tessellation de chaque triangle ; les faces suivent
    /// l'ordre des faces du corps B-rep correspondant.
    pub triangle_faces: Vec<u32>,
    pub face_count: usize,
    /// Normale unitaire de chaque coin du fichier (9 valeurs par triangle),
    /// vide si le fichier n'en donne pas.
    pub corner_normals: Vec<f32>,
    /// Arêtes CAO (bords des faces) : paires d'indices de sommets.
    pub edges: Vec<u32>,
    /// Résumé de lecture des couleurs du maillage (diagnostic).
    pub color_note: String,
}

/// Maillages `TESS_3D` de la section tessellation déjà décompressée.
pub fn read_prc_meshes(section: &[u8]) -> Result<Vec<Polyhedron>, String> {
    Ok(read_prc_meshes_styled(section)?
        .meshes
        .into_iter()
        .map(|m| m.mesh)
        .collect())
}

/// Contenu de la section tessellation : maillages avec leurs styles,
/// annotations (indice de tessellation, dessin) et nombre total de
/// tessellations (filaires comprises), pour valider les indices de l'arbre.
pub struct PrcTessSection {
    pub meshes: Vec<PrcMesh>,
    pub markups: Vec<(usize, markup::MarkupTess)>,
    pub count: usize,
}

pub fn read_prc_meshes_styled(section: &[u8]) -> Result<PrcTessSection, String> {
    let mut r = Bits::new(section);
    let section_type = r.uint()?;
    if section_type != TYPE_TESS_SECTION {
        return Err(format!(
            "section PRC {section_type}, attendu tessellation {TYPE_TESS_SECTION}"
        ));
    }
    content_base(&mut r, false)?;
    let ntess = r.uint()?;
    let mut meshes = Vec::new();
    let mut markups = Vec::new();
    for tessellation in 0..ntess as usize {
        let at = r.pos;
        let kind = r.uint()?;
        r.pos = at;
        let read = match kind {
            TYPE_TESS_3D => Some(read_3d_tess(&mut r)?),
            TYPE_TESS_3D_WIRE => {
                skip_wire_tess(&mut r)?;
                None
            }
            TYPE_TESS_MARKUP => {
                markups.push((tessellation, markup::read_markup_tess(&mut r)?));
                None
            }
            TYPE_TESS_3D_COMPRESSED => Some(compressed::read_3d_tess_compressed(&mut r)?),
            other => return Err(format!("tessellation PRC de type {other}")),
        };
        if let Some(read) = read {
            meshes.push(PrcMesh {
                mesh: read.mesh,
                tessellation,
                triangle_styles: read.styles,
                triangle_faces: read.faces,
                face_count: read.face_count,
                corner_normals: read.normals,
                edges: read.edges,
                color_note: read.note,
            });
        }
    }
    Ok(PrcTessSection {
        meshes,
        markups,
        count: ntess as usize,
    })
}
