// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Écriture d'un fichier PRC maillé (ISO 14739-1) : un corps par élément
//! `PolyBrepModel`, ses triangles en tessellation non compressée (172),
//! couleurs par matériau et style.
//!
//! La structure est celle que lisent Acrobat et les lecteurs mobiles, et
//! que produit STEPtoPDF3D : une structure de fichier, une pièce qui porte
//! tous les corps, une occurrence racine. Le flux de bits est l'inverse
//! exact de `Bits` (entiers par octets précédés d'un bit, doubles par la
//! table des exposants et des valeurs fréquentes).

use std::collections::HashMap;
use std::io::Write;
use std::sync::OnceLock;

use super::{
    DOUBLE_CODES, FACE_TRIANGLE, TYPE_ATTRIBUTE, TYPE_GLOBALS, TYPE_GRAPH_LINE_PATTERN, TYPE_GRAPH_MATERIAL,
    TYPE_GRAPH_STYLE, TYPE_OCCURRENCE, TYPE_PART, TYPE_RI_POLY_BREP_MODEL, TYPE_TESS_3D, TYPE_TESS_FACE,
    TYPE_TESS_SECTION, TYPE_TREE_SECTION,
};

const TYPE_MODEL_FILE: u32 = 301;
const TYPE_FILE_STRUCTURE: u32 = 302;
const TYPE_GEOMETRY_SECTION: u32 = 306;
const TYPE_EXTRA_GEOMETRY_SECTION: u32 = 307;
/// Version du format écrite (lue par Adobe Reader 9 et suivants).
const VERSION: u32 = 8137;
/// Premier identifiant libre après l'occurrence racine (1) et sa pièce (2).
const FIRST_ID: u32 = 3;
/// Angle d'arête vive des normales calculées : arccos(0,9), celui d'Acrobat.
const CREASE_COS: f32 = 0.9;
/// Couleur d'un corps sans couleur lisible.
const DEFAULT_COLOR: [f32; 4] = [0.75, 0.75, 0.75, 1.0];

/// Corps à écrire : maillage en unités du modèle.
pub struct PrcBody<'a> {
    pub name: &'a str,
    /// Positions xyz entrelacées.
    pub positions: &'a [f32],
    /// Trois indices de sommet par triangle.
    pub indices: &'a [u32],
    /// Normale unitaire de chaque coin (9 valeurs par triangle), ou vide :
    /// elles sont alors calculées, arêtes vives gardées.
    pub normals: &'a [f32],
    /// Couleurs RGBA (0 à 1) ; `None` : couleur par défaut.
    pub colors: &'a [Option<[f32; 4]>],
    /// Indice dans `colors` de chaque triangle ; vide : `colors[0]` partout.
    pub triangle_colors: &'a [u16],
    /// Affiché à l'ouverture ; un corps caché reste dans l'arbre.
    pub visible: bool,
    /// Maillage fermé (solide).
    pub closed: bool,
}

