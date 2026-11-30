// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Géométrie exacte (section 3, PRC_TYPE_ASM_FileStructureGeometry) :
//! contextes topologiques et corps B-rep (ISO 14739-1 §8.3.8, §8.9), lus
//! comme libA3DLIBS. Les entités partagées sont désignées par des pointeurs :
//! un bit à 1 suivi d'un indice dans la table des entités déjà lues, ou un
//! bit à 0 suivi du type (0 : pointeur nul) et du contenu ; l'entité entre
//! dans la table avant la lecture de son contenu (FUN_0099ce98 pour la
//! topologie, FUN_00434734 pour les surfaces).

use super::tree::read_cartesian;
use super::{content_base, read_doubles, read_own_name, Bits, PrcSchema};
use crate::geom::apply;

#[path = "prc_brep_compressed.rs"]
mod compressed;
pub use compressed::CompressedStats;
use compressed::TYPE_TOPO_BREP_DATA_COMPRESS;

const TYPE_FILE_STRUCTURE_GEOMETRY: u32 = 306;
const TYPE_TOPO_CONTEXT: u32 = 141;
const TYPE_TOPO_ITEM: u32 = 142;
const TYPE_TOPO_MULTIPLE_VERTEX: u32 = 143;
const TYPE_TOPO_UNIQUE_VERTEX: u32 = 144;
const TYPE_TOPO_WIRE_EDGE: u32 = 145;
const TYPE_TOPO_EDGE: u32 = 146;
const TYPE_TOPO_COEDGE: u32 = 147;
const TYPE_TOPO_LOOP: u32 = 148;
const TYPE_TOPO_FACE: u32 = 149;
const TYPE_TOPO_SHELL: u32 = 150;
const TYPE_TOPO_CONNEX: u32 = 151;
const TYPE_TOPO_BODY: u32 = 152;
const TYPE_TOPO_BREP_DATA: u32 = 154;

const TYPE_CRV_BASE: u32 = 11;
const TYPE_CRV_NURBS: u32 = 13;
const TYPE_CRV_CIRCLE: u32 = 14;
const TYPE_CRV_COMPOSITE: u32 = 15;
const TYPE_CRV_LINE: u32 = 22;

const TYPE_SURF_BASE: u32 = 76;
const TYPE_SURF_BLEND03: u32 = 79;
const TYPE_SURF_NURBS: u32 = 80;
const TYPE_SURF_CONE: u32 = 81;
const TYPE_SURF_CYLINDER: u32 = 82;
const TYPE_SURF_OFFSET: u32 = 84;
const TYPE_SURF_PLANE: u32 = 86;
const TYPE_SURF_RULED: u32 = 87;
const TYPE_SURF_SPHERE: u32 = 88;
const TYPE_SURF_TORUS: u32 = 92;

pub const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// Orientation d'un élément par rapport à son support : 0 opposée,
/// 1 identique, 2 inconnue.
pub type Orientation = u8;

/// Entité topologique ; les liens sont des indices dans `Brep::topology`,
/// les géométries des indices dans `surfaces` et `curves`.
#[derive(Debug, Clone)]
pub enum Topo {
    /// Réservée pendant la lecture de son contenu.
    Pending,
    Vertex {
        point: [f64; 3],
    },
    /// Sommet moyen de plusieurs points.
    MultipleVertex {
        points: Vec<[f64; 3]>,
    },
    WireEdge {
        curve: Option<usize>,
        interval: Option<[f64; 2]>,
    },
    Edge {
        curve: Option<usize>,
        interval: Option<[f64; 2]>,
        start: Option<usize>,
        end: Option<usize>,
    },
    CoEdge {
        edge: Option<usize>,
        uv_curve: Option<usize>,
        orientation: Orientation,
        uv_orientation: Orientation,
    },
    Loop {
        orientation: Orientation,
        coedges: Vec<usize>,
    },
    Face {
        surface: Option<usize>,
        domain: Option<[f64; 4]>,
        loops: Vec<usize>,
        outer: i32,
    },
    Shell {
        closed: bool,
        faces: Vec<(usize, Orientation)>,
    },
    Connex {
        shells: Vec<usize>,
    },
    Brep {
        connexes: Vec<usize>,
    },
}

/// Reparamétrage d'une surface (UVParameterization) : paramètre implicite
/// u' = a_u·u + b_u (v de même), u et v échangés si `swap`.
#[derive(Debug, Clone, Copy)]
pub struct UvParameterization {
    pub swap: bool,
    /// u min, v min, u max, v max.
    pub domain: [f64; 4],
    pub u_coeff: [f64; 2],
    pub v_coeff: [f64; 2],
}

/// Forme canonique d'une surface (dans son repère local).
#[derive(Debug, Clone)]
pub enum Shape {
    /// Plan XY.
    Plane,
    /// Cylindre d'axe Z.
    Cylinder {
        radius: f64,
    },
    /// Cône d'axe Z : rayon en Z = 0, demi-angle.
    Cone {
        radius: f64,
        semi_angle: f64,
    },
    Sphere {
        radius: f64,
    },
    /// Tore d'axe Z : rayon majeur, rayon mineur.
    Torus {
        major: f64,
        minor: f64,
    },
    /// Raccord interpolé (Blend03) : pour chaque paramètre, trois points de
    /// section avec leurs tangentes et dérivées secondes.
    Blend03(Box<Blend03>),
    /// NURBS : degrés, nombre de points en U et en V, points de contrôle
    /// (x, y, z, poids), nœuds en U et en V.
    Nurbs(Box<NurbsSurface>),
    /// Réglée entre deux courbes (indices dans `curves`).
    Ruled {
        first: Option<usize>,
        second: Option<usize>,
    },
    /// Décalée d'une distance le long de la normale d'une autre surface
    /// (indice dans `surfaces`) ; FUN_00436480.
    Offset {
        base: Option<usize>,
        distance: f64,
    },
}

#[derive(Debug, Clone)]
pub struct NurbsSurface {
    pub degree: [u32; 2],
    /// Nombre de points de contrôle en U et en V.
    pub count: [usize; 2],
    pub points: Vec<[f64; 4]>,
    pub u_knots: Vec<f64>,
    pub v_knots: Vec<f64>,
}

/// Données d'un raccord Blend03, comme libA3DLIBS (FUN_00438644).
#[derive(Debug, Clone)]
pub struct Blend03 {
    pub parameters: Vec<f64>,
    pub multiplicities: Vec<i32>,
    /// Trois points par paramètre.
    pub positions: Vec<[f64; 3]>,
    pub position_weights: Vec<f64>,
    pub tangents: Vec<[f64; 3]>,
    pub tangent_weights: Vec<f64>,
    pub second_derivatives: Vec<[f64; 3]>,
    pub second_derivative_weights: Vec<f64>,
    pub values: [f64; 3],
    pub flags: [i32; 6],
    pub kinds: [u8; 3],
    pub rail_parameters: Vec<f64>,
}

/// Surface : type PRC, repère (matrice 4×4 en colonnes), paramétrage et
/// forme.
#[derive(Debug, Clone)]
pub struct Surface {
    pub kind: u32,
    pub transform: [f64; 16],
    pub uv: Option<UvParameterization>,
    pub shape: Shape,
}

