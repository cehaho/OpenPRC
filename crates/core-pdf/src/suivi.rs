// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Suivi des traitements rangé dans le PDF lui-même, par mise à jour
//! incrémentale (ISO 32000-1 §7.5.6) : le fichier d'origine est recopié
//! octet pour octet, puis suivi d'un flux qui porte les données, du
//! catalogue réécrit avec la clé `/PDF3DSuivi` qui renvoie à ce flux, et
//! d'une nouvelle section de références. Les autres lecteurs PDF ignorent
//! cette clé : le document s'affiche comme avant.
//!
//! Limite : le catalogue est réécrit avec des références de génération 0,
//! le cas de presque tous les fichiers (les générations non nulles ne
//! viennent que d'objets supprimés puis réutilisés).

use crate::pdfobj::{indirect_at, object_at_pos, Obj, PdfObjects};

/// Clé du catalogue qui renvoie au flux du suivi.
pub const KEY: &str = "PDF3DSuivi";

/// Dernière section de références du fichier : ce qu'une mise à jour doit
/// reprendre.
struct Trailer {
    /// Position de la section (cible de `/Prev`).
    at: usize,
    root: u32,
    size: u32,
    info: Option<Obj>,
    id: Option<Obj>,
    /// Section en flux (`/Type /XRef`, PDF 1.5) plutôt qu'en table.
    stream: bool,
    encrypted: bool,
}

fn trailer(raw: &[u8]) -> Result<Trailer, String> {
    let tail = raw.len().saturating_sub(4096);
    let mark = raw[tail..]
        .windows(9)
        .rposition(|w| w == b"startxref")
        .map(|k| tail + k + 9)
        .ok_or("startxref introuvable")?;
    let (Obj::Num(at), _) = object_at_pos(raw, mark).ok_or("startxref illisible")? else {
        return Err("startxref illisible".into());
    };
    let at = at as usize;
    let section = raw.get(at..).ok_or("startxref hors du fichier")?;
    let (dict, stream) = if section.starts_with(b"xref") {
        let k = section
            .windows(7)
            .position(|w| w == b"trailer")
            .ok_or("trailer introuvable")?;
        let (dict, _) = object_at_pos(raw, at + k + 7).ok_or("trailer illisible")?;
        (dict, false)
    } else {
        let (_, dict) = indirect_at(raw, at).ok_or("section de références illisible")?;
        if dict.get("Type").and_then(Obj::name) != Some("XRef") {
            return Err("section de références illisible".into());
        }
        (dict, true)
    };
    let Some(Obj::Ref(root)) = dict.get("Root") else {
        return Err("catalogue absent du trailer".into());
    };
    let size = dict.get("Size").and_then(Obj::num).ok_or("taille absente du trailer")? as u32;
    Ok(Trailer {
        at,
        root: *root,
        size,
        info: dict.get("Info").cloned(),
        id: dict.get("ID").cloned(),
        stream,
        encrypted: dict.get("Encrypt").is_some(),
    })
}

/// Données du suivi rangées dans le PDF, s'il y en a.
pub fn read(raw: &[u8]) -> Option<Vec<u8>> {
    let root = trailer(raw).ok()?.root;
    let objects = PdfObjects::parse(raw);
    let Some(Obj::Ref(n)) = objects.object(root)?.get(KEY) else {
        return None;
    };
    objects.stream_data(raw, *n)
}