/// Flux de bits PRC, poids fort d'abord.
struct BitWriter {
    data: Vec<u8>,
    acc: u64,
    pending: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            data: Vec::new(),
            acc: 0,
            pending: 0,
        }
    }

    /// Les `n` bits de poids faible de `value` (n ≤ 32).
    fn bits(&mut self, value: u32, n: u32) {
        let mask = if n >= 32 { u64::from(u32::MAX) } else { (1u64 << n) - 1 };
        self.acc = (self.acc << n) | (u64::from(value) & mask);
        self.pending += n;
        while self.pending >= 8 {
            self.pending -= 8;
            self.data.push((self.acc >> self.pending) as u8);
        }
    }

    fn bit(&mut self, value: bool) {
        self.bits(u32::from(value), 1);
    }

    fn u8(&mut self, value: u8) {
        self.bits(u32::from(value), 8);
    }

    /// Entier non signé : chaque octet non nul restant est précédé d'un 1.
    fn uint(&mut self, mut value: u32) {
        while value != 0 {
            self.bits(0x100 | (value & 0xff), 9);
            value >>= 8;
        }
        self.bit(false);
    }

    /// Entier signé : octets jusqu'à ce que le reste ne soit plus que le
    /// signe du dernier octet écrit.
    fn int(&mut self, mut value: i32) {
        let mut last = 0u8;
        while !((value == 0 && last & 0x80 == 0) || (value == -1 && last & 0x80 != 0)) {
            last = (value & 0xff) as u8;
            self.bits(0x100 | u32::from(last), 9);
            value >>= 8;
        }
        self.bit(false);
    }

    fn string(&mut self, text: &str) {
        if text.is_empty() {
            self.bit(false);
            return;
        }
        self.bit(true);
        self.uint(text.len() as u32);
        for b in text.bytes() {
            self.u8(b);
        }
    }

    /// Double (ISO 14739-1 §7.3) : code de la valeur si elle est fréquente,
    /// sinon code de l'exposant, signe, puis la mantisse octet par octet,
    /// un octet déjà écrit étant rappelé par sa distance.
    fn double(&mut self, value: f64) {
        let codes = double_codes();
        let value = if value.is_finite() { value } else { 0.0 };
        let raw = value.to_bits();
        let magnitude = raw & !(1 << 63);
        if magnitude == 0 {
            let (nbits, bits) = codes.zero;
            self.bits(bits, nbits);
            return;
        }
        let negative = raw >> 63 != 0;
        if let Some(&(nbits, bits)) = codes.exact.get(&magnitude) {
            self.bits(bits, nbits);
            self.bit(negative);
            return;
        }
        let Some((nbits, bits)) = codes.exponents[(magnitude >> 52) as usize] else {
            // Exposant sans code (dénormalisé) : zéro.
            let (nbits, bits) = codes.zero;
            self.bits(bits, nbits);
            return;
        };
        self.bits(bits, nbits);
        self.bit(negative);
        if magnitude & ((1 << 52) - 1) == 0 {
            self.bit(false);
            return;
        }
        self.bit(true);
        let b = raw.to_le_bytes();
        self.bits(u32::from(b[6] & 0x0f), 4);
        // Fin de mantisse faite d'octets égaux : écrite d'un seul code.
        let save_last = b[0] != b[1];
        let mut stop = 1usize;
        while stop < 7 && b[stop] == b[stop + 1] {
            stop += 1;
        }
        // Octet `at` : rappel d'un octet égal déjà écrit (le plus proche
        // parmi les octets 5 à at + 1), sinon l'octet lui-même.
        let byte = |w: &mut Self, at: usize| match (at + 1..=5).find(|k| b[*k] == b[at]) {
            Some(k) => w.bits((k - at) as u32, 4),
            None => w.bits(0x100 | u32::from(b[at]), 9),
        };
        for at in (stop..=5).rev() {
            byte(self, at);
        }
        if stop > 1 {
            if save_last {
                self.bits(6, 4);
                self.u8(b[0]);
            } else {
                self.bits(0, 4);
            }
        } else {
            byte(self, 0);
        }
    }

    /// Octets du flux : le dernier complété de zéros, toujours présent
    /// (comme l'écrivain de référence).
    fn finish(mut self) -> Vec<u8> {
        let partial = (self.acc << (8 - self.pending)) as u8;
        self.data.push(if self.pending == 0 { 0 } else { partial });
        self.data
    }
}

/// Codes des doubles, rangés pour l'écriture.
struct DoubleCodes {
    zero: (u32, u32),
    /// Valeur absolue (bits) → code d'une valeur fréquente.
    exact: HashMap<u64, (u32, u32)>,
    /// Exposant (11 bits) → code.
    exponents: Vec<Option<(u32, u32)>>,
}

fn double_codes() -> &'static DoubleCodes {
    static CODES: OnceLock<DoubleCodes> = OnceLock::new();
    CODES.get_or_init(|| {
        let mut codes = DoubleCodes {
            zero: (2, 1),
            exact: HashMap::new(),
            exponents: vec![None; 2048],
        };
        for entry in DOUBLE_CODES {
            let code = (u32::from(entry.nbits), entry.bits);
            if entry.kind != 0 {
                codes.exponents[(entry.le >> 52) as usize & 0x7ff] = Some(code);
            } else if entry.le == 0 {
                codes.zero = code;
            } else {
                codes.exact.entry(entry.le).or_insert(code);
            }
        }
        codes
    })
}

/// État d'une section : nom et graphique courants (une entité qui les
/// reprend ne les réécrit pas) et identifiants distribués.
struct Section {
    w: BitWriter,
    name: String,
    /// Style + 1 et comportement courants.
    graphics: (u32, u16),
}

impl Section {
    fn new() -> Self {
        Self {
            w: BitWriter::new(),
            name: String::new(),
            graphics: (0, 1),
        }
    }

    /// Base d'entité (ContentPRCBase) : attributs, nom, et pour une entité
    /// référençable ses identifiants (CAO, persistant, unique).
    fn base(&mut self, attributes: &[(&str, i32)], name: &str, id: Option<u32>) {
        self.w.uint(attributes.len() as u32);
        for (title, value) in attributes {
            self.w.uint(TYPE_ATTRIBUTE);
            self.w.bit(false);
            self.w.string(title);
            // Une clé sans titre, de type entier.
            self.w.uint(1);
            self.w.bit(false);
            self.w.string("");
            self.w.uint(1);
            self.w.int(*value);
        }
        let same = name == self.name;
        self.w.bit(same);
        if !same {
            self.w.string(name);
            self.name = name.to_string();
        }
        if let Some(id) = id {
            self.w.uint(id);
            self.w.uint(0);
            self.w.uint(id);
        }
    }

