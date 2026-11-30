// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Tessellations d'annotation (PRC_TYPE_TESS_Markup, ISO 14739-1 §8.8.8) :
//! cotes, notes et symboles dessinés par une suite d'entités. Chaque entité
//! a deux codes obligatoires (type et nombre de codes internes, puis nombre
//! de réels lus dans le tableau des coordonnées), suivis de ses codes
//! internes. Les modes (matrice, face à l'écran, taille fixe, cadre 2D)
//! ouvrent un bloc fermé par la même entité sans code ni réel.

use super::{base_coords, Bits, TYPE_TESS_MARKUP};
use crate::geom::multiply;

const IS_MATRIX: u32 = 0x0800_0000;
const IS_EXTRA_DATA: u32 = 0x0400_0000;
const EXTRA_DATA_SHIFT: u32 = 21;
const EXTRA_DATA_MASK: u32 = 0x03E0_0000;
const INTEGER_MASK: u32 = 0x000F_FFFF;

// Types de données supplémentaires (table 150).
const PATTERN: u32 = 0;
const PICTURE: u32 = 1;
const TRIANGLES: u32 = 2;
const QUADS: u32 = 3;
const FACE_VIEW: u32 = 6;
const FRAME_DRAW: u32 = 7;
const FIXED_SIZE: u32 = 8;
const SYMBOL: u32 = 9;
const CYLINDER: u32 = 10;
const COLOR: u32 = 11;
const LINE_STIPPLE: u32 = 12;
const FONT: u32 = 13;
const TEXT: u32 = 14;
const POINTS: u32 = 15;
const POLYGON: u32 = 16;
const LINE_WIDTH: u32 = 17;

/// Comportement de la tessellation (table 149).
pub const MARKUP_HIDDEN: u8 = 0x01;
pub const MARKUP_ON_TOP: u8 = 0x10;

pub const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// Repère d'un groupe d'entités : dans la scène, face à l'écran autour d'un
/// point, à taille fixe autour d'un point, ou en 2D à l'écran.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MarkupFrame {
    Scene,
    /// Plan parallèle à l'écran, origine au point donné (repère de la scène).
    FaceView([f64; 3]),
    /// Taille indépendante du zoom (unités écran), origine au point donné.
    FixedSize([f64; 3]),
    /// Dessin 2D à l'écran, origine à la projection du point donné.
    Screen([f64; 3]),
}

/// Texte : chaîne, police (indice + 1 dans les globales, 0 si aucune),
/// matrice du repère du texte (bas gauche à l'origine, X le long du texte),
/// largeur et hauteur.
#[derive(Debug, Clone)]
pub struct MarkupText {
    pub text: String,
    pub font: u32,
    pub matrix: [f64; 16],
    pub width: f64,
    pub height: f64,
}

/// Entités d'un même repère et d'une même couleur. La couleur est l'indice
/// lu dans le fichier (tableau des couleurs des globales), `None` si aucune
/// entité couleur ne précède.
#[derive(Debug, Clone)]
pub struct MarkupGroup {
    pub frame: MarkupFrame,
    pub color: Option<u32>,
    /// Segments : paires de points (x, y, z) dans le repère du groupe.
    pub lines: Vec<f64>,
    /// Triangles : trois points (x, y, z) chacun.
    pub triangles: Vec<f64>,
    pub texts: Vec<MarkupText>,
}

#[derive(Debug, Clone)]
pub struct MarkupTess {
    pub label: String,
    pub behaviour: u8,
    pub groups: Vec<MarkupGroup>,
    /// Entités reconnues mais non dessinées (symboles, images, motifs…).
    pub skipped: usize,
}

impl MarkupTess {
    pub fn hidden(&self) -> bool {
        self.behaviour & MARKUP_HIDDEN != 0
    }
}

/// État de dessin : repère, matrice courante, couleur, police.
#[derive(Clone, Copy)]
struct State {
    frame: MarkupFrame,
    matrix: [f64; 16],
    color: Option<u32>,
}

/// Point transformé par une matrice 4×4 en colonnes.
pub fn apply(m: &[f64; 16], p: &[f64]) -> [f64; 3] {
    let w = m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15];
    let w = if w.abs() > 1e-12 { w } else { 1.0 };
    [0, 1, 2].map(|r| (m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r]) / w)
}

struct Builder {
    groups: Vec<MarkupGroup>,
}

