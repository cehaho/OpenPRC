// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Lecture exacte de la section arbre (PRC_TYPE_ASM_FileStructureTree,
//! ISO 14739-1 §8.3.6 à §8.3.11) : définitions de pièce et leurs éléments de
//! représentation, puis occurrences de produit (pièce, prototype, fils,
//! placement, surcharges de couleur). Les champs ajoutés par la table de
//! schéma sont lus après la base (type 1), après le graphique (type 2) et en
//! fin d'entité. Les annotations, vues et filtres (en fin de pièce et
//! d'occurrence) ne sont pas décodés : quand une fin d'entité n'est pas lue,
//! l'entité est gardée et la suivante est recherchée bit à bit, validée par
//! son contenu (indices dans les bornes, unité plausible).

use super::{
    content_base, read_doubles, read_entity_reference_at, read_graphics_full, read_own_name, read_reference_data,
    skip_uuid, Bits, EntityReference, PrcSchema, TYPE_OCCURRENCE, TYPE_PART, TYPE_RI_BREP_MODEL,
    TYPE_RI_POLY_BREP_MODEL, TYPE_SET, TYPE_TREE_SECTION,
};
use crate::geom::multiply;

const TYPE_RI_CURVE: u32 = 233;
const TYPE_RI_DIRECTION: u32 = 234;
const TYPE_RI_PLANE: u32 = 235;
const TYPE_RI_POINT_SET: u32 = 236;
const TYPE_RI_POLY_WIRE: u32 = 238;
const TYPE_RI_COORDINATE_SYSTEM: u32 = 240;
const TYPE_MISC_ENTITY_REFERENCE: u32 = 203;
const TYPE_MISC_MARKUP_LINKED_ITEM: u32 = 204;
const TYPE_MISC_REFERENCE_ON_PRC_BASE: u32 = 205;
const TYPE_MKP_VIEW: u32 = 501;
const TYPE_MKP_MARKUP: u32 = 502;
const TYPE_MKP_LEADER: u32 = 503;
const TYPE_MKP_ANNOTATION_ITEM: u32 = 504;
const TYPE_MKP_ANNOTATION_SET: u32 = 505;
const TYPE_MKP_ANNOTATION_REFERENCE: u32 = 506;
const TYPE_SURF: u32 = 76;
const TYPE_ASM_FILTER: u32 = 320;
/// Version à partir de laquelle une occurrence ne liste plus ses lumières
/// à part (libA3DLIBS FUN_009dee9c).
const VERSION_OCCURRENCE_SCENES: u32 = 7031;
const TYPE_SURF_PLANE: u32 = 86;
const TYPE_GRAPH_AMBIENT_LIGHT: u32 = 731;
const TYPE_GRAPH_POINT_LIGHT: u32 = 732;
const TYPE_GRAPH_DIRECTIONAL_LIGHT: u32 = 733;
const TYPE_GRAPH_SPOT_LIGHT: u32 = 734;
const TYPE_GRAPH_SCENE_PARAMETERS: u32 = 741;
const TYPE_GRAPH_CAMERA: u32 = 742;

/// Graphique d'une entité : style + 1 et comportement (ISO 14739-1 table 33).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrcGraphics {
    pub style: u32,
    pub behaviour: u16,
}

pub const SHOW: u16 = 0x0001;
pub const CHILD_HERIT_SHOW: u16 = 0x0002;
pub const PARENT_HERIT_SHOW: u16 = 0x0004;
pub const CHILD_HERIT_COLOR: u16 = 0x0008;
pub const PARENT_HERIT_COLOR: u16 = 0x0010;
pub const REMOVED: u16 = 0x2000;

/// Graphique courant au début d'une section (§8.2.4) : aucun style, affiché.
const INITIAL_GRAPHICS: PrcGraphics = PrcGraphics {
    style: 0,
    behaviour: SHOW,
};

/// Valeur héritée le long d'un chemin racine → entité (§8.2.4) : le nœud le
/// plus bas portant `child` la définit, sinon le plus haut portant `parent`,
/// sinon l'entité elle-même (dernier nœud).
pub fn inherited<T>(path: &[PrcGraphics], child: u16, parent: u16, value: impl Fn(&PrcGraphics) -> T) -> Option<T> {
    path.iter()
        .rev()
        .find(|g| g.behaviour & child != 0)
        .or_else(|| path.iter().find(|g| g.behaviour & parent != 0))
        .or_else(|| path.last())
        .map(value)
}

/// Élément de représentation (modèle B-rep, polyédrique, filaire…).
#[derive(Debug, Clone)]
pub struct PrcItem {
    pub kind: u32,
    pub name: String,
    /// Indice dans la section tessellation.
    pub tessellation: Option<usize>,
    /// Style + 1 résolu (graphique propre, sinon celui de l'ensemble
    /// parent), 0 sans style.
    pub style: u32,
    /// Corps B-rep (contexte topologique, corps).
    pub body: Option<(usize, usize)>,
    pub unique_id: u32,
    /// Indicateur « fermé » des modèles B-rep et polyédriques.
    pub closed: Option<bool>,
    /// Graphiques des ensembles qui le contiennent puis le sien.
    pub graphics: Vec<PrcGraphics>,
}

#[derive(Debug, Clone)]
pub struct PrcPart {
    pub name: String,
    pub style: u32,
    pub graphics: PrcGraphics,
    pub items: Vec<PrcItem>,
    /// Annotations et lignes de rappel, dans le repère de la pièce.
    pub markups: Vec<PrcMarkup>,
    pub views: Vec<PrcView>,
}

/// Annotation (MKP_Markup) ou ligne de rappel (MKP_Leader) et sa
/// tessellation.
#[derive(Debug, Clone)]
pub struct PrcMarkup {
    pub name: String,
    pub unique_id: u32,
    /// Type et sous-type d'annotation (tables 129 et 130) ; 0 pour une ligne
    /// de rappel.
    pub kind: u32,
    pub subtype: u32,
    pub leader: bool,
    pub tessellation: Option<usize>,
    pub graphics: PrcGraphics,
    /// Identifiants des lignes de rappel de l'annotation.
    pub leaders: Vec<u32>,
}

/// Versions de format qui ajoutent des champs aux vues et aux paramètres de
/// scène (libA3DLIBS FUN_00a07518, FUN_009b47b8).
const VERSION_VIEW_ANNOTATION: u32 = 7309;
const VERSION_VIEW_LINKS: u32 = 8016;
const VERSION_SCENE_ABSOLUTE: u32 = 8137;

