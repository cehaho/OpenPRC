// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Lecteur minimal d'objets PDF (ISO 32000-1 §7.3, §7.5.7) : objets en
//! clair et flux d'objets compressés, résolution des références. Sert à lire
//! les vues 3D (§13.6.4), rangées le plus souvent dans des flux d'objets.

use std::collections::HashMap;
use std::io::Read;

#[derive(Debug, Clone)]
pub enum Obj {
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u8>),
    Name(String),
    Array(Vec<Obj>),
    Dict(Vec<(String, Obj)>),
    Ref(u32),
}

impl Obj {
    pub fn get(&self, key: &str) -> Option<&Obj> {
        match self {
            Obj::Dict(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Obj::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn name(&self) -> Option<&str> {
        match self {
            Obj::Name(n) => Some(n),
            _ => None,
        }
    }
    pub fn array(&self) -> Option<&[Obj]> {
        match self {
            Obj::Array(a) => Some(a),
            _ => None,
        }
    }
    /// Chaîne texte : UTF-16BE avec BOM, sinon octets latin-1.
    pub fn text(&self) -> Option<String> {
        let Obj::Str(bytes) = self else { return None };
        if bytes.starts_with(&[0xFE, 0xFF]) {
            let units: Vec<u16> = bytes[2..]
                .chunks(2)
                .filter(|c| c.len() == 2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            return Some(String::from_utf16_lossy(&units));
        }
        Some(bytes.iter().map(|b| char::from(*b)).collect())
    }
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_space(&mut self) {
        while self.pos < self.data.len() {
            match self.data[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0 => self.pos += 1,
                b'%' => {
                    while self.pos < self.data.len() && !matches!(self.data[self.pos], b'\r' | b'\n') {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn is_delimiter(b: u8) -> bool {
        matches!(
            b,
            b' ' | b'\t'
                | b'\r'
                | b'\n'
                | 0x0c
                | 0
                | b'('
                | b')'
                | b'<'
                | b'>'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b'/'
                | b'%'
        )
    }

    fn word(&mut self) -> &'a [u8] {
        let start = self.pos;
        while self.pos < self.data.len() && !Self::is_delimiter(self.data[self.pos]) {
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    fn object(&mut self, depth: usize) -> Option<Obj> {
        if depth > 64 {
            return None;
        }
        self.skip_space();
        match self.peek()? {
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                let mut entries = Vec::new();
                loop {
                    self.skip_space();
                    if self.data.get(self.pos..self.pos + 2) == Some(b">>") {
                        self.pos += 2;
                        return Some(Obj::Dict(entries));
                    }
                    let Obj::Name(key) = self.object(depth + 1)? else {
                        return None;
                    };
                    let value = self.object(depth + 1)?;
                    entries.push((key, value));
                }
            }
            b'<' => {
                self.pos += 1;
                let mut digits = Vec::new();
                while let Some(b) = self.peek() {
                    self.pos += 1;
                    if b == b'>' {
                        break;
                    }
                    if b.is_ascii_hexdigit() {
                        digits.push(b);
                    }
                }
                if digits.len() % 2 == 1 {
                    digits.push(b'0');
                }
                let bytes = digits
                    .chunks(2)
                    .filter_map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok())
                    .collect();
                Some(Obj::Str(bytes))
            }
            b'(' => {
                self.pos += 1;
                let mut out = Vec::new();
                let mut level = 1;
                while let Some(b) = self.peek() {
                    self.pos += 1;
                    match b {
                        b'\\' => {
                            let Some(e) = self.peek() else { break };
                            self.pos += 1;
                            match e {
                                b'n' => out.push(b'\n'),
                                b'r' => out.push(b'\r'),
                                b't' => out.push(b'\t'),
                                b'b' => out.push(8),
                                b'f' => out.push(12),
                                b'0'..=b'7' => {
                                    let mut v = u32::from(e - b'0');
                                    for _ in 0..2 {
                                        match self.peek() {
                                            Some(d @ b'0'..=b'7') => {
                                                v = v * 8 + u32::from(d - b'0');
                                                self.pos += 1;
                                            }
                                            _ => break,
                                        }
                                    }
                                    out.push(v as u8);
                                }
                                b'\r' | b'\n' => {}
                                other => out.push(other),
                            }
                        }
                        b'(' => {
                            level += 1;
                            out.push(b);
                        }
                        b')' => {
                            level -= 1;
                            if level == 0 {
                                break;
                            }
                            out.push(b);
                        }
                        _ => out.push(b),
                    }
                }
                Some(Obj::Str(out))
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    if self.peek()? == b']' {
                        self.pos += 1;
                        return Some(Obj::Array(items));
                    }
                    items.push(self.object(depth + 1)?);
                }
            }
            b'/' => {
                self.pos += 1;
                let raw = self.word();
                let mut name = Vec::with_capacity(raw.len());
                let mut i = 0;
                while i < raw.len() {
                    if raw[i] == b'#' && i + 2 < raw.len() + 1 {
                        if let Some(v) = raw
                            .get(i + 1..i + 3)
                            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())
                        {
                            name.push(v);
                            i += 3;
                            continue;
                        }
                    }
                    name.push(raw[i]);
                    i += 1;
                }
                Some(Obj::Name(String::from_utf8_lossy(&name).into_owned()))
            }
            _ => {
                let word = self.word();
                match word {
                    b"true" => Some(Obj::Bool(true)),
                    b"false" => Some(Obj::Bool(false)),
                    b"null" => Some(Obj::Null),
                    b"" => None,
                    _ => {
                        let first: f64 = std::str::from_utf8(word).ok()?.parse().ok()?;
                        // Référence « n g R ».
                        let save = self.pos;
                        if word.iter().all(u8::is_ascii_digit) {
                            self.skip_space();
                            let generation = self.word();
                            if !generation.is_empty() && generation.iter().all(u8::is_ascii_digit) {
                                self.skip_space();
                                if self.word() == b"R" {
                                    return Some(Obj::Ref(first as u32));
                                }
                            }
                        }
                        self.pos = save;
                        Some(Obj::Num(first))
                    }
                }
            }
        }
    }
}

/// Objets du document par numéro (la dernière définition l'emporte, les
/// objets des flux d'objets ne remplacent pas un objet en clair).
pub struct PdfObjects {
    objects: HashMap<u32, Obj>,
    /// Numéros dans l'ordre du fichier, pour les recherches par type.
    order: Vec<u32>,
    /// Début de chaque objet en clair dans le fichier (numéro, octet), trié.
    offsets: Vec<(usize, u32)>,
    /// Données (début, fin) dans le fichier des objets en clair qui sont des
    /// flux, définition la plus récente.
    stream_ranges: HashMap<u32, (usize, usize)>,
}

/// Objet lu à `pos` : l'objet et la position qui le suit.
pub(crate) fn object_at_pos(data: &[u8], pos: usize) -> Option<(Obj, usize)> {
    let mut p = Parser { data, pos };
    let obj = p.object(0)?;
    Some((obj, p.pos))
}

/// Objet indirect « n g obj … » qui commence à `pos` (espaces permis
/// avant) : numéro et objet.
pub(crate) fn indirect_at(data: &[u8], pos: usize) -> Option<(u32, Obj)> {
    let mut p = Parser { data, pos };
    p.skip_space();
    let number = std::str::from_utf8(p.word()).ok()?.parse().ok()?;
    p.skip_space();
    let generation = p.word();
    p.skip_space();
    if generation.is_empty() || !generation.iter().all(u8::is_ascii_digit) || p.word() != b"obj" {
        return None;
    }
    Some((number, p.object(0)?))
}

/// Plus grand flux décompressé accepté : borne les bombes zlib (un flux de
/// quelques Mo peut se déplier en dizaines de Go).
pub(crate) const MAX_INFLATED: u64 = 1 << 30;

/// Décompresse un flux zlib (FlateDecode). `None` s'il est invalide ou s'il
/// dépasse `MAX_INFLATED`.
pub(crate) fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data)
        .take(MAX_INFLATED + 1)
        .read_to_end(&mut out)
        .ok()?;
    if out.len() as u64 > MAX_INFLATED {
        log::warn!("flux zlib refusé : plus de {MAX_INFLATED} octets décompressés");
        return None;
    }
    Some(out)
}

impl PdfObjects {
    pub fn parse(raw: &[u8]) -> Self {
        let mut objects = HashMap::new();
        let mut order = Vec::new();
        let mut offsets = Vec::new();
        let mut stream_ranges = HashMap::new();
        let mut streams: Vec<(Obj, Vec<u8>)> = Vec::new();
        let mut i = 0;
        while i + 6 < raw.len() {
            // « n g obj » en début de ligne ou après un séparateur.
            if raw[i].is_ascii_digit() && (i == 0 || Parser::is_delimiter(raw[i - 1])) {
                let mut p = Parser { data: raw, pos: i };
                let number = p.word();
                p.skip_space();
                let generation = p.word();
                p.skip_space();
                let keyword = p.word();
                if keyword == b"obj" && !generation.is_empty() && generation.iter().all(u8::is_ascii_digit) {
                    if let Some(n) = std::str::from_utf8(number).ok().and_then(|s| s.parse::<u32>().ok()) {
                        offsets.push((i, n));
                        if let Some(obj) = p.object(0) {
                            p.skip_space();
                            if raw[p.pos..].starts_with(b"stream") {
                                let mut start = p.pos + 6;
                                if raw.get(start) == Some(&b'\r') {
                                    start += 1;
                                }
                                if raw.get(start) == Some(&b'\n') {
                                    start += 1;
                                }
                                let length = obj.get("Length").and_then(Obj::num).map(|l| l as usize);
                                let end = match length {
                                    // `start <= raw.len()` : pas de débordement sur un /Length énorme.
                                    Some(l) if l <= raw.len() - start => start + l,
                                    _ => raw[start..]
                                        .windows(9)
                                        .position(|w| w == b"endstream")
                                        .map(|e| start + e)
                                        .unwrap_or(raw.len()),
                                };
                                if obj.get("Type").and_then(Obj::name) == Some("ObjStm") {
                                    streams.push((obj.clone(), raw[start..end].to_vec()));
                                }
                                stream_ranges.insert(n, (start, end));
                                i = end;
                            } else {
                                stream_ranges.remove(&n);
                                i = p.pos;
                            }
                            if !objects.contains_key(&n) {
                                order.push(n);
                            }
                            objects.insert(n, obj);
                            continue;
                        }
                    }
                }
            }
            i += 1;
        }
        // Flux d'objets : en-tête de paires (numéro, décalage), puis objets
        // à partir de /First.
        for (dict, data) in streams {
            let flate = dict.get("Filter").and_then(Obj::name) == Some("FlateDecode");
            let Some(data) = (if flate { inflate(&data) } else { Some(data) }) else {
                continue;
            };
            let count = dict.get("N").and_then(Obj::num).unwrap_or(0.0) as usize;
            let first = dict.get("First").and_then(Obj::num).unwrap_or(0.0) as usize;
            let mut header = Parser { data: &data, pos: 0 };
            // Une paire occupe au moins 4 octets (« n o ») : /N ne peut
            // pas réserver plus que le flux n'en contient.
            let mut entries = Vec::with_capacity(count.min(data.len() / 4));
            for _ in 0..count {
                let (Some(Obj::Num(n)), Some(Obj::Num(offset))) = (header.object(0), header.object(0)) else {
                    break;
                };
                entries.push((n as u32, offset as usize));
            }
            for (n, offset) in entries {
                if objects.contains_key(&n) {
                    continue;
                }
                let mut p = Parser {
                    data: &data,
                    // Hors du flux : `object` ne lit rien.
                    pos: first.saturating_add(offset),
                };
                if let Some(obj) = p.object(0) {
                    order.push(n);
                    objects.insert(n, obj);
                }
            }
        }
        offsets.sort_unstable();
        PdfObjects {
            objects,
            order,
            offsets,
            stream_ranges,
        }
    }

    /// Objet numéro `n` (définition la plus récente).
    pub fn object(&self, n: u32) -> Option<&Obj> {
        self.objects.get(&n)
    }

    /// Données du flux en clair numéro `n` de `raw` (le fichier analysé),
    /// décompressées s'il est en FlateDecode ; `None` pour un autre filtre.
    pub fn stream_data(&self, raw: &[u8], n: u32) -> Option<Vec<u8>> {
        let &(start, end) = self.stream_ranges.get(&n)?;
        let data = raw.get(start..end)?;
        match self.objects.get(&n)?.get("Filter") {
            None => Some(data.to_vec()),
            Some(Obj::Name(name)) if name == "FlateDecode" => inflate(data),
            Some(_) => None,
        }
    }

    /// Numéro de l'objet en clair qui contient l'octet `offset` du fichier.
    pub fn object_at(&self, offset: usize) -> Option<u32> {
        let k = self.offsets.partition_point(|(start, _)| *start <= offset);
        k.checked_sub(1).map(|k| self.offsets[k].1)
    }

    /// Suit une référence (jusqu'à 16 niveaux).
    pub fn resolve<'s>(&'s self, mut obj: &'s Obj) -> &'s Obj {
        for _ in 0..16 {
            match obj {
                Obj::Ref(n) => match self.objects.get(n) {
                    Some(target) => obj = target,
                    None => return &Obj::Null,
                },
                _ => return obj,
            }
        }
        &Obj::Null
    }

    pub fn get<'s>(&'s self, dict: &'s Obj, key: &str) -> Option<&'s Obj> {
        dict.get(key).map(|v| self.resolve(v))
    }

    /// Dictionnaires dont `/Type` (ou `/Subtype` si `subtype`) vaut `kind`,
    /// dans l'ordre du fichier.
    pub fn of_type(&self, key: &str, kind: &str) -> Vec<&Obj> {
        self.order
            .iter()
            .filter_map(|n| self.objects.get(n))
            .filter(|o| o.get(key).and_then(Obj::name) == Some(kind))
            .collect()
    }
}

/// Vue 3D enregistrée dans le PDF (ISO 32000-1 §13.6.4).
#[derive(Debug, Clone)]
pub struct View3D {
    pub name: String,
    /// Caméra → monde : axes X, Y, Z de la caméra puis position (en colonnes).
    /// La caméra regarde selon +Z, Y vers le haut.
    pub c2w: [f64; 12],
    /// Distance de la caméra au centre de rotation.
    pub co: f64,
    /// Perspective : angle de champ (degrés) ; `None` : orthographique.
    pub fov: Option<f64>,
    /// Échelle orthographique (`/OS`), si donnée.
    pub ortho_scale: Option<f64>,
    pub background: Option<[f32; 3]>,
    /// États de nœuds de la vue (`/NA`, ISO 32000 §13.6.4.4) ; `/NR` :
    /// les nœuds non listés reprennent leur état initial.
    pub nodes: Vec<ViewNode>,
    pub node_reset: bool,
    /// Coupes (`/SA`).
    pub sections: Vec<CrossSection>,
}

/// Coupe d'une vue (ISO 32000 §13.6.4.7) : plan passant par `center`, de
/// normale `normal` ; la partie du modèle du côté de la normale est ôtée.
#[derive(Debug, Clone)]
pub struct CrossSection {
    pub center: [f64; 3],
    pub normal: [f64; 3],
    /// Courbe d'intersection affichée (`/IV`) et sa couleur (`/IC`).
    pub intersection_visible: bool,
    pub intersection_color: Option<[f32; 3]>,
}

/// Normale du plan de coupe : `/O` donne trois valeurs dont une nulle ; le
/// plan est d'abord perpendiculaire à l'axe de la valeur nulle, puis tourné
/// des angles donnés (degrés) autour des autres axes, dans l'ordre X, Y, Z.
/// Défaut [null 0 0].
fn section_normal(orientation: &[Option<f64>]) -> Option<[f64; 3]> {
    let values: Vec<Option<f64>> = if orientation.len() == 3 {
        orientation.to_vec()
    } else {
        vec![None, Some(0.0), Some(0.0)]
    };
    if values.iter().filter(|v| v.is_none()).count() != 1 {
        return None;
    }
    let mut n = [0.0; 3];
    n[values.iter().position(|v| v.is_none())?] = 1.0;
    for (axis, angle) in values.iter().enumerate() {
        let Some(angle) = angle else { continue };
        let (s, c) = angle.to_radians().sin_cos();
        let (i, j) = match axis {
            0 => (1, 2),
            1 => (2, 0),
            _ => (0, 1),
        };
        let (a, b) = (n[i], n[j]);
        n[i] = c * a - s * b;
        n[j] = s * a + c * b;
    }
    Some(n)
}

fn read_section(objects: &PdfObjects, section: &Obj) -> Option<CrossSection> {
    let numbers = |key: &str| -> Vec<Option<f64>> {
        objects
            .get(section, key)
            .and_then(Obj::array)
            .map(|a| a.iter().map(|x| objects.resolve(x).num()).collect())
            .unwrap_or_default()
    };
    let c = numbers("C");
    let center = if c.len() == 3 { [c[0]?, c[1]?, c[2]?] } else { [0.0; 3] };
    let normal = section_normal(&numbers("O"))?;
    let intersection_visible = matches!(objects.get(section, "IV"), Some(Obj::Bool(true)));
    // Couleur /IC : [/DeviceRGB r g b].
    let ic = numbers("IC");
    let intersection_color = (ic.len() == 4)
        .then(|| Some([ic[1]? as f32, ic[2]? as f32, ic[3]? as f32]))
        .flatten();
    Some(CrossSection {
        center,
        normal,
        intersection_visible,
        intersection_color,
    })
}

/// État d'un nœud dans une vue : nom (`/N`), visibilité (`/V`), opacité
/// (`/O`).
#[derive(Debug, Clone)]
pub struct ViewNode {
    pub name: String,
    pub visible: Option<bool>,
    pub opacity: Option<f64>,
    /// Position du nœud par rapport à son parent (`/M`, 12 valeurs en
    /// colonnes comme `/C2W`).
    pub matrix: Option<[f64; 12]>,
}

fn read_view(objects: &PdfObjects, view: &Obj) -> Option<View3D> {
    let c2w_values: Vec<f64> = objects
        .get(view, "C2W")?
        .array()?
        .iter()
        .filter_map(|v| objects.resolve(v).num())
        .collect();
    if c2w_values.len() != 12 || c2w_values.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut c2w = [0.0; 12];
    c2w.copy_from_slice(&c2w_values);
    let name = objects
        .get(view, "XN")
        .and_then(Obj::text)
        .or_else(|| objects.get(view, "IN").and_then(Obj::text))
        .unwrap_or_default();
    let co = objects.get(view, "CO").and_then(Obj::num).unwrap_or(0.0);
    let projection = objects.get(view, "P");
    let subtype = projection.and_then(|p| objects.get(p, "Subtype")).and_then(Obj::name);
    let fov = if subtype == Some("P") {
        projection
            .and_then(|p| objects.get(p, "FOV"))
            .and_then(Obj::num)
            .or(Some(30.0))
    } else {
        None
    };
    let ortho_scale = projection.and_then(|p| objects.get(p, "OS")).and_then(Obj::num);
    let background = objects
        .get(view, "BG")
        .and_then(|bg| objects.get(bg, "C"))
        .and_then(Obj::array)
        .and_then(|c| {
            let v: Vec<f32> = c
                .iter()
                .filter_map(|x| objects.resolve(x).num())
                .map(|x| x as f32)
                .collect();
            (v.len() == 3).then(|| [v[0], v[1], v[2]])
        });
    let nodes = objects
        .get(view, "NA")
        .and_then(Obj::array)
        .map(|list| {
            list.iter()
                .map(|n| objects.resolve(n))
                .filter_map(|n| {
                    let name = objects.get(n, "N").and_then(Obj::text)?;
                    let visible = match objects.get(n, "V") {
                        Some(Obj::Bool(b)) => Some(*b),
                        _ => None,
                    };
                    let opacity = objects.get(n, "O").and_then(Obj::num);
                    let matrix = objects.get(n, "M").and_then(Obj::array).and_then(|m| {
                        let v: Vec<f64> = m.iter().filter_map(|x| objects.resolve(x).num()).collect();
                        (v.len() >= 12 && v.iter().all(|x| x.is_finite())).then(|| {
                            let mut out = [0.0; 12];
                            out.copy_from_slice(&v[..12]);
                            out
                        })
                    });
                    Some(ViewNode {
                        name,
                        visible,
                        opacity,
                        matrix,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let node_reset = !matches!(objects.get(view, "NR"), Some(Obj::Bool(false)));
    let sections = objects
        .get(view, "SA")
        .and_then(Obj::array)
        .map(|list| {
            list.iter()
                .filter_map(|s| read_section(objects, objects.resolve(s)))
                .collect()
        })
        .unwrap_or_default();
    Some(View3D {
        name,
        c2w,
        co,
        fov,
        ortho_scale,
        background,
        nodes,
        node_reset,
        sections,
    })
}

/// Annotation 3D du document : son nom (`/Contents`, sinon `/NM`, sinon
/// `/T`) et l'indice de son flux 3D (`/3DD`) parmi les flux trouvés par
/// balayage (`stream_offsets` : leurs octets dans le fichier).
#[derive(Debug, Clone)]
pub struct Annotation3D {
    pub name: String,
    pub stream: Option<usize>,
}

/// Annotations 3D du document, dans l'ordre du fichier.
pub fn annotations_3d(raw: &[u8], stream_offsets: &[usize]) -> Vec<Annotation3D> {
    let objects = PdfObjects::parse(raw);
    let stream_objects: Vec<Option<u32>> = stream_offsets.iter().map(|o| objects.object_at(*o)).collect();
    objects
        .of_type("Subtype", "3D")
        .into_iter()
        .filter(|o| o.get("3DD").is_some())
        .map(|o| {
            let name = ["Contents", "NM", "T"]
                .iter()
                .find_map(|k| objects.get(o, k).and_then(Obj::text))
                .unwrap_or_default();
            let stream = match o.get("3DD") {
                Some(Obj::Ref(n)) => stream_objects.iter().position(|s| *s == Some(*n)),
                _ => None,
            };
            Annotation3D { name, stream }
        })
        .collect()
}

/// Vues de la première annotation 3D : voir `views_3d_of`.
pub fn views_3d(raw: &[u8]) -> (Vec<View3D>, Option<usize>) {
    views_3d_of(raw, 0)
}

/// Vues de l'annotation 3D d'indice `annotation` (tableau `/VA` de son flux
/// `/3DD`), à défaut toutes les `/3DView` du document ; et l'indice de la vue
/// par défaut (`/3DV` de l'annotation, sinon `/DV` du flux, sinon la
/// première).
pub fn views_3d_of(raw: &[u8], annotation: usize) -> (Vec<View3D>, Option<usize>) {
    let objects = PdfObjects::parse(raw);
    let annotation = objects
        .of_type("Subtype", "3D")
        .into_iter()
        .filter(|o| o.get("3DD").is_some())
        .nth(annotation);
    let stream = annotation.and_then(|a| objects.get(a, "3DD"));
    let listed: Vec<&Obj> = stream
        .and_then(|s| objects.get(s, "VA"))
        .and_then(Obj::array)
        .map(|a| a.iter().map(|v| objects.resolve(v)).collect())
        .unwrap_or_default();
    let candidates = if listed.is_empty() {
        objects.of_type("Type", "3DView")
    } else {
        listed
    };
    let mut views = Vec::new();
    let mut sources = Vec::new();
    for view in candidates {
        if let Some(v) = read_view(&objects, view) {
            views.push(v);
            sources.push(view as *const Obj);
        }
    }
    if views.is_empty() {
        return (views, None);
    }
    // Vue par défaut : dictionnaire, indice, nom externe ou « F »/« L ».
    let spec = annotation
        .and_then(|a| a.get("3DV"))
        .or_else(|| stream.and_then(|s| s.get("DV")));
    let default = match spec {
        Some(Obj::Num(i)) => Some(*i as usize).filter(|i| *i < views.len()),
        Some(Obj::Name(n)) if n == "L" => Some(views.len() - 1),
        Some(Obj::Name(n)) if n == "F" || n == "D" => Some(0),
        Some(Obj::Str(_)) => {
            let wanted = spec.and_then(Obj::text).unwrap_or_default();
            views.iter().position(|v| v.name == wanted)
        }
        Some(other) => {
            let target = objects.resolve(other) as *const Obj;
            sources.iter().position(|s| *s == target).or_else(|| {
                // Dictionnaire de vue direct dans l'annotation : la vue de la
                // liste identique (nom et caméra), sinon une vue de plus.
                read_view(&objects, objects.resolve(other)).map(|v| {
                    match views.iter().position(|w| w.name == v.name && w.c2w == v.c2w) {
                        Some(same) => same,
                        None => {
                            views.push(v);
                            views.len() - 1
                        }
                    }
                })
            })
        }
        None => Some(0),
    };
    (views, default.or(Some(0)))
}