/// Forme d'une courbe (dans son repère local).
#[derive(Debug, Clone)]
pub enum CurveShape {
    /// Réservée pendant la lecture de son contenu.
    Pending,
    /// NURBS : degré, points de contrôle (x, y, z, poids ; z = 0 en 2D,
    /// poids 1 si non rationnelle), nœuds.
    Nurbs {
        degree: u32,
        points: Vec<[f64; 4]>,
        knots: Vec<f64>,
    },
    /// Droite selon X.
    Line,
    /// Cercle du plan XY centré à l'origine.
    Circle { radius: f64 },
    /// Courbes mises bout à bout (indices dans `curves`), chacune sur son
    /// intervalle.
    Composite { curves: Vec<usize> },
}

/// Courbe : type PRC, dimension, repère, paramétrage (intervalle, t' =
/// a·t + b) et forme.
#[derive(Debug, Clone)]
pub struct Curve {
    pub kind: u32,
    pub is_3d: bool,
    pub transform: [f64; 16],
    pub interval: [f64; 2],
    pub coeff: [f64; 2],
    pub shape: CurveShape,
}

/// Contexte topologique : tolérances, échelle et corps.
#[derive(Debug, Clone)]
pub struct BrepContext {
    pub granularity: f64,
    pub tolerance: f64,
    pub scale: f64,
    /// Indice dans `topology` de chaque corps.
    pub bodies: Vec<usize>,
    pub topology: Vec<Topo>,
    pub surfaces: Vec<Surface>,
    pub curves: Vec<Curve>,
    /// Faces des corps compressés (type 156) du contexte.
    pub compressed: CompressedStats,
    /// Faces compressées iso (indices dans `topology`).
    pub compressed_iso: Vec<usize>,
}

struct Reader<'s> {
    schema: &'s PrcSchema,
    topology: Vec<Topo>,
    surfaces: Vec<Surface>,
    curves: Vec<Curve>,
    /// Surfaces des faces compressées, hors table des surfaces du contexte
    /// (elles ne sont jamais désignées) ; rangées après elle à la fin du
    /// contexte.
    compressed_surfaces: Vec<Surface>,
    /// Faces compressées dont la surface est un indice dans
    /// `compressed_surfaces`.
    compressed_faces: Vec<usize>,
    compressed_iso: Vec<usize>,
    compressed_stats: CompressedStats,
    /// Courbes des arêtes compressées, rangées après la table des courbes
    /// du contexte à la fin du contexte (comme les surfaces).
    compressed_curves: Vec<Curve>,
    /// Arêtes compressées dont la courbe est un indice dans
    /// `compressed_curves`.
    compressed_edges: Vec<usize>,
    /// Profondeur des entités en ligne en cours de lecture (surface
    /// décalée, réglée, courbe composite…).
    depth: usize,
}

/// Imbrication maximale des entités en ligne, comme les autres lectures
/// récursives : un fichier forgé ne doit pas épuiser la pile.
const MAX_DEPTH: usize = 64;