impl Builder {
    fn group(&mut self, state: &State) -> &mut MarkupGroup {
        let same = self
            .groups
            .last()
            .is_some_and(|g| g.frame == state.frame && g.color == state.color);
        if !same {
            self.groups.push(MarkupGroup {
                frame: state.frame,
                color: state.color,
                lines: Vec::new(),
                triangles: Vec::new(),
                texts: Vec::new(),
            });
        }
        self.groups.last_mut().unwrap()
    }

    fn polyline(&mut self, state: &State, doubles: &[f64], closed: bool) {
        let points: Vec<[f64; 3]> = doubles
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| apply(&state.matrix, p))
            .collect();
        if points.len() < 2 {
            return;
        }
        let group = self.group(state);
        let mut segment = |a: &[f64; 3], b: &[f64; 3]| {
            group.lines.extend_from_slice(a);
            group.lines.extend_from_slice(b);
        };
        for pair in points.windows(2) {
            segment(&pair[0], &pair[1]);
        }
        if closed && points.len() > 2 {
            segment(&points[points.len() - 1], &points[0]);
        }
    }

    fn triangles(&mut self, state: &State, doubles: &[f64], corners: usize) {
        let group = self.group(state);
        for shape in doubles.chunks_exact(3 * corners) {
            let p: Vec<[f64; 3]> = shape
                .as_chunks::<3>()
                .0
                .iter()
                .map(|p| apply(&state.matrix, p))
                .collect();
            // Quadrilatère ou polygone convexe : éventail depuis le premier point.
            for k in 1..corners - 1 {
                for q in [&p[0], &p[k], &p[k + 1]] {
                    group.triangles.extend_from_slice(q);
                }
            }
        }
    }
}

/// Origine d'un mode de bloc : premier point des réels, dans le repère
/// courant.
fn block_origin(state: &State, doubles: &[f64]) -> Result<[f64; 3], String> {
    if doubles.len() < 3 {
        return Err("origine de bloc d'annotation PRC absente".into());
    }
    Ok(apply(&state.matrix, &doubles[..3]))
}

/// Interprète les codes d'une tessellation d'annotation.
pub fn decode_markup(codes: &[u32], coords: &[f64], texts: &[String]) -> Result<(Vec<MarkupGroup>, usize), String> {
    let mut builder = Builder { groups: Vec::new() };
    let mut state = State {
        frame: MarkupFrame::Scene,
        matrix: IDENTITY,
        color: None,
    };
    let mut stack: Vec<State> = Vec::new();
    let mut font = 0u32;
    let mut skipped = 0usize;
    let mut code_at = 0usize;
    let mut double_at = 0usize;
    while code_at < codes.len() {
        if code_at + 2 > codes.len() {
            return Err("code d'annotation PRC tronqué".into());
        }
        let head = codes[code_at];
        let ndoubles = codes[code_at + 1] as usize;
        code_at += 2;
        let count = (head & INTEGER_MASK) as usize;
        let take = |n: usize, at: usize| -> Result<&[f64], String> {
            coords
                .get(at..at + n)
                .ok_or_else(|| "réels d'annotation PRC hors bornes".to_string())
        };
        if head & IS_MATRIX != 0 {
            // Bloc matrice : début avec 16 réels (en colonnes), fin sans rien.
            if count == 0 && ndoubles == 0 {
                state = stack.pop().ok_or("fin de bloc d'annotation PRC sans début")?;
            } else {
                let m: [f64; 16] = take(16, double_at)?.try_into().unwrap();
                double_at += 16;
                stack.push(state);
                state.matrix = multiply(&state.matrix, &m);
            }
            continue;
        }
        if head & IS_EXTRA_DATA == 0 {
            // Polyligne.
            let doubles = take(ndoubles, double_at)?;
            double_at += ndoubles;
            code_at += count;
            builder.polyline(&state, doubles, false);
            continue;
        }
        let kind = (head & EXTRA_DATA_MASK) >> EXTRA_DATA_SHIFT;
        match kind {
            FACE_VIEW | FRAME_DRAW | FIXED_SIZE => {
                if count == 0 && ndoubles == 0 {
                    state = stack.pop().ok_or("fin de bloc d'annotation PRC sans début")?;
                } else {
                    let origin = block_origin(&state, take(3, double_at)?)?;
                    double_at += 3;
                    stack.push(state);
                    state.frame = match kind {
                        FACE_VIEW => MarkupFrame::FaceView(origin),
                        FIXED_SIZE => MarkupFrame::FixedSize(origin),
                        _ => MarkupFrame::Screen(origin),
                    };
                    state.matrix = IDENTITY;
                }
                continue;
            }
            _ => {}
        }
        let inner = codes
            .get(code_at..code_at + count)
            .ok_or("codes internes d'annotation PRC hors bornes")?;
        code_at += count;
        let doubles = take(ndoubles, double_at)?;
        double_at += ndoubles;
        match kind {
            TRIANGLES => builder.triangles(&state, doubles, 3),
            QUADS => builder.triangles(&state, doubles, 4),
            POLYGON => {
                let n = doubles.len() / 3;
                if n >= 3 {
                    builder.triangles(&state, &doubles[..n * 3], n);
                }
            }
            COLOR => state.color = inner.first().copied(),
            FONT => font = inner.first().copied().unwrap_or(0),
            TEXT => {
                let index = *inner.first().ok_or("texte d'annotation PRC sans indice")? as usize;
                let text = texts.get(index).cloned().ok_or("texte d'annotation PRC hors bornes")?;
                let (width, height) = (
                    doubles.first().copied().unwrap_or(0.0),
                    doubles.get(1).copied().unwrap_or(0.0),
                );
                let matrix = state.matrix;
                builder.group(&state).texts.push(MarkupText {
                    text,
                    font,
                    matrix,
                    width,
                    height,
                });
            }
            LINE_STIPPLE | LINE_WIDTH => {}
            PATTERN | PICTURE | SYMBOL | CYLINDER | POINTS => skipped += 1,
            _ => skipped += 1,
        }
    }
    if double_at > coords.len() {
        return Err("réels d'annotation PRC hors bornes".into());
    }
    Ok((builder.groups, skipped))
}