    /// Graphique : calque (aucun), style + 1, comportement.
    fn graphics(&mut self, style: u32, behaviour: u16) {
        if self.graphics == (style, behaviour) {
            self.w.bit(true);
            return;
        }
        self.w.bit(false);
        self.w.uint(0);
        self.w.uint(style);
        self.w.u8(behaviour as u8);
        self.w.u8((behaviour >> 8) as u8);
        self.graphics = (style, behaviour);
    }

    fn user_data(&mut self) {
        self.w.uint(0);
    }
}

const VERSION_ATTRIBUTE: (&str, i32) = ("__PRC_RESERVED_ATTRIBUTE_PRCInternalVersion", VERSION as i32);

/// Couleurs, matériaux et styles des globales.
#[derive(Default)]
struct Palette {
    colors: Vec<[f64; 3]>,
    color_index: HashMap<[u32; 3], u32>,
    /// Matériau : couleurs ambiante, diffuse, émissive et spéculaire
    /// (indices plats) et identifiant.
    materials: Vec<([u32; 4], u32)>,
    material_index: HashMap<[u32; 3], u32>,
    /// Style : matériau, opacité (0 à 255) et identifiant.
    styles: Vec<(u32, u8, u32)>,
    style_index: HashMap<([u32; 3], u8), u32>,
}

impl Palette {
    /// Indice plat (3 par couleur) d'une couleur RGB en dix-millièmes.
    fn color(&mut self, rgb: [u32; 3]) -> u32 {
        if let Some(&index) = self.color_index.get(&rgb) {
            return index;
        }
        let index = 3 * self.colors.len() as u32;
        self.colors.push(rgb.map(|c| f64::from(c) / 10_000.0));
        self.color_index.insert(rgb, index);
        index
    }

    /// Style + 1 d'une couleur RGBA ; matériau et style créés au besoin.
    fn style(&mut self, rgba: [f32; 4], next_id: &mut u32) -> u32 {
        let part = |c: f32| (f64::from(c.clamp(0.0, 1.0)) * 10_000.0).round() as u32;
        let rgb = [part(rgba[0]), part(rgba[1]), part(rgba[2])];
        let alpha = (f64::from(rgba[3].clamp(0.0, 1.0)) * 255.0).round() as u8;
        if let Some(&style) = self.style_index.get(&(rgb, alpha)) {
            return style + 1;
        }
        let mut take = || {
            *next_id += 1;
            *next_id - 1
        };
        let material = match self.material_index.get(&rgb) {
            Some(&material) => material,
            None => {
                // Ambiante, diffuse, émissive, spéculaire : dans cet ordre.
                let colors = [[1000; 3], rgb, [0; 3], [2500; 3]].map(|c| self.color(c));
                let material = self.materials.len() as u32;
                self.materials.push((colors, take()));
                self.material_index.insert(rgb, material);
                material
            }
        };
        let style = self.styles.len() as u32;
        self.styles.push((material, alpha, take()));
        self.style_index.insert((rgb, alpha), style);
        style + 1
    }
}

/// Tessellation prête à écrire.
struct Tess {
    coords: Vec<f64>,
    normals: Vec<f64>,
    /// Par coin : indice de normale × 3, indice de point × 3.
    indexes: Vec<u32>,
    /// Faces : style + 1, départ dans `indexes`, nombre de triangles.
    faces: Vec<(u32, u32, u32)>,
}

/// Normale de chaque coin (9 valeurs par triangle) : moyenne, pondérée par
/// l'aire, des faces voisines du sommet qui font avec celle du coin un
/// angle inférieur à l'angle d'arête vive.
fn crease_normals(positions: &[f32], triangles: &[[u32; 3]]) -> Vec<f32> {
    let point = |i: u32| {
        let at = i as usize * 3;
        [positions[at], positions[at + 1], positions[at + 2]]
    };
    // Normale non normée (double de l'aire) et unitaire de chaque triangle.
    let mut area = Vec::with_capacity(triangles.len());
    let mut unit = Vec::with_capacity(triangles.len());
    for [a, b, c] in triangles {
        let (p, q, r) = (point(*a), point(*b), point(*c));
        let u = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
        let v = [r[0] - p[0], r[1] - p[1], r[2] - p[2]];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        area.push(n);
        unit.push(if len > 0.0 {
            [n[0] / len, n[1] / len, n[2] / len]
        } else {
            [0.0; 3]
        });
    }
    // Triangles incidents à chaque sommet (tableau compact).
    let vertex_count = positions.len() / 3;
    let mut start = vec![0u32; vertex_count + 1];
    for corner in triangles.iter().flatten() {
        start[*corner as usize + 1] += 1;
    }
    for v in 0..vertex_count {
        start[v + 1] += start[v];
    }
    let mut fill = start.clone();
    let mut incident = vec![0u32; triangles.len() * 3];
    for (t, triangle) in triangles.iter().enumerate() {
        for corner in triangle {
            incident[fill[*corner as usize] as usize] = t as u32;
            fill[*corner as usize] += 1;
        }
    }
    let mut out = Vec::with_capacity(triangles.len() * 9);
    for (t, triangle) in triangles.iter().enumerate() {
        let own = unit[t];
        for corner in triangle {
            let mut sum = [0.0f32; 3];
            let around = &incident[start[*corner as usize] as usize..start[*corner as usize + 1] as usize];
            for &k in around {
                let other = unit[k as usize];
                if k as usize == t || own[0] * other[0] + own[1] * other[1] + own[2] * other[2] >= CREASE_COS {
                    let n = area[k as usize];
                    sum = [sum[0] + n[0], sum[1] + n[1], sum[2] + n[2]];
                }
            }
            let len = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
            out.extend(if len > 0.0 {
                [sum[0] / len, sum[1] / len, sum[2] / len]
            } else {
                [0.0, 0.0, 1.0]
            });
        }
    }
    out
}