/// Copie de `raw` qui porte `data` comme suivi (un suivi déjà présent est
/// remplacé). Refuse un PDF chiffré : les données n'y seraient pas lisibles.
pub fn write(raw: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let t = trailer(raw)?;
    if t.encrypted {
        return Err("PDF chiffré : le suivi ne peut pas y être enregistré".into());
    }
    let objects = PdfObjects::parse(raw);
    let Some(Obj::Dict(entries)) = objects.object(t.root) else {
        return Err("catalogue introuvable".into());
    };
    let data_n = t.size;
    let mut catalog: Vec<(String, Obj)> = entries.iter().filter(|(k, _)| k != KEY).cloned().collect();
    catalog.push((KEY.into(), Obj::Ref(data_n)));

    let mut out = raw.to_vec();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    let data_at = out.len();
    out.extend_from_slice(format!("{data_n} 0 obj\n<< /Length {} >>\nstream\n", data.len()).as_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    let root_at = out.len();
    out.extend_from_slice(format!("{} 0 obj\n", t.root).as_bytes());
    write_obj(&mut out, &Obj::Dict(catalog));
    out.extend_from_slice(b"\nendobj\n");

    // Entrées communes du nouveau trailer.
    let mut dict = Vec::new();
    let common = |dict: &mut Vec<(String, Obj)>, size: u32| {
        dict.push(("Size".into(), Obj::Num(f64::from(size))));
        dict.push(("Root".into(), Obj::Ref(t.root)));
        dict.push(("Prev".into(), Obj::Num(t.at as f64)));
        if let Some(info) = &t.info {
            dict.push(("Info".into(), info.clone()));
        }
        if let Some(id) = &t.id {
            dict.push(("ID".into(), id.clone()));
        }
    };
    let xref_at = out.len();
    if t.stream {
        // Section en flux : entrées de 7 octets (type 1, position sur 4,
        // génération sur 2), une sous-section par objet, dans l'ordre.
        let xref_n = data_n + 1;
        let mut rows = [(t.root, root_at), (data_n, data_at), (xref_n, xref_at)];
        rows.sort_unstable();
        let mut index = Vec::new();
        let mut entries = Vec::new();
        for (n, at) in rows {
            let at = u32::try_from(at).map_err(|_| "PDF trop gros pour une section en flux")?;
            index.extend([Obj::Num(f64::from(n)), Obj::Num(1.0)]);
            entries.push(1);
            entries.extend_from_slice(&at.to_be_bytes());
            entries.extend_from_slice(&[0, 0]);
        }
        dict.push(("Type".into(), Obj::Name("XRef".into())));
        common(&mut dict, xref_n + 1);
        dict.push(("Index".into(), Obj::Array(index)));
        dict.push((
            "W".into(),
            Obj::Array(vec![Obj::Num(1.0), Obj::Num(4.0), Obj::Num(2.0)]),
        ));
        dict.push(("Length".into(), Obj::Num(entries.len() as f64)));
        out.extend_from_slice(format!("{xref_n} 0 obj\n").as_bytes());
        write_obj(&mut out, &Obj::Dict(dict));
        out.extend_from_slice(b"\nstream\n");
        out.extend_from_slice(&entries);
        out.extend_from_slice(b"\nendstream\nendobj\n");
    } else {
        let mut rows = [(t.root, root_at), (data_n, data_at)];
        rows.sort_unstable();
        out.extend_from_slice(b"xref\n");
        for (n, at) in rows {
            // Entrée de 20 octets exactement.
            out.extend_from_slice(format!("{n} 1\n{at:010} 00000 n \n").as_bytes());
        }
        common(&mut dict, data_n + 1);
        out.extend_from_slice(b"trailer\n");
        write_obj(&mut out, &Obj::Dict(dict));
        out.push(b'\n');
    }
    out.extend_from_slice(format!("startxref\n{xref_at}\n%%EOF\n").as_bytes());
    Ok(out)
}

/// Objet en syntaxe PDF : chaînes en hexadécimal, noms échappés en #xx.
fn write_obj(out: &mut Vec<u8>, obj: &Obj) {
    match obj {
        Obj::Null => out.extend_from_slice(b"null"),
        Obj::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Obj::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => out.extend_from_slice(format!("{}", *n as i64).as_bytes()),
        Obj::Num(n) => {
            // Pas d'exposant en PDF : décimales fixes, zéros de fin retirés.
            let text = format!("{n:.10}");
            out.extend_from_slice(text.trim_end_matches('0').trim_end_matches('.').as_bytes());
        }
        Obj::Str(bytes) => {
            out.push(b'<');
            for b in bytes {
                out.extend_from_slice(format!("{b:02X}").as_bytes());
            }
            out.push(b'>');
        }
        Obj::Name(name) => {
            out.push(b'/');
            for &b in name.as_bytes() {
                let plain = b.is_ascii_graphic() && !b"()<>[]{}/%#".contains(&b);
                if plain {
                    out.push(b);
                } else {
                    out.extend_from_slice(format!("#{b:02X}").as_bytes());
                }
            }
        }
        Obj::Array(items) => {
            out.push(b'[');
            for (k, item) in items.iter().enumerate() {
                if k > 0 {
                    out.push(b' ');
                }
                write_obj(out, item);
            }
            out.push(b']');
        }
        Obj::Dict(entries) => {
            out.extend_from_slice(b"<<");
            for (key, value) in entries {
                write_obj(out, &Obj::Name(key.clone()));
                out.push(b' ');
                write_obj(out, value);
            }
            out.extend_from_slice(b">>");
        }
        Obj::Ref(n) => out.extend_from_slice(format!("{n} 0 R").as_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PDF minimal à table de références classique.
    fn classic_pdf() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R /Lang (fr) >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595.5 842] >>",
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (k, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", k + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n");
        for at in offsets {
            out.extend_from_slice(format!("{at:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size 4 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        out
    }

    #[test]
    fn classic_round_trip_keeps_original_and_catalog() {
        let raw = classic_pdf();
        assert_eq!(read(&raw), None);
        let saved = write(&raw, br#"{"batches":[]}"#).unwrap();
        assert!(saved.starts_with(&raw), "le fichier d'origine doit rester intact");
        assert_eq!(read(&saved).as_deref(), Some(&br#"{"batches":[]}"#[..]));
        let objects = PdfObjects::parse(&saved);
        let catalog = objects.object(1).unwrap();
        assert!(matches!(catalog.get("Pages"), Some(Obj::Ref(2))));
        assert_eq!(catalog.get("Lang").and_then(Obj::text).as_deref(), Some("fr"));
        // Deuxième enregistrement : le suivi est remplacé.
        let again = write(&saved, b"{\"v\":2}").unwrap();
        assert_eq!(read(&again).as_deref(), Some(&b"{\"v\":2}"[..]));
    }

    #[test]
    fn xref_entries_point_at_their_objects() {
        let saved = write(&classic_pdf(), b"{}").unwrap();
        let t = trailer(&saved).unwrap();
        assert!(!t.stream);
        assert_eq!(t.size, 5);
        let section = &saved[t.at..];
        let text = String::from_utf8_lossy(&section[..section.windows(7).position(|w| w == b"trailer").unwrap()]);
        for pair in text.lines().skip(1).collect::<Vec<_>>().chunks(2) {
            let n: u32 = pair[0].split(' ').next().unwrap().parse().unwrap();
            assert_eq!(pair[1].len(), 19, "entrée de 20 octets avec la fin de ligne");
            let at: usize = pair[1][..10].parse().unwrap();
            assert_eq!(indirect_at(&saved, at).map(|(k, _)| k), Some(n));
        }
    }

    #[test]
    fn encrypted_pdf_is_refused() {
        let raw = classic_pdf();
        let text = String::from_utf8(raw)
            .unwrap()
            .replace("/Size 4 /Root", "/Size 4 /Encrypt 9 0 R /Root");
        assert!(write(text.as_bytes(), b"{}").is_err());
    }

    #[test]
    fn numbers_and_names_are_written_in_pdf_syntax() {
        let mut out = Vec::new();
        write_obj(
            &mut out,
            &Obj::Array(vec![Obj::Num(0.000001), Obj::Num(-3.0), Obj::Name("A B#".into())]),
        );
        assert_eq!(String::from_utf8(out).unwrap(), "[0.000001 -3 /A#20B#23]");
    }
}