impl Reader<'_> {
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        if self.depth >= MAX_DEPTH {
            return Err("entités PRC imbriquées trop profondément".into());
        }
        self.depth += 1;
        let result = read(self);
        self.depth -= 1;
        result
    }

    fn count(&self, r: &mut Bits<'_>, what: &str) -> Result<usize, String> {
        let n = r.uint()? as usize;
        if n > 10_000_000 {
            return Err(format!("trop de {what} PRC"));
        }
        Ok(n)
    }

    /// BaseTopology (FUN_0099c73c) : présence, attributs, nom, identifiant
    /// CAO ; puis toujours les champs ajoutés au type 142.
    fn base(&self, r: &mut Bits<'_>) -> Result<(), String> {
        if r.bit()? == 1 {
            read_own_name(r, false)?;
            r.uint()?;
        }
        self.schema.skip_extra(TYPE_TOPO_ITEM, r)
    }

    fn vec3(&self, r: &mut Bits<'_>) -> Result<[f64; 3], String> {
        let v = read_doubles(r, 3)?;
        Ok([v[0], v[1], v[2]])
    }

    /// Pointeur de topologie (FUN_0099ce98).
    fn topo(&mut self, r: &mut Bits<'_>) -> Result<Option<usize>, String> {
        if r.bit()? == 1 {
            // Rang dans la table de topologie du contexte, à partir de 0 (le
            // corps, jamais désigné) ; un décalage d'un rang ferait désigner
            // à une co-arête la co-arête lue juste avant l'arête voulue, ce
            // que FUN_0099eaf8 refuse.
            let index = r.uint()? as usize;
            if index >= self.topology.len() {
                return Err(format!(
                    "référence de topologie PRC hors table ({index}/{})",
                    self.topology.len()
                ));
            }
            return Ok(Some(index));
        }
        let kind = r.uint()?;
        if kind == 0 {
            return Ok(None);
        }
        let id = self.topology.len();
        self.topology.push(Topo::Pending);
        let entity = self.topo_entity(kind, r).map_err(|e| format!("{kind} : {e}"))?;
        self.topology[id] = entity;
        Ok(Some(id))
    }

    /// Pointeur de surface (FUN_00434734).
    fn surface(&mut self, r: &mut Bits<'_>) -> Result<Option<usize>, String> {
        if r.bit()? == 1 {
            let index = (r.uint()? as usize)
                .checked_sub(1)
                .ok_or("référence de surface PRC nulle")?;
            if index >= self.surfaces.len() {
                return Err(format!(
                    "référence de surface PRC hors table ({index} ; surfaces {}, courbes {}, topologie {})",
                    self.surfaces.len(),
                    self.curves.len(),
                    self.topology.len()
                ));
            }
            return Ok(Some(index));
        }
        let kind = r.uint()?;
        if kind == 0 {
            return Ok(None);
        }
        // Entrée réservée avant la lecture du contenu (FUN_00434a78).
        let id = self.surfaces.len();
        self.surfaces.push(Surface {
            kind,
            transform: IDENTITY,
            uv: None,
            shape: Shape::Plane,
        });
        let surface = self
            .nested(|reader| reader.surface_entity(kind, r))
            .map_err(|e| format!("surface {kind} : {e}"))?;
        self.surfaces[id] = surface;
        Ok(Some(id))
    }

    /// Base géométrique (ContentGeometry) : présence, attributs, nom,
    /// identifiant CAO.
    fn geometry_base(&self, r: &mut Bits<'_>) -> Result<(), String> {
        if r.bit()? == 1 {
            read_own_name(r, false)?;
            r.uint()?;
        }
        Ok(())
    }

    /// Paramétrage UV (FUN_0042cd0c) : échange, domaine, coefficients
    /// a_u, a_v, b_u, b_v.
    fn uv_parameterization(&self, r: &mut Bits<'_>) -> Result<UvParameterization, String> {
        let swap = r.bit()? == 1;
        let d = read_doubles(r, 8)?;
        Ok(UvParameterization {
            swap,
            domain: [d[0], d[1], d[2], d[3]],
            u_coeff: [d[4], d[6]],
            v_coeff: [d[5], d[7]],
        })
    }

    /// Raccord Blend03 (FUN_00438644) : nombre de paramètres n (entier
    /// signé), paramètres, multiplicités, puis trois groupes (3n points, n
    /// réels), trois réels, six entiers, trois octets, réels de rail.
    fn blend03(&self, r: &mut Bits<'_>) -> Result<Blend03, String> {
        let n = r.i32()?;
        if !(0..=1_000_000).contains(&n) {
            return Err("raccord PRC : nombre de paramètres invalide".into());
        }
        let n = n as usize;
        let parameters = read_doubles(r, n as u32)?;
        let mut multiplicities = Vec::with_capacity(n);
        for _ in 0..n {
            multiplicities.push(r.i32()?);
        }
        let group = |r: &mut Bits<'_>| -> Result<(Vec<[f64; 3]>, Vec<f64>), String> {
            let mut points = Vec::with_capacity(3 * n);
            for _ in 0..3 * n {
                points.push(self.vec3(r)?);
            }
            Ok((points, read_doubles(r, n as u32)?))
        };
        let (positions, position_weights) = group(r)?;
        let (tangents, tangent_weights) = group(r)?;
        let (second_derivatives, second_derivative_weights) = group(r)?;
        let v = read_doubles(r, 3)?;
        let mut flags = [0i32; 6];
        for f in &mut flags {
            *f = r.i32()?;
        }
        let kinds = [r.u8()?, r.u8()?, r.u8()?];
        let m = self.count(r, "paramètres de rail")?;
        let rail_parameters = read_doubles(r, m as u32)?;
        Ok(Blend03 {
            parameters,
            multiplicities,
            positions,
            position_weights,
            tangents,
            tangent_weights,
            second_derivatives,
            second_derivative_weights,
            values: [v[0], v[1], v[2]],
            flags,
            kinds,
            rail_parameters,
        })
    }

    /// Surface, type lu (FUN_00434a78 puis la lecture de sa classe) : base de
    /// surface (FUN_004350d0 : base géométrique, extension, champs ajoutés
    /// au type 76, transformation facultative, paramétrage), puis les
    /// données propres au type et ses champs ajoutés. Le plan a sa propre
    /// lecture (FUN_00436868) : transformation toujours présente, domaine et
    /// coefficients sans indicateur d'échange.
    fn surface_entity(&mut self, kind: u32, r: &mut Bits<'_>) -> Result<Surface, String> {
        self.geometry_base(r)?;
        r.uint()?;
        self.schema.skip_extra(TYPE_SURF_BASE, r)?;
        let (transform, uv) = if kind == TYPE_SURF_NURBS {
            // La NURBS n'a ni transformation ni paramétrage (FUN_004350d0).
            (IDENTITY, None)
        } else if kind == TYPE_SURF_PLANE {
            let transform = read_cartesian(r)?;
            let d = read_doubles(r, 8)?;
            let uv = UvParameterization {
                swap: false,
                domain: [d[0], d[1], d[2], d[3]],
                u_coeff: [d[4], d[6]],
                v_coeff: [d[5], d[7]],
            };
            (transform, Some(uv))
        } else {
            let transform = if r.bit()? == 1 { read_cartesian(r)? } else { IDENTITY };
            (transform, Some(self.uv_parameterization(r)?))
        };
        let shape = match kind {
            TYPE_SURF_PLANE => Shape::Plane,
            TYPE_SURF_CYLINDER => Shape::Cylinder { radius: r.double()? },
            TYPE_SURF_CONE => {
                let radius = r.double()?;
                let semi_angle = r.double()?;
                Shape::Cone { radius, semi_angle }
            }
            TYPE_SURF_SPHERE => Shape::Sphere { radius: r.double()? },
            TYPE_SURF_TORUS => {
                let major = r.double()?;
                let minor = r.double()?;
                Shape::Torus { major, minor }
            }
            TYPE_SURF_BLEND03 => Shape::Blend03(Box::new(self.blend03(r)?)),
            TYPE_SURF_NURBS => {
                // FUN_004353e8 : rationnelle, degrés U et V, derniers indices
                // des points en U et en V, derniers indices des nœuds en U et
                // en V, points (poids à la suite), nœuds U, nœuds V ; puis
                // deux entiers (FUN_00435708).
                let rational = r.bit()? == 1;
                let degree = [r.uint()?, r.uint()?];
                let count = [r.uint()? as usize + 1, r.uint()? as usize + 1];
                let knots = [r.uint()? as usize + 1, r.uint()? as usize + 1];
                let total = count[0]
                    .checked_mul(count[1])
                    .filter(|t| *t <= 10_000_000)
                    .ok_or("NURBS PRC trop grande")?;
                let mut points = Vec::with_capacity(total);
                for _ in 0..total {
                    let p = self.vec3(r)?;
                    let w = if rational { r.double()? } else { 1.0 };
                    points.push([p[0], p[1], p[2], w]);
                }
                let u_knots = read_doubles(r, knots[0] as u32)?;
                let v_knots = read_doubles(r, knots[1] as u32)?;
                r.uint()?;
                r.uint()?;
                Shape::Nurbs(Box::new(NurbsSurface {
                    degree,
                    count,
                    points,
                    u_knots,
                    v_knots,
                }))
            }
            TYPE_SURF_OFFSET => {
                let base = self.surface(r)?;
                Shape::Offset {
                    base,
                    distance: r.double()?,
                }
            }
            TYPE_SURF_RULED => {
                let first = self.curve(r)?;
                let second = self.curve(r)?;
                Shape::Ruled { first, second }
            }
            other => return Err(format!("surface PRC de type {other} non lue")),
        };
        self.schema.skip_extra(kind, r)?;
        Ok(Surface {
            kind,
            transform,
            uv,
            shape,
        })
    }

    /// Pointeur de courbe (FUN_00410ac0, fabrique FUN_00410bac).
    fn curve(&mut self, r: &mut Bits<'_>) -> Result<Option<usize>, String> {
        if r.bit()? == 1 {
            let index = (r.uint()? as usize)
                .checked_sub(1)
                .ok_or("référence de courbe PRC nulle")?;
            if index >= self.curves.len() {
                return Err("référence de courbe PRC hors table".into());
            }
            return Ok(Some(index));
        }
        let kind = r.uint()?;
        if kind == 0 {
            return Ok(None);
        }
        let id = self.curves.len();
        self.curves.push(Curve {
            kind,
            is_3d: true,
            transform: IDENTITY,
            interval: [0.0, 1.0],
            coeff: [1.0, 0.0],
            shape: CurveShape::Pending,
        });
        let curve = self
            .nested(|reader| reader.curve_entity(kind, r))
            .map_err(|e| format!("courbe {kind} : {e}"))?;
        self.curves[id] = curve;
        Ok(Some(id))
    }

    /// Transformation 2D des courbes planes (FUN_0042d3fc, dimension 2) :
    /// comportement, translation, axes X et Y, échelle ; miroir sur Y.
    fn transform_2d(&self, r: &mut Bits<'_>) -> Result<[f64; 16], String> {
        let behaviour = r.u8()?;
        if behaviour & 0x10 != 0 {
            return Err("transformation 2D PRC non uniforme".into());
        }
        let mut m = IDENTITY;
        if behaviour & 0x01 != 0 {
            let t = read_doubles(r, 2)?;
            m[12] = t[0];
            m[13] = t[1];
        }
        if behaviour & 0x02 != 0 {
            let a = read_doubles(r, 4)?;
            m[0] = a[0];
            m[1] = a[1];
            m[4] = a[2];
            m[5] = a[3];
        }
        let mut scale = 1.0;
        if behaviour & 0x08 != 0 {
            scale = r.double()?;
        }
        let mirror = if behaviour & 0x04 != 0 { -1.0 } else { 1.0 };
        for k in [0, 1] {
            m[k] *= scale;
            m[4 + k] *= scale * mirror;
        }
        Ok(m)
    }

    /// Courbe, type lu : base de courbe (FUN_00411030 : base géométrique,
    /// extension, dimension, champs ajoutés au type 11, transformation
    /// facultative sauf pour la NURBS), puis les données du type.
    fn curve_entity(&mut self, kind: u32, r: &mut Bits<'_>) -> Result<Curve, String> {
        self.geometry_base(r)?;
        r.uint()?;
        let is_3d = r.bit()? == 1;
        self.schema.skip_extra(TYPE_CRV_BASE, r)?;
        let mut transform = IDENTITY;
        if kind != TYPE_CRV_NURBS && r.bit()? == 1 {
            transform = if is_3d {
                read_cartesian(r)?
            } else {
                self.transform_2d(r)?
            };
        }
        let mut curve = Curve {
            kind,
            is_3d,
            transform,
            interval: [0.0, 1.0],
            coeff: [1.0, 0.0],
            shape: CurveShape::Line,
        };
        // Paramétrage (FUN_0042c8b0) : intervalle, puis a et b.
        let parameterization = |r: &mut Bits<'_>, curve: &mut Curve| -> Result<(), String> {
            let v = read_doubles(r, 4)?;
            curve.interval = [v[0], v[1]];
            curve.coeff = [v[2], v[3]];
            Ok(())
        };
        curve.shape = match kind {
            TYPE_CRV_NURBS => {
                // FUN_004143e0 : rationnelle, degré, derniers indices des
                // points et des nœuds, points (poids à la suite), nœuds.
                let rational = r.bit()? == 1;
                let degree = r.uint()?;
                let last_point = r.uint()? as usize;
                let last_knot = r.uint()? as usize;
                if last_point > 10_000_000 || last_knot > 10_000_000 {
                    return Err("NURBS PRC trop grande".into());
                }
                let mut points = Vec::with_capacity(last_point + 1);
                for _ in 0..=last_point {
                    let x = r.double()?;
                    let y = r.double()?;
                    let z = if is_3d { r.double()? } else { 0.0 };
                    let w = if rational { r.double()? } else { 1.0 };
                    points.push([x, y, z, w]);
                }
                let knots = read_doubles(r, (last_knot + 1) as u32)?;
                r.uint()?;
                r.uint()?;
                // Sans paramétrage écrit : domaine des nœuds.
                let d = degree as usize;
                if let (Some(a), Some(b)) = (knots.get(d), knots.len().checked_sub(d + 1).and_then(|k| knots.get(k))) {
                    curve.interval = [*a, *b];
                }
                CurveShape::Nurbs { degree, points, knots }
            }
            TYPE_CRV_LINE => {
                parameterization(r, &mut curve)?;
                CurveShape::Line
            }
            TYPE_CRV_CIRCLE => {
                parameterization(r, &mut curve)?;
                CurveShape::Circle { radius: r.double()? }
            }
            other => return Err(format!("courbe PRC de type {other} non lue")),
        };
        self.schema.skip_extra(kind, r)?;
        Ok(curve)
    }

    /// ContentWireEdge : base, courbe 3D, intervalle facultatif.
    fn wire_edge(&mut self, r: &mut Bits<'_>) -> Result<(Option<usize>, Option<[f64; 2]>), String> {
        self.base(r)?;
        let curve = self.curve(r)?;
        let interval = if r.bit()? == 1 {
            let v = read_doubles(r, 2)?;
            Some([v[0], v[1]])
        } else {
            None
        };
        Ok((curve, interval))
    }

    fn tolerance(&self, r: &mut Bits<'_>) -> Result<(), String> {
        if r.bit()? == 1 {
            r.double()?;
        }
        Ok(())
    }

    fn topo_entity(&mut self, kind: u32, r: &mut Bits<'_>) -> Result<Topo, String> {
        let entity = match kind {
            TYPE_TOPO_MULTIPLE_VERTEX => {
                self.base(r)?;
                let n = self.count(r, "points de sommet")?;
                let mut points = Vec::with_capacity(n);
                for _ in 0..n {
                    points.push(self.vec3(r)?);
                }
                Topo::MultipleVertex { points }
            }
            TYPE_TOPO_UNIQUE_VERTEX => {
                self.base(r)?;
                let point = self.vec3(r)?;
                self.tolerance(r)?;
                Topo::Vertex { point }
            }
            TYPE_TOPO_WIRE_EDGE => {
                let (curve, interval) = self.wire_edge(r)?;
                Topo::WireEdge { curve, interval }
            }
            TYPE_TOPO_EDGE => {
                let (curve, interval) = self.wire_edge(r)?;
                let start = self.topo(r)?;
                let end = self.topo(r)?;
                self.tolerance(r)?;
                Topo::Edge {
                    curve,
                    interval,
                    start,
                    end,
                }
            }
            TYPE_TOPO_COEDGE => {
                self.base(r)?;
                let edge = self.topo(r)?;
                let uv_curve = self.curve(r)?;
                let orientation = r.u8()?;
                let uv_orientation = r.u8()?;
                Topo::CoEdge {
                    edge,
                    uv_curve,
                    orientation,
                    uv_orientation,
                }
            }
            TYPE_TOPO_LOOP => {
                self.base(r)?;
                let orientation = r.u8()?;
                let n = self.count(r, "arêtes de boucle")?;
                let mut coedges = Vec::with_capacity(n);
                for _ in 0..n {
                    let coedge = self.topo(r)?.ok_or("arête de boucle PRC nulle")?;
                    // Voisine : co-arête déjà lue de la même arête, par son
                    // rang dans la table de topologie (à partir de 0, contre
                    // 1 pour les pointeurs ; 0 : aucune, ce rang étant celui
                    // du corps). FUN_0099e7a4 les relie (FUN_00a7e818) : la
                    // co-arête lue prend l'arête de sa voisine, qui prend la
                    // sienne si elle n'en a pas.
                    let neighbor = r.uint()? as usize;
                    if neighbor != 0 {
                        let own = match self.topology.get(coedge) {
                            Some(Topo::CoEdge { edge, .. }) => *edge,
                            _ => None,
                        };
                        match self.topology.get_mut(neighbor) {
                            Some(Topo::CoEdge { edge, .. }) => match *edge {
                                None => *edge = own,
                                Some(shared) => {
                                    if let Some(Topo::CoEdge { edge, .. }) = self.topology.get_mut(coedge) {
                                        *edge = Some(shared);
                                    }
                                }
                            },
                            _ => return Err("voisine de co-arête PRC invalide".into()),
                        }
                    }
                    coedges.push(coedge);
                }
                Topo::Loop { orientation, coedges }
            }
            TYPE_TOPO_FACE => {
                self.base(r)?;
                let surface = self.surface(r)?;
                let domain = if r.bit()? == 1 {
                    let v = read_doubles(r, 4)?;
                    Some([v[0], v[1], v[2], v[3]])
                } else {
                    None
                };
                self.tolerance(r)?;
                let n = self.count(r, "boucles")?;
                let outer = r.i32()?;
                let mut loops = Vec::with_capacity(n);
                for _ in 0..n {
                    loops.push(self.topo(r)?.ok_or("boucle PRC nulle")?);
                }
                Topo::Face {
                    surface,
                    domain,
                    loops,
                    outer,
                }
            }
            TYPE_TOPO_SHELL => {
                self.base(r)?;
                let closed = r.bit()? == 1;
                let n = self.count(r, "faces de coque")?;
                let mut faces = Vec::with_capacity(n);
                for _ in 0..n {
                    let face = self.topo(r)?.ok_or("face PRC nulle")?;
                    faces.push((face, r.u8()?));
                }
                Topo::Shell { closed, faces }
            }
            TYPE_TOPO_CONNEX => {
                self.base(r)?;
                let n = self.count(r, "coques")?;
                let mut shells = Vec::with_capacity(n);
                for _ in 0..n {
                    shells.push(self.topo(r)?.ok_or("coque PRC nulle")?);
                }
                Topo::Connex { shells }
            }
            TYPE_TOPO_BREP_DATA => {
                // ContentBody (FUN_0099c940) : base, comportement de la boîte
                // englobante, champs ajoutés au type 152 ; la boîte suit les
                // connexes quand le comportement a le bit 0 ou 1
                // (FUN_0099d8b8 ; la norme dit le bit 2).
                self.base(r)?;
                let bbox_behaviour = r.u8()?;
                self.schema.skip_extra(TYPE_TOPO_BODY, r)?;
                let n = self.count(r, "connexes")?;
                let mut connexes = Vec::with_capacity(n);
                for _ in 0..n {
                    connexes.push(self.topo(r)?.ok_or("connexe PRC nul")?);
                }
                if bbox_behaviour & 0x03 != 0 {
                    read_doubles(r, 6)?;
                }
                Topo::Brep { connexes }
            }
            TYPE_TOPO_BREP_DATA_COMPRESS => self.compressed_brep(r)?,
            other => return Err(format!("topologie PRC de type {other} non lue")),
        };
        self.schema.skip_extra(kind, r)?;
        Ok(entity)
    }
}

