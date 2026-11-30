// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Extraction des flux 3D (`/Type /3D`, sous-type `/PRC` ou `/U3D`) depuis les bruts du PDF.
//!
//! Un PDF 3D range le modèle dans un objet `<</... /Length N /Type /3D /Subtype /PRC ...>>stream`.
//! On localise ces objets, lit `/Length N`, puis extrait les N octets après le mot-clé `stream`.

#[derive(Debug, Clone)]
pub struct Stream3DFound {
    pub index: i32,
    pub data: Vec<u8>,
    pub offset: usize,
}

/// Trouve tous les flux 3D du document, dans l'ordre du fichier.
pub fn find_streams(raw: &[u8]) -> Vec<Stream3DFound> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 < raw.len() {
        if is_3d_type(raw, i) {
            if let Some(s) = extract_one(raw, i) {
                out.push(s);
            }
            i += 8;
        } else {
            i += 1;
        }
    }
    let n = out.len() as i32;
    for (k, s) in out.iter_mut().enumerate() {
        s.index = k as i32;
    }
    log::info!("flux 3D trouvés : {n}");
    out
}

/// Est-ce un dictionnaire de flux 3D `/Type /3D` (ou `/Type/3D`) ?
/// On exige un **non-lettre** après `/3D` pour exclure `/3DView`, `/3DModel`,
/// `/3DLightingScheme`, `/3DRenderMode`, `/3DAnimationStyle` (mêmes préfixes).
fn is_3d_type(raw: &[u8], i: usize) -> bool {
    let l = if starts_with(raw, i, b"/Type /3D") {
        b"/Type /3D".len()
    } else if starts_with(raw, i, b"/Type/3D") {
        b"/Type/3D".len()
    } else {
        return false;
    };
    match raw.get(i + l) {
        None => true,
        Some(&c) => !(c as char).is_ascii_alphabetic(),
    }
}

fn starts_with(hay: &[u8], at: usize, needle: &[u8]) -> bool {
    hay.get(at..at + needle.len()) == Some(needle)
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

fn rfind_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .rev()
        .find(|&i| &hay[i..i + needle.len()] == needle)
}

/// À partir de la position du `/Type /3D`, remonte au début du dictionnaire, lit `/Length`,
/// puis extrait le stream qui suit `>>stream`.
fn extract_one(raw: &[u8], type_pos: usize) -> Option<Stream3DFound> {
    // Début du dictionnaire `<<` avant /Type /3D.
    let dict_start = rfind_bytes(&raw[..type_pos], b"<<")?;
    // Fin du dictionnaire `>>` après /Type /3D.
    let dict_end = find_bytes(&raw[type_pos..], b">>")? + type_pos;
    let dict = &raw[dict_start..dict_end + 2];

    // /Length N — peut être un littéral, ou une réf indirecte `/Length N 0 R`.
    let len = parse_length(dict);

    // Le mot-clé `stream` vient juste après `>>`.
    let stream_kw = find_bytes(&raw[dict_end..], b"stream")? + dict_end;
    let after = stream_kw + b"stream".len();
    // Sauter le EOL après `stream` (\r\n ou \n).
    let data_start = if raw.get(after) == Some(&b'\r') {
        after + 2
    } else if raw.get(after) == Some(&b'\n') {
        after + 1
    } else {
        after
    };

    // Longueur : `/Length` littéral si fiable, sinon balayage jusqu'à `endstream`
    // (gère `/Length N 0 R` indirect, `/Length` absent, ou longueur incohérente).
    let compressed = match len {
        Some(l) if l > 0 && data_start.checked_add(l).is_some_and(|end| end <= raw.len()) => {
            &raw[data_start..data_start + l]
        }
        _ => {
            log::info!(
                "flux 3D : /Length non fiable (littéral {}), on balaye jusqu'à endstream",
                len.unwrap_or(0)
            );
            let end = find_bytes(raw.get(data_start..)?, b"endstream")? + data_start;
            let mut e2 = end;
            // Retirer l'EOL unique avant `endstream` (pas partie aux données).
            if raw.get(e2.checked_sub(1)?) == Some(&b'\r') {
                e2 -= 1;
            }
            if raw.get(e2.checked_sub(1)?) == Some(&b'\n') {
                e2 -= 1;
            }
            if e2 < data_start {
                return None;
            }
            &raw[data_start..e2]
        }
    };
    // Les flux PRC et U3D sont souvent compressés en FlateDecode (zlib) : décompressés ici,
    // le lecteur voit leur en-tête (`PRC`, `U3D\0`) et non des octets zlib (0x78 0x9c).
    let data = if has_flatedecode(dict) || compressed.first() == Some(&0x78) {
        match inflate(compressed) {
            Some(d) => {
                log::info!(
                    "flux 3D décompressé (FlateDecode) : {} → {} o",
                    compressed.len(),
                    d.len()
                );
                d
            }
            None => compressed.to_vec(),
        }
    } else {
        compressed.to_vec()
    };
    Some(Stream3DFound {
        index: 0,
        data,
        offset: data_start,
    })
}

