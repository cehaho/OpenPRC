// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! B-rep compressé (PRC_TYPE_TOPO_BrepDataCompress, type 156, ISO 14739-1
//! §8.9.21), lu comme libA3DLIBS (FUN_00b89c2c → FUN_00b74748). Les faces
//! sont rangées par coque ; une face « iso » est bornée par quatre courbes
//! isoparamétriques dont les deux premières suffisent à retrouver la surface,
//! une face « ana » porte ses boucles et les paramètres de sa surface.
//! Sommets et arêtes sont numérotés dans deux tables : les éléments des
//! faces iso d'abord, ceux des faces ana à partir des nombres annoncés dans
//! l'en-tête ; une référence est un indice écrit sur le nombre de bits de
//! l'en-tête.
//!
//! La bibliothèque construit la topologie pendant la lecture (FUN_00b62608) :
//! chaque courbe de bord crée une co-arête dans la boucle en cours ; une
//! courbe écrite crée son arête (co-arête dans le sens de l'arête), une
//! référence désigne une arête dont l'orientation se déduit de celle de la
//! première co-arête de l'arête. Les courbes sont construites à partir des
//! sommets de l'arête (méthode +0x18 des classes de courbes compressées) ;
//! ici, à la fin de la lecture, quand les sommets désignés avant leur
//! lecture sont connus.

use std::collections::HashMap;

use crate::geom::{add, cross, dot, norm, scale, sub};

use super::super::{read_doubles, ubits, Bits};
use super::{
    bspline_basis, Curve, CurveShape, NurbsSurface, Orientation, Reader, Shape, Surface, Topo, IDENTITY,
    TYPE_CRV_CIRCLE, TYPE_CRV_COMPOSITE, TYPE_CRV_LINE, TYPE_CRV_NURBS, TYPE_TOPO_BODY,
};

pub(super) const TYPE_TOPO_BREP_DATA_COMPRESS: u32 = 156;
const TYPE_TOPO_SINGLE_WIRE_BODY_COMPRESS: u32 = 155;

/// Longueur sous laquelle une droite est dégénérée (FUN_00b66da0,
/// FUN_00b69e20).
const DEGENERATE_LENGTH: f64 = 1e-12;
/// Cosinus au-delà duquel un cercle déduit est un parallèle de la surface de
/// révolution, en deçà un méridien (FUN_00b5f520).
const PARALLEL_COSINE: f64 = 0.707;

/// Types d'entités compressées (FUN_00b78194).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    NewLoop,
    EndLoop,
    IsoPlane,
    IsoCylinder,
    IsoTorus,
    IsoSphere,
    IsoCone,
    IsoNurbs,
    AnaPlane,
    AnaCylinder,
    AnaTorus,
    AnaSphere,
    AnaCone,
    AnaNurbs,
    AnaGeneric,
    Line,
    Circle,
    Hermite,
    Composite,
}

/// Support d'une arête connu pendant la lecture, pour retrouver la surface
/// des faces iso et les courbes déduites.
#[derive(Debug, Clone, Default)]
enum EdgeShape {
    #[default]
    Unknown,
    Line,
    Circle {
        center: [f64; 3],
        normal: Option<[f64; 3]>,
        radius: f64,
    },
    Other,
}

/// Contenu d'une courbe de bord, mis en courbe à la fin de la lecture.
#[derive(Debug, Clone, Default)]
enum EdgeData {
    /// Arête désignée avant sa lecture.
    #[default]
    Pending,
    /// Arête sans courbe : boucle réduite à un sommet (FUN_00b62300), bord
    /// dégénéré d'une face NURBS.
    Degenerate,
    Line,
    Circle {
        kind: CircleKind,
        a: [f64; 3],
        b: Option<[f64; 3]>,
        big: bool,
    },
    /// Hermite (FUN_00b66c20) : points intérieurs (différences successives
    /// depuis le début) et tangentes en chaque point.
    Hermite {
        deltas: Vec<[f64; 3]>,
        tangents: Vec<[f64; 3]>,
    },
    Composite(Vec<FreeCurve>),
    /// Bord isoparamétrique d'une face NURBS, orienté du début vers la fin.
    Nurbs(NurbsCurve),
    /// Courbe déduite d'une face iso (FUN_00b64788), en face de la courbe
    /// de la co-arête donnée.
    Derived {
        opposite: usize,
    },
}

/// Morceau de courbe composite (FUN_00b63890) : extrémités écrites.
#[derive(Debug, Clone)]
struct FreeCurve {
    start: [f64; 3],
    end: [f64; 3],
    data: EdgeData,
}

#[derive(Debug, Clone)]
struct NurbsCurve {
    degree: u32,
    /// x, y, z, poids.
    points: Vec<[f64; 4]>,
    knots: Vec<f64>,
}

#[derive(Debug, Clone, Default)]
struct Edge {
    start: Option<usize>,
    end: Option<usize>,
    shape: EdgeShape,
    data: EdgeData,
    /// Première co-arête de l'arête (celle qui l'a créée), table +0x4c.
    first: Option<usize>,
}

#[derive(Debug, Clone)]
struct Coedge {
    edge: Option<usize>,
    /// Par rapport à l'arête : 0 opposée, 1 même sens, 2 inconnue.
    orientation: Orientation,
    loop_id: usize,
}

#[derive(Debug, Clone)]
struct LoopData {
    /// Face (rang de lecture) qui porte la boucle.
    face: usize,
    /// Par rapport à la surface (bit lu, FUN_00b62278).
    orientation: Orientation,
    coedges: Vec<usize>,
}

/// Face en cours de lecture : ses sommets de bord et sa surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    None,
    Iso,
    Ana,
}

enum CurveRead {
    Coedge(usize),
    NewLoop,
    EndLoop,
}

/// Courbe construite, dans le repère du contexte.
#[derive(Debug, Clone)]
enum Built {
    Line {
        start: [f64; 3],
        end: [f64; 3],
    },
    /// Arc parcouru dans le sens direct autour de `normal`, depuis `x`.
    Circle {
        center: [f64; 3],
        normal: [f64; 3],
        x: [f64; 3],
        radius: f64,
        angle: f64,
    },
    Nurbs(NurbsCurve),
    Composite(Vec<Built>),
}

/// Vecteur unitaire, nul si sa longueur au carré ne dépasse pas 1e-24
/// (FUN_003f2140).
fn unit(a: [f64; 3]) -> [f64; 3] {
    let n2 = dot(a, a);
    if n2 <= 1e-24 {
        [0.0; 3]
    } else {
        scale(a, 1.0 / n2.sqrt())
    }
}