/// Lit la section de géométrie exacte : contextes et corps.
pub fn read_exact_geometry(section: &[u8], schema: &PrcSchema) -> Result<Vec<BrepContext>, String> {
    let mut r = Bits::new(section);
    let kind = r.uint()?;
    if kind != TYPE_FILE_STRUCTURE_GEOMETRY {
        return Err(format!("géométrie exacte attendue, type {kind}"));
    }
    content_base(&mut r, false)?;
    schema.skip_extra(1, &mut r)?;
    let ncontexts = r.uint()? as usize;
    if ncontexts > 100_000 {
        return Err("trop de contextes topologiques PRC".into());
    }
    let mut contexts = Vec::with_capacity(ncontexts);
    for c in 0..ncontexts {
        if r.uint()? != TYPE_TOPO_CONTEXT {
            return Err(format!("contexte topologique {c} attendu"));
        }
        content_base(&mut r, false)?;
        schema.skip_extra(1, &mut r)?;
        r.u8()?;
        let granularity = r.double()?;
        let tolerance = r.double()?;
        if r.bit()? == 1 {
            r.double()?;
        }
        let scale = if r.bit()? == 1 { r.double()? } else { 1.0 };
        let mut reader = Reader {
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
        };
        let nbodies = reader.count(&mut r, "corps")?;
        let mut bodies = Vec::with_capacity(nbodies);
        for b in 0..nbodies {
            let kind = r.uint()?;
            let id = reader.topology.len();
            reader.topology.push(Topo::Pending);
            let entity = reader
                .topo_entity(kind, &mut r)
                .map_err(|e| format!("contexte {c}, corps {b} ({kind}) : {e}"))?;
            reader.topology[id] = entity;
            bodies.push(id);
        }
        schema.skip_extra(TYPE_TOPO_CONTEXT, &mut r)?;
        let base = reader.surfaces.len();
        for face in &reader.compressed_faces {
            if let Some(Topo::Face { surface: Some(s), .. }) = reader.topology.get_mut(*face) {
                *s += base;
            }
        }
        reader.surfaces.append(&mut reader.compressed_surfaces);
        let base = reader.curves.len();
        for edge in &reader.compressed_edges {
            if let Some(Topo::Edge { curve: Some(k), .. }) = reader.topology.get_mut(*edge) {
                *k += base;
            }
        }
        for curve in &mut reader.compressed_curves {
            if let CurveShape::Composite { curves } = &mut curve.shape {
                curves.iter_mut().for_each(|k| *k += base);
            }
        }
        reader.curves.append(&mut reader.compressed_curves);
        contexts.push(BrepContext {
            granularity,
            tolerance,
            scale,
            bodies,
            topology: reader.topology,
            surfaces: reader.surfaces,
            curves: reader.curves,
            compressed: reader.compressed_stats,
            compressed_iso: reader.compressed_iso,
        });
    }
    // Données utilisateur de la section, puis fin (au bourrage près).
    let bits = r.uint()? as usize;
    r.pos = r.pos.checked_add(bits).ok_or("données utilisateur PRC trop longues")?;
    let end = section.len() * 8;
    if r.pos > end || end - r.pos >= 8 {
        return Err(format!(
            "géométrie exacte : {} bits non lus en fin de section",
            end.saturating_sub(r.pos)
        ));
    }
    Ok(contexts)
}