/// Caméra d'une vue PRC (table 114).
#[derive(Debug, Clone, Copy)]
pub struct PrcCamera {
    pub orthographic: bool,
    pub position: [f64; 3],
    pub look: [f64; 3],
    pub up: [f64; 3],
    /// Angles de champ (perspective) ou échelles (orthographique).
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

/// Vue d'annotations (MKP_View) : annotations qu'elle montre (identifiants
/// uniques des annotations), plan où elles se trouvent, caméra éventuelle.
#[derive(Debug, Clone)]
pub struct PrcView {
    pub name: String,
    pub unique_id: u32,
    pub graphics: PrcGraphics,
    pub annotations: Vec<u32>,
    /// Plan des annotations : matrice en colonnes (le plan est XY).
    pub plane: [f64; 16],
    pub camera: Option<PrcCamera>,
    pub annotation_view: bool,
    pub default: bool,
}

#[derive(Debug, Clone)]
pub struct PrcOccurrence {
    pub name: String,
    /// Identifiant unique PRC (les nœuds des vues PDF le désignent).
    pub unique_id: u32,
    /// Unité en millimètres et indicateur « lue dans le fichier CAO »
    /// (table 62).
    pub unit: f64,
    pub unit_from_cad: bool,
    pub style: u32,
    pub graphics: PrcGraphics,
    pub part: Option<usize>,
    pub prototype: Option<usize>,
    pub sons: Vec<usize>,
    /// Matrice 4×4 en colonnes (translation en 12, 13, 14).
    pub transform: Option<[f64; 16]>,
    pub references: Vec<EntityReference>,
    /// Annotations propres à l'occurrence, dans son repère.
    pub markups: Vec<PrcMarkup>,
    pub views: Vec<PrcView>,
}

#[derive(Debug, Clone, Default)]
pub struct PrcTree {
    pub parts: Vec<PrcPart>,
    pub occurrences: Vec<PrcOccurrence>,
    /// Fins d'entité non lues (pièces ou occurrences dont la suivante a dû
    /// être recherchée) : 0 quand tout l'arbre est lu exactement.
    pub resyncs: usize,
}

#[derive(Clone)]
struct Reader<'s> {
    schema: &'s PrcSchema,
    style_count: usize,
    tess_count: usize,
    part_count: usize,
    occurrence_count: usize,
    /// Graphique courant, au sens de §8.2.4.
    current: PrcGraphics,
    /// Nom courant : un nom « identique au précédent » le reprend.
    current_name: String,
}