/// Tessellation d'un corps : triangles valides, regroupés par couleur (une
/// face par style), normales dédoublonnées. `None` sans triangle valide.
fn tessellate(body: &PrcBody<'_>, palette: &mut Palette, next_id: &mut u32) -> Option<Tess> {
    let vertex_count = body.positions.len() / 3;
    if body.positions.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let per_triangle = body.triangle_colors.len() == body.indices.len() / 3;
    let given = body.normals.len() == body.indices.len() * 3 && body.normals.iter().all(|v| v.is_finite());
    // Triangles gardés : (sommets, rang d'origine, style + 1).
    let mut kept: Vec<([u32; 3], usize, u32)> = Vec::with_capacity(body.indices.len() / 3);
    let mut slots: HashMap<usize, u32> = HashMap::new();
    for (rank, t) in body.indices.as_chunks::<3>().0.iter().enumerate() {
        if t.iter().any(|i| *i as usize >= vertex_count) || t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
            continue;
        }
        let slot = if per_triangle {
            usize::from(body.triangle_colors[rank])
        } else {
            0
        };
        let style = *slots.entry(slot).or_insert_with(|| {
            let rgba = body.colors.get(slot).copied().flatten().unwrap_or(DEFAULT_COLOR);
            palette.style(rgba, next_id)
        });
        kept.push(([t[0], t[1], t[2]], rank, style));
    }
    if kept.is_empty() {
        return None;
    }
    let computed = if given {
        Vec::new()
    } else {
        let triangles: Vec<[u32; 3]> = kept.iter().map(|k| k.0).collect();
        crease_normals(body.positions, &triangles)
    };
    // Faces dans l'ordre de première apparition de leur style.
    let mut order: Vec<u32> = Vec::new();
    for (_, _, style) in &kept {
        if !order.contains(style) {
            order.push(*style);
        }
    }
    let mut tess = Tess {
        coords: body.positions[..vertex_count * 3]
            .iter()
            .map(|v| f64::from(*v))
            .collect(),
        normals: Vec::new(),
        indexes: Vec::with_capacity(kept.len() * 6),
        faces: Vec::with_capacity(order.len()),
    };
    let mut normal_index: HashMap<[u32; 3], u32> = HashMap::new();
    for style in order {
        let start = tess.indexes.len() as u32;
        let mut count = 0u32;
        for (position, (triangle, rank, _)) in kept.iter().enumerate().filter(|(_, k)| k.2 == style) {
            for corner in 0..3 {
                let n = if given {
                    &body.normals[rank * 9 + corner * 3..rank * 9 + corner * 3 + 3]
                } else {
                    &computed[position * 9 + corner * 3..position * 9 + corner * 3 + 3]
                };
                let key = [n[0].to_bits(), n[1].to_bits(), n[2].to_bits()];
                let index = *normal_index.entry(key).or_insert_with(|| {
                    tess.normals.extend(n.iter().map(|v| f64::from(*v)));
                    (tess.normals.len() - 3) as u32
                });
                tess.indexes.extend([index, triangle[corner] * 3]);
            }
            count += 1;
        }
        tess.faces.push((style, start, count));
    }
    Some(tess)
}