/// Inverse d'une matrice affine 4×4 en colonnes.
pub fn inverse_affine(m: &[f64; 16]) -> Option<[f64; 16]> {
    let a = [[m[0], m[4], m[8]], [m[1], m[5], m[9]], [m[2], m[6], m[10]]];
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    if det.abs() < 1e-300 {
        return None;
    }
    let mut inv = [[0.0; 3]; 3];
    for (r, row) in inv.iter_mut().enumerate() {
        for (c, value) in row.iter_mut().enumerate() {
            let (r1, r2, c1, c2) = ((c + 1) % 3, (c + 2) % 3, (r + 1) % 3, (r + 2) % 3);
            *value = (a[r1][c1] * a[r2][c2] - a[r1][c2] * a[r2][c1]) / det;
        }
    }
    let t = [m[12], m[13], m[14]];
    let ti: Vec<f64> = (0..3)
        .map(|r| -(inv[r][0] * t[0] + inv[r][1] * t[1] + inv[r][2] * t[2]))
        .collect();
    Some([
        inv[0][0], inv[1][0], inv[2][0], 0.0, inv[0][1], inv[1][1], inv[2][1], 0.0, inv[0][2], inv[1][2], inv[2][2],
        0.0, ti[0], ti[1], ti[2], 1.0,
    ])
}