/// Repère (matrice 4×4 en colonnes) d'axe Z donné, d'origine donnée.
fn frame(origin: [f64; 3], z: [f64; 3], x_hint: Option<[f64; 3]>) -> [f64; 16] {
    let z = unit(z);
    let mut x = x_hint.map(|h| unit(sub(h, scale(z, dot(h, z))))).unwrap_or([0.0; 3]);
    if norm(x) < 0.5 {
        let a = if z[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        x = unit(sub(a, scale(z, dot(a, z))));
    }
    let y = cross(z, x);
    [
        x[0], x[1], x[2], 0.0, y[0], y[1], y[2], 0.0, z[0], z[1], z[2], 0.0, origin[0], origin[1], origin[2], 1.0,
    ]
}

/// Repère d'axe X donné (droites).
fn frame_x(origin: [f64; 3], x: [f64; 3]) -> [f64; 16] {
    let x = unit(x);
    let a = if x[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let z = unit(cross(x, a));
    let y = cross(z, x);
    [
        x[0], x[1], x[2], 0.0, y[0], y[1], y[2], 0.0, z[0], z[1], z[2], 0.0, origin[0], origin[1], origin[2], 1.0,
    ]
}

/// Angle, dans le sens direct autour de `normal`, de `from` à `to` vus du
/// centre, dans ]0, 2π] (2π pour un même point).
fn direct_angle(center: [f64; 3], normal: [f64; 3], from: [f64; 3], to: [f64; 3]) -> f64 {
    let x = unit(sub(from, center));
    let y = cross(normal, x);
    let q = sub(to, center);
    let a = dot(q, y).atan2(dot(q, x));
    if a <= 0.0 {
        a + std::f64::consts::TAU
    } else {
        a
    }
}

/// Point le plus proche de deux droites (milieu du segment le plus court).
fn closest_point(p1: [f64; 3], d1: [f64; 3], p2: [f64; 3], d2: [f64; 3]) -> Option<[f64; 3]> {
    let w = sub(p1, p2);
    let (a, b, c, d, e) = (dot(d1, d1), dot(d1, d2), dot(d2, d2), dot(d1, w), dot(d2, w));
    let den = a * c - b * b;
    if den.abs() < 1e-12 * a.max(1e-300) * c.max(1e-300) {
        return None;
    }
    let s = (b * e - c * d) / den;
    let t = (a * e - b * d) / den;
    Some(scale(add(add(p1, scale(d1, s)), add(p2, scale(d2, t))), 0.5))
}

/// Nombre de bits sur 5 bits, puis l'entier (FUN_00b61dfc).
fn bits_then_uint(r: &mut Bits<'_>) -> Result<u32, String> {
    let n = ubits(r, 5)?;
    ubits(r, n)
}

/// Réel sur n bits (FUN_00b667e8) : rien si n = 0, sinon signe (1 :
/// négatif) puis n − 1 bits de valeur entière, multipliée par la tolérance.
fn dvar(r: &mut Bits<'_>, n: u32, tol: f64) -> Result<f64, String> {
    if n == 0 {
        return Ok(0.0);
    }
    let negative = r.bit()? == 1;
    let m = f64::from(ubits(r, n - 1)?);
    Ok(if negative { -m * tol } else { m * tol })
}

/// Point sur n bits par coordonnée (FUN_00b645dc).
fn point_var(r: &mut Bits<'_>, n: u32, tol: f64) -> Result<[f64; 3], String> {
    Ok([dvar(r, n, tol)?, dvar(r, n, tol)?, dvar(r, n, tol)?])
}

fn vec3(r: &mut Bits<'_>) -> Result<[f64; 3], String> {
    let v = read_doubles(r, 3)?;
    Ok([v[0], v[1], v[2]])
}

/// Type d'entité compressée (FUN_00b78194) : un bit ; 0 → type de face ou
/// de boucle sur 4 bits, 1 → type de courbe sur 2 bits (3 : 2 bits de plus
/// à ajouter).
fn entity_kind(r: &mut Bits<'_>) -> Result<Kind, String> {
    if r.bit()? == 0 {
        let k = ubits(r, 4)?;
        Ok(match k {
            0 => Kind::NewLoop,
            1 => Kind::EndLoop,
            2 => Kind::IsoPlane,
            3 => Kind::IsoCylinder,
            4 => Kind::IsoTorus,
            5 => Kind::IsoSphere,
            6 => Kind::IsoCone,
            7 => Kind::IsoNurbs,
            8 => Kind::AnaPlane,
            9 => Kind::AnaCylinder,
            10 => Kind::AnaTorus,
            11 => Kind::AnaSphere,
            12 => Kind::AnaCone,
            13 => Kind::AnaNurbs,
            14 => Kind::AnaGeneric,
            other => return Err(format!("face compressée PRC de type {other} non lue")),
        })
    } else {
        let mut k = ubits(r, 2)?;
        if k == 3 {
            k += ubits(r, 2)?;
        }
        Ok(match k {
            0 => Kind::Line,
            1 => Kind::Circle,
            2 => Kind::Hermite,
            4 => Kind::Composite,
            other => return Err(format!("courbe compressée PRC de type {other} non lue")),
        })
    }
}

/// Données d'un cercle compressé (FUN_00b62608 : deux bits choisissent la
/// classe avant les sommets ; FUN_00b66bb0, FUN_00b66bd8, FUN_00b66bf0 en
/// lisent le contenu après).
#[derive(Debug, Clone, Copy)]
enum CircleKind {
    /// Centre, puis un bit : angle > π.
    General,
    /// Point de l'arc entre ses extrémités : cercle par trois points
    /// (FUN_00b674d8).
    ThreePoints,
    /// Centre et normale.
    Full,
}

fn circle_kind(r: &mut Bits<'_>) -> Result<CircleKind, String> {
    if r.bit()? == 0 {
        return Ok(CircleKind::General);
    }
    Ok(if r.bit()? == 1 {
        CircleKind::Full
    } else {
        CircleKind::ThreePoints
    })
}

/// Cercle d'une arête à partir de ses sommets et de ses données
/// (méthodes +0x18 des classes de cercles compressés : FUN_00b66fc0,
/// FUN_00b674d8, FUN_00b67de8).
/// Cercle passant par le début `s`, le point `m` et la fin `e` (FUN_00b674d8 :
/// intersection des médiatrices de [s, m] et [m, e]) : centre et normale
/// unitaire (M − S) × (E − M), sens de parcours s → m → e.
fn circumcircle(s: [f64; 3], m: [f64; 3], e: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    let (a, b) = (sub(m, s), sub(e, s));
    let n = cross(a, b);
    let n2 = dot(n, n);
    if n2 <= 1e-24 {
        return None;
    }
    let c = add(
        s,
        scale(
            cross(sub(scale(b, dot(a, a)), scale(a, dot(b, b))), n),
            1.0 / (2.0 * n2),
        ),
    );
    Some((c, unit(cross(sub(m, s), sub(e, m)))))
}

fn circle_curve(
    kind: CircleKind,
    s: [f64; 3],
    e: [f64; 3],
    a: [f64; 3],
    b: Option<[f64; 3]>,
    big: bool,
) -> Option<Built> {
    let (center, normal, angle) = match kind {
        CircleKind::General => {
            let n = unit(cross(sub(s, a), sub(e, a)));
            if norm(n) == 0.0 {
                return None;
            }
            let n = if big { scale(n, -1.0) } else { n };
            (a, n, direct_angle(a, n, s, e))
        }
        CircleKind::ThreePoints => {
            let (c, n) = circumcircle(s, a, e)?;
            (c, n, direct_angle(c, n, s, e))
        }
        CircleKind::Full => {
            let n = unit(b?);
            if norm(n) == 0.0 {
                return None;
            }
            (a, n, std::f64::consts::TAU)
        }
    };
    let x = sub(s, center);
    let x = unit(sub(x, scale(normal, dot(x, normal))));
    // Cercle général : rayon moyen des deux extrémités (FUN_00b66fc0).
    let radius = match kind {
        CircleKind::General => 0.5 * (norm(sub(s, center)) + norm(sub(e, center))),
        _ => norm(sub(s, center)),
    };
    (norm(x) > 0.0 && radius > 0.0).then_some(Built::Circle {
        center,
        normal,
        x,
        radius,
        angle,
    })
}

/// Hermite en NURBS cubique (FUN_00b67fd0) : points (début, différences
/// cumulées, fin), nœuds distincts espacés des longueurs de corde (au moins
/// `min_step`), multiplicités 4, 3, …, 3, 4 ; sur chaque segment de corde
/// L, les points de contrôle P ± L/3·T avec les tangentes unitaires.
fn hermite_curve(s: [f64; 3], e: [f64; 3], deltas: &[[f64; 3]], tangents: &[[f64; 3]], min_step: f64) -> Option<Built> {
    let n = tangents.len();
    if n < 2 || deltas.len() + 2 != n {
        return None;
    }
    let mut p = Vec::with_capacity(n);
    p.push(s);
    for d in deltas {
        let last = *p.last()?;
        p.push(add(last, *d));
    }
    p.push(e);
    let t: Vec<[f64; 3]> = tangents.iter().map(|v| unit(*v)).collect();
    let mut knots = Vec::with_capacity(3 * n + 2);
    knots.extend([0.0; 4]);
    let mut k = 0.0;
    let mut points = Vec::with_capacity(3 * (n - 1) + 1);
    for i in 0..n - 1 {
        let l = norm(sub(p[i + 1], p[i]));
        k += l.max(min_step);
        knots.extend(std::iter::repeat_n(k, if i + 2 == n { 4 } else { 3 }));
        points.push(p[i]);
        points.push(add(p[i], scale(t[i], l / 3.0)));
        points.push(sub(p[i + 1], scale(t[i + 1], l / 3.0)));
    }
    points.push(p[n - 1]);
    Some(Built::Nurbs(NurbsCurve {
        degree: 3,
        points: points.iter().map(|q| [q[0], q[1], q[2], 1.0]).collect(),
        knots,
    }))
}

/// Courbe d'un contenu entre deux points ; droite si le cercle ne se
/// construit pas (repli de FUN_00b62608), rien pour une droite dégénérée.
fn build(data: &EdgeData, s: [f64; 3], e: [f64; 3], min_step: f64) -> Option<Built> {
    let line = || (norm(sub(e, s)) > DEGENERATE_LENGTH).then_some(Built::Line { start: s, end: e });
    match data {
        EdgeData::Pending | EdgeData::Degenerate | EdgeData::Derived { .. } => None,
        EdgeData::Line => line(),
        EdgeData::Circle { kind, a, b, big } => circle_curve(*kind, s, e, *a, *b, *big).or_else(line),
        EdgeData::Hermite { deltas, tangents } => hermite_curve(s, e, deltas, tangents, min_step),
        EdgeData::Composite(parts) => parts
            .iter()
            .map(|p| build(&p.data, p.start, p.end, min_step))
            .collect::<Option<Vec<_>>>()
            .map(Built::Composite),
        EdgeData::Nurbs(c) => Some(Built::Nurbs(c.clone())),
    }
}

/// Courbe isoparamétrique d'une NURBS : `u` fixé (courbe en v) si
/// `along_v`, sinon `v` fixé ; exacte (points mélangés en coordonnées
/// homogènes).
fn iso_curve(surface: &NurbsSurface, along_v: bool, value: f64) -> Option<NurbsCurve> {
    let [nu, nv] = surface.count;
    let (degree, knots, count) = if along_v {
        (surface.degree[0], &surface.u_knots, nv)
    } else {
        (surface.degree[1], &surface.v_knots, nu)
    };
    let (first, basis) = bspline_basis(degree as usize, knots, value)?;
    let mut points = Vec::with_capacity(count);
    for j in 0..count {
        let mut acc = [0.0; 4];
        for (k, b) in basis.iter().enumerate() {
            let index = if along_v {
                (first + k) * nv + j
            } else {
                j * nv + first + k
            };
            let p = surface.points.get(index)?;
            let w = b * p[3];
            for i in 0..3 {
                acc[i] += w * p[i];
            }
            acc[3] += w;
        }
        if acc[3] == 0.0 {
            return None;
        }
        points.push([acc[0] / acc[3], acc[1] / acc[3], acc[2] / acc[3], acc[3]]);
    }
    let (degree, knots) = if along_v {
        (surface.degree[1], surface.v_knots.clone())
    } else {
        (surface.degree[0], surface.u_knots.clone())
    };
    Some(NurbsCurve { degree, points, knots })
}

fn reversed(c: &NurbsCurve) -> NurbsCurve {
    let (a, b) = (
        c.knots.first().copied().unwrap_or(0.0),
        c.knots.last().copied().unwrap_or(0.0),
    );
    NurbsCurve {
        degree: c.degree,
        points: c.points.iter().rev().copied().collect(),
        knots: c.knots.iter().rev().map(|k| a + b - k).collect(),
    }
}

fn nurbs_ends(c: &NurbsCurve) -> Option<([f64; 3], [f64; 3])> {
    let d = c.degree as usize;
    let (a, b) = (*c.knots.get(d)?, *c.knots.get(c.knots.len().checked_sub(d + 1)?)?);
    Some((
        super::nurbs_curve_point(c.degree, &c.points, &c.knots, a)?,
        super::nurbs_curve_point(c.degree, &c.points, &c.knots, b)?,
    ))
}

/// Version à partir de laquelle (exclue) une NURBS compressée fermée
/// recopie sa première rangée de points sur la dernière (0x13e7).
const VERSION_NURBS_CLOSURE: u32 = 0x13e7;

struct Decoder {
    /// Version de format du fichier (FUN_00b6182c).
    version: u32,
    tolerance: f64,
    /// Tolérance des points compressés (tolérance / 100).
    point_tolerance: f64,
    reference_bits: u32,
    /// Nombre de sommets des faces iso (premier indice des sommets ana).
    iso_vertex_count: usize,
    vertices: Vec<Option<[f64; 3]>>,
    edges: Vec<Option<Edge>>,
    coedges: Vec<Coedge>,
    loops: Vec<LoopData>,
    /// Orientation de chaque face (rang de lecture), connue une fois la
    /// face lue (table renseignée par FUN_00b61ba0 après FUN_00b61e58).
    face_orientations: Vec<Option<Orientation>>,
    next_iso_vertex: usize,
    next_ana_vertex: usize,
    next_iso_edge: usize,
    next_ana_edge: usize,
    mode: Mode,
}

/// Face lue : surface (si elle a pu être retrouvée), orientation par
/// rapport à la coque et boucles.
struct FaceRead {
    surface: Option<Surface>,
    is_iso: bool,
    orientation: Orientation,
    loops: Vec<usize>,
    /// Surface ana qui dépend des sommets du bord, construite quand tous
    /// les sommets sont lus (comme libA3DLIBS après la lecture, FUN_00b74f58).
    deferred: Option<Deferred>,
}

#[derive(Debug, Clone, Copy)]
enum Deferred {
    /// Normale ; origine au premier sommet du bord.
    Plane([f64; 3]),
    /// Point et direction de l'axe ; rayon moyen des sommets du bord.
    Cylinder([f64; 3], [f64; 3]),
    /// Centre ; rayon au premier sommet du bord.
    Sphere([f64; 3]),
    /// Point de l'axe et sommet du cône ; origine et demi-angle au sommet
    /// du bord le plus éloigné de l'axe.
    Cone([f64; 3], [f64; 3]),
}

/// Côté d'un bord de face iso NURBS écrit (FUN_00b69e20).
enum Boundary {
    Iso,
    Curve(EdgeData),
}

impl Decoder {
    fn reference(&self, r: &mut Bits<'_>) -> Result<usize, String> {
        let index = ubits(r, self.reference_bits)? as usize;
        if index > 10_000_000 {
            return Err("référence compressée PRC trop grande".into());
        }
        Ok(index)
    }

    fn vertex_at(&self, index: Option<usize>) -> Option<[f64; 3]> {
        self.vertices.get(index?).copied().flatten()
    }

    /// Point compressé (FUN_00b63570) : 6 bits n ; n ≤ 30 → trois réels
    /// sur n bits (tolérance / 100), sinon trois doubles.
    fn point(&self, r: &mut Bits<'_>) -> Result<[f64; 3], String> {
        let n = ubits(r, 6)?;
        if n < 31 {
            point_var(r, n, self.point_tolerance)
        } else {
            vec3(r)
        }
    }

    /// Sommet compressé (FUN_00b635e8) : un bit ; 0 → indice d'un sommet
    /// déjà lu (ou annoncé), 1 → point, rangé à la suite des sommets de la
    /// face iso ou ana en cours.
    fn vertex(&mut self, r: &mut Bits<'_>) -> Result<usize, String> {
        if r.bit()? == 0 {
            let index = self.reference(r)?;
            if self.vertices.len() <= index {
                self.vertices.resize(index + 1, None);
            }
            return Ok(index);
        }
        let p = self.point(r)?;
        let index = match self.mode {
            Mode::Iso => {
                self.next_iso_vertex += 1;
                self.next_iso_vertex - 1
            }
            Mode::Ana => {
                self.next_ana_vertex += 1;
                self.iso_vertex_count + self.next_ana_vertex - 1
            }
            Mode::None => return Err("sommet compressé PRC hors face".into()),
        };
        if index > 10_000_000 {
            return Err("trop de sommets compressés PRC".into());
        }
        if self.vertices.len() <= index {
            self.vertices.resize(index + 1, None);
        }
        self.vertices[index] = Some(p);
        Ok(index)
    }

    fn edge_slot(&mut self, index: usize) -> Result<(), String> {
        if index > 10_000_000 {
            return Err("trop d'arêtes compressées PRC".into());
        }
        if self.edges.len() <= index {
            self.edges.resize(index + 1, None);
        }
        Ok(())
    }

    fn edge(&self, index: usize) -> Option<&Edge> {
        self.edges.get(index)?.as_ref()
    }

    fn coedge_edge(&self, coedge: usize) -> Option<&Edge> {
        self.edge(self.coedges.get(coedge)?.edge?)
    }

    /// Boucle de la face en cours, d'orientation donnée.
    fn new_loop_with(&mut self, orientation: Orientation) -> usize {
        let face = self.face_orientations.len().saturating_sub(1);
        self.loops.push(LoopData {
            face,
            orientation,
            coedges: Vec::new(),
        });
        self.loops.len() - 1
    }

    /// Boucle (FUN_00b62278) : son orientation est lue.
    fn new_loop(&mut self, r: &mut Bits<'_>) -> Result<usize, String> {
        let orientation = r.bit()?;
        Ok(self.new_loop_with(orientation))
    }

    /// Co-arête de la boucle, pas encore rangée dans sa liste.
    fn coedge(&mut self, loop_id: usize) -> usize {
        self.coedges.push(Coedge {
            edge: None,
            orientation: 2,
            loop_id,
        });
        self.coedges.len() - 1
    }

    /// Range la co-arête à la suite de sa boucle (FUN_00a8f950).
    fn attach(&mut self, coedge: usize) {
        let loop_id = self.coedges[coedge].loop_id;
        self.loops[loop_id].coedges.push(coedge);
    }

    /// Orientation d'une co-arête par rapport à la première co-arête de son
    /// arête : 0 si leurs boucles ont la même orientation relative à leurs
    /// faces, 1 sinon ; une face pas encore entièrement lue compte comme
    /// d'orientation inconnue (2).
    fn orientation_rule(&self, first: usize, coedge: usize, face_orientation: Orientation) -> Orientation {
        let lf = &self.loops[self.coedges[first].loop_id];
        let fo = self.face_orientations.get(lf.face).copied().flatten().unwrap_or(2);
        let lc = &self.loops[self.coedges[coedge].loop_id];
        u8::from((lf.orientation == fo) != (lc.orientation == face_orientation))
    }

    /// Co-arête qui désigne l'arête `index` (FUN_00b62608, bit 0) : une
    /// arête pas encore lue est créée, la co-arête en devient la première,
    /// d'orientation inconnue ; sinon l'orientation se déduit de la
    /// première co-arête (opposée à elle dans une même boucle).
    fn reference_edge(&mut self, index: usize, coedge: usize, face_orientation: Orientation) -> Result<(), String> {
        self.edge_slot(index)?;
        self.coedges[coedge].edge = Some(index);
        match self.edge(index).and_then(|e| e.first) {
            None => {
                self.edges[index] = Some(Edge {
                    first: Some(coedge),
                    ..Edge::default()
                });
                self.coedges[coedge].orientation = 2;
            }
            Some(first) => {
                self.coedges[coedge].orientation = if self.coedges[first].loop_id == self.coedges[coedge].loop_id {
                    u8::from(self.coedges[first].orientation == 0)
                } else {
                    self.orientation_rule(first, coedge, face_orientation)
                };
            }
        }
        Ok(())
    }

    /// Co-arête qui écrit l'arête `index` (FUN_00b62608, bit 1 ;
    /// FUN_00b641f4) : dans le sens de l'arête ; si l'arête a été désignée
    /// avant, l'orientation de la co-arête qui l'a désignée se déduit
    /// maintenant.
    fn define_edge(&mut self, index: usize, coedge: usize, face_orientation: Orientation) -> Result<(), String> {
        self.edge_slot(index)?;
        self.coedges[coedge].edge = Some(index);
        match self.edge(index).and_then(|e| e.first) {
            None => {
                self.edges[index] = Some(Edge {
                    first: Some(coedge),
                    ..Edge::default()
                })
            }
            Some(first) => {
                if self.coedges[first].loop_id != self.coedges[coedge].loop_id {
                    self.coedges[first].orientation = self.orientation_rule(first, coedge, face_orientation);
                }
            }
        }
        self.coedges[coedge].orientation = 1;
        Ok(())
    }

    /// Co-arête désignant une arête déjà lue, d'orientation déduite de la
    /// première co-arête de l'arête (fin de face iso, FUN_00b64788).
    fn referenced(&mut self, index: usize, loop_id: usize, face_orientation: Orientation) -> Result<usize, String> {
        let first = self
            .edge(index)
            .and_then(|e| e.first)
            .ok_or("arête compressée PRC désignée avant sa lecture")?;
        let coedge = self.coedge(loop_id);
        self.coedges[coedge].edge = Some(index);
        self.coedges[coedge].orientation = self.orientation_rule(first, coedge, face_orientation);
        Ok(coedge)
    }

    /// Sommets de début et de fin d'une co-arête (ceux de l'arête, échangés
    /// sauf orientation 1).
    fn oriented_ends(&self, coedge: usize) -> (Option<usize>, Option<usize>) {
        let (s, e) = self
            .coedge_edge(coedge)
            .map(|e| (e.start, e.end))
            .unwrap_or((None, None));
        if self.coedges[coedge].orientation == 1 {
            (s, e)
        } else {
            (e, s)
        }
    }

    fn circle_content(&self, r: &mut Bits<'_>, kind: CircleKind) -> Result<EdgeData, String> {
        Ok(match kind {
            CircleKind::General => {
                let a = self.point(r)?;
                let big = r.bit()? == 1;
                EdgeData::Circle { kind, a, b: None, big }
            }
            CircleKind::ThreePoints => EdgeData::Circle {
                kind,
                a: self.point(r)?,
                b: None,
                big: false,
            },
            CircleKind::Full => {
                let a = self.point(r)?;
                let b = self.point(r)?;
                EdgeData::Circle {
                    kind,
                    a,
                    b: Some(b),
                    big: false,
                }
            }
        })
    }

    /// Support d'une courbe lue, quand ses sommets sont connus.
    fn shape_of(&self, data: &EdgeData, start: Option<usize>, end: Option<usize>) -> EdgeShape {
        match data {
            EdgeData::Line => EdgeShape::Line,
            EdgeData::Circle { kind, a, b, big } => {
                let (s, e) = (self.vertex_at(start), self.vertex_at(end));
                match kind {
                    CircleKind::General => {
                        let (Some(s), Some(e)) = (s, e) else {
                            return EdgeShape::Other;
                        };
                        let n = unit(cross(sub(s, *a), sub(e, *a)));
                        let normal = (norm(n) > 0.0).then(|| if *big { scale(n, -1.0) } else { n });
                        // Rayon : moyenne des distances des extrémités au centre
                        // (FUN_00b66fc0).
                        EdgeShape::Circle {
                            center: *a,
                            normal,
                            radius: 0.5 * (norm(sub(s, *a)) + norm(sub(e, *a))),
                        }
                    }
                    CircleKind::Full => {
                        let Some(s) = s else { return EdgeShape::Other };
                        let normal = b.map(unit).filter(|n| norm(*n) > 0.0);
                        EdgeShape::Circle {
                            center: *a,
                            normal,
                            radius: norm(sub(s, *a)),
                        }
                    }
                    CircleKind::ThreePoints => {
                        let (Some(s), Some(e)) = (s, e) else {
                            return EdgeShape::Other;
                        };
                        let Some((center, n)) = circumcircle(s, *a, e) else {
                            return EdgeShape::Other;
                        };
                        EdgeShape::Circle {
                            center,
                            normal: Some(n),
                            radius: norm(sub(s, center)),
                        }
                    }
                }
            }
            _ => EdgeShape::Other,
        }
    }

    /// Hermite compressée (FUN_00b66c20) : 4 bits n, n bits du nombre de
    /// points, 6 bits puis les points intérieurs (différences, tolérance / 2),
    /// 6 bits puis les tangentes.
    fn hermite(&self, r: &mut Bits<'_>) -> Result<EdgeData, String> {
        let tol = self.tolerance * 0.5;
        let n = ubits(r, 4)?;
        let count = ubits(r, n)? as usize;
        if count > 1_000_000 {
            return Err("Hermite compressée PRC trop longue".into());
        }
        let group = |r: &mut Bits<'_>, k: usize| -> Result<Vec<[f64; 3]>, String> {
            let bits = ubits(r, 6)?;
            (0..k)
                .map(|_| if bits < 31 { point_var(r, bits, tol) } else { vec3(r) })
                .collect()
        };
        let deltas = group(r, count.saturating_sub(2))?;
        let tangents = group(r, count)?;
        Ok(EdgeData::Hermite { deltas, tangents })
    }

    /// Courbe composite (FUN_00b5ae60) : dimension, fermeture, puis des
    /// courbes compressées autonomes (FUN_00b63890).
    fn composite(&self, reader: &Reader<'_>, r: &mut Bits<'_>) -> Result<EdgeData, String> {
        let dimension = r.uint()?;
        if dimension & !1 != 2 {
            return Err("courbe composite compressée PRC de dimension invalide".into());
        }
        r.bit()?;
        let n = r.uint()?;
        if n > 1_000_000 {
            return Err("trop de courbes composites PRC".into());
        }
        let mut parts = Vec::with_capacity(n as usize);
        for _ in 0..n {
            parts.push(self.free_curve(reader, r)?);
        }
        Ok(EdgeData::Composite(parts))
    }

    /// Courbe compressée hors face (FUN_00b63890) : un bit à 1, le type,
    /// les points de début et de fin, le contenu, puis les champs ajoutés
    /// au type 155.
    fn free_curve(&self, reader: &Reader<'_>, r: &mut Bits<'_>) -> Result<FreeCurve, String> {
        if r.bit()? == 0 {
            return Err("courbe compressée PRC absente".into());
        }
        let kind = entity_kind(r)?;
        let circle = if kind == Kind::Circle {
            Some(circle_kind(r)?)
        } else {
            None
        };
        let start = self.point(r)?;
        let end = self.point(r)?;
        let data = self.curve_content(reader, r, kind, circle)?;
        reader.schema.skip_extra(TYPE_TOPO_SINGLE_WIRE_BODY_COMPRESS, r)?;
        Ok(FreeCurve { start, end, data })
    }

    /// Contenu d'une courbe après ses sommets (méthode +0x24 de sa classe).
    fn curve_content(
        &self,
        reader: &Reader<'_>,
        r: &mut Bits<'_>,
        kind: Kind,
        circle: Option<CircleKind>,
    ) -> Result<EdgeData, String> {
        match kind {
            Kind::Line => Ok(EdgeData::Line),
            Kind::Circle => self.circle_content(r, circle.ok_or("classe de cercle compressé PRC absente")?),
            Kind::Hermite => self.hermite(r),
            Kind::Composite => self.composite(reader, r),
            other => Err(format!("courbe compressée PRC attendue, {other:?} lu")),
        }
    }

    /// Courbe de bord (RefOrCompressedCurve, FUN_00b62608) : un bit ; 0 →
    /// indice d'une arête, 1 → type ; NewLoop et EndLoop terminent une
    /// boucle ; une courbe prend l'indice suivant des arêtes iso (courbes
    /// des faces iso) ou ana, puis ses sommets de début et de fin et son
    /// contenu. Chaque courbe crée une co-arête dans la boucle.
    fn curve(
        &mut self,
        reader: &Reader<'_>,
        r: &mut Bits<'_>,
        loop_id: usize,
        face_orientation: Orientation,
        iso: bool,
    ) -> Result<CurveRead, String> {
        if r.bit()? == 0 {
            let index = self.reference(r)?;
            let coedge = self.coedge(loop_id);
            self.attach(coedge);
            self.reference_edge(index, coedge, face_orientation)?;
            return Ok(CurveRead::Coedge(coedge));
        }
        let kind = entity_kind(r)?;
        match kind {
            Kind::NewLoop => return Ok(CurveRead::NewLoop),
            Kind::EndLoop => return Ok(CurveRead::EndLoop),
            Kind::Line | Kind::Circle | Kind::Hermite | Kind::Composite => {}
            other => return Err(format!("courbe compressée PRC attendue, {other:?} lu")),
        }
        let circle = if kind == Kind::Circle {
            Some(circle_kind(r)?)
        } else {
            None
        };
        let coedge = self.coedge(loop_id);
        self.attach(coedge);
        let index = if iso {
            self.next_iso_edge += 1;
            self.next_iso_edge - 1
        } else {
            self.next_ana_edge += 1;
            self.next_ana_edge - 1
        };
        self.define_edge(index, coedge, face_orientation)?;
        let start = self.vertex(r)?;
        let end = self.vertex(r)?;
        let data = self.curve_content(reader, r, kind, circle)?;
        let shape = self.shape_of(&data, Some(start), Some(end));
        let edge = self.edges[index].get_or_insert_with(Edge::default);
        edge.start = Some(start);
        edge.end = Some(end);
        edge.shape = shape;
        edge.data = data;
        Ok(CurveRead::Coedge(coedge))
    }

    /// Boucle réduite à un sommet (FUN_00b62300, en fin de boucle) : une
    /// seule co-arête, celle qui a écrit une droite fermée sur un sommet ;
    /// l'arête perd sa courbe.
    fn vertex_loop(&mut self, loop_id: usize) -> bool {
        let [coedge] = self.loops[loop_id].coedges[..] else {
            return false;
        };
        let Some(index) = self.coedges[coedge].edge else {
            return false;
        };
        let Some(edge) = self.edges.get_mut(index).and_then(Option::as_mut) else {
            return false;
        };
        if edge.first == Some(coedge)
            && matches!(edge.data, EdgeData::Line)
            && edge.start.is_some()
            && edge.start == edge.end
        {
            edge.data = EdgeData::Degenerate;
            return true;
        }
        false
    }

    /// Bord d'une face ana (FUN_00b62300) : orientation de la première
    /// boucle, puis des courbes jusqu'à EndLoop, NewLoop ouvrant une boucle
    /// (et son orientation) ; sur un tore dont toutes les boucles sont des
    /// boucles-sommets, un point de la face suit. Rend les boucles.
    fn ana_loops(
        &mut self,
        reader: &Reader<'_>,
        r: &mut Bits<'_>,
        face_orientation: Orientation,
        torus: bool,
    ) -> Result<Vec<usize>, String> {
        let mut loops = Vec::new();
        let mut all_vertex_loops = true;
        let mut current = self.new_loop(r)?;
        loop {
            match self.curve(reader, r, current, face_orientation, false)? {
                CurveRead::Coedge(_) => {}
                read @ (CurveRead::NewLoop | CurveRead::EndLoop) => {
                    all_vertex_loops &= self.vertex_loop(current);
                    loops.push(current);
                    if matches!(read, CurveRead::EndLoop) {
                        break;
                    }
                    current = self.new_loop(r)?;
                }
            }
        }
        if torus && all_vertex_loops {
            self.point(r)?;
        }
        Ok(loops)
    }

    /// Contenu commun des faces (ContentCompressedFace, FUN_00b687ac) :
    /// orientation par rapport à la coque, puis pour une face iso la boucle
    /// (son orientation) et les deux premières courbes, pour une face ana
    /// l'indicateur de bord et les boucles. Rend l'orientation, les boucles
    /// et les deux co-arêtes de la face iso.
    fn face_content(
        &mut self,
        reader: &Reader<'_>,
        r: &mut Bits<'_>,
        kind: Kind,
    ) -> Result<(Orientation, Vec<usize>, Option<[usize; 2]>), String> {
        let orientation = r.bit()?;
        if matches!(
            kind,
            Kind::IsoPlane | Kind::IsoCylinder | Kind::IsoTorus | Kind::IsoSphere | Kind::IsoCone
        ) {
            self.mode = Mode::Iso;
            let loop_id = self.new_loop(r)?;
            let CurveRead::Coedge(first) = self.curve(reader, r, loop_id, orientation, true)? else {
                return Err("première courbe de face iso PRC absente".into());
            };
            let CurveRead::Coedge(second) = self.curve(reader, r, loop_id, orientation, true)? else {
                return Err("deuxième courbe de face iso PRC absente".into());
            };
            return Ok((orientation, vec![loop_id], Some([first, second])));
        }
        self.mode = Mode::Ana;
        if r.bit()? == 0 {
            return Ok((orientation, Vec::new(), None));
        }
        let loops = self.ana_loops(reader, r, orientation, kind == Kind::AnaTorus)?;
        Ok((orientation, loops, None))
    }

    /// Enchaîne les deux premières courbes d'une face iso (FUN_00b64788) :
    /// tant que la fin de la première n'est pas le début de la seconde, la
    /// première puis les deux changent de sens (trois essais). Rend le début
    /// de la première, le sommet commun et la fin de la seconde.
    fn chain(&mut self, coedges: [usize; 2]) -> (Option<usize>, Option<usize>, Option<usize>) {
        let flip = |o: Orientation| u8::from(o != 1);
        for attempt in 0..3 {
            let (_, a1) = self.oriented_ends(coedges[0]);
            let (b0, _) = self.oriented_ends(coedges[1]);
            if a1 == b0 {
                break;
            }
            match attempt {
                0 => self.coedges[coedges[0]].orientation = flip(self.coedges[coedges[0]].orientation),
                1 => {
                    for c in coedges {
                        self.coedges[c].orientation = flip(self.coedges[c].orientation);
                    }
                }
                _ => {}
            }
        }
        let (a0, a1) = self.oriented_ends(coedges[0]);
        let (_, b1) = self.oriented_ends(coedges[1]);
        (a0, a1, b1)
    }

    /// Fin d'une face iso (FUN_00b64788) : troisième et quatrième courbes
    /// (un bit à 1 si elles restent à déduire, sinon l'indice d'une arête
    /// déjà lue), sommet commun si les deux sont à déduire. Les courbes
    /// déduites prennent les indices suivants des arêtes iso : la troisième
    /// va de la fin de la deuxième courbe au sommet commun, la quatrième du
    /// sommet commun au début de la première.
    fn iso_end(
        &mut self,
        r: &mut Bits<'_>,
        coedges: [usize; 2],
        surface: Option<&Surface>,
        face_orientation: Orientation,
        loop_id: usize,
    ) -> Result<(), String> {
        let mut common = None;
        let third = if r.bit()? == 1 {
            None
        } else {
            let index = self.reference(r)?;
            let c = self.referenced(index, loop_id, face_orientation)?;
            let (s, e) = self.edge(index).map(|e| (e.start, e.end)).unwrap_or((None, None));
            common = if self.coedges[c].orientation == 0 { s } else { e };
            Some(c)
        };
        let fourth = if r.bit()? == 1 {
            None
        } else {
            let index = self.reference(r)?;
            let c = self.referenced(index, loop_id, face_orientation)?;
            let (s, e) = self.edge(index).map(|e| (e.start, e.end)).unwrap_or((None, None));
            common = if self.coedges[c].orientation == 0 { e } else { s };
            Some(c)
        };
        if third.is_none() && fourth.is_none() {
            common = Some(self.vertex(r)?);
        }
        let deduced = |d: &mut Self,
                       from: usize,
                       start: Option<usize>,
                       end: Option<usize>,
                       through: Option<usize>|
         -> Result<usize, String> {
            let c = d.coedge(loop_id);
            let index = d.next_iso_edge;
            d.next_iso_edge += 1;
            d.define_edge(index, c, face_orientation)?;
            let shape = d.coedges[from]
                .edge
                .map_or(EdgeShape::Unknown, |e| d.derived_shape(e, through, surface));
            let edge = d.edges[index].get_or_insert_with(Edge::default);
            edge.start = start;
            edge.end = end;
            edge.shape = shape;
            edge.data = EdgeData::Derived { opposite: from };
            Ok(c)
        };
        let third = match third {
            Some(c) => c,
            None => {
                let (_, _, v2) = self.chain(coedges);
                deduced(self, coedges[0], v2, common, v2)?
            }
        };
        self.attach(third);
        let fourth = match fourth {
            Some(c) => c,
            None => {
                let (v0, _, _) = self.chain(coedges);
                deduced(self, coedges[1], common, v0, common)?
            }
        };
        self.attach(fourth);
        Ok(())
    }

    /// Support d'une courbe déduite, en face de l'arête `from` sur la face :
    /// sur un plan (FUN_00b5f090), cercle de même axe par le sommet en face
    /// d'un cercle, droite sinon ; droite si `from` est une droite ;
    /// cercle de même axe que la surface de révolution passant par le
    /// sommet `through` (parallèle) ou cercle méridien tourné jusqu'à lui
    /// (FUN_00b5f520 : parallèle si |cos| entre la normale du cercle et
    /// l'axe dépasse 0,707).
    fn derived_shape(&self, from: usize, through: Option<usize>, surface: Option<&Surface>) -> EdgeShape {
        let Some(edge) = self.edge(from) else {
            return EdgeShape::Unknown;
        };
        if surface.is_some_and(|s| s.kind == super::TYPE_SURF_PLANE) {
            // FUN_00b5f090 : en face d'un cercle, cercle de même axe passant
            // par le sommet ; sinon droite.
            return match (&edge.shape, self.vertex_at(through)) {
                (
                    EdgeShape::Circle {
                        center,
                        normal: Some(n),
                        ..
                    },
                    Some(p),
                ) => {
                    let c = add(*center, scale(*n, dot(sub(p, *center), *n)));
                    EdgeShape::Circle {
                        center: c,
                        normal: Some(*n),
                        radius: norm(sub(p, c)),
                    }
                }
                (EdgeShape::Circle { .. }, _) => EdgeShape::Other,
                _ => EdgeShape::Line,
            };
        }
        match &edge.shape {
            EdgeShape::Line => EdgeShape::Line,
            EdgeShape::Circle { center, normal, radius } => {
                let (Some(p), Some(s)) = (self.vertex_at(through), surface) else {
                    return EdgeShape::Other;
                };
                let m = &s.transform;
                let (o, z) = ([m[12], m[13], m[14]], [m[8], m[9], m[10]]);
                let parallel = normal.is_some_and(|n| dot(n, z).abs() > PARALLEL_COSINE);
                if parallel {
                    // Parallèle : centre sur l'axe à la hauteur du sommet.
                    let c = add(o, scale(z, dot(sub(p, o), z)));
                    EdgeShape::Circle {
                        center: c,
                        normal: Some(z),
                        radius: norm(sub(p, c)),
                    }
                } else {
                    // Méridien : tourné autour de l'axe jusqu'au sommet.
                    let rp = unit(sub(sub(p, o), scale(z, dot(sub(p, o), z))));
                    let along = dot(sub(*center, o), z);
                    let dist = norm(sub(sub(*center, o), scale(z, along)));
                    let c = add(add(o, scale(z, along)), scale(rp, dist));
                    EdgeShape::Circle {
                        center: c,
                        normal: Some(unit(cross(z, rp))),
                        radius: *radius,
                    }
                }
            }
            _ => EdgeShape::Other,
        }
    }

    /// Face iso NURBS (FUN_00b69e20) : orientations de la face et de la
    /// boucle, trois bits de sens, NURBS, quatre bords (un bit à 1 : indice
    /// d'une arête ; sinon un bit à 1 pour un bord isoparamétrique, sinon un
    /// bit à 1 pour un cercle, à 0 pour une droite), puis le sommet entre
    /// deux bords écrits. Les bords désignés donnent leurs sommets aux
    /// coins ; les bords écrits prennent ensuite les indices suivants des
    /// arêtes iso, d'un coin au suivant.
    fn iso_nurbs(&mut self, r: &mut Bits<'_>) -> Result<FaceRead, String> {
        self.mode = Mode::Iso;
        let orientation = r.bit()?;
        let loop_orientation = r.bit()?;
        let senses = [r.bit()? == 1, r.bit()? == 1, r.bit()? == 1];
        let surface = self.nurbs(r)?;
        let loop_id = self.new_loop_with(loop_orientation);
        let mut coedges = [0usize; 4];
        let mut boundaries: [Option<Boundary>; 4] = [None, None, None, None];
        for i in 0..4 {
            let c = self.coedge(loop_id);
            self.attach(c);
            coedges[i] = c;
            if r.bit()? == 1 {
                let index = self.reference(r)?;
                if self.edge(index).and_then(|e| e.first).is_none() {
                    return Err("arête compressée PRC désignée avant sa lecture".into());
                }
                self.coedges[c].edge = Some(index);
                continue;
            }
            boundaries[i] = Some(if r.bit()? == 1 {
                Boundary::Iso
            } else if r.bit()? == 1 {
                let kind = circle_kind(r)?;
                Boundary::Curve(self.circle_content(r, kind)?)
            } else {
                Boundary::Curve(EdgeData::Line)
            });
        }
        let mut corners = [None; 4];
        for i in 0..4 {
            if boundaries[i].is_some() && boundaries[(i + 3) % 4].is_some() {
                corners[i] = Some(self.vertex(r)?);
            }
        }
        // Bords désignés : orientation, puis leurs sommets aux coins.
        for i in 0..4 {
            if boundaries[i].is_some() {
                continue;
            }
            let c = coedges[i];
            let Some((first, s, e)) = self.coedge_edge(c).map(|e| (e.first, e.start, e.end)) else {
                continue;
            };
            if let Some(first) = first {
                self.coedges[c].orientation = self.orientation_rule(first, c, orientation);
            }
            let (a, b) = if self.coedges[c].orientation == 0 {
                (e, s)
            } else {
                (s, e)
            };
            corners[i] = a;
            corners[(i + 1) % 4] = b;
        }
        // Côtés du domaine [u0, v0, u1, v1] parcourus : départ selon les deux
        // premiers bits, sens selon le troisième ; côté 0 : u = u0, 1 :
        // v = v0, 2 : u = u1, 3 : v = v1.
        let start: i32 = match (senses[0], senses[1]) {
            (false, false) => 0,
            (false, true) => 2,
            (true, false) => 1,
            (true, true) => 3,
        };
        let step = if senses[2] { 1 } else { -1 };
        let [du, dv] = surface.degree.map(|d| d as usize);
        let [nu, nv] = surface.count;
        let domain = [
            surface.u_knots.get(du).copied(),
            surface.v_knots.get(dv).copied(),
            surface.u_knots.get(nu).copied(),
            surface.v_knots.get(nv).copied(),
        ];
        for (i, boundary) in boundaries.into_iter().enumerate() {
            let Some(boundary) = boundary else { continue };
            let (s, e) = (corners[i], corners[(i + 1) % 4]);
            let data = match boundary {
                Boundary::Curve(data) => data,
                Boundary::Iso => {
                    let side = (start + step * i as i32).rem_euclid(4) as usize;
                    let along_v = side.is_multiple_of(2);
                    let curve = domain[side].and_then(|value| iso_curve(&surface, along_v, value));
                    // Orientée du coin de début vers le suivant.
                    match (curve, self.vertex_at(s), self.vertex_at(e)) {
                        (Some(c), Some(ps), Some(pe)) => match nurbs_ends(&c) {
                            Some((a, _)) if norm(sub(a, pe)) < norm(sub(a, ps)) => EdgeData::Nurbs(reversed(&c)),
                            _ => EdgeData::Nurbs(c),
                        },
                        (Some(c), ..) => EdgeData::Nurbs(c),
                        (None, ..) => EdgeData::Pending,
                    }
                }
            };
            let c = coedges[i];
            let index = self.next_iso_edge;
            self.next_iso_edge += 1;
            self.define_edge(index, c, orientation)?;
            let shape = self.shape_of(&data, s, e);
            let edge = self.edges[index].get_or_insert_with(Edge::default);
            edge.start = s;
            edge.end = e;
            edge.shape = shape;
            edge.data = data;
        }
        self.mode = Mode::None;
        Ok(FaceRead {
            surface: Some(nurbs_surface(surface)),
            is_iso: true,
            orientation,
            loops: vec![loop_id],
            deferred: None,
        })
    }

    /// Face compressée (FUN_00b61e58) : type puis lecture de sa classe ;
    /// l'orientation de la face n'est connue des faces suivantes qu'une fois
    /// la face lue.
    fn face(&mut self, reader: &mut Reader<'_>, r: &mut Bits<'_>) -> Result<FaceRead, String> {
        self.face_orientations.push(None);
        let face = self.face_read(reader, r);
        self.mode = Mode::None;
        if let Ok(f) = &face {
            if let Some(o) = self.face_orientations.last_mut() {
                *o = Some(f.orientation);
            }
        }
        face
    }

    fn face_read(&mut self, reader: &mut Reader<'_>, r: &mut Bits<'_>) -> Result<FaceRead, String> {
        let kind = entity_kind(r)?;
        match kind {
            Kind::IsoNurbs => self.iso_nurbs(r),
            Kind::IsoPlane | Kind::AnaPlane => {
                // Normale : x, y, puis le signe de z (FUN_00b6898c).
                let x = r.double()?;
                let y = r.double()?;
                let mut z = (1.0 - x * x - y * y).abs().sqrt();
                if r.bit()? == 0 {
                    z = -z;
                }
                let (orientation, loops, coedges) = self.face_content(reader, r, kind)?;
                let Some(c) = coedges else {
                    return Ok(FaceRead {
                        surface: None,
                        is_iso: false,
                        orientation,
                        loops,
                        deferred: Some(Deferred::Plane([x, y, z])),
                    });
                };
                let origin = self.points(&self.loop_vertices(&loops)).next().unwrap_or([0.0; 3]);
                let surface = Surface {
                    kind: super::TYPE_SURF_PLANE,
                    transform: frame(origin, [x, y, z], None),
                    uv: None,
                    shape: Shape::Plane,
                };
                self.iso_end(r, c, Some(&surface), orientation, loops[0])?;
                Ok(FaceRead {
                    surface: Some(surface),
                    is_iso: true,
                    orientation,
                    loops,
                    deferred: None,
                })
            }
            Kind::IsoCylinder | Kind::IsoSphere | Kind::IsoCone | Kind::IsoTorus => {
                let major_first = kind == Kind::IsoTorus && r.bit()? == 1;
                let (orientation, loops, coedges) = self.face_content(reader, r, kind)?;
                let coedges = coedges.ok_or("courbes de face iso PRC absentes")?;
                let surface = self.iso_surface(kind, coedges, major_first);
                self.iso_end(r, coedges, surface.as_ref(), orientation, loops[0])?;
                Ok(FaceRead {
                    surface,
                    is_iso: true,
                    orientation,
                    loops,
                    deferred: None,
                })
            }
            Kind::AnaCylinder => {
                let (orientation, loops, _) = self.face_content(reader, r, kind)?;
                let point = self.point(r)?;
                let direction = unit(self.point(r)?);
                Ok(FaceRead {
                    surface: None,
                    is_iso: false,
                    orientation,
                    loops,
                    deferred: Some(Deferred::Cylinder(point, direction)),
                })
            }
            Kind::AnaTorus => {
                // Repère : centre, axe X, axe Y ; rayons : longueurs des axes
                // (FUN_00b6ec58, FUN_008439d8 puis FUN_004d4054).
                let (orientation, loops, _) = self.face_content(reader, r, kind)?;
                let center = self.point(r)?;
                let x_axis = self.point(r)?;
                let y_axis = vec3(r)?;
                let (major, minor) = (norm(x_axis), norm(y_axis));
                let surface = Surface {
                    kind: super::TYPE_SURF_TORUS,
                    transform: frame(center, cross(x_axis, y_axis), Some(x_axis)),
                    uv: None,
                    shape: Shape::Torus { major, minor },
                };
                Ok(FaceRead {
                    surface: Some(surface),
                    is_iso: false,
                    orientation,
                    loops,
                    deferred: None,
                })
            }
            Kind::AnaSphere => {
                let (orientation, loops, _) = self.face_content(reader, r, kind)?;
                let center = self.point(r)?;
                Ok(FaceRead {
                    surface: None,
                    is_iso: false,
                    orientation,
                    loops,
                    deferred: Some(Deferred::Sphere(center)),
                })
            }
            Kind::AnaCone => {
                let (orientation, loops, _) = self.face_content(reader, r, kind)?;
                let axis_point = self.point(r)?;
                let apex = self.point(r)?;
                Ok(FaceRead {
                    surface: None,
                    is_iso: false,
                    orientation,
                    loops,
                    deferred: Some(Deferred::Cone(axis_point, apex)),
                })
            }
            Kind::AnaNurbs => {
                let (orientation, loops, _) = self.face_content(reader, r, kind)?;
                let surface = self.nurbs(r)?;
                Ok(FaceRead {
                    surface: Some(nurbs_surface(surface)),
                    is_iso: false,
                    orientation,
                    loops,
                    deferred: None,
                })
            }
            Kind::AnaGeneric => {
                // Surface ordinaire, lue par la fabrique sans entrer dans la
                // table des surfaces (FUN_00434a78, troisième argument 0).
                let (orientation, loops, _) = self.face_content(reader, r, kind)?;
                let kind = r.uint()?;
                let surface = if kind == 0 {
                    None
                } else {
                    Some(
                        reader
                            .surface_entity(kind, r)
                            .map_err(|e| format!("surface {kind} : {e}"))?,
                    )
                };
                Ok(FaceRead {
                    surface,
                    is_iso: false,
                    orientation,
                    loops,
                    deferred: None,
                })
            }
            other => Err(format!("face compressée PRC attendue, {other:?} lu")),
        }
    }

    fn points<'a>(&'a self, vertices: &'a [usize]) -> impl Iterator<Item = [f64; 3]> + 'a {
        vertices.iter().filter_map(|v| self.vertex_at(Some(*v)))
    }

    /// Sommets des arêtes des boucles, dans l'ordre (début puis fin de chaque
    /// arête).
    fn loop_vertices(&self, loops: &[usize]) -> Vec<usize> {
        loops
            .iter()
            .flat_map(|l| &self.loops[*l].coedges)
            .filter_map(|c| self.coedge_edge(*c))
            .flat_map(|e| [e.start, e.end])
            .flatten()
            .collect()
    }

    /// Surface ana construite après la lecture de tous les sommets.
    fn deferred_surface(&self, recipe: Deferred, loops: &[usize]) -> Surface {
        let vertices = self.loop_vertices(loops);
        let mut points = self.points(&vertices);
        match recipe {
            Deferred::Plane(normal) => {
                let origin = points.next().unwrap_or([0.0; 3]);
                Surface {
                    kind: super::TYPE_SURF_PLANE,
                    transform: frame(origin, normal, None),
                    uv: None,
                    shape: Shape::Plane,
                }
            }
            Deferred::Cylinder(point, direction) => {
                let radii: Vec<f64> = points
                    .map(|p| {
                        let q = sub(p, point);
                        norm(sub(q, scale(direction, dot(q, direction))))
                    })
                    .collect();
                let radius = if radii.is_empty() {
                    0.0
                } else {
                    radii.iter().sum::<f64>() / radii.len() as f64
                };
                Surface {
                    kind: super::TYPE_SURF_CYLINDER,
                    transform: frame(point, direction, None),
                    uv: None,
                    shape: Shape::Cylinder { radius },
                }
            }
            Deferred::Sphere(center) => {
                let radius = points.next().map(|p| norm(sub(p, center))).unwrap_or(0.0);
                Surface {
                    kind: super::TYPE_SURF_SPHERE,
                    transform: frame(center, [0.0, 0.0, 1.0], None),
                    uv: None,
                    shape: Shape::Sphere { radius },
                }
            }
            Deferred::Cone(axis_point, apex) => {
                let z = unit(sub(axis_point, apex));
                let far = points
                    .map(|p| {
                        let q = sub(p, apex);
                        let h = dot(q, z);
                        (norm(sub(q, scale(z, h))), h)
                    })
                    .fold(
                        None,
                        |best: Option<(f64, f64)>, x| {
                            if best.is_none_or(|b| x.0 > b.0) {
                                Some(x)
                            } else {
                                best
                            }
                        },
                    );
                let (radius, height) = far.unwrap_or((0.0, 0.0));
                let semi_angle = if height.abs() > 0.0 {
                    (radius / height).atan()
                } else {
                    0.0
                };
                let origin = add(apex, scale(z, height));
                Surface {
                    kind: super::TYPE_SURF_CONE,
                    transform: frame(origin, z, None),
                    uv: None,
                    shape: Shape::Cone { radius, semi_angle },
                }
            }
        }
    }

    /// Surface d'une face iso à partir de ses deux premières courbes.
    fn iso_surface(&self, kind: Kind, coedges: [usize; 2], major_first: bool) -> Option<Surface> {
        let c: Vec<&Edge> = coedges.iter().filter_map(|e| self.coedge_edge(*e)).collect();
        let circles: Vec<([f64; 3], Option<[f64; 3]>, f64)> = c
            .iter()
            .filter_map(|e| match e.shape {
                EdgeShape::Circle { center, normal, radius } => Some((center, normal, radius)),
                _ => None,
            })
            .collect();
        let line = c
            .iter()
            .find(|e| matches!(e.shape, EdgeShape::Line))
            .and_then(|e| Some((self.vertex_at(e.start)?, self.vertex_at(e.end)?)));
        match kind {
            Kind::IsoCylinder => {
                let (center, normal, radius) = *circles.first()?;
                let axis = normal.or_else(|| line.map(|(a, b)| unit(sub(b, a))))?;
                Some(Surface {
                    kind: super::TYPE_SURF_CYLINDER,
                    transform: frame(center, axis, None),
                    uv: None,
                    shape: Shape::Cylinder { radius },
                })
            }
            Kind::IsoCone => {
                let (center, normal, radius) = *circles.first()?;
                let z = normal?;
                let (a, b) = line?;
                let at = |p: [f64; 3]| {
                    let q = sub(p, center);
                    let h = dot(q, z);
                    (norm(sub(q, scale(z, h))), h)
                };
                let ((ra, ha), (rb, hb)) = (at(a), at(b));
                let semi_angle = if (hb - ha).abs() > 0.0 {
                    ((rb - ra) / (hb - ha)).atan()
                } else {
                    0.0
                };
                Some(Surface {
                    kind: super::TYPE_SURF_CONE,
                    transform: frame(center, z, None),
                    uv: None,
                    shape: Shape::Cone { radius, semi_angle },
                })
            }
            Kind::IsoSphere => {
                let center = match circles.as_slice() {
                    [(c1, Some(n1), _), (c2, Some(n2), _)] => closest_point(*c1, *n1, *c2, *n2),
                    _ => None,
                }
                .or_else(|| circles.iter().max_by(|a, b| a.2.total_cmp(&b.2)).map(|c| c.0))?;
                let p = c.iter().find_map(|e| self.vertex_at(e.start))?;
                Some(Surface {
                    kind: super::TYPE_SURF_SPHERE,
                    transform: frame(center, [0.0, 0.0, 1.0], None),
                    uv: None,
                    shape: Shape::Sphere {
                        radius: norm(sub(p, center)),
                    },
                })
            }
            Kind::IsoTorus => {
                let [first, second] = circles.as_slice() else {
                    return None;
                };
                let (parallel, meridian) = if major_first { (first, second) } else { (second, first) };
                let axis = parallel.1?;
                let m = meridian.0;
                let center = add(parallel.0, scale(axis, dot(sub(m, parallel.0), axis)));
                let major = norm(sub(m, center));
                Some(Surface {
                    kind: super::TYPE_SURF_TORUS,
                    transform: frame(center, axis, Some(sub(m, center))),
                    uv: None,
                    shape: Shape::Torus {
                        major,
                        minor: meridian.2,
                    },
                })
            }
            _ => None,
        }
    }

    /// Courbe d'une arête, construite à partir de ses sommets.
    fn edge_curve(&self, index: usize, depth: usize) -> Option<Built> {
        let edge = self.edge(index)?;
        let (s, e) = (self.vertex_at(edge.start)?, self.vertex_at(edge.end)?);
        let EdgeData::Derived { opposite } = edge.data else {
            return build(&edge.data, s, e, self.point_tolerance);
        };
        match edge.shape {
            EdgeShape::Line => (norm(sub(e, s)) > DEGENERATE_LENGTH).then_some(Built::Line { start: s, end: e }),
            EdgeShape::Circle {
                center,
                normal: Some(normal),
                radius,
            } if radius > 0.0 => {
                // Sens : celui qui couvre le même angle que la courbe en
                // face ; un cercle complet tourne à l'opposé de la courbe en
                // face parcourue par sa co-arête.
                let facing = self.coedges.get(opposite).filter(|_| depth < 64);
                let facing_curve = facing.and_then(|c| self.edge_curve(c.edge?, depth + 1));
                let normal = match facing_curve {
                    Some(Built::Circle { normal: n, angle, .. }) => {
                        let n = if facing.is_some_and(|c| c.orientation == 0) {
                            scale(n, -1.0)
                        } else {
                            n
                        };
                        if edge.start == edge.end {
                            if dot(normal, n) > 0.0 {
                                scale(normal, -1.0)
                            } else {
                                normal
                            }
                        } else {
                            let forward = direct_angle(center, normal, s, e);
                            let backward = std::f64::consts::TAU - forward;
                            if (forward - angle).abs() <= (backward - angle).abs() {
                                normal
                            } else {
                                scale(normal, -1.0)
                            }
                        }
                    }
                    _ => normal,
                };
                let x = sub(s, center);
                let x = unit(sub(x, scale(normal, dot(x, normal))));
                let angle = if edge.start == edge.end {
                    std::f64::consts::TAU
                } else {
                    direct_angle(center, normal, s, e)
                };
                (norm(x) > 0.0).then_some(Built::Circle {
                    center,
                    normal,
                    x,
                    radius,
                    angle,
                })
            }
            _ => None,
        }
    }

    /// NURBS compressée (FUN_00b68f60).
    fn nurbs(&self, r: &mut Bits<'_>) -> Result<NurbsSurface, String> {
        let degree = [ubits(r, 5)?, ubits(r, 5)?];
        let multiplicities = |r: &mut Bits<'_>, degree: u32| -> Result<Vec<u32>, String> {
            let n = ubits(r, 16)? as usize;
            let bits = match degree + 1 {
                0..=3 => 2,
                4..=7 => 3,
                8..=15 => 4,
                16..=31 => 5,
                _ => return Err("degré de NURBS compressée PRC invalide".into()),
            };
            let mut out: Vec<u32> = Vec::with_capacity(n);
            for i in 0..n {
                if r.bit()? == 0 {
                    out.push(ubits(r, bits)?);
                } else {
                    let previous = *out
                        .get(i.wrapping_sub(1))
                        .ok_or("multiplicité de NURBS compressée PRC sans précédente")?;
                    out.push(previous);
                }
            }
            Ok(out)
        };
        let mult_u = multiplicities(r, degree[0])?;
        let mult_v = multiplicities(r, degree[1])?;
        let closed_u = r.bit()? == 1;
        let closed_v = r.bit()? == 1;
        let isomin_bits = ubits(r, 20)? + 1;
        let rest_bits = ubits(r, 20)? + 1;
        let count_of = |m: &[u32], d: u32| -> Result<usize, String> {
            let total: u64 = m.iter().map(|&x| u64::from(x)).sum();
            (total as i64 - i64::from(d) - 1)
                .try_into()
                .ok()
                .filter(|n: &usize| *n <= 1_000_000)
                .ok_or_else(|| "NURBS compressée PRC invalide".to_string())
        };
        let nu = count_of(&mult_u, degree[0])?;
        let nv = count_of(&mult_v, degree[1])?;
        let total = nu
            .checked_mul(nv)
            .filter(|t| *t <= 10_000_000)
            .ok_or("NURBS compressée PRC trop grande")?;
        let tol = self.tolerance / 5.0;
        let mut p = vec![[0.0f64; 3]; total];
        if total > 0 {
            p[0] = vec3(r)?;
            for j in 1..nv {
                p[j] = add(p[j - 1], point_var(r, isomin_bits, tol)?);
            }
            for i in 1..nu {
                p[i * nv] = add(p[(i - 1) * nv], point_var(r, isomin_bits, tol)?);
            }
            for i in 1..nu {
                for j in 1..nv {
                    let (p00, p10, p01) = (p[(i - 1) * nv + j - 1], p[i * nv + j - 1], p[(i - 1) * nv + j]);
                    let a = sub(p10, p00);
                    let b = sub(p01, p00);
                    let c = cross(a, b);
                    let (ua, uc) = (unit(a), unit(c));
                    let d = unit(cross(uc, ua));
                    let predicted = sub(add(p01, p10), p00);
                    p[i * nv + j] = match ubits(r, 2)? {
                        0 => predicted,
                        1 => add(predicted, scale(uc, dvar(r, rest_bits, tol)?)),
                        2 => {
                            let x = dvar(r, rest_bits, tol)?;
                            let y = dvar(r, rest_bits, tol)?;
                            add(predicted, add(scale(ua, x), scale(d, y)))
                        }
                        _ => add(predicted, point_var(r, rest_bits, tol)?),
                    };
                }
            }
        }
        // Nœuds distincts, uniformes entre 0 et 1 sauf indication.
        let knots = |r: &mut Bits<'_>, n: usize| -> Result<Vec<f64>, String> {
            let mut k: Vec<f64> = (0..n).map(|i| i as f64 / (n as f64 - 1.0)).collect();
            if r.bit()? == 1 {
                return Ok(k);
            }
            if r.bit()? == 0 {
                if r.bit()? == 1 && n >= 2 {
                    // Pseudo-uniforme : premier et dernier intervalles.
                    let bits = ubits(r, 6)?;
                    let step = 2f64.powi(bits as i32 - 1).recip();
                    let value = |r: &mut Bits<'_>| -> Result<f64, String> {
                        let d = if bits < 31 {
                            dvar(r, bits + 1, step)?
                        } else {
                            r.double()?
                        };
                        Ok(if d <= 0.0 { d + 1.0 } else { d } / (n as f64 - 1.0))
                    };
                    let first = value(r)?;
                    k[0] = k[1] - first;
                    let last = value(r)?;
                    k[n - 1] = k[n - 2] + last;
                }
            } else {
                let bits = ubits(r, 6)?;
                let step = 2f64.powi(bits as i32 - 1).recip();
                for i in 1..n.saturating_sub(1) {
                    let d = if bits < 31 {
                        dvar(r, bits + 1, step)?
                    } else {
                        r.double()?
                    };
                    k[i] = k[i - 1] + d;
                }
            }
            Ok(k)
        };
        let knots_u = knots(r, mult_u.len())?;
        let knots_v = knots(r, mult_v.len())?;
        let mut weights = vec![1.0; total];
        if r.bit()? == 1 {
            let bits = ubits(r, 6)?;
            if bits > 31 {
                return Err("poids de NURBS compressée PRC invalides".into());
            }
            if bits < 31 {
                let wtol = r.double()?;
                for w in &mut weights {
                    *w = dvar(r, bits + 1, wtol)?;
                }
            } else {
                for w in &mut weights {
                    *w = r.double()?;
                }
            }
        }
        // Surface fermée : la dernière rangée reprend la première, à partir
        // de la version 5096 seulement (FUN_00b68f60).
        let close = self.version > VERSION_NURBS_CLOSURE;
        if close && closed_v {
            for i in 0..nu {
                p[i * nv + nv - 1] = p[i * nv];
            }
        }
        if close && closed_u && nu > 0 {
            for j in 0..nv {
                p[(nu - 1) * nv + j] = p[j];
            }
        }
        let expand = |k: &[f64], m: &[u32]| -> Vec<f64> {
            k.iter()
                .zip(m)
                .flat_map(|(&k, &m)| std::iter::repeat_n(k, m as usize))
                .collect()
        };
        Ok(NurbsSurface {
            degree,
            count: [nu, nv],
            points: p.iter().zip(&weights).map(|(p, w)| [p[0], p[1], p[2], *w]).collect(),
            u_knots: expand(&knots_u, &mult_u),
            v_knots: expand(&knots_v, &mult_v),
        })
    }
}