fn write_tess(s: &mut Section, tess: &Tess) {
    let w = &mut s.w;
    w.uint(TYPE_TESS_3D);
    w.bit(false); // coordonnées non calculées
    w.uint(tess.coords.len() as u32);
    for v in &tess.coords {
        w.double(*v);
    }
    w.bit(false); // faces sans lien avec un B-rep
    w.bit(false); // sans boucles
    w.bit(false); // normales fournies
    w.uint(tess.normals.len() as u32);
    for v in &tess.normals {
        w.double(*v);
    }
    w.uint(0); // indices filaires
    w.uint(tess.indexes.len() as u32);
    for v in &tess.indexes {
        w.uint(*v);
    }
    w.uint(tess.faces.len() as u32);
    for (style, start, count) in &tess.faces {
        w.uint(TYPE_TESS_FACE);
        w.uint(1);
        w.uint(*style);
        w.uint(0); // départ filaire
        w.uint(0); // tailles filaires
        w.uint(FACE_TRIANGLE);
        w.uint(*start);
        w.uint(1);
        w.uint(*count);
        w.uint(0); // indices de texture
        w.bit(false); // pas de couleurs par sommet
        w.uint(1); // comportement : affichée
    }
    w.uint(0); // coordonnées de texture
}

fn zlib(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).map_err(|e| e.to_string())?;
    encoder.finish().map_err(|e| e.to_string())
}

