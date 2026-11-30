// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! PDF d'une page qui porte un modèle 3D dans une annotation « 3D »
//! classique (ISO 32000-1 §13.6), lue par Acrobat et par les lecteurs
//! mobiles — la mise en page de STEPtoPDF3D : A4 paysage, vue par défaut
//! en rendu « Solid Outline », éclairage CAO, fond blanc, caméra
//! orthographique cadrée sur le modèle, nom du fichier en bas de page.

use std::io::Write;

/// Page A4 paysage (points PDF) et marge autour de la zone 3D.
const PAGE: [f64; 2] = [842.0, 595.0];
const MARGIN: f64 = 24.0;
/// Hauteur gardée sous la zone 3D pour le texte de bas de page.
const LABEL_BAND: f64 = 18.0;

/// Modèle à embarquer et cadrage de sa vue par défaut.
pub struct Embed3d<'a> {
    /// Fichier PRC.
    pub prc: &'a [u8],
    /// Titre du document.
    pub title: &'a str,
    /// Texte posé en bas à gauche de la page (vide : aucun).
    pub label: &'a str,
    /// Centre et diagonale de la boîte du modèle, en unités du modèle.
    pub center: [f64; 3],
    pub diagonal: f64,
    /// Direction du centre vers la caméra, et verticale de la vue.
    pub eye: [f64; 3],
    pub up: [f64; 3],
}

fn normalized(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (len > 1e-12 && len.is_finite()).then(|| [v[0] / len, v[1] / len, v[2] / len])
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Matrice `/C2W` (gauche, haut, visée, position) d'une caméra à la distance
/// `distance` du centre, qui le regarde depuis la direction `eye`.
fn camera_to_world(center: [f64; 3], eye: [f64; 3], up: [f64; 3], distance: f64) -> [f64; 12] {
    let eye = normalized(eye).unwrap_or([0.0, 0.0, 1.0]);
    let view = [-eye[0], -eye[1], -eye[2]];
    // Verticale : `up` privé de sa part le long de la visée ; visée
    // verticale, un autre axe la remplace.
    let project = |axis: [f64; 3]| {
        let along = axis[0] * view[0] + axis[1] * view[1] + axis[2] * view[2];
        normalized([
            axis[0] - along * view[0],
            axis[1] - along * view[1],
            axis[2] - along * view[2],
        ])
    };
    let up = [up, [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]]
        .into_iter()
        .find_map(|axis| project(axis).filter(|_| normalized(cross(axis, view)).is_some()))
        .unwrap_or([0.0, 1.0, 0.0]);
    let left = cross(up, view);
    let position = [
        center[0] - distance * view[0],
        center[1] - distance * view[1],
        center[2] - distance * view[2],
    ];
    let mut out = [0.0; 12];
    for (k, v) in [left, up, view, position].iter().flatten().enumerate() {
        out[k] = *v;
    }
    out
}

/// Nombre en syntaxe PDF : six décimales au plus, sans exposant.
fn number(value: f64) -> String {
    let value = if value.is_finite() { value } else { 0.0 };
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-0" {
        "0".into()
    } else {
        text.into()
    }
}

fn numbers(values: &[f64]) -> String {
    values.iter().map(|v| number(*v)).collect::<Vec<_>>().join(" ")
}

/// Chaîne de texte PDF : UTF-16 gros-boutiste avec sa marque, en hexadécimal.
fn text_string(text: &str) -> String {
    let mut out = String::from("<FEFF");
    for unit in text.encode_utf16() {
        out.push_str(&format!("{unit:04X}"));
    }
    out.push('>');
    out
}

/// Texte de page en WinAnsi (police Helvetica), en hexadécimal ; un
/// caractère hors du codage devient « ? ».
fn win_ansi(text: &str) -> String {
    let mut out = String::from("<");
    for ch in text.chars() {
        let code = match ch {
            ' '..='~' | '\u{a0}'..='\u{ff}' => ch as u32,
            '€' => 0x80,
            '‘' => 0x91,
            '’' => 0x92,
            '“' => 0x93,
            '”' => 0x94,
            '–' => 0x96,
            '—' => 0x97,
            'Œ' => 0x8c,
            'œ' => 0x9c,
            _ => u32::from(b'?'),
        };
        out.push_str(&format!("{code:02X}"));
    }
    out.push('>');
    out
}