fn nurbs_surface(n: NurbsSurface) -> Surface {
    Surface {
        kind: super::TYPE_SURF_NURBS,
        transform: IDENTITY,
        uv: None,
        shape: Shape::Nurbs(Box::new(n)),
    }
}

/// Bilan de lecture des faces compressées, pour le diagnostic.
#[derive(Debug, Clone, Default)]
pub struct CompressedStats {
    pub faces: usize,
    pub iso: usize,
    pub without_surface: usize,
    /// Plus grande tolérance d'approximation des corps compressés.
    pub tolerance: f64,
    pub edges: usize,
    /// Arêtes sans courbe : dégénérées (boucle-sommet, bord réduit à un
    /// point), puis celles dont la courbe n'a pas pu être construite.
    pub degenerate_edges: usize,
    pub edges_without_curve: usize,
    /// Co-arêtes d'orientation restée inconnue.
    pub unknown_orientations: usize,
    /// Courbes par sorte : Hermite, composites, bords isoparamétriques de
    /// NURBS, déduites des faces iso.
    pub hermite: usize,
    pub composite: usize,
    pub iso_boundaries: usize,
    pub derived: usize,
    /// Arêtes sans courbe constructible par sorte de contenu : désignée
    /// jamais lue, droite, cercle, Hermite, composite, bord NURBS, déduite.
    pub missing_by_kind: [usize; 7],
    /// Cercles non constructibles (points alignés), remplacés par une droite
    /// comme le fait FUN_00b62608.
    pub circle_fallbacks: usize,
    /// Sorte de contenu de chaque arête compressée (indice dans la
    /// topologie) : droite, cercle général, par trois points, complet,
    /// Hermite, composite, bord NURBS, déduite (droite, cercle).
    pub edge_kinds: HashMap<usize, &'static str>,
}