/// Sections non compressées d'un fichier : globales, arbre, tessellations,
/// géométrie, géométrie extra.
fn sections(bodies: &[PrcBody<'_>], unit_mm: f64, first_id: u32) -> Result<[Vec<u8>; 5], String> {
    if !unit_mm.is_finite() || unit_mm <= 0.0 {
        return Err("unité du modèle invalide".into());
    }
    let mut next_id = first_id;
    let mut palette = Palette::default();
    // Élément de chaque corps écrit : nom, style + 1, visible, fermé,
    // identifiant ; sa tessellation a le même rang.
    let mut items: Vec<(String, u32, bool, bool, u32)> = Vec::new();
    let mut tessellations: Vec<Tess> = Vec::new();
    let mut names: HashMap<String, u32> = HashMap::new();
    for body in bodies {
        let Some(tess) = tessellate(body, &mut palette, &mut next_id) else {
            continue;
        };
        // Deux corps de même nom seraient indiscernables dans l'arbre.
        let base = if body.name.trim().is_empty() {
            "Corps"
        } else {
            body.name.trim()
        };
        let seen = names.entry(base.to_string()).or_insert(0);
        *seen += 1;
        let name = if *seen == 1 {
            base.to_string()
        } else {
            format!("{base} #{seen}")
        };
        // Un corps d'une seule couleur la porte sur son élément.
        let style = if tess.faces.len() == 1 { tess.faces[0].0 } else { 0 };
        items.push((name, style, body.visible, body.closed, next_id));
        next_id += 1;
        tessellations.push(tess);
    }
    if items.is_empty() {
        return Err("aucun maillage à écrire".into());
    }
    if items.len() > u32::MAX as usize / 2 {
        return Err("trop de corps pour un PRC".into());
    }
    let mut m = Section::new();
    m.w.uint(TYPE_TESS_SECTION);
    m.base(&[], "", None);
    m.w.uint(tessellations.len() as u32);
    for tess in &tessellations {
        write_tess(&mut m, tess);
    }
    m.user_data();
    drop(tessellations);
    let pattern_id = next_id;
    let next_available = next_id + 1;

    // Globales : table de schéma vide, puis couleurs, matériaux, styles.
    let mut g = Section::new();
    g.w.uint(0);
    g.w.uint(TYPE_GLOBALS);
    g.base(&[VERSION_ATTRIBUTE], "", None);
    g.w.uint(0); // structures de fichier référencées
    g.w.double(2000.0); // tessellation : rapport de corde
    g.w.double(40.0); // tessellation : angle (degrés)
    g.w.string(""); // police par défaut
    g.w.uint(0); // polices
    g.w.uint(palette.colors.len() as u32);
    for rgb in &palette.colors {
        for c in rgb {
            g.w.double(*c);
        }
    }
    g.w.uint(0); // images
    g.w.uint(0); // textures
    g.w.uint(palette.materials.len() as u32);
    for (colors, id) in &palette.materials {
        g.w.uint(TYPE_GRAPH_MATERIAL);
        g.base(&[], "", Some(*id));
        for index in colors {
            g.w.uint(index + 1);
        }
        g.w.double(0.4); // brillance
        for _ in 0..4 {
            g.w.double(1.0); // opacités : celle du style fait foi
        }
    }
    g.w.uint(1);
    g.w.uint(TYPE_GRAPH_LINE_PATTERN);
    g.base(&[], "", Some(pattern_id));
    g.w.uint(0);
    g.w.double(0.0);
    g.w.bit(false);
    g.w.uint(palette.styles.len() as u32);
    for (material, alpha, id) in &palette.styles {
        g.w.uint(TYPE_GRAPH_STYLE);
        g.base(&[], "", Some(*id));
        g.w.double(0.0); // épaisseur de trait
        g.w.bit(false);
        g.w.uint(1); // motif de ligne + 1
        g.w.bit(true); // matériau
        g.w.uint(material + 1);
        g.w.bit(*alpha < 255);
        if *alpha < 255 {
            g.w.u8(*alpha);
        }
        g.w.bit(false);
        g.w.bit(false);
        g.w.bit(false);
    }
    g.w.uint(0); // motifs de remplissage
    g.w.uint(0); // repères
    g.user_data();

    // Arbre : une pièce qui porte tous les corps, une occurrence racine.
    let mut t = Section::new();
    t.w.uint(TYPE_TREE_SECTION);
    t.base(&[], "", None);
    t.w.uint(1);
    t.w.uint(TYPE_PART);
    t.base(&[], "", Some(2));
    t.graphics(0, 1);
    for _ in 0..6 {
        t.w.double(0.0); // boîte englobante : non renseignée
    }
    t.w.uint(items.len() as u32);
    for (rank, (name, style, visible, closed, id)) in items.iter().enumerate() {
        t.w.uint(TYPE_RI_POLY_BREP_MODEL);
        t.base(&[], name, Some(*id));
        t.graphics(*style, u16::from(*visible));
        t.w.uint(0); // repère local
        t.w.uint(rank as u32 + 1);
        t.w.bit(*closed);
        t.user_data();
    }
    for _ in 0..5 {
        t.w.uint(0); // éléments liés, rappels, annotations, entités, vues
    }
    t.user_data();
    t.w.uint(1);
    t.w.uint(TYPE_OCCURRENCE);
    t.base(&[], "root", Some(1));
    t.graphics(0, 1);
    t.w.uint(1); // pièce + 1
    t.w.uint(0); // prototype
    t.w.uint(0); // données externes
    t.w.uint(0); // fils
    t.w.u8(0); // comportement
    t.w.bit(true); // unité lue dans le fichier
    t.w.double(unit_mm);
    t.w.u8(0);
    t.w.int(4); // chargée
    t.w.bit(false); // pas de placement
    for _ in 0..6 {
        t.w.uint(0); // références, éléments liés, rappels, annotations, entités, vues
    }
    t.w.bit(false); // filtre d'entités
    t.w.uint(0); // filtres d'affichage
    t.w.uint(0); // paramètres de scène
    t.user_data();
    t.w.uint(TYPE_FILE_STRUCTURE);
    t.base(&[], "", None);
    t.w.uint(next_available);
    t.w.uint(1); // occurrence racine + 1
    t.user_data();

    let empty = |kind: u32| {
        let mut s = Section::new();
        s.w.uint(kind);
        s.base(&[], "", None);
        s.w.uint(0);
        s.user_data();
        s.w.finish()
    };
    Ok([
        g.w.finish(),
        t.w.finish(),
        m.w.finish(),
        empty(TYPE_GEOMETRY_SECTION),
        empty(TYPE_EXTRA_GEOMETRY_SECTION),
    ])
}

/// Fichier PRC des corps donnés ; `unit_mm` : unité des coordonnées, en
/// millimètres. Les corps sans triangle valide sont laissés.
pub fn write_prc(bodies: &[PrcBody<'_>], unit_mm: f64) -> Result<Vec<u8>, String> {
    let sections = sections(bodies, unit_mm, FIRST_ID)?;
    let mut packed = Vec::with_capacity(sections.len());
    for section in &sections {
        packed.push(zlib(section)?);
    }
    // Identifiant de la structure : empreinte de son contenu, pour qu'un
    // même modèle donne le même fichier.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in packed.iter().flatten() {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let uuid = [0x4148_4543u32, hash as u32, (hash >> 32) as u32, 0xa5a5_5a5a];

    let mut model = Section::new();
    model.w.uint(0);
    model.w.uint(TYPE_MODEL_FILE);
    model.base(&[VERSION_ATTRIBUTE], "PRC file", None);
    model.w.bit(true);
    model.w.double(unit_mm);
    model.w.uint(1); // une occurrence racine
    for part in uuid {
        model.w.uint(part);
    }
    model.w.uint(1); // son rang + 1 dans la structure
    model.w.bit(true); // active
    model.w.uint(0);
    model.user_data();
    let model = zlib(&model.w.finish())?;

    // En-tête de départ : signature, versions, identifiants.
    let start = |out: &mut Vec<u8>, id: [u32; 4]| {
        out.extend_from_slice(b"PRC");
        for value in [VERSION, VERSION].into_iter().chain(id).chain([0; 4]) {
            out.extend_from_slice(&value.to_le_bytes());
        }
    };
    const HEADER: usize = 107;
    const STRUCTURE_HEADER: usize = 47;
    let total = HEADER + STRUCTURE_HEADER + packed.iter().map(Vec::len).sum::<usize>() + model.len();
    let total = u32::try_from(total).map_err(|_| "modèle trop gros pour un PRC (4 Go)".to_string())?;
    let mut out = Vec::with_capacity(total as usize);
    start(&mut out, [uuid[0], uuid[1], uuid[2] ^ 1, uuid[3]]);
    let put = |out: &mut Vec<u8>, value: u32| out.extend_from_slice(&value.to_le_bytes());
    put(&mut out, 1); // une structure de fichier
    for part in uuid {
        put(&mut out, part);
    }
    put(&mut out, 0);
    put(&mut out, 6);
    // Débuts : en-tête de la structure, puis ses cinq sections.
    let mut at = HEADER as u32;
    put(&mut out, at);
    at += STRUCTURE_HEADER as u32;
    for section in &packed {
        put(&mut out, at);
        at += section.len() as u32;
    }
    put(&mut out, at); // fichier modèle
    put(&mut out, total);
    put(&mut out, 0); // fichiers non compressés
    start(&mut out, uuid);
    put(&mut out, 0);
    for section in &packed {
        out.extend_from_slice(section);
    }
    out.extend_from_slice(&model);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::Bits;
    use super::*;

    fn tetra() -> (Vec<f32>, Vec<u32>) {
        let positions = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let indices = vec![0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3];
        (positions, indices)
    }

    #[test]
    fn integers_and_strings_read_back() {
        let mut w = BitWriter::new();
        let unsigned = [0u32, 1, 255, 256, 8137, 65_536, u32::MAX];
        let signed = [0i32, 1, -1, 127, 128, -128, -129, 8137, i32::MAX, i32::MIN];
        for v in unsigned {
            w.uint(v);
        }
        for v in signed {
            w.int(v);
        }
        w.string("");
        w.string("Pièce A");
        let bytes = w.finish();
        let mut r = Bits::new(&bytes);
        for v in unsigned {
            assert_eq!(r.uint().unwrap(), v);
        }
        for v in signed {
            assert_eq!(r.i32().unwrap(), v);
        }
        assert_eq!(r.string().unwrap(), "");
        assert_eq!(r.string().unwrap(), "Pièce A");
    }

    #[test]
    fn doubles_read_back_bit_for_bit() {
        let mut values = vec![
            0.0,
            1.0,
            -1.0,
            0.5,
            2.0,
            0.1,
            0.25,
            -0.75,
            2000.0,
            40.0,
            12345.6789,
            1e-3,
            0.30000000000000004,
            -300.0,
            0.5773502691896258,
            f64::from(0.1f32),
            f64::from(-123.456f32),
            1e300,
            -1e-300,
            std::f64::consts::PI,
            f64::from_bits(0x4010_1010_1010_1010),
            f64::from_bits(0x4010_1234_3434_3434),
            f64::from_bits(0x4011_1111_1111_1111),
            f64::from_bits(0x4012_ab12_ab12_ab77),
            f64::from_bits(0x3ff0_0000_0000_0001),
            f64::from_bits(0x3ff0_0000_0001_0000),
        ];
        // Suite pseudo-aléatoire : mantisses quelconques, tous exposants.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..20_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let value = f64::from_bits(state);
            if value.is_finite() && value.is_normal() {
                values.push(value);
                // Comme une coordonnée f32 ; un zéro négatif se relit zéro.
                let single = f64::from(value as f32).clamp(-1e30, 1e30);
                values.push(if single == 0.0 { 0.0 } else { single });
            }
        }
        let mut w = BitWriter::new();
        for v in &values {
            w.double(*v);
        }
        let bytes = w.finish();
        let mut r = Bits::new(&bytes);
        for v in &values {
            assert_eq!(r.double().unwrap().to_bits(), v.to_bits(), "{v:e}");
        }
    }

    /// Sections du `tetra.prc` de STEPtoPDF3D (écrivain PRC d'Asymptote) :
    /// un tétraèdre « Piece A » de couleur (0,8 ; 0,2 ; 0,1), normales par
    /// sommet. Le même corps doit donner les mêmes bits.
    #[test]
    fn same_bits_as_the_reference_writer() {
        let (positions, indices) = tetra();
        let s = 0.577_350_269_189_625_8_f64;
        let vertex_normals = [[-s, -s, -s], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        // La référence indexe les normales comme les points : ici elles
        // sont données par coin, et dédoublonnées dans l'ordre des coins.
        let mut palette = Palette::default();
        let mut next_id = 5;
        let style = palette.style([0.8, 0.2, 0.1, 1.0], &mut next_id);
        let tess = Tess {
            coords: positions.iter().map(|v| f64::from(*v)).collect(),
            normals: vertex_normals.iter().flatten().copied().collect(),
            indexes: indices.iter().flat_map(|i| [i * 3, i * 3]).collect(),
            faces: vec![(style, 0, 4)],
        };
        let mut section = Section::new();
        section.w.uint(TYPE_TESS_SECTION);
        section.base(&[], "", None);
        section.w.uint(1);
        write_tess(&mut section, &tess);
        section.user_data();
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(&section.w.finish()),
            "98c04c05ac218540a8150086232bce9e8b9099c7632bce9e8b9099c7632bce9e8b9099c740a815023020c8320681881a0684a1221284a0c8320681a0c8321284a02d72028088110141040400"
        );

        // Globales et arbre : le fichier entier, mêmes identifiants que la
        // référence (elle en consomme deux de plus avant le matériau).
        let body = PrcBody {
            name: "Piece A",
            positions: &positions,
            indices: &indices,
            normals: &[],
            colors: &[Some([0.8, 0.2, 0.1, 1.0])],
            triangle_colors: &[],
            visible: true,
            closed: false,
        };
        let sections = sections(&[body], 1.0, 5).unwrap();
        assert_eq!(
            hex(&sections[0]),
            "4be0280b926565f5f5052435f52455345525645445f4154545249425554455f505243496e7465726e616c56657273696f6e80880b931f42cfd02001a520004102339969a119ccb4d08ce65a6a19ccb4d18ce65a6846732d34a8c183080b7d0230520a80a0883a141b39969a0000080ba302308210280b7b0230620c501602000"
        );
        assert_eq!(
            hex(&sections[1]),
            "98404c053780981102555602f68c1ca0d2cac6ca40830720e202010040401014da023043937b7ba4048080080404002000820004ba0210940400"
        );
        assert_eq!(hex(&sections[3]), "994048");
        assert_eq!(hex(&sections[4]), "99c048");
    }

    #[test]
    fn written_file_reads_back() {
        let (positions, indices) = tetra();
        // Deux couleurs sur le premier corps, un second corps caché.
        let bodies = [
            PrcBody {
                name: "Corps",
                positions: &positions,
                indices: &indices,
                normals: &[],
                colors: &[Some([0.8, 0.2, 0.1, 1.0]), Some([0.1, 0.4, 0.9, 0.35])],
                triangle_colors: &[0, 1, 1, 0],
                visible: true,
                closed: true,
            },
            PrcBody {
                name: "Corps",
                positions: &positions,
                indices: &indices,
                normals: &[],
                colors: &[],
                triangle_colors: &[],
                visible: false,
                closed: true,
            },
        ];
        let bytes = write_prc(&bodies, 25.4).unwrap();
        let prc = crate::parse_prc(&bytes).unwrap();
        assert_eq!(prc.read_version, VERSION);
        let mut schema = crate::read_prc_schema(prc.section(0).unwrap()).unwrap();
        schema.version = prc.read_version;
        let styles = crate::read_prc_styles(prc.section(0).unwrap()).unwrap();
        assert_eq!(styles.len(), 3);
        assert_eq!(styles[0], Some([0.8, 0.2, 0.1, 1.0]));
        let second = styles[1].unwrap();
        assert!((second[3] - 0.35).abs() < 0.003 && second[2] == 0.9);
        assert_eq!(styles[2], Some([0.75, 0.75, 0.75, 1.0]));
        let tess = crate::read_prc_meshes_styled(prc.section(2).unwrap()).unwrap();
        assert_eq!(tess.count, 2);
        let first = &tess.meshes[0];
        assert_eq!(first.mesh.positions, positions);
        // Triangles regroupés par couleur : 0 et 3, puis 1 et 2.
        assert_eq!(first.mesh.index_sets[0].values, [0, 2, 1, 1, 2, 3, 0, 1, 3, 0, 3, 2]);
        assert_eq!(first.triangle_styles, [1, 1, 2, 2]);
        assert_eq!(first.face_count, 2);
        assert_eq!(first.corner_normals.len(), 36);
        // Tétraèdre : arêtes vives, chaque coin garde la normale de sa face.
        assert_eq!(&first.corner_normals[..3], [0.0, 0.0, -1.0]);
        let tree = crate::read_prc_tree_exact(prc.section(1).unwrap(), &schema, styles.len(), tess.count).unwrap();
        assert_eq!(tree.resyncs, 0);
        assert_eq!(tree.unit(), Some((25.4, true)));
        let items = &tree.parts[0].items;
        assert_eq!(
            items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            ["Corps", "Corps #2"]
        );
        assert_eq!(
            items.iter().map(|i| i.closed).collect::<Vec<_>>(),
            [Some(true), Some(true)]
        );
        assert_eq!(items[0].style, 0);
        assert_eq!(items[1].style, 3);
        let instances = tree.instances();
        assert_eq!(instances.iter().map(|i| i.visible).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn bodies_without_triangles_are_refused() {
        let body = PrcBody {
            name: "vide",
            positions: &[0.0, 0.0, 0.0],
            indices: &[0, 0, 0],
            normals: &[],
            colors: &[],
            triangle_colors: &[],
            visible: true,
            closed: false,
        };
        assert!(write_prc(&[body], 1.0).is_err());
    }
}