/// PDF d'une page avec le modèle dans une annotation 3D.
pub fn pdf_with_3d(model: &Embed3d<'_>) -> Result<Vec<u8>, String> {
    if model.prc.is_empty() {
        return Err("modèle 3D vide".into());
    }
    let labelled = !model.label.trim().is_empty();
    let rect = [
        MARGIN,
        MARGIN + if labelled { LABEL_BAND } else { 0.0 },
        PAGE[0] - MARGIN,
        PAGE[1] - MARGIN,
    ];
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    packed.write_all(model.prc).map_err(|e| e.to_string())?;
    let packed = packed.finish().map_err(|e| e.to_string())?;

    // Caméra : à 1,6 diagonale du centre, la pièce sur les trois quarts de
    // la zone (projection orthographique).
    let mut view = String::from(
        "<< /Type /3DView /XN (Default) /IN (Default) \
         /BG << /Type /3DBG /Subtype /SC /CS /DeviceRGB /C [1 1 1] /EA true >> \
         /RM << /Type /3DRenderMode /Subtype /SolidOutline >> \
         /LS << /Type /3DLightingScheme /Subtype /CAD >>",
    );
    if model.diagonal.is_finite() && model.diagonal > 0.0 && model.center.iter().all(|v| v.is_finite()) {
        let distance = model.diagonal * 1.6;
        let c2w = camera_to_world(model.center, model.eye, model.up, distance);
        let scale = 0.75 * (rect[2] - rect[0]).min(rect[3] - rect[1]) / model.diagonal;
        view.push_str(&format!(
            " /MS /M /C2W [{}] /CO {} /P << /Subtype /O /OS {} >>",
            numbers(&c2w),
            number(distance),
            number(scale)
        ));
    }
    view.push_str(" >>");

    let title = text_string(model.title);
    let content = if labelled {
        format!(
            "q BT /F1 10 Tf 0.2 0.2 0.2 rg 1 0 0 1 {} {} Tm {} Tj ET Q",
            number(MARGIN),
            number((rect[1] - 16.0).max(12.0)),
            win_ansi(model.label.trim())
        )
    } else {
        String::new()
    };
    // Objets, dans l'ordre de leur numéro (à partir de 1).
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {}] /Resources << /Font << /F1 8 0 R >> >> \
             /Contents 4 0 R /Annots [5 0 R] >>",
            numbers(&PAGE)
        )
        .into_bytes(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes(),
        // Activée à l'ouverture de la page, barre d'outils 3D affichée.
        format!(
            "<< /Type /Annot /Subtype /3D /Rect [{}] /3DD 6 0 R /3DV 7 0 R \
             /3DA << /A /PO /DIS /L /TB true /NP false >> /F 4 /Contents {title} /P 3 0 R >>",
            numbers(&rect)
        )
        .into_bytes(),
        {
            let mut stream = format!(
                "<< /Type /3D /Subtype /PRC /Filter /FlateDecode /Length {} >>\nstream\n",
                packed.len()
            )
            .into_bytes();
            stream.extend_from_slice(&packed);
            stream.extend_from_slice(b"\nendstream");
            stream
        },
        view.into_bytes(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
        format!("<< /Title {title} /Producer (cehaho) >>").into_bytes(),
    ];

    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (k, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", k + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    // Identifiant du fichier : empreinte de son contenu.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in &out {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let id = format!("{hash:016X}{:016X}", hash.rotate_left(29) ^ out.len() as u64);
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for at in offsets {
        out.extend_from_slice(format!("{at:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info 9 0 R /ID [<{id}> <{id}>] >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(label: &str) -> Vec<u8> {
        pdf_with_3d(&Embed3d {
            prc: b"PRC-modele",
            title: "Pièce (1)",
            label,
            center: [1.0, 2.0, 3.0],
            diagonal: 10.0,
            eye: [0.76, 0.6, -0.64],
            up: [0.0, 1.0, 0.0],
        })
        .unwrap()
    }

    #[test]
    fn model_and_view_are_read_back() {
        let pdf = sample("bague.sldprt");
        let streams = crate::stream3d::find_streams(&pdf);
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].data, b"PRC-modele");
        let offsets: Vec<usize> = streams.iter().map(|s| s.offset).collect();
        let annotations = crate::pdfobj::annotations_3d(&pdf, &offsets);
        assert_eq!(annotations.len(), 1);
        assert_eq!(annotations[0].stream, Some(0));
        let (views, default) = crate::pdfobj::views_3d_of(&pdf, 0);
        assert_eq!(views.len(), 1);
        assert_eq!(default, Some(0));
        let view = &views[0];
        assert!(view.fov.is_none(), "projection orthographique");
        assert!((view.co - 16.0).abs() < 1e-9);
        // La caméra regarde le centre, à 1,6 diagonale, verticale vers Y.
        let (up, aim, at) = (&view.c2w[3..6], &view.c2w[6..9], &view.c2w[9..12]);
        for k in 0..3 {
            assert!((at[k] + 16.0 * aim[k] - [1.0, 2.0, 3.0][k]).abs() < 1e-4);
        }
        assert!(up[1] > 0.7);
        assert!((up[0] * aim[0] + up[1] * aim[1] + up[2] * aim[2]).abs() < 1e-5);
    }

    #[test]
    fn cross_reference_points_at_every_object() {
        let pdf = sample("");
        // Décalages d'octets : le flux compressé n'est pas du texte.
        let find = |needle: &[u8]| pdf.windows(needle.len()).rposition(|w| w == needle).unwrap();
        let line = |from: usize| {
            let end = from + pdf[from..].iter().position(|b| *b == b'\n').unwrap();
            std::str::from_utf8(&pdf[from..end]).unwrap()
        };
        let at: usize = line(find(b"startxref\n") + 10).parse().unwrap();
        assert!(pdf[at..].starts_with(b"xref\n0 10\n0000000000 65535 f \n"));
        let rows = at + 30;
        for k in 0..9 {
            let offset: usize = line(rows + 20 * k)[..10].parse().unwrap();
            assert!(pdf[offset..].starts_with(format!("{} 0 obj\n", k + 1).as_bytes()));
        }
        // Sans texte de bas de page : la zone 3D prend toute la hauteur.
        find(b"/Rect [24 24 818 571]");
        find(b"/Title <FEFF0050006900E800630065002000280031");
    }

    #[test]
    fn vertical_aim_keeps_a_valid_camera() {
        let m = camera_to_world([0.0; 3], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0], 5.0);
        assert!(m.iter().all(|v| v.is_finite()));
        let left = [m[0], m[1], m[2]];
        assert!((left[0] * left[0] + left[1] * left[1] + left[2] * left[2] - 1.0).abs() < 1e-9);
    }
}