/// Le dictionnaire porte-t-il `/Filter` avec `FlateDecode` (ou l'abrégé `/Fl`) ?
fn has_flatedecode(dict: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(dict) else {
        return false;
    };
    let Some(p) = s.find("/Filter") else {
        return false;
    };
    let window: String = s[p + 7..].chars().take(40).collect();
    window.contains("/Fl")
}

/// Décompresse un stream zlib (FlateDecode), borné. `None` si ça échoue ou
/// si le résultat est vide.
fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    crate::pdfobj::inflate(data).filter(|out| !out.is_empty())
}

/// Extrait la valeur littérale de `/Length N`. Renvoie `None` si c'est une
/// réf indirecte (`/Length N 0 R`) — le stream sera alors borné par `endstream`.
fn parse_length(dict: &[u8]) -> Option<usize> {
    let s = std::str::from_utf8(dict).ok()?;
    let p = s.find("/Length")?;
    let rest = s[p + "/Length".len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let n: usize = digits.parse().ok()?;
    // `/Length 12 0 R` : après le nombre, on a `<gen> R` → réf indirecte.
    // (`R` peut être collé à `>>` : `...0 R>>`).
    let after = rest[digits.len()..].trim_start();
    let toks: Vec<&str> = after.split_whitespace().take(2).collect();
    if toks.len() == 2 && toks[0].chars().all(|c| c.is_ascii_digit()) && toks[1].starts_with('R') {
        return None;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_prc_stream() {
        let raw: Vec<u8> = b"<</AN 1 0 R/Length 4/Subtype/PRC/Type/3D/VA 2 0 R>>stream\nPRC\x00\xff\x00taille".to_vec();
        let streams = find_streams(&raw);
        assert_eq!(streams.len(), 1);
        assert_eq!(&streams[0].data[..4], b"PRC\x00");
    }

    #[test]
    fn finds_and_inflates_flatedecode_prc() {
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(b"PRC-HELLO-WORLD").unwrap();
        let comp = enc.finish().unwrap();
        let raw: Vec<u8> = format!(
            "<< /Subtype /PRC /Type /3D /Length {} /Filter /FlateDecode >>stream\n",
            comp.len()
        )
        .bytes()
        .chain(comp)
        .collect();
        let streams = find_streams(&raw);
        assert_eq!(streams.len(), 1);
        assert_eq!(&streams[0].data, b"PRC-HELLO-WORLD");
    }

    #[test]
    fn extracts_with_indirect_length() {
        // `/Length 5 0 R` (réf indirecte) : parse_length renvoie None, on borne
        // le stream par `endstream` (l'EOL final est retiré des données).
        let raw: Vec<u8> = b"<</Subtype /PRC /Type /3D /Length 5 0 R>>stream\nPRC\x00DATA\nendstream".to_vec();
        let streams = find_streams(&raw);
        assert_eq!(streams.len(), 1);
        assert_eq!(&streams[0].data, b"PRC\x00DATA");
    }

    #[test]
    fn literal_length_still_works() {
        // `/Length` littéral : on lit N octets, sans balayage endstream.
        let raw: Vec<u8> = b"<</Subtype /PRC /Type /3D /Length 8>>stream\nPRC\x00DATA\nendstream".to_vec();
        let streams = find_streams(&raw);
        assert_eq!(streams.len(), 1);
        assert_eq!(&streams[0].data, b"PRC\x00DATA");
    }
}