/// Fonctions de base B-spline non nulles en `t` (ramené dans le domaine
/// [nœud `degree`, nœud `n`]) : indice du premier point concerné et les
/// `degree + 1` valeurs (Cox–de Boor).
pub(crate) fn bspline_basis(degree: usize, knots: &[f64], t: f64) -> Option<(usize, Vec<f64>)> {
    let n = knots.len().checked_sub(degree + 1)?;
    if n < degree + 1 {
        return None;
    }
    let t = t.clamp(knots[degree], knots[n]);
    let mut span = degree;
    while span + 1 < n && knots[span + 1] <= t {
        span += 1;
    }
    let (mut left, mut right) = (vec![0.0; degree + 1], vec![0.0; degree + 1]);
    let mut b = vec![0.0; degree + 1];
    b[0] = 1.0;
    for j in 1..=degree {
        left[j] = t - knots[span + 1 - j];
        right[j] = knots[span + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            let den = right[r + 1] + left[j - r];
            let temp = if den != 0.0 { b[r] / den } else { 0.0 };
            b[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        b[j] = saved;
    }
    Some((span - degree, b))
}

/// Point d'une NURBS (points x, y, z, poids non multipliés).
pub(crate) fn nurbs_curve_point(degree: u32, points: &[[f64; 4]], knots: &[f64], t: f64) -> Option<[f64; 3]> {
    let d = degree as usize;
    if knots.len() != points.len() + d + 1 {
        return None;
    }
    let (first, b) = bspline_basis(d, knots, t)?;
    let mut acc = [0.0; 4];
    for (k, w) in b.iter().enumerate() {
        let p = points.get(first + k)?;
        let f = w * p[3];
        for i in 0..3 {
            acc[i] += f * p[i];
        }
        acc[3] += f;
    }
    (acc[3] != 0.0).then(|| [acc[0] / acc[3], acc[1] / acc[3], acc[2] / acc[3]])
}

/// Fonctions de base en `t` et leurs dérivées premières (algorithme A2.3 de
/// « The NURBS Book » pour k = 1) : indice du premier point, valeurs,
/// dérivées.
pub(crate) fn bspline_basis_derivatives(degree: usize, knots: &[f64], t: f64) -> Option<(usize, Vec<f64>, Vec<f64>)> {
    let n = knots.len().checked_sub(degree + 1)?;
    if n < degree + 1 {
        return None;
    }
    let t = t.clamp(knots[degree], knots[n]);
    let mut span = degree;
    while span + 1 < n && knots[span + 1] <= t {
        span += 1;
    }
    let p = degree;
    let mut ndu = vec![vec![0.0; p + 1]; p + 1];
    ndu[0][0] = 1.0;
    let (mut left, mut right) = (vec![0.0; p + 1], vec![0.0; p + 1]);
    for j in 1..=p {
        left[j] = t - knots[span + 1 - j];
        right[j] = knots[span + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j][r] = right[r + 1] + left[j - r];
            let temp = if ndu[j][r] != 0.0 {
                ndu[r][j - 1] / ndu[j][r]
            } else {
                0.0
            };
            ndu[r][j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j][j] = saved;
    }
    let values: Vec<f64> = (0..=p).map(|j| ndu[j][p]).collect();
    let ratio = |a: f64, b: f64| if b != 0.0 { a / b } else { 0.0 };
    let derivatives: Vec<f64> = (0..=p)
        .map(|r| {
            if p == 0 {
                return 0.0;
            }
            let mut d = 0.0;
            if r >= 1 {
                d += ratio(ndu[r - 1][p - 1], ndu[p][r - 1]);
            }
            if r < p {
                d -= ratio(ndu[r][p - 1], ndu[p][r]);
            }
            d * p as f64
        })
        .collect();
    Some((span - degree, values, derivatives))
}

/// Point et dérivées partielles d'une NURBS surface (rationnelle :
/// S = A / w, S' = (A' − w'·S) / w).
pub(crate) fn nurbs_surface_derivatives(n: &NurbsSurface, u: f64, v: f64) -> Option<[[f64; 3]; 3]> {
    let [nu, nv] = n.count;
    if n.u_knots.len() != nu + n.degree[0] as usize + 1 || n.v_knots.len() != nv + n.degree[1] as usize + 1 {
        return None;
    }
    let (fu, bu, du) = bspline_basis_derivatives(n.degree[0] as usize, &n.u_knots, u)?;
    let (fv, bv, dv) = bspline_basis_derivatives(n.degree[1] as usize, &n.v_knots, v)?;
    // Sommes homogènes : point, dérivée en u, dérivée en v.
    let mut acc = [[0.0; 4]; 3];
    for a in 0..bu.len() {
        for b in 0..bv.len() {
            let p = n.points.get((fu + a) * nv + fv + b)?;
            for (k, f) in [bu[a] * bv[b], du[a] * bv[b], bu[a] * dv[b]].into_iter().enumerate() {
                let f = f * p[3];
                for i in 0..3 {
                    acc[k][i] += f * p[i];
                }
                acc[k][3] += f;
            }
        }
    }
    let w = acc[0][3];
    if w == 0.0 {
        return None;
    }
    let s = [acc[0][0] / w, acc[0][1] / w, acc[0][2] / w];
    let d = |k: usize| [0, 1, 2].map(|i| (acc[k][i] - acc[k][3] * s[i]) / w);
    Some([s, d(1), d(2)])
}

/// Point d'une NURBS surface (points rangés U puis V : indice i·nv + j).
pub(crate) fn nurbs_surface_point(n: &NurbsSurface, u: f64, v: f64) -> Option<[f64; 3]> {
    let [nu, nv] = n.count;
    if n.u_knots.len() != nu + n.degree[0] as usize + 1 || n.v_knots.len() != nv + n.degree[1] as usize + 1 {
        return None;
    }
    let (fu, bu) = bspline_basis(n.degree[0] as usize, &n.u_knots, u)?;
    let (fv, bv) = bspline_basis(n.degree[1] as usize, &n.v_knots, v)?;
    let mut acc = [0.0; 4];
    for (a, wu) in bu.iter().enumerate() {
        for (b, wv) in bv.iter().enumerate() {
            let p = n.points.get((fu + a) * nv + fv + b)?;
            let f = wu * wv * p[3];
            for i in 0..3 {
                acc[i] += f * p[i];
            }
            acc[3] += f;
        }
    }
    (acc[3] != 0.0).then(|| [acc[0] / acc[3], acc[1] / acc[3], acc[2] / acc[3]])
}

impl Surface {
    /// Point de paramètres (u, v) dans le repère du contexte : paramètres
    /// implicites par le paramétrage UV (§7.3.4.5, u et v échangés si
    /// `swap`), puis la forme canonique (§8.11) et le repère de la surface.
    /// `surfaces` et `curves` donnent les surfaces de base des surfaces
    /// décalées et les courbes des surfaces réglées.
    pub fn point(&self, u: f64, v: f64, surfaces: &[Surface], curves: &[Curve]) -> Option<[f64; 3]> {
        let (iu, iv) = match &self.uv {
            Some(p) if p.swap => (p.v_coeff[0] * v + p.v_coeff[1], p.u_coeff[0] * u + p.u_coeff[1]),
            Some(p) => (p.u_coeff[0] * u + p.u_coeff[1], p.v_coeff[0] * v + p.v_coeff[1]),
            None => (u, v),
        };
        let local = match &self.shape {
            Shape::Plane => [iu, iv, 0.0],
            Shape::Cylinder { radius } => [radius * iu.cos(), radius * iu.sin(), iv],
            Shape::Cone { radius, semi_angle } => {
                let r = radius + iv * semi_angle.tan();
                [r * iu.cos(), r * iu.sin(), iv]
            }
            Shape::Sphere { radius } => [
                radius * iv.cos() * iu.cos(),
                radius * iv.cos() * iu.sin(),
                radius * iv.sin(),
            ],
            Shape::Torus { major, minor } => {
                let r = major + minor * iv.cos();
                [r * iu.cos(), r * iu.sin(), minor * iv.sin()]
            }
            Shape::Nurbs(n) => nurbs_surface_point(n, iu, iv)?,
            // Points de même paramètre v des deux courbes reliés par une
            // droite, u de 0 à 1 (§8.11.14).
            Shape::Ruled { first, second } => {
                let a = curves.get((*first)?)?.point(iv, curves)?;
                let b = curves.get((*second)?)?.point(iv, curves)?;
                [0, 1, 2].map(|i| (1.0 - iu) * a[i] + iu * b[i])
            }
            // Point de la surface de base décalé le long de sa normale
            // (§8.11.11).
            Shape::Offset { base, distance } => {
                let base = surfaces.get((*base)?)?;
                let p = base.point(iu, iv, surfaces, curves)?;
                let n = base.normal(iu, iv)?;
                [0, 1, 2].map(|i| p[i] + distance * n[i])
            }
            _ => return None,
        };
        Some(apply(&self.transform, local))
    }

    /// Paramètres (u, v) du point d'une NURBS le plus proche de `p`, et la
    /// distance : départ de `start` s'il est donné, sinon du meilleur nœud
    /// d'une grille du domaine ; Gauss-Newton sur les dérivées exactes,
    /// paramètres bornés au domaine ; la grille n'est reprise depuis un départ
    /// que si la distance obtenue dépasse `accept`. Autres surfaces : `None`.
    pub fn project(&self, p: [f64; 3], start: Option<(f64, f64)>, accept: f64) -> Option<(f64, f64, f64)> {
        let Shape::Nurbs(n) = &self.shape else { return None };
        let (du, dv) = (n.degree[0] as usize, n.degree[1] as usize);
        let dom = [
            *n.u_knots.get(du)?,
            *n.v_knots.get(dv)?,
            *n.u_knots.get(n.count[0])?,
            *n.v_knots.get(n.count[1])?,
        ];
        let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let refine = |mut u: f64, mut v: f64| -> Option<(f64, f64, f64)> {
            let mut dist = f64::INFINITY;
            for _ in 0..60 {
                let [s, su, sv] = nurbs_surface_derivatives(n, u, v)?;
                let r = sub(p, s);
                dist = dot(r, r).sqrt();
                let (a, b, c) = (dot(su, su), dot(su, sv), dot(sv, sv));
                let det = a * c - b * b;
                if det.abs() <= 1e-300 {
                    break;
                }
                let (ru, rv) = (dot(r, su), dot(r, sv));
                let (eu, ev) = ((c * ru - b * rv) / det, (a * rv - b * ru) / det);
                let (nu, nv) = ((u + eu).clamp(dom[0], dom[2]), (v + ev).clamp(dom[1], dom[3]));
                let step = (nu - u).abs() + (nv - v).abs();
                (u, v) = (nu, nv);
                if step <= 1e-14 * (1.0 + u.abs() + v.abs()) {
                    break;
                }
            }
            let s = nurbs_surface_point(n, u, v)?;
            let r = sub(p, s);
            Some((u, v, dot(r, r).sqrt().min(dist)))
        };
        let mut best: Option<(f64, f64, f64)> = start.and_then(|(u, v)| refine(u, v));
        // Grille si pas de départ, ou si le départ ne converge pas sur la
        // surface.
        if best.is_none_or(|b| b.2 > accept) {
            let mut seeds: Vec<(f64, f64, f64)> = Vec::new();
            let k = 24;
            for i in 0..=k {
                for j in 0..=k {
                    let (u, v) = (
                        dom[0] + (dom[2] - dom[0]) * i as f64 / k as f64,
                        dom[1] + (dom[3] - dom[1]) * j as f64 / k as f64,
                    );
                    if let Some(s) = nurbs_surface_point(n, u, v) {
                        let r = sub(p, s);
                        seeds.push((dot(r, r), u, v));
                    }
                }
            }
            seeds.sort_by(|a, b| a.0.total_cmp(&b.0));
            for &(_, u, v) in seeds.iter().take(if start.is_some() { 2 } else { 6 }) {
                if let Some(r) = refine(u, v) {
                    if best.is_none_or(|b| r.2 < b.2) {
                        best = Some(r);
                    }
                }
            }
        }
        best
    }

    /// Normale unitaire Su × Sv (NURBS seulement pour l'instant).
    pub fn normal(&self, u: f64, v: f64) -> Option<[f64; 3]> {
        let Shape::Nurbs(n) = &self.shape else { return None };
        let [_, su, sv] = nurbs_surface_derivatives(n, u, v)?;
        let c = [
            su[1] * sv[2] - su[2] * sv[1],
            su[2] * sv[0] - su[0] * sv[2],
            su[0] * sv[1] - su[1] * sv[0],
        ];
        let l = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
        (l > 0.0).then(|| c.map(|x| x / l))
    }
}

impl Curve {
    /// Point de paramètre `t` (dans `interval`), dans le repère du
    /// contexte ; la forme canonique est évaluée au paramètre implicite
    /// a·t + b (§7.3.4.3) ; `curves` donne les morceaux des courbes
    /// composites.
    pub fn point(&self, t: f64, curves: &[Curve]) -> Option<[f64; 3]> {
        let implicit = self.coeff[0] * t + self.coeff[1];
        let local = match &self.shape {
            CurveShape::Pending => return None,
            CurveShape::Line => [implicit, 0.0, 0.0],
            CurveShape::Circle { radius } => [radius * implicit.cos(), radius * implicit.sin(), 0.0],
            CurveShape::Nurbs { degree, points, knots } => nurbs_curve_point(*degree, points, knots, t)?,
            CurveShape::Composite { curves: parts } => {
                // Paramètres des morceaux mis bout à bout.
                let mut rest = t - self.interval[0];
                for (i, k) in parts.iter().enumerate() {
                    let c = curves
                        .get(*k)
                        .filter(|c| !matches!(c.shape, CurveShape::Composite { .. }))?;
                    let len = c.interval[1] - c.interval[0];
                    if rest <= len || i + 1 == parts.len() {
                        return c
                            .point(c.interval[0] + rest.min(len), curves)
                            .map(|p| apply(&self.transform, p));
                    }
                    rest -= len;
                }
                return None;
            }
        };
        Some(apply(&self.transform, local))
    }
}

impl Surface {
    /// Distance d'un point (repère du contexte) à la surface canonique, pour
    /// les surfaces analytiques ; `None` pour les autres.
    pub fn distance(&self, p: [f64; 3]) -> Option<f64> {
        let q = apply(&inverse_affine(&self.transform)?, p);
        let radial = q[0].hypot(q[1]);
        Some(match &self.shape {
            Shape::Plane => q[2].abs(),
            Shape::Cylinder { radius } => (radial - radius).abs(),
            Shape::Sphere { radius } => (q[0].hypot(q[1]).hypot(q[2]) - radius).abs(),
            Shape::Cone { radius, semi_angle } => {
                // Génératrice : rayon r(z) = radius + z·tan(angle) ; distance
                // aux deux génératrices du plan méridien (la nappe au-delà
                // du sommet passe de l'autre côté de l'axe).
                let (s, c) = semi_angle.sin_cos();
                let side = |r: f64| ((r - radius) * c - q[2] * s).abs();
                side(radial).min(side(-radial))
            }
            // Cercles méridiens des deux côtés de l'axe : un tore croisé
            // (petit rayon plus grand que le grand) traverse l'axe.
            Shape::Torus { major, minor } => ((radial - major).hypot(q[2]) - minor)
                .abs()
                .min(((radial + major).hypot(q[2]) - minor).abs()),
            _ => return None,
        })
    }

    /// Point de la surface le plus proche de `p` (repère du contexte) :
    /// formes canoniques en clair (des deux côtés de l'axe pour le cône et
    /// le tore), NURBS par projection depuis `start` ; renvoie aussi (u, v)
    /// NURBS pour reprendre la projection suivante. `None` pour les autres.
    pub fn closest_point(
        &self,
        p: [f64; 3],
        start: Option<(f64, f64)>,
        accept: f64,
    ) -> Option<([f64; 3], Option<(f64, f64)>)> {
        let q = apply(&inverse_affine(&self.transform)?, p);
        let radial = q[0].hypot(q[1]);
        // Direction radiale (x si le point est sur l'axe).
        let (cx, cy) = if radial > 0.0 {
            (q[0] / radial, q[1] / radial)
        } else {
            (1.0, 0.0)
        };
        // Point du demi-plan méridien (ρ signé, z) ramené en 3D.
        let meridian = |rho: f64, z: f64| [rho * cx, rho * cy, z];
        let (local, uv) = match &self.shape {
            Shape::Plane => ([q[0], q[1], 0.0], None),
            Shape::Cylinder { radius } => (meridian(*radius, q[2]), None),
            Shape::Sphere { radius } => {
                let n = q[0].hypot(q[1]).hypot(q[2]);
                if n == 0.0 {
                    return None;
                }
                (q.map(|c| c * radius / n), None)
            }
            Shape::Cone { radius, semi_angle } => {
                // Génératrice ρ = radius + z·tan(angle), direction (sin, cos).
                let (s, c) = semi_angle.sin_cos();
                let foot = |rho: f64| {
                    let t = (rho - radius) * s + q[2] * c;
                    let (fr, fz) = (radius + t * s, t * c);
                    ((fr - rho).hypot(fz - q[2]), fr, fz)
                };
                let (a, b) = (foot(radial), foot(-radial));
                let (_, fr, fz) = if a.0 <= b.0 { a } else { (b.0, -b.1, b.2) };
                (meridian(fr, fz), None)
            }
            Shape::Torus { major, minor } => {
                // Cercle méridien de centre (±major, 0).
                let near = |center: f64| {
                    let (dr, dz) = (radial - center, q[2]);
                    let l = dr.hypot(dz);
                    ((l - minor).abs(), center, dr, dz, l)
                };
                let (a, b) = (near(*major), near(-major));
                let (_, center, dr, dz, l) = if a.0 <= b.0 { a } else { b };
                if l == 0.0 {
                    return None;
                }
                (meridian(center + dr * minor / l, dz * minor / l), None)
            }
            Shape::Nurbs(n) => {
                let (u, v, _) = self.project(q, start, accept)?;
                (nurbs_surface_point(n, u, v)?, Some((u, v)))
            }
            _ => return None,
        };
        Some((apply(&self.transform, local), uv))
    }
}

/// Description d'une face pour l'affichage : type et dimensions dans le
/// repère du contexte multiplié par `scale` puis par `matrix` (repère de la
/// scène, en général des millimètres).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FaceInfo {
    /// « plan », « cylindre », « cône », « sphère », « tore », « NURBS »,
    /// « raccord », « réglée », « décalée ».
    pub kind: &'static str,
    /// Origine du repère de la surface (centre de la sphère ou du tore, point
    /// de l'axe du cylindre ou du cône, point du plan).
    pub center: Option<[f64; 3]>,
    /// Axe unitaire (normale du plan, axe des surfaces de révolution).
    pub axis: Option<[f64; 3]>,
    pub radius: Option<f64>,
    /// Rayon mineur du tore.
    pub radius2: Option<f64>,
    /// Demi-angle du cône, en degrés.
    pub angle: Option<f64>,
    /// Degrés de la NURBS (U, V).
    pub degree: Option<[u32; 2]>,
    /// Distance de la surface décalée.
    pub distance: Option<f64>,
}

impl Surface {
    /// Description de la surface, placée par `matrix` après mise à l'échelle
    /// du contexte.
    pub fn describe(&self, scale: f64, matrix: &[f64; 16], surfaces: &[Surface]) -> FaceInfo {
        let m = &self.transform;
        let origin = [m[12] * scale, m[13] * scale, m[14] * scale];
        let place = |p: [f64; 3]| apply(matrix, p);
        let direction = |v: [f64; 3]| {
            let w = [0, 1, 2].map(|r| matrix[r] * v[0] + matrix[4 + r] * v[1] + matrix[8 + r] * v[2]);
            let n = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
            if n > 0.0 {
                w.map(|x| x / n)
            } else {
                w
            }
        };
        // Longueur d'un vecteur unité du repère de la surface, dans la scène.
        let unit = {
            let x = [m[0], m[1], m[2]];
            let w = [0, 1, 2].map(|r| matrix[r] * x[0] + matrix[4 + r] * x[1] + matrix[8 + r] * x[2]);
            (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt() * scale
        };
        let z = [m[8], m[9], m[10]];
        let mut info = FaceInfo {
            center: Some(place(origin)),
            axis: Some(direction(z)),
            ..Default::default()
        };
        match &self.shape {
            Shape::Plane => info.kind = "plan",
            Shape::Cylinder { radius } => {
                info.kind = "cylindre";
                info.radius = Some(radius * unit);
            }
            Shape::Cone { radius, semi_angle } => {
                info.kind = "cône";
                info.radius = Some(radius * unit);
                info.angle = Some(semi_angle.to_degrees());
            }
            Shape::Sphere { radius } => {
                info.kind = "sphère";
                info.radius = Some(radius * unit);
                info.axis = None;
            }
            Shape::Torus { major, minor } => {
                info.kind = "tore";
                info.radius = Some(major * unit);
                info.radius2 = Some(minor * unit);
            }
            Shape::Nurbs(n) => {
                info = FaceInfo {
                    kind: "NURBS",
                    degree: Some(n.degree),
                    ..Default::default()
                };
            }
            Shape::Blend03(_) => {
                info = FaceInfo {
                    kind: "raccord",
                    ..Default::default()
                }
            }
            Shape::Ruled { .. } => {
                info = FaceInfo {
                    kind: "réglée",
                    ..Default::default()
                }
            }
            Shape::Offset { base, distance } => {
                let base = base
                    .and_then(|b| surfaces.get(b))
                    .map(|b| b.describe(scale, matrix, surfaces));
                info = FaceInfo {
                    kind: "décalée",
                    distance: Some(distance * scale),
                    ..base.unwrap_or_default()
                };
                info.kind = "décalée";
            }
        }
        info
    }
}

impl BrepContext {
    /// Faces d'un corps dans l'ordre connexe → coque → face (ordre des faces
    /// de la tessellation et de la géométrie extra).
    pub fn body_faces(&self, body: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let Some(Topo::Brep { connexes }) = self.bodies.get(body).and_then(|b| self.topology.get(*b)) else {
            return out;
        };
        for connex in connexes {
            let Some(Topo::Connex { shells }) = self.topology.get(*connex) else {
                continue;
            };
            for shell in shells {
                let Some(Topo::Shell { faces, .. }) = self.topology.get(*shell) else {
                    continue;
                };
                out.extend(faces.iter().map(|(face, _)| *face));
            }
        }
        out
    }

    /// Surface d'une face.
    pub fn face_surface(&self, face: usize) -> Option<&Surface> {
        match self.topology.get(face)? {
            Topo::Face { surface: Some(s), .. } => self.surfaces.get(*s),
            _ => None,
        }
    }
}