/// Lit une tessellation d'annotation (table 147).
pub(super) fn read_markup_tess(r: &mut Bits<'_>) -> Result<MarkupTess, String> {
    let code = r.uint()?;
    if code != TYPE_TESS_MARKUP {
        return Err(format!("markup tess {code}"));
    }
    let coords = base_coords(r)?;
    let ncodes = r.uint()? as usize;
    if ncodes > r.data.len() * 8 {
        return Err("trop de codes d'annotation PRC".into());
    }
    let mut codes = Vec::with_capacity(ncodes);
    for _ in 0..ncodes {
        codes.push(r.uint()?);
    }
    let ntexts = r.uint()? as usize;
    if ntexts > r.data.len() * 8 {
        return Err("trop de textes d'annotation PRC".into());
    }
    let mut texts = Vec::with_capacity(ntexts);
    for _ in 0..ntexts {
        texts.push(r.string()?);
    }
    let label = r.string()?;
    let behaviour = r.u8()?;
    // Une suite de codes illisible ne doit pas empêcher la lecture des
    // tessellations suivantes : l'annotation est alors vide.
    let (groups, skipped) = decode_markup(&codes, &coords, &texts).unwrap_or_else(|_| (Vec::new(), codes.len()));
    Ok(MarkupTess {
        label,
        behaviour,
        groups,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_block_and_text() {
        // Couleur 6, matrice de translation (1, 2, 3), polyligne de 2 points,
        // fin de matrice, texte 0 de 4 × 1.
        let codes = [
            IS_EXTRA_DATA | (COLOR << EXTRA_DATA_SHIFT) | 1,
            0,
            6,
            IS_MATRIX | 2,
            16 + 6,
            0,
            6,
            IS_EXTRA_DATA | (TEXT << EXTRA_DATA_SHIFT) | 1,
            2,
            0,
            IS_MATRIX,
            0,
        ];
        let mut coords = vec![
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 2.0, 3.0, 1.0,
        ];
        coords.extend([0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 4.0, 1.0]);
        let (groups, skipped) = decode_markup(&codes, &coords, &["A".into()]).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].color, Some(6));
        assert_eq!(groups[0].lines, [1.0, 2.0, 3.0, 2.0, 2.0, 3.0]);
        assert_eq!(groups[0].texts[0].matrix[12..15], [1.0, 2.0, 3.0]);
        assert_eq!(groups[0].texts[0].width, 4.0);
    }
}