impl Reader<'_> {
    /// Base référençable avec graphique : nom, champs ajoutés, style.
    fn base_with_graphics(&mut self, r: &mut Bits<'_>) -> Result<(String, PrcGraphics), String> {
        if let Some(name) = read_own_name(r, true)? {
            self.current_name = name;
        }
        let name = self.current_name.clone();
        self.schema.skip_extra(1, r)?;
        self.graphics(r)?;
        self.schema.skip_extra(2, r)?;
        Ok((name, self.current))
    }

    /// Graphique d'une entité ; « identique » reprend le graphique courant.
    fn graphics(&mut self, r: &mut Bits<'_>) -> Result<PrcGraphics, String> {
        if let Some((style, behaviour)) = read_graphics_full(r)? {
            if style as usize > self.style_count {
                return Err(format!("style PRC {style} hors table"));
            }
            self.current = PrcGraphics { style, behaviour };
        }
        Ok(self.current)
    }

    fn user_data(&self, r: &mut Bits<'_>) -> Result<(), String> {
        let bits = r.uint()? as usize;
        let end = r.pos.checked_add(bits).ok_or("données utilisateur PRC trop longues")?;
        if end > r.data.len().saturating_mul(8) {
            return Err("données utilisateur PRC hors section".into());
        }
        r.pos = end;
        Ok(())
    }

    /// Élément de représentation ; `depth` : ensembles imbriqués, bornés
    /// comme les autres lectures récursives.
    fn item(
        &mut self,
        r: &mut Bits<'_>,
        ancestors: &[PrcGraphics],
        out: &mut Vec<PrcItem>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > 64 {
            return Err("ensembles PRC imbriqués trop profondément".into());
        }
        let kind = r.uint()?;
        if !(TYPE_RI_BREP_MODEL..=TYPE_RI_COORDINATE_SYSTEM).contains(&kind) {
            return Err(format!("élément de représentation PRC de type {kind}"));
        }
        // Identifiant unique : 3e entier de la base de référence.
        let name = match read_own_name(r, false)? {
            Some(name) => {
                self.current_name = name.clone();
                name
            }
            None => self.current_name.clone(),
        };
        r.uint()?;
        r.uint()?;
        let unique_id = r.uint()?;
        self.schema.skip_extra(1, r)?;
        let own = self.graphics(r)?;
        self.schema.skip_extra(2, r)?;
        let mut graphics = ancestors.to_vec();
        graphics.push(own);
        // Style propre, sinon celui de l'ensemble le plus proche.
        let style = graphics.iter().rev().map(|g| g.style).find(|s| *s > 0).unwrap_or(0);
        r.uint()?;
        let tess = r.uint()? as usize;
        if tess > self.tess_count {
            return Err("tessellation d'élément PRC hors bornes".into());
        }
        let mut item = PrcItem {
            kind,
            name,
            tessellation: tess.checked_sub(1),
            style,
            body: None,
            unique_id,
            closed: None,
            graphics: graphics.clone(),
        };
        let mut children = Vec::new();
        match kind {
            TYPE_RI_BREP_MODEL | TYPE_RI_CURVE | TYPE_RI_PLANE => {
                if r.bit()? == 1 {
                    let context = r.uint()? as usize;
                    let body = r.uint()? as usize;
                    if let (Some(c), Some(b)) = (context.checked_sub(1), body.checked_sub(1)) {
                        item.body = Some((c, b));
                    }
                }
                if kind == TYPE_RI_BREP_MODEL {
                    item.closed = Some(r.bit()? == 1);
                }
            }
            TYPE_RI_POLY_BREP_MODEL => item.closed = Some(r.bit()? == 1),
            TYPE_RI_POLY_WIRE => {}
            TYPE_RI_DIRECTION => {
                if r.bit()? == 1 {
                    read_doubles(r, 3)?;
                }
                read_doubles(r, 3)?;
            }
            TYPE_RI_POINT_SET => {
                let n = r.uint()?;
                read_doubles(r, n.checked_mul(3).ok_or("trop de points PRC")?)?;
            }
            TYPE_RI_COORDINATE_SYSTEM => {
                read_transform(r)?;
            }
            TYPE_SET => {
                let n = r.uint()?;
                if n > 1_000_000 {
                    return Err("ensemble PRC trop grand".into());
                }
                for _ in 0..n {
                    self.item(r, &graphics, &mut children, depth + 1)?;
                }
            }
            other => return Err(format!("élément de représentation PRC de type {other}")),
        }
        self.schema.skip_extra(kind, r)?;
        self.user_data(r)?;
        out.push(item);
        out.extend(children);
        Ok(())
    }

    /// Base référençable avec graphique, et l'identifiant unique (3e entier
    /// de la base de référence).
    fn referenced_base(&mut self, r: &mut Bits<'_>) -> Result<(String, u32, PrcGraphics), String> {
        let name = match read_own_name(r, false)? {
            Some(name) => {
                self.current_name = name.clone();
                name
            }
            None => self.current_name.clone(),
        };
        r.uint()?;
        r.uint()?;
        let unique_id = r.uint()?;
        self.schema.skip_extra(1, r)?;
        let graphics = self.graphics(r)?;
        self.schema.skip_extra(2, r)?;
        Ok((name, unique_id, graphics))
    }

    /// Identifiant unique d'une entité référencée (table 128).
    fn unique_reference(&self, r: &mut Bits<'_>) -> Result<u32, String> {
        if r.uint()? != TYPE_MISC_REFERENCE_ON_PRC_BASE {
            return Err("référence PRC attendue".into());
        }
        if r.uint()? > 1000 {
            return Err("type de cible PRC invalide".into());
        }
        if r.bit()? == 0 {
            skip_uuid(r)?;
        }
        r.uint()
    }

    fn count(&self, r: &mut Bits<'_>, what: &str) -> Result<usize, String> {
        let n = r.uint()? as usize;
        if n > 1_000_000 {
            return Err(format!("trop de {what} PRC"));
        }
        Ok(n)
    }

    fn tessellation(&self, r: &mut Bits<'_>) -> Result<Option<usize>, String> {
        let tess = r.uint()? as usize;
        if tess > self.tess_count {
            return Err("tessellation d'annotation PRC hors bornes".into());
        }
        Ok(tess.checked_sub(1))
    }

    /// Élément lié (table 78) : référence d'entité (base avec graphique,
    /// repère local, cible), référence à l'occurrence distante, quatre
    /// booléens d'affichage.
    fn linked_item(&mut self, r: &mut Bits<'_>) -> Result<(), String> {
        if r.uint()? != TYPE_MISC_MARKUP_LINKED_ITEM {
            return Err("élément lié PRC attendu".into());
        }
        self.referenced_base(r)?;
        if r.uint()? > 10_000 {
            return Err("repère d'élément lié PRC hors bornes".into());
        }
        if r.bit()? == 1 {
            read_reference_data(r)?;
        }
        // Référence à l'occurrence distante : indicateur de présence puis
        // données de référence (vérifié sur les exemples publics).
        if r.bit()? == 1 {
            read_reference_data(r)?;
        }
        for _ in 0..4 {
            r.bit()?;
        }
        self.schema.skip_extra(TYPE_MISC_MARKUP_LINKED_ITEM, r)?;
        self.user_data(r)
    }

    fn leader(&mut self, r: &mut Bits<'_>) -> Result<PrcMarkup, String> {
        if r.uint()? != TYPE_MKP_LEADER {
            return Err("ligne de rappel PRC attendue".into());
        }
        let (name, unique_id, graphics) = self.referenced_base(r)?;
        // Chaque élément lié est précédé de son indicateur de présence (la
        // norme ne le donne que pour le second ; vérifié sur les exemples
        // publics).
        if r.bit()? == 1 {
            self.unique_reference(r)?;
        }
        if r.bit()? == 1 {
            self.unique_reference(r)?;
        }
        let tessellation = self.tessellation(r)?;
        self.schema.skip_extra(TYPE_MKP_LEADER, r)?;
        self.user_data(r)?;
        Ok(PrcMarkup {
            name,
            unique_id,
            kind: 0,
            subtype: 0,
            leader: true,
            tessellation,
            graphics,
            leaders: Vec::new(),
        })
    }

    fn markup(&mut self, r: &mut Bits<'_>) -> Result<PrcMarkup, String> {
        if r.uint()? != TYPE_MKP_MARKUP {
            return Err("annotation PRC attendue".into());
        }
        let (name, unique_id, graphics) = self.referenced_base(r)?;
        let kind = r.uint()?;
        let subtype = r.uint()?;
        if kind > 100 || subtype > 100 {
            return Err("type d'annotation PRC invalide".into());
        }
        for _ in 0..self.count(r, "éléments liés")? {
            self.unique_reference(r)?;
        }
        let mut leaders = Vec::new();
        for _ in 0..self.count(r, "lignes de rappel")? {
            leaders.push(self.unique_reference(r)?);
        }
        let tessellation = self.tessellation(r)?;
        self.schema.skip_extra(TYPE_MKP_MARKUP, r)?;
        self.user_data(r)?;
        Ok(PrcMarkup {
            name,
            unique_id,
            kind,
            subtype,
            leader: false,
            tessellation,
            graphics,
            leaders,
        })
    }

    /// Entité d'annotation (§8.3.10.5) : élément, ensemble ou référence.
    /// Renvoie les identifiants des annotations qu'elle désigne ; chaque
    /// entité est notée dans `entities` (identifiant → annotations).
    fn annotation_entity(
        &mut self,
        r: &mut Bits<'_>,
        depth: usize,
        entities: &mut Vec<(u32, Vec<u32>)>,
    ) -> Result<Vec<u32>, String> {
        if depth > 64 {
            return Err("ensembles d'annotations PRC trop imbriqués".into());
        }
        let kind = r.uint()?;
        if !(TYPE_MKP_ANNOTATION_ITEM..=TYPE_MKP_ANNOTATION_REFERENCE).contains(&kind) {
            return Err(format!("entité d'annotation PRC de type {kind}"));
        }
        let (_, unique_id, _) = self.referenced_base(r)?;
        let mut targets = Vec::new();
        match kind {
            TYPE_MKP_ANNOTATION_ITEM => targets.push(self.unique_reference(r)?),
            TYPE_MKP_ANNOTATION_SET => {
                for _ in 0..self.count(r, "annotations")? {
                    let inner = self.annotation_entity(r, depth + 1, entities)?;
                    targets.extend(inner);
                }
            }
            _ => {
                for _ in 0..self.count(r, "éléments liés")? {
                    self.unique_reference(r)?;
                }
            }
        }
        self.schema.skip_extra(kind, r)?;
        self.user_data(r)?;
        entities.push((unique_id, targets.clone()));
        Ok(targets)
    }

    /// Données d'annotation (table 65) puis vues. Les annotations et lignes
    /// de rappel lues sont gardées dans `out` même si la suite échoue.
    fn markups_and_views(
        &mut self,
        r: &mut Bits<'_>,
        out: &mut Vec<PrcMarkup>,
        views: &mut Vec<PrcView>,
    ) -> Result<(), String> {
        let n = self.count(r, "éléments liés")?;
        for i in 0..n {
            self.linked_item(r).map_err(|e| format!("élément lié {i}/{n} : {e}"))?;
        }
        let n = self.count(r, "lignes de rappel")?;
        for i in 0..n {
            let leader = self.leader(r).map_err(|e| format!("ligne de rappel {i}/{n} : {e}"))?;
            out.push(leader);
        }
        let n = self.count(r, "annotations")?;
        for i in 0..n {
            let markup = self.markup(r).map_err(|e| format!("annotation {i}/{n} : {e}"))?;
            out.push(markup);
        }
        let mut entities = Vec::new();
        for _ in 0..self.count(r, "entités d'annotation")? {
            self.annotation_entity(r, 0, &mut entities)?;
        }
        let n = self.count(r, "vues")?;
        for i in 0..n {
            let mut view = self.view(r).map_err(|e| format!("vue {i}/{n} : {e}"))?;
            // Annotations de la vue : entités résolues en annotations.
            let mut resolved = Vec::new();
            for id in &view.annotations {
                match entities.iter().find(|(entity, _)| entity == id) {
                    Some((_, targets)) => resolved.extend(targets.iter().copied()),
                    None => resolved.push(*id),
                }
            }
            view.annotations = resolved;
            views.push(view);
        }
        Ok(())
    }

    /// Base référençable sans graphique (ContentPRCRefBase).
    fn ref_base(&mut self, r: &mut Bits<'_>) -> Result<(), String> {
        read_own_name(r, true)?;
        self.schema.skip_extra(1, r)
    }

    /// Plan (SURF_Plane), comme libA3DLIBS (FUN_00436868) : base de surface
    /// (base géométrique, extension, champs ajoutés au type 76),
    /// transformation, domaine (4 réels), 4 coefficients — sans l'indicateur
    /// swap_uv de la norme.
    fn plane(&mut self, r: &mut Bits<'_>) -> Result<[f64; 16], String> {
        if r.uint()? != TYPE_SURF_PLANE {
            return Err("plan PRC attendu".into());
        }
        if r.bit()? == 1 {
            read_own_name(r, false)?;
            r.uint()?;
        }
        r.uint()?;
        self.schema.skip_extra(TYPE_SURF, r)?;
        let matrix = read_cartesian(r)?;
        let numbers = read_doubles(r, 8)?;
        if matrix.iter().chain(&numbers).any(|v| !v.is_finite()) {
            return Err("plan PRC non fini".into());
        }
        self.schema.skip_extra(TYPE_SURF_PLANE, r)?;
        Ok(matrix)
    }

    /// Caméra (table 114) : projection, position, cible, haut, champ ou
    /// échelles, rapport, plans de coupe, zoom.
    fn camera(&mut self, r: &mut Bits<'_>) -> Result<PrcCamera, String> {
        if r.uint()? != TYPE_GRAPH_CAMERA {
            return Err("caméra PRC attendue".into());
        }
        self.ref_base(r)?;
        let orthographic = r.bit()? == 1;
        let v = read_doubles(r, 15)?;
        if v.iter().any(|x| !x.is_finite()) {
            return Err("caméra PRC non finie".into());
        }
        self.schema.skip_extra(TYPE_GRAPH_CAMERA, r)?;
        Ok(PrcCamera {
            orthographic,
            position: [v[0], v[1], v[2]],
            look: [v[3], v[4], v[5]],
            up: [v[6], v[7], v[8]],
            x: v[9],
            y: v[10],
            zoom: v[14],
        })
    }

    /// Paramètres de scène, sans leur type (lu par l'appelant), comme
    /// libA3DLIBS (FUN_009b47b8) : base, actif, lumières, caméra, centre de
    /// rotation, plans de coupe, styles ; l'indicateur « absolu » n'existe
    /// qu'à partir de la version 8137.
    fn scene_parameters(&mut self, r: &mut Bits<'_>) -> Result<Option<PrcCamera>, String> {
        self.ref_base(r)?;
        r.bit()?;
        for _ in 0..self.count(r, "lumières")? {
            self.light(r)?;
        }
        let camera = if r.bit()? == 1 { Some(self.camera(r)?) } else { None };
        if r.bit()? == 1 {
            read_doubles(r, 3)?;
        }
        for _ in 0..self.count(r, "plans de coupe")? {
            self.plane(r)?;
        }
        if r.uint()? as usize > self.style_count || r.uint()? as usize > self.style_count {
            return Err("style de scène PRC hors table".into());
        }
        for _ in 0..self.count(r, "styles par défaut")? {
            r.uint()?;
            if r.uint()? as usize > self.style_count {
                return Err("style par défaut PRC hors table".into());
            }
        }
        if self.schema.version >= VERSION_SCENE_ABSOLUTE {
            r.bit()?;
        }
        self.schema.skip_extra(TYPE_GRAPH_SCENE_PARAMETERS, r)?;
        Ok(camera)
    }

    /// Lumière, type compris (libA3DLIBS FUN_009b437c) : chacune reprend le
    /// corps de la lumière ambiante (base, trois couleurs + 1, champs
    /// ajoutés) ; ponctuelle : position et trois atténuations ; directionnelle :
    /// direction et intensité ; spot : corps ponctuel, direction, angle et
    /// exposant (FUN_009b3e14, 009b3f70, 009b41a0, 009b42d8).
    fn light(&mut self, r: &mut Bits<'_>) -> Result<(), String> {
        let kind = r.uint()?;
        if !(TYPE_GRAPH_AMBIENT_LIGHT..=TYPE_GRAPH_SPOT_LIGHT).contains(&kind) {
            return Err(format!("lumière PRC de type {kind}"));
        }
        self.ref_base(r)?;
        for _ in 0..3 {
            r.uint()?;
        }
        self.schema.skip_extra(TYPE_GRAPH_AMBIENT_LIGHT, r)?;
        match kind {
            TYPE_GRAPH_POINT_LIGHT | TYPE_GRAPH_SPOT_LIGHT => {
                read_doubles(r, 6)?;
                self.schema.skip_extra(TYPE_GRAPH_POINT_LIGHT, r)?;
                if kind == TYPE_GRAPH_SPOT_LIGHT {
                    read_doubles(r, 5)?;
                    self.schema.skip_extra(TYPE_GRAPH_SPOT_LIGHT, r)?;
                }
            }
            TYPE_GRAPH_DIRECTIONAL_LIGHT => {
                read_doubles(r, 4)?;
                self.schema.skip_extra(TYPE_GRAPH_DIRECTIONAL_LIGHT, r)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Filtre précédé de son type (seul le type 320 est connu).
    fn typed_filter(&mut self, r: &mut Bits<'_>) -> Result<(), String> {
        if r.uint()? != TYPE_ASM_FILTER {
            return Err("filtre PRC attendu".into());
        }
        self.filter(r)
    }

    /// Filtre (libA3DLIBS FUN_009d9d28) : base, actif, filtre de calques
    /// (inclusif, numéros) et filtre d'entités (inclusif, références
    /// d'entité précédées de leur type), champs ajoutés, données
    /// utilisateur.
    fn filter(&mut self, r: &mut Bits<'_>) -> Result<(), String> {
        self.ref_base(r)?;
        r.bit()?;
        r.bit()?;
        for _ in 0..self.count(r, "calques de filtre")? {
            r.uint()?;
        }
        r.bit()?;
        for _ in 0..self.count(r, "entités de filtre")? {
            // Le type (203) est relu par la lecture de la référence.
            read_entity_reference_at(r, self.schema, self.style_count)?;
            self.schema.skip_extra(TYPE_MISC_ENTITY_REFERENCE, r)?;
            self.user_data(r)?;
        }
        self.schema.skip_extra(TYPE_ASM_FILTER, r)?;
        self.user_data(r)
    }

    /// Vue d'annotations (MKP_View), comme libA3DLIBS (FUN_00a07518) : base,
    /// annotations, plan, paramètres de scène facultatifs ; les indicateurs,
    /// éléments liés et filtres n'existent qu'à partir des versions 7309 et
    /// 8016 (sinon décrits par la table de schéma, lus en fin d'entité).
    fn view(&mut self, r: &mut Bits<'_>) -> Result<PrcView, String> {
        if r.uint()? != TYPE_MKP_VIEW {
            return Err("vue PRC attendue".into());
        }
        let (name, unique_id, graphics) = self.referenced_base(r)?;
        let mut annotations = Vec::new();
        for _ in 0..self.count(r, "annotations de vue")? {
            annotations.push(self.unique_reference(r)?);
        }
        let plane = self.plane(r)?;
        let mut camera = None;
        if r.bit()? == 1 {
            if r.uint()? != TYPE_GRAPH_SCENE_PARAMETERS {
                return Err("paramètres de scène PRC attendus".into());
            }
            camera = self.scene_parameters(r)?;
        }
        let mut annotation_view = true;
        let mut default = false;
        if self.schema.version >= VERSION_VIEW_ANNOTATION {
            annotation_view = r.bit()? == 1;
        }
        if self.schema.version >= VERSION_VIEW_LINKS {
            default = r.bit()? == 1;
            r.bit()?;
            for _ in 0..self.count(r, "éléments liés de vue")? {
                self.unique_reference(r)?;
            }
            for _ in 0..self.count(r, "filtres de vue")? {
                self.typed_filter(r)?;
            }
        }
        self.schema.skip_extra(TYPE_MKP_VIEW, r)?;
        self.user_data(r)?;
        Ok(PrcView {
            name,
            unique_id,
            graphics,
            annotations,
            plane,
            camera,
            annotation_view,
            default,
        })
    }

    /// Pièce : la tête (base, boîte, éléments) doit se lire ; le booléen dit
    /// si la fin (annotations, vues) a été lue aussi.
    fn part(&mut self, r: &mut Bits<'_>) -> Result<(PrcPart, bool), String> {
        if r.uint()? != TYPE_PART {
            return Err("définition de pièce PRC attendue".into());
        }
        let (name, graphics) = self.base_with_graphics(r)?;
        let style = graphics.style;
        let bbox = read_doubles(r, 6)?;
        if bbox.iter().any(|v| !v.is_finite()) {
            return Err("boîte de pièce PRC invalide".into());
        }
        let n = r.uint()?;
        if n > 1_000_000 {
            return Err("trop d'éléments de pièce PRC".into());
        }
        let mut items = Vec::new();
        for _ in 0..n {
            self.item(r, &[], &mut items, 0)?;
        }
        let (mut markups, mut views) = (Vec::new(), Vec::new());
        let tail = self
            .markups_and_views(r, &mut markups, &mut views)
            .and_then(|_| self.schema.skip_extra(TYPE_PART, r))
            .and_then(|_| self.user_data(r))
            .is_ok();
        Ok((
            PrcPart {
                name,
                style,
                graphics,
                items,
                markups,
                views,
            },
            tail,
        ))
    }

    fn occurrence(&mut self, r: &mut Bits<'_>) -> Result<(PrcOccurrence, bool), String> {
        if r.uint()? != TYPE_OCCURRENCE {
            return Err("occurrence PRC attendue".into());
        }
        let (name, unique_id, graphics) = self.referenced_base(r)?;
        let style = graphics.style;
        let part = (r.uint()? as usize).checked_sub(1);
        if part.is_some_and(|p| p >= self.part_count) {
            return Err("pièce d'occurrence PRC hors bornes".into());
        }
        let prototype = (r.uint()? as usize).checked_sub(1);
        if prototype.is_some_and(|p| p >= self.occurrence_count) {
            return Err("prototype d'occurrence PRC hors bornes".into());
        }
        if prototype.is_some() && r.bit()? == 0 {
            skip_uuid(r)?;
        }
        if (r.uint()? as usize).checked_sub(1).is_some() && r.bit()? == 0 {
            skip_uuid(r)?;
        }
        let nsons = r.uint()?;
        if nsons > 1_000_000 {
            return Err("trop de fils PRC".into());
        }
        let mut sons = Vec::with_capacity(nsons as usize);
        for _ in 0..nsons {
            let son = r.uint()? as usize;
            if son >= self.occurrence_count {
                return Err("fils d'occurrence PRC hors bornes".into());
            }
            sons.push(son);
        }
        r.u8()?;
        let unit_from_cad = r.bit()? == 1;
        let unit = r.double()?;
        if !unit.is_finite() || !(1e-9..=1e9).contains(&unit) {
            return Err("unité d'occurrence PRC invalide".into());
        }
        r.u8()?;
        r.i32()?;
        let transform = if r.bit()? == 1 { Some(read_transform(r)?) } else { None };
        if transform.is_some_and(|m| m.iter().any(|v| !v.is_finite())) {
            return Err("placement PRC non fini".into());
        }
        let nrefs = r.uint()?;
        if nrefs > 1_000_000 {
            return Err("trop de références PRC".into());
        }
        let mut references = Vec::with_capacity(nrefs as usize);
        for _ in 0..nrefs {
            let at = r.pos;
            if r.uint()? != TYPE_MISC_ENTITY_REFERENCE {
                return Err("référence d'entité PRC attendue".into());
            }
            r.pos = at;
            let mut reference = read_entity_reference_at(r, self.schema, self.style_count)?;
            // Graphique « identique » : celui de la référence précédente
            // (graphique courant, §8.2.4), pas une absence de surcharge.
            match (reference.style, reference.behaviour) {
                (Some(style), Some(behaviour)) => self.current = PrcGraphics { style, behaviour },
                _ => {
                    reference.style = Some(self.current.style);
                    reference.behaviour = Some(self.current.behaviour);
                }
            }
            self.schema.skip_extra(TYPE_MISC_ENTITY_REFERENCE, r)?;
            self.user_data(r)?;
            references.push(reference);
        }
        let (mut markups, mut views) = (Vec::new(), Vec::new());
        let tail = (|| -> Result<(), String> {
            self.markups_and_views(r, &mut markups, &mut views)?;
            // Fin d'occurrence, comme libA3DLIBS (FUN_009dee9c) : filtre
            // facultatif, filtres d'affichage, puis lumières (avant la
            // version 7031) et paramètres de scène, chacun précédé de son type.
            if r.bit()? == 1 {
                self.typed_filter(r)?;
            }
            for _ in 0..self.count(r, "filtres d'affichage")? {
                self.typed_filter(r)?;
            }
            if self.schema.version != 0 && self.schema.version < VERSION_OCCURRENCE_SCENES {
                for _ in 0..self.count(r, "lumières d'occurrence")? {
                    self.light(r)?;
                }
            }
            for _ in 0..self.count(r, "paramètres de scène")? {
                if r.uint()? != TYPE_GRAPH_SCENE_PARAMETERS {
                    return Err("paramètres de scène PRC attendus".into());
                }
                self.scene_parameters(r)?;
            }
            self.schema.skip_extra(TYPE_OCCURRENCE, r)?;
            self.user_data(r)
        })()
        .is_ok();
        Ok((
            PrcOccurrence {
                name,
                unique_id,
                unit,
                unit_from_cad,
                style,
                graphics,
                part,
                prototype,
                sons,
                transform,
                references,
                markups,
                views,
            },
            tail,
        ))
    }
}

/// Transformation cartésienne (202, décomposée) ou générale (207, 16
/// coefficients en colonnes), rendue en matrice 4×4 en colonnes.
fn read_transform(r: &mut Bits<'_>) -> Result<[f64; 16], String> {
    match r.uint()? {
        207 => {
            let m = read_doubles(r, 16)?;
            let mut out = [0.0; 16];
            out.copy_from_slice(&m);
            Ok(out)
        }
        202 => read_cartesian(r),
        other => Err(format!("transformation PRC {other}")),
    }
}

/// Transformation cartésienne 3D (table 87) : comportement puis données.
pub(super) fn read_cartesian(r: &mut Bits<'_>) -> Result<[f64; 16], String> {
    let behaviour = r.u8()?;
    let mut origin = [0.0; 3];
    let mut x = [1.0, 0.0, 0.0];
    let mut y = [0.0, 1.0, 0.0];
    let mut z = [0.0, 0.0, 1.0];
    let mut scale = [1.0; 3];
    let take3 = |r: &mut Bits<'_>| -> Result<[f64; 3], String> { Ok([r.double()?, r.double()?, r.double()?]) };
    if behaviour & 0x01 != 0 {
        origin = take3(r)?;
    }
    if behaviour & 0x20 != 0 {
        x = take3(r)?;
        y = take3(r)?;
        z = take3(r)?;
    } else if behaviour & 0x02 != 0 {
        x = take3(r)?;
        y = take3(r)?;
        z = [
            x[1] * y[2] - x[2] * y[1],
            x[2] * y[0] - x[0] * y[2],
            x[0] * y[1] - x[1] * y[0],
        ];
    }
    if behaviour & 0x10 != 0 {
        scale = take3(r)?;
    } else if behaviour & 0x08 != 0 {
        let s = r.double()?;
        scale = [s; 3];
    }
    // Miroir : axe Z opposé (libA3DLIBS FUN_0042d368).
    if behaviour & 0x04 != 0 {
        scale[2] = -scale[2];
    }
    if behaviour & 0x40 != 0 {
        read_doubles(r, 4)?;
    }
    Ok([
        x[0] * scale[0],
        x[1] * scale[0],
        x[2] * scale[0],
        0.0,
        y[0] * scale[1],
        y[1] * scale[1],
        y[2] * scale[1],
        0.0,
        z[0] * scale[2],
        z[1] * scale[2],
        z[2] * scale[2],
        0.0,
        origin[0],
        origin[1],
        origin[2],
        1.0,
    ])
}

/// Lecture exacte de la section arbre ; `Err` dès qu'une structure n'est pas
/// prise en charge (l'appelant revient alors au balayage).
pub fn read_prc_tree_exact(
    section: &[u8],
    schema: &PrcSchema,
    style_count: usize,
    tess_count: usize,
) -> Result<PrcTree, String> {
    let mut r = Bits::new(section);
    if r.uint()? != TYPE_TREE_SECTION {
        return Err("section arbre PRC attendue".into());
    }
    content_base(&mut r, false)?;
    let nparts = r.uint()? as usize;
    if nparts > 1_000_000 {
        return Err("trop de pièces PRC".into());
    }
    let mut reader = Reader {
        schema,
        style_count,
        tess_count,
        part_count: nparts,
        occurrence_count: 0,
        current: INITIAL_GRAPHICS,
        current_name: String::new(),
    };
    let mut tree = PrcTree::default();
    // `synced` : la position suit exactement le flux ; sinon l'entité
    // suivante est recherchée.
    let mut synced = true;
    for index in 0..nparts {
        let (part, tail) = next_entity(&mut r, &mut reader, synced, |reader, r| reader.part(r))
            .map_err(|err| format!("pièce {index} : {err}"))?;
        tree.parts.push(part);
        synced = tail;
        if !tail {
            tree.resyncs += 1;
        }
    }
    // Nombre d'occurrences : lu directement si la position est sûre, sinon
    // le plus petit compte plausible qui précède une occurrence lisible.
    let noccurrences = if synced {
        r.uint()? as usize
    } else {
        resync_occurrence_count(&mut r, &reader)?
    };
    if noccurrences > 1_000_000 {
        return Err("trop d'occurrences PRC".into());
    }
    reader.occurrence_count = noccurrences;
    synced = true;
    for index in 0..noccurrences {
        let (occurrence, tail) = next_entity(&mut r, &mut reader, synced, |reader, r| reader.occurrence(r))
            .map_err(|err| format!("occurrence {index} : {err}"))?;
        tree.occurrences.push(occurrence);
        synced = tail;
        if !tail {
            tree.resyncs += 1;
        }
    }
    Ok(tree)
}

/// Lit l'entité suivante ; si la position n'est plus sûre, essaie chaque
/// position de bit jusqu'à une entité lisible.
fn next_entity<'d, T>(
    r: &mut Bits<'d>,
    reader: &mut Reader<'_>,
    synced: bool,
    read: impl Fn(&mut Reader<'_>, &mut Bits<'d>) -> Result<(T, bool), String>,
) -> Result<(T, bool), String> {
    if synced {
        return read(reader, r);
    }
    let end = r.data.len().saturating_mul(8);
    let mut first_error = None;
    for pos in r.pos..end {
        let mut at = Bits { data: r.data, pos };
        let mut attempt = reader.clone();
        match read(&mut attempt, &mut at) {
            Ok(found) => {
                *reader = attempt;
                r.pos = at.pos;
                return Ok(found);
            }
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }
    Err(format!(
        "entité introuvable après resynchronisation ({})",
        first_error.unwrap_or_default()
    ))
}

/// Après une pièce dont la fin n'a pas été lue : position du compte
/// d'occurrences, reconnu à ce que l'occurrence qui suit se lit.
fn resync_occurrence_count(r: &mut Bits<'_>, reader: &Reader<'_>) -> Result<usize, String> {
    let end = r.data.len().saturating_mul(8);
    for pos in r.pos..end {
        let mut at = Bits { data: r.data, pos };
        let Ok(count) = at.uint() else { continue };
        let count = count as usize;
        if count == 0 || count > 1_000_000 {
            continue;
        }
        let mut attempt = reader.clone();
        attempt.occurrence_count = count;
        let mut probe = Bits {
            data: r.data,
            pos: at.pos,
        };
        if attempt.occurrence(&mut probe).is_ok() {
            r.pos = at.pos;
            return Ok(count);
        }
    }
    Err("compte d'occurrences PRC introuvable".into())
}

/// Élément maillé placé dans la scène.
#[derive(Debug, Clone)]
pub struct PrcInstance {
    pub part: usize,
    pub item: usize,
    pub tessellation: usize,
    /// Matrice monde 4×4 en colonnes.
    pub matrix: [f64; 16],
    /// Nom : occurrence la plus proche, puis élément.
    pub name: String,
    /// Occurrences de la racine à l'instance.
    pub path: Vec<usize>,
    /// Style + 1 hérité : élément, sinon occurrences (de la plus proche à la
    /// racine), sinon pièce ; 0 sans style.
    pub style: u32,
    /// Surcharge de couleur posée par une occurrence sur cet élément
    /// (référence d'entité) ; la plus haute dans l'assemblage l'emporte.
    pub override_style: u32,
    /// Surcharges par face B-rep (contexte, corps, face) → style + 1.
    pub face_overrides: std::collections::HashMap<(usize, usize, usize), u32>,
    /// Affichée selon le fichier (bit Show et ses héritages, surcharges
    /// d'assemblage comprises).
    pub visible: bool,
}

/// Annotation placée dans la scène.
#[derive(Debug, Clone)]
pub struct PrcMarkupInstance {
    pub tessellation: usize,
    /// Matrice monde 4×4 en colonnes.
    pub matrix: [f64; 16],
    pub name: String,
    /// Occurrences de la racine à celle qui porte l'annotation (ou sa pièce).
    pub path: Vec<usize>,
    pub kind: u32,
    pub subtype: u32,
    pub leader: bool,
    /// Identifiant unique PRC de l'annotation (les vues le désignent).
    pub unique_id: u32,
    /// Identifiants de ses lignes de rappel.
    pub leaders: Vec<u32>,
    /// Style + 1 hérité, 0 sans style.
    pub style: u32,
    pub visible: bool,
}

pub const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

impl PrcTree {
    /// Pièce et fils effectifs d'une occurrence : les siens, sinon ceux de
    /// son prototype (en remontant la chaîne des prototypes).
    fn resolved(&self, index: usize) -> (Option<usize>, &[usize]) {
        let mut part = None;
        let mut sons: &[usize] = &[];
        let mut current = Some(index);
        let mut guard = 0;
        while let Some(i) = current {
            let Some(o) = self.occurrences.get(i) else { break };
            if part.is_none() {
                part = o.part;
            }
            if sons.is_empty() {
                sons = &o.sons;
            }
            current = o.prototype;
            guard += 1;
            if guard > 64 || (part.is_some() && !sons.is_empty()) {
                break;
            }
        }
        (part, sons)
    }

    /// Style d'une occurrence : le sien, sinon celui de son prototype.
    fn occurrence_style(&self, index: usize) -> u32 {
        let mut current = Some(index);
        for _ in 0..64 {
            let Some(o) = current.and_then(|i| self.occurrences.get(i)) else {
                break;
            };
            if o.style > 0 {
                return o.style;
            }
            current = o.prototype;
        }
        0
    }

    /// Placement propre d'une occurrence : le sien, sinon celui de son
    /// prototype (en remontant) ; identité sans placement.
    pub fn local_transform(&self, index: usize) -> [f64; 16] {
        let mut current = Some(index);
        for _ in 0..64 {
            let Some(o) = current.and_then(|i| self.occurrences.get(i)) else {
                break;
            };
            if let Some(t) = o.transform {
                return t;
            }
            current = o.prototype;
        }
        IDENTITY
    }

    /// Occurrences racines : ni fils ni prototype d'une autre.
    pub fn roots(&self) -> Vec<usize> {
        let mut referenced = vec![false; self.occurrences.len()];
        for o in &self.occurrences {
            for son in &o.sons {
                if let Some(slot) = referenced.get_mut(*son) {
                    *slot = true;
                }
            }
            if let Some(p) = o.prototype {
                if let Some(slot) = referenced.get_mut(p) {
                    *slot = true;
                }
            }
        }
        (0..self.occurrences.len()).filter(|i| !referenced[*i]).collect()
    }

    /// Instances de la scène, depuis les racines.
    pub fn instances(&self) -> Vec<PrcInstance> {
        let mut out = Vec::new();
        self.visit(&mut |part_index, matrix, path| {
            let Some(part) = self.parts.get(part_index) else { return };
            for (item_index, item) in part.items.iter().enumerate() {
                let Some(tessellation) = item.tessellation else {
                    continue;
                };
                if let Some(instance) = self.instance(part_index, part, item_index, item, tessellation, *matrix, path) {
                    out.push(instance);
                }
            }
        });
        out
    }

    /// Instances des corps exacts : éléments qui portent un corps B-rep
    /// (contexte, corps), tessellés ou non ; `tessellation` vaut
    /// `usize::MAX` pour un élément sans tessellation.
    pub fn body_instances(&self) -> Vec<(PrcInstance, (usize, usize))> {
        let mut out = Vec::new();
        self.visit(&mut |part_index, matrix, path| {
            let Some(part) = self.parts.get(part_index) else { return };
            for (item_index, item) in part.items.iter().enumerate() {
                let Some(body) = item.body else { continue };
                let tessellation = item.tessellation.unwrap_or(usize::MAX);
                if let Some(instance) = self.instance(part_index, part, item_index, item, tessellation, *matrix, path) {
                    out.push((instance, body));
                }
            }
        });
        out
    }

    /// Annotations placées : celles des pièces (une par occurrence de la
    /// pièce) et celles des occurrences (ou de leur prototype), dans le repère
    /// de l'occurrence.
    pub fn markup_instances(&self) -> Vec<PrcMarkupInstance> {
        let mut out = Vec::new();
        let mut seen_occurrences = std::collections::HashSet::new();
        self.visit_all(&mut |part, matrix, path| {
            let Some(&last) = path.last() else { return };
            let mut chain: Vec<PrcGraphics> = path.iter().map(|i| self.occurrences[*i].graphics).collect();
            // Annotations de l'occurrence (sinon de son prototype), une fois
            // par chemin.
            if seen_occurrences.insert(path.to_vec()) {
                let mut current = Some(last);
                for _ in 0..64 {
                    let Some(o) = current.and_then(|i| self.occurrences.get(i)) else {
                        break;
                    };
                    if !o.markups.is_empty() {
                        self.place_markups(&o.markups, &chain, matrix, path, &mut out);
                        break;
                    }
                    current = o.prototype;
                }
            }
            if let Some(p) = part.and_then(|p| self.parts.get(p)) {
                chain.push(p.graphics);
                self.place_markups(&p.markups, &chain, matrix, path, &mut out);
            }
        });
        out
    }

    fn place_markups(
        &self,
        markups: &[PrcMarkup],
        chain: &[PrcGraphics],
        matrix: &[f64; 16],
        path: &[usize],
        out: &mut Vec<PrcMarkupInstance>,
    ) {
        for markup in markups {
            let Some(tessellation) = markup.tessellation else {
                continue;
            };
            let mut chain = chain.to_vec();
            chain.push(markup.graphics);
            if chain.iter().any(|g| g.behaviour & REMOVED != 0) {
                continue;
            }
            let visible =
                inherited(&chain, CHILD_HERIT_SHOW, PARENT_HERIT_SHOW, |g| g.behaviour & SHOW != 0).unwrap_or(true);
            let style = inherited(&chain, CHILD_HERIT_COLOR, PARENT_HERIT_COLOR, |g| g.style)
                .filter(|s| *s > 0)
                .unwrap_or(markup.graphics.style);
            out.push(PrcMarkupInstance {
                tessellation,
                matrix: *matrix,
                name: markup.name.clone(),
                path: path.to_vec(),
                kind: markup.kind,
                subtype: markup.subtype,
                leader: markup.leader,
                unique_id: markup.unique_id,
                leaders: markup.leaders.clone(),
                style,
                visible,
            });
        }
    }

    /// Unité du modèle en millimètres (ISO 14739-1 §5.6) : la première unité
    /// lue dans le fichier CAO en parcourant les occurrences depuis les
    /// racines (et leurs prototypes) ; à défaut celle de la première racine, signalée non fiable
    /// ().
    pub fn unit(&self) -> Option<(f64, bool)> {
        let mut order = Vec::new();
        let mut stack: Vec<usize> = self.roots().into_iter().rev().collect();
        let mut seen = std::collections::HashSet::new();
        while let Some(i) = stack.pop() {
            if !seen.insert(i) {
                continue;
            }
            order.push(i);
            let (_, sons) = self.resolved(i);
            stack.extend(sons.iter().rev().copied());
        }
        // Une occurrence sans unité propre reprend celle de son prototype.
        let with_prototypes = |i: usize| {
            let mut current = Some(i);
            let mut chain = Vec::new();
            while let Some(c) = current.filter(|_| chain.len() < 64) {
                chain.push(c);
                current = self.occurrences.get(c).and_then(|o| o.prototype);
            }
            chain
        };
        order
            .iter()
            .flat_map(|i| with_prototypes(*i))
            .filter_map(|i| self.occurrences.get(i))
            .find(|o| o.unit_from_cad)
            .map(|o| (o.unit, true))
            .or_else(|| order.first().map(|i| (self.occurrences[*i].unit, false)))
    }

    /// Vues d'annotations : nom, identifiant unique et identifiants des
    /// annotations qu'elles montrent, avec leurs lignes de rappel.
    pub fn annotation_views(&self) -> Vec<(String, u32, Vec<u32>)> {
        let markups: Vec<&PrcMarkup> = self
            .parts
            .iter()
            .flat_map(|p| &p.markups)
            .chain(self.occurrences.iter().flat_map(|o| &o.markups))
            .collect();
        let views = self
            .parts
            .iter()
            .flat_map(|p| &p.views)
            .chain(self.occurrences.iter().flat_map(|o| &o.views));
        let mut out = Vec::new();
        for view in views {
            let mut ids = view.annotations.clone();
            for markup in &markups {
                if view.annotations.contains(&markup.unique_id) {
                    ids.extend(markup.leaders.iter().copied());
                }
            }
            ids.sort_unstable();
            ids.dedup();
            out.push((view.name.clone(), view.unique_id, ids));
        }
        out
    }

    /// Parcourt les occurrences depuis les racines ; `f` reçoit chaque
    /// pièce placée (pièce, matrice monde, chemin d'occurrences).
    fn visit(&self, f: &mut dyn FnMut(usize, &[f64; 16], &[usize])) {
        self.visit_all(&mut |part, matrix, path| {
            if let Some(part) = part {
                f(part, matrix, path);
            }
        });
    }

    /// Comme `visit`, pour toute occurrence, avec ou sans pièce.
    fn visit_all(&self, f: &mut dyn FnMut(Option<usize>, &[f64; 16], &[usize])) {
        for root in self.roots() {
            self.walk(root, &IDENTITY, &mut Vec::new(), f, 0);
        }
    }

    fn walk(
        &self,
        index: usize,
        parent: &[f64; 16],
        path: &mut Vec<usize>,
        f: &mut dyn FnMut(Option<usize>, &[f64; 16], &[usize]),
        depth: usize,
    ) {
        if depth > 64 || path.contains(&index) {
            return;
        }
        if self.occurrences.get(index).is_none() {
            return;
        }
        // Placement : le sien, sinon celui du prototype (en remontant).
        let mut local = None;
        let mut current = Some(index);
        for _ in 0..64 {
            let Some(o) = current.and_then(|i| self.occurrences.get(i)) else {
                break;
            };
            if o.transform.is_some() {
                local = o.transform;
                break;
            }
            current = o.prototype;
        }
        let matrix = match &local {
            Some(local) => multiply(parent, local),
            None => *parent,
        };
        path.push(index);
        let (part, sons) = self.resolved(index);
        f(part, &matrix, path);
        for son in sons {
            self.walk(*son, &matrix, path, f, depth + 1);
        }
        path.pop();
    }

    #[allow(clippy::too_many_arguments)]
    fn instance(
        &self,
        part_index: usize,
        part: &PrcPart,
        item_index: usize,
        item: &PrcItem,
        tessellation: usize,
        matrix: [f64; 16],
        path: &[usize],
    ) -> Option<PrcInstance> {
        // Chemin des graphiques : occurrences (racine d'abord), pièce,
        // ensembles, élément.
        let mut chain: Vec<PrcGraphics> = path.iter().map(|i| self.occurrences[*i].graphics).collect();
        chain.push(part.graphics);
        chain.extend(item.graphics.iter().copied());
        if chain.iter().any(|g| g.behaviour & REMOVED != 0) {
            return None;
        }
        let mut visible =
            inherited(&chain, CHILD_HERIT_SHOW, PARENT_HERIT_SHOW, |g| g.behaviour & SHOW != 0).unwrap_or(true);
        // Couleur : celle qu'imposent les héritages ; sinon élément (ou son
        // ensemble), occurrences de la plus proche à la racine, pièce.
        let forced = chain
            .iter()
            .rev()
            .find(|g| g.behaviour & CHILD_HERIT_COLOR != 0)
            .or_else(|| chain.iter().find(|g| g.behaviour & PARENT_HERIT_COLOR != 0))
            .map(|g| g.style)
            .filter(|s| *s > 0);
        let occurrence_style = path.iter().rev().map(|i| self.occurrence_style(*i)).find(|s| *s > 0);
        let style = forced.unwrap_or(if item.style > 0 {
            item.style
        } else {
            occurrence_style.unwrap_or(part.style)
        });
        // Surcharges : la plus haute occurrence (racine d'abord) l'emporte.
        let mut override_style = 0;
        let mut face_overrides = std::collections::HashMap::new();
        for occurrence_index in path.iter().rev() {
            for reference in &self.occurrences[*occurrence_index].references {
                let targets_item = match &reference.target {
                    super::ReferenceTarget::Entity(id) => *id == item.unique_id,
                    super::ReferenceTarget::Topology { context, body, indices } => {
                        indices.is_empty() && item.body == Some((*context, *body))
                    }
                    _ => false,
                };
                // Masquage posé par l'assemblage sur l'élément.
                if targets_item {
                    if let Some(behaviour) = reference.behaviour {
                        visible = behaviour & SHOW != 0;
                    }
                }
                let Some(style) = reference.style.filter(|s| *s > 0) else {
                    continue;
                };
                match &reference.target {
                    super::ReferenceTarget::Entity(id) if *id == item.unique_id => override_style = style,
                    super::ReferenceTarget::Topology { context, body, indices }
                        if item.body == Some((*context, *body)) =>
                    {
                        match indices.first() {
                            Some(face) => {
                                face_overrides.insert((*context, *body, *face as usize), style);
                            }
                            None => override_style = style,
                        }
                    }
                    _ => {}
                }
            }
        }
        let occurrence_name = path.last().map(|i| self.occurrences[*i].name.as_str()).unwrap_or("");
        let name = match (
            occurrence_name.is_empty(),
            item.name.is_empty() || item.name == occurrence_name,
        ) {
            (true, _) => item.name.clone(),
            (false, true) => occurrence_name.to_string(),
            (false, false) => format!("{occurrence_name} / {}", item.name),
        };
        Some(PrcInstance {
            part: part_index,
            item: item_index,
            tessellation,
            matrix,
            name,
            path: path.to_vec(),
            style,
            override_style,
            face_overrides,
            visible,
        })
    }
}