impl CompressedStats {
    fn add(&mut self, other: &CompressedStats) {
        self.faces += other.faces;
        self.iso += other.iso;
        self.without_surface += other.without_surface;
        self.tolerance = self.tolerance.max(other.tolerance);
        self.edges += other.edges;
        self.degenerate_edges += other.degenerate_edges;
        self.edges_without_curve += other.edges_without_curve;
        self.unknown_orientations += other.unknown_orientations;
        self.hermite += other.hermite;
        self.composite += other.composite;
        self.iso_boundaries += other.iso_boundaries;
        self.derived += other.derived;
        self.circle_fallbacks += other.circle_fallbacks;
        self.edge_kinds.extend(other.edge_kinds.iter().map(|(k, v)| (*k, *v)));
        for (a, b) in self.missing_by_kind.iter_mut().zip(other.missing_by_kind) {
            *a += b;
        }
    }
}

/// Tables de passage des indices compressés aux entités topologiques.
#[derive(Default)]
struct Output {
    vertices: HashMap<usize, Option<usize>>,
    edges: HashMap<usize, usize>,
}

impl Reader<'_> {
    /// Courbe construite, rangée dans `compressed_curves` (indice relatif).
    fn push_built(&mut self, built: Built) -> usize {
        let curve = match built {
            Built::Line { start, end } => Curve {
                kind: TYPE_CRV_LINE,
                is_3d: true,
                transform: frame_x(start, sub(end, start)),
                interval: [0.0, norm(sub(end, start))],
                coeff: [1.0, 0.0],
                shape: CurveShape::Line,
            },
            Built::Circle {
                center,
                normal,
                x,
                radius,
                angle,
            } => Curve {
                kind: TYPE_CRV_CIRCLE,
                is_3d: true,
                transform: frame(center, normal, Some(x)),
                interval: [0.0, angle],
                coeff: [1.0, 0.0],
                shape: CurveShape::Circle { radius },
            },
            Built::Nurbs(c) => {
                let d = c.degree as usize;
                let interval = [
                    c.knots.get(d).copied().unwrap_or(0.0),
                    c.knots.get(c.knots.len().saturating_sub(d + 1)).copied().unwrap_or(0.0),
                ];
                Curve {
                    kind: TYPE_CRV_NURBS,
                    is_3d: true,
                    transform: IDENTITY,
                    interval,
                    coeff: [1.0, 0.0],
                    shape: CurveShape::Nurbs {
                        degree: c.degree,
                        points: c.points,
                        knots: c.knots,
                    },
                }
            }
            Built::Composite(parts) => {
                let curves: Vec<usize> = parts.into_iter().map(|p| self.push_built(p)).collect();
                let length: f64 = curves
                    .iter()
                    .map(|k| self.compressed_curves[*k].interval[1] - self.compressed_curves[*k].interval[0])
                    .sum();
                Curve {
                    kind: TYPE_CRV_COMPOSITE,
                    is_3d: true,
                    transform: IDENTITY,
                    interval: [0.0, length],
                    coeff: [1.0, 0.0],
                    shape: CurveShape::Composite { curves },
                }
            }
        };
        self.compressed_curves.push(curve);
        self.compressed_curves.len() - 1
    }

    fn compressed_vertex(&mut self, d: &Decoder, index: Option<usize>, out: &mut Output) -> Option<usize> {
        let index = index?;
        if let Some(id) = out.vertices.get(&index) {
            return *id;
        }
        let id = d.vertex_at(Some(index)).map(|point| {
            self.topology.push(Topo::Vertex { point });
            self.topology.len() - 1
        });
        out.vertices.insert(index, id);
        id
    }

    fn compressed_edge(
        &mut self,
        d: &Decoder,
        index: usize,
        out: &mut Output,
        stats: &mut CompressedStats,
    ) -> Option<usize> {
        if let Some(id) = out.edges.get(&index) {
            return Some(*id);
        }
        let edge = d.edge(index)?;
        let start = self.compressed_vertex(d, edge.start, out);
        let end = self.compressed_vertex(d, edge.end, out);
        stats.edges += 1;
        match &edge.data {
            EdgeData::Hermite { .. } => stats.hermite += 1,
            EdgeData::Composite(_) => stats.composite += 1,
            EdgeData::Nurbs(_) => stats.iso_boundaries += 1,
            EdgeData::Derived { .. } => stats.derived += 1,
            _ => {}
        }
        let curve = d.edge_curve(index, 0);
        if let (EdgeData::Circle { .. }, Some(Built::Line { .. })) = (&edge.data, &curve) {
            stats.circle_fallbacks += 1;
        }
        let curve = curve.map(|b| self.push_built(b));
        if curve.is_none() {
            // Droite de longueur nulle (FUN_00b66da0 : direction Z,
            // intervalle vide) ou boucle-sommet.
            let length = d
                .vertex_at(edge.start)
                .zip(d.vertex_at(edge.end))
                .map(|(s, e)| norm(sub(e, s)));
            let degenerate = matches!(edge.data, EdgeData::Degenerate)
                || (matches!(edge.data, EdgeData::Line | EdgeData::Derived { .. })
                    && length.is_some_and(|l| l <= DEGENERATE_LENGTH));
            if degenerate {
                stats.degenerate_edges += 1;
            } else {
                stats.edges_without_curve += 1;
                let kind = match edge.data {
                    EdgeData::Pending | EdgeData::Degenerate => 0,
                    EdgeData::Line => 1,
                    EdgeData::Circle { .. } => 2,
                    EdgeData::Hermite { .. } => 3,
                    EdgeData::Composite(_) => 4,
                    EdgeData::Nurbs(_) => 5,
                    EdgeData::Derived { .. } => 6,
                };
                stats.missing_by_kind[kind] += 1;
            }
        }
        let id = self.topology.len();
        let kind = match (&edge.data, &edge.shape) {
            (EdgeData::Line, _) => "droite",
            (
                EdgeData::Circle {
                    kind: CircleKind::General,
                    big: true,
                    ..
                },
                _,
            ) => "cercle général grand",
            (
                EdgeData::Circle {
                    kind: CircleKind::General,
                    ..
                },
                _,
            ) => "cercle général",
            (
                EdgeData::Circle {
                    kind: CircleKind::ThreePoints,
                    ..
                },
                _,
            ) => "cercle trois points",
            (
                EdgeData::Circle {
                    kind: CircleKind::Full, ..
                },
                _,
            ) => "cercle complet",
            (EdgeData::Hermite { .. }, _) => "Hermite",
            (EdgeData::Composite(_), _) => "composite",
            (EdgeData::Nurbs(_), _) => "bord NURBS",
            (EdgeData::Derived { .. }, EdgeShape::Circle { .. }) => "déduite cercle",
            (EdgeData::Derived { .. }, _) => "déduite droite",
            _ => "autre",
        };
        stats.edge_kinds.insert(id, kind);
        self.topology.push(Topo::Edge {
            curve,
            interval: None,
            start,
            end,
        });
        if curve.is_some() {
            self.compressed_edges.push(id);
        }
        out.edges.insert(index, id);
        Some(id)
    }

    /// Boucles d'une face compressée, en entités topologiques.
    fn compressed_loops(
        &mut self,
        d: &Decoder,
        loops: &[usize],
        out: &mut Output,
        stats: &mut CompressedStats,
    ) -> Vec<usize> {
        let mut ids = Vec::with_capacity(loops.len());
        for l in loops {
            let data = &d.loops[*l];
            let mut coedges = Vec::with_capacity(data.coedges.len());
            for c in &data.coedges {
                let coedge = &d.coedges[*c];
                let edge = coedge.edge.and_then(|e| self.compressed_edge(d, e, out, stats));
                stats.unknown_orientations += usize::from(coedge.orientation > 1);
                self.topology.push(Topo::CoEdge {
                    edge,
                    uv_curve: None,
                    orientation: coedge.orientation,
                    uv_orientation: 2,
                });
                coedges.push(self.topology.len() - 1);
            }
            self.topology.push(Topo::Loop {
                orientation: data.orientation,
                coedges,
            });
            ids.push(self.topology.len() - 1);
        }
        ids
    }

    /// Corps compressé (FUN_00b89c2c) : ContentBody, puis les données
    /// compressées (FUN_00b74748) : tolérance, nombre de bits des
    /// références, nombres de sommets et d'arêtes des faces iso, connexes,
    /// coques et faces, BaseTopology de chaque face, ordre final des faces
    /// (faces iso écrites d'abord) ; les champs ajoutés au type 156 sont lus
    /// par l'appelant.
    pub(super) fn compressed_brep(&mut self, r: &mut Bits<'_>) -> Result<Topo, String> {
        self.base(r)?;
        r.u8()?;
        self.schema.skip_extra(TYPE_TOPO_BODY, r)?;
        let tolerance = r.double()?;
        let reference_bits = bits_then_uint(r)?;
        let iso_vertex_count = ubits(r, reference_bits)? as usize;
        let iso_edge_count = ubits(r, reference_bits)? as usize;
        let mut d = Decoder {
            version: self.schema.version,
            tolerance,
            point_tolerance: tolerance / 100.0,
            reference_bits,
            iso_vertex_count,
            vertices: Vec::new(),
            edges: Vec::new(),
            coedges: Vec::new(),
            loops: Vec::new(),
            face_orientations: Vec::new(),
            next_iso_vertex: 0,
            next_ana_vertex: 0,
            next_iso_edge: 0,
            next_ana_edge: iso_edge_count,
            mode: Mode::None,
        };
        // Connexes → coques → faces lues ; chaque coque garde ses faces et
        // l'indicateur iso de chacune, dans l'ordre final.
        let mut connexes: Vec<Vec<(Vec<FaceRead>, Vec<bool>)>> = Vec::new();
        let read_shell = |d: &mut Decoder,
                          reader: &mut Reader<'_>,
                          r: &mut Bits<'_>|
         -> Result<(Vec<FaceRead>, Vec<bool>), String> {
            let n = if r.bit()? == 1 { 1 } else { bits_then_uint(r)? as usize };
            if n > 1_000_000 {
                return Err("trop de faces compressées PRC".into());
            }
            let mut faces = Vec::with_capacity(n);
            for f in 0..n {
                faces.push(d.face(reader, r).map_err(|e| format!("face {f} : {e}"))?);
            }
            let mut iso = Vec::with_capacity(n);
            for _ in 0..n {
                iso.push(r.bit()? == 1);
            }
            Ok((faces, iso))
        };
        if r.bit()? == 1 {
            connexes.push(vec![read_shell(&mut d, self, r)?]);
        } else {
            let n = bits_then_uint(r)?;
            for _ in 0..n {
                let m = bits_then_uint(r)?;
                let mut shells = Vec::new();
                for _ in 0..m {
                    shells.push(read_shell(&mut d, self, r)?);
                }
                connexes.push(shells);
            }
        }
        // BaseTopology de chaque face, dans l'ordre de lecture.
        for shells in &connexes {
            for (faces, _) in shells {
                for _ in faces {
                    self.base(r)?;
                }
            }
        }
        let mut stats = CompressedStats {
            tolerance,
            ..CompressedStats::default()
        };
        let mut out = Output::default();
        let mut connex_ids = Vec::new();
        for shells in connexes {
            let mut shell_ids = Vec::new();
            for (faces, iso) in shells {
                // Faces écrites iso d'abord ; la i-ème face finale est la
                // suivante des faces iso ou des autres selon son indicateur.
                let ones = iso.iter().filter(|b| **b).count();
                let (mut next_iso, mut next_other) = (0, ones);
                let mut slots: Vec<Option<FaceRead>> = faces.into_iter().map(Some).collect();
                let mut entries = Vec::with_capacity(slots.len());
                for is_iso in iso {
                    let from = if is_iso {
                        next_iso += 1;
                        next_iso - 1
                    } else {
                        next_other += 1;
                        next_other - 1
                    };
                    let mut face = slots
                        .get_mut(from)
                        .and_then(Option::take)
                        .ok_or("ordre des faces compressées PRC incohérent")?;
                    if face.is_iso != is_iso {
                        return Err("indicateur iso de face compressée PRC incohérent".into());
                    }
                    if let Some(recipe) = face.deferred.take() {
                        face.surface = Some(d.deferred_surface(recipe, &face.loops));
                    }
                    stats.faces += 1;
                    stats.iso += usize::from(face.is_iso);
                    stats.without_surface += usize::from(face.surface.is_none());
                    let surface = face.surface.map(|s| {
                        self.compressed_surfaces.push(s);
                        self.compressed_surfaces.len() - 1
                    });
                    let loops = self.compressed_loops(&d, &face.loops, &mut out, &mut stats);
                    let id = self.topology.len();
                    self.topology.push(Topo::Face {
                        surface,
                        domain: None,
                        loops,
                        outer: -1,
                    });
                    self.compressed_faces.push(id);
                    if face.is_iso {
                        self.compressed_iso.push(id);
                    }
                    entries.push((id, face.orientation));
                }
                let id = self.topology.len();
                self.topology.push(Topo::Shell {
                    closed: false,
                    faces: entries,
                });
                shell_ids.push(id);
            }
            let id = self.topology.len();
            self.topology.push(Topo::Connex { shells: shell_ids });
            connex_ids.push(id);
        }
        self.compressed_stats.add(&stats);
        Ok(Topo::Brep { connexes: connex_ids })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prc_iso::PrcSchema;

    /// Écriture de bits, poids fort d'abord.
    #[derive(Default)]
    struct Writer {
        bits: Vec<u8>,
    }

    impl Writer {
        fn bits(&mut self, value: u64, n: u32) -> &mut Self {
            for k in (0..n).rev() {
                self.bits.push(((value >> k) & 1) as u8);
            }
            self
        }

        /// Point compressé : 15 bits par coordonnée, en dix-millièmes.
        fn point(&mut self, p: [i64; 3]) -> &mut Self {
            self.bits(15, 6);
            for c in p {
                self.bits(u64::from(c < 0), 1).bits(c.unsigned_abs(), 14);
            }
            self
        }

        fn bytes(&self) -> Vec<u8> {
            let mut out = vec![0u8; self.bits.len().div_ceil(8)];
            for (i, b) in self.bits.iter().enumerate() {
                out[i / 8] |= b << (7 - i % 8);
            }
            out
        }
    }

    fn decoder() -> Decoder {
        Decoder {
            version: u32::MAX,
            tolerance: 0.01,
            point_tolerance: 1e-4,
            reference_bits: 4,
            iso_vertex_count: 8,
            vertices: Vec::new(),
            edges: Vec::new(),
            coedges: Vec::new(),
            loops: Vec::new(),
            face_orientations: Vec::new(),
            next_iso_vertex: 0,
            next_ana_vertex: 0,
            next_iso_edge: 0,
            next_ana_edge: 8,
            mode: Mode::None,
        }
    }

    fn reader(schema: &PrcSchema) -> Reader<'_> {
        Reader {
            schema,
            topology: Vec::new(),
            surfaces: Vec::new(),
            curves: Vec::new(),
            compressed_surfaces: Vec::new(),
            compressed_faces: Vec::new(),
            compressed_iso: Vec::new(),
            compressed_stats: CompressedStats::default(),
            compressed_curves: Vec::new(),
            compressed_edges: Vec::new(),
            depth: 0,
        }
    }

    #[test]
    fn variable_bit_numbers() {
        let mut w = Writer::default();
        w.bits(0b10110, 5).bits(1, 1).bits(5, 3).bits(0, 1).bits(3, 3);
        let bytes = w.bytes();
        let mut r = Bits::new(&bytes);
        assert_eq!(ubits(&mut r, 5).unwrap(), 22);
        assert_eq!(dvar(&mut r, 4, 0.5).unwrap(), -2.5);
        assert_eq!(dvar(&mut r, 4, 0.5).unwrap(), 1.5);
        assert_eq!(dvar(&mut r, 0, 0.5).unwrap(), 0.0);
    }

    /// Face iso cylindrique : ligne (1,0,0)→(1,0,2), arc de centre (0,0,2)
    /// jusqu'à (0,1,2), sommet commun des courbes déduites (0,1,0).
    #[test]
    fn iso_cylinder_face() {
        let mut w = Writer::default();
        w.bits(0, 1).bits(3, 4); // IsoCylinder
        w.bits(1, 1).bits(1, 1); // orientations face et boucle
                                 // Ligne : nouvelle courbe, type 0, sommets nouveaux.
        w.bits(1, 1).bits(1, 1).bits(0, 2);
        w.bits(1, 1).point([10000, 0, 0]);
        w.bits(1, 1).point([10000, 0, 20000]);
        // Arc : type 1, cercle général ; début = sommet 1, fin nouvelle,
        // centre, angle < π.
        w.bits(1, 1).bits(1, 1).bits(1, 2).bits(0, 1);
        w.bits(0, 1).bits(1, 4);
        w.bits(1, 1).point([0, 10000, 20000]);
        w.point([0, 0, 20000]).bits(0, 1);
        // Troisième et quatrième courbes à déduire, sommet commun.
        w.bits(1, 1).bits(1, 1);
        w.bits(1, 1).point([0, 10000, 0]);
        let bytes = w.bytes();
        let mut r = Bits::new(&bytes);
        let schema = PrcSchema::default();
        let mut reader = reader(&schema);
        let mut d = decoder();
        let face = d.face(&mut reader, &mut r).unwrap();
        assert!(face.is_iso);
        assert_eq!(r.pos, w.bits.len(), "tout le flux est lu");
        let surface = face.surface.expect("cylindre");
        let Shape::Cylinder { radius } = surface.shape else {
            panic!("cylindre attendu")
        };
        assert!((radius - 1.0).abs() < 1e-9);
        let m = surface.transform;
        assert!((m[10].abs() - 1.0).abs() < 1e-9, "axe Z");
        assert_eq!(surface.distance([0.0, -1.0, 5.0]).map(|x| x < 1e-9), Some(true));
        // Arêtes : deux lues, deux déduites (ligne puis cercle du bas).
        assert_eq!(d.next_iso_edge, 4);
        assert!(matches!(d.edges[2].as_ref().unwrap().shape, EdgeShape::Line));
        let EdgeShape::Circle { center, radius, .. } = d.edges[3].as_ref().unwrap().shape else {
            panic!("cercle attendu")
        };
        assert!(norm(center) < 1e-9 && (radius - 1.0).abs() < 1e-9);
        // Boucle fermée : quatre co-arêtes dans le sens de leurs arêtes, la
        // fin de chacune au début de la suivante.
        let coedges = &d.loops[face.loops[0]].coedges;
        assert_eq!(coedges.len(), 4);
        for (k, c) in coedges.iter().enumerate() {
            assert_eq!(d.coedges[*c].orientation, 1);
            let (_, end) = d.oriented_ends(*c);
            let (next, _) = d.oriented_ends(coedges[(k + 1) % 4]);
            assert_eq!(end, next, "co-arête {k}");
        }
        // Courbe du bas : quart de cercle de (0,1,0) à (1,0,0), en sens
        // inverse de celui du haut.
        let Some(Built::Circle { normal, angle, .. }) = d.edge_curve(3, 0) else {
            panic!("cercle attendu")
        };
        assert!((angle - std::f64::consts::FRAC_PI_2).abs() < 1e-6);
        assert!(normal[2] < 0.0);
        let Some(Built::Circle { normal: top, .. }) = d.edge_curve(1, 0) else {
            panic!("cercle attendu")
        };
        assert!(top[2] > 0.0);
    }

    /// Hermite à deux points : segment cubique de Bézier, tangentes
    /// unitaires mises à l'échelle du tiers de la corde.
    #[test]
    fn hermite_is_a_cubic() {
        let Some(Built::Nurbs(c)) = hermite_curve(
            [0.0; 3],
            [3.0, 0.0, 0.0],
            &[],
            &[[0.0, 2.0, 0.0], [0.0, -5.0, 0.0]],
            1e-6,
        ) else {
            panic!("NURBS attendue")
        };
        assert_eq!(c.degree, 3);
        assert_eq!(c.knots, vec![0.0, 0.0, 0.0, 0.0, 3.0, 3.0, 3.0, 3.0]);
        assert_eq!(c.points[1], [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(c.points[2], [3.0, 1.0, 0.0, 1.0]);
    }

    /// Bord isoparamétrique d'une surface bilinéaire : la droite du bord.
    #[test]
    fn iso_curve_of_bilinear_patch() {
        let s = NurbsSurface {
            degree: [1, 1],
            count: [2, 2],
            points: vec![
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 1.0, 0.0, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [1.0, 1.0, 1.0, 1.0],
            ],
            u_knots: vec![0.0, 0.0, 1.0, 1.0],
            v_knots: vec![0.0, 0.0, 1.0, 1.0],
        };
        let c = iso_curve(&s, true, 1.0).unwrap();
        assert_eq!(c.points, vec![[1.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0, 1.0]]);
        let c = iso_curve(&s, false, 0.5).unwrap();
        assert_eq!(c.points, vec![[0.0, 0.5, 0.0, 1.0], [1.0, 0.5, 0.5, 1.0]]);
        // S(u, v) = (u, v, uv) : Su = (1, 0, v), Sv = (0, 1, u).
        let [p, su, sv] = super::super::nurbs_surface_derivatives(&s, 0.5, 0.25).unwrap();
        assert_eq!(p, [0.5, 0.25, 0.125]);
        assert_eq!(su, [1.0, 0.0, 0.25]);
        assert_eq!(sv, [0.0, 1.0, 0.5]);
    }
}
