// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! PDF 3D → maillage et noms de nœuds, sans rendu.
//! L'application hôte affiche le résultat. Le PDF est lu par ce moteur
//! (objets, flux 3D), sans bibliothèque PDF externe.

use serde::{Deserialize, Serialize};

mod u3d_import;
pub use u3d_import::looks_like_u3d;
mod wire;
pub use wire::{decode_model, encode_header, encode_model};

const MAX_PDF_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dNode {
    pub id: u64,
    pub parent_id: Option<u64>,
    pub name: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dMesh {
    pub name: String,
    pub positions: Vec<f32>,
    pub indices: Vec<u32>,
    /// Couleurs RGBA (0 à 1) du maillage, tirées des styles PRC ; `None`
    /// pour une partie sans couleur lisible (couleur par défaut du lecteur).
    pub colors: Vec<Option<[f32; 4]>>,
    /// Indice dans `colors` de chaque triangle ; vide si tout le maillage a
    /// la couleur `colors[0]` (ou aucune couleur si `colors` est vide).
    pub triangle_colors: Vec<u16>,
    /// Affiché selon le fichier ; un maillage caché reste listé.
    pub visible: bool,
    /// Normales CAO du fichier : 9 valeurs par triangle (un vecteur unitaire
    /// par coin, dans l'ordre de `indices`) ; vide si le fichier n'en donne
    /// pas.
    pub normals: Vec<f32>,
    /// Arêtes CAO (bords des faces) : paires d'indices de sommets.
    pub edges: Vec<u32>,
    /// Nœud de l'arbre (occurrence) qui porte ce maillage.
    pub node: Option<u64>,
    /// « solid » (maillage fermé qui enferme un volume) ou « surface ».
    pub kind: String,
    /// Face B-rep de chaque triangle (indice dans `faces`) et description
    /// des faces, quand la géométrie exacte du corps est lue ; vides sinon.
    pub triangle_faces: Vec<u32>,
    pub faces: Vec<Pdf3dFace>,
    /// Volume exact du solide (mm³), tiré du B-rep ; `None` si le lecteur ne
    /// le connaît pas (la page le calcule alors sur le maillage).
    pub volume: Option<f64>,
}

/// Face B-rep : type et dimensions dans le repère de la scène (mm).
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dFace {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub center: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub axis: Option<[f64; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius2: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub angle: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub degree: Option<[u32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<f64>,
}

/// Annotation PRC (cote, note, symbole) ou ligne de rappel, prête à
/// dessiner.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dMarkup {
    pub name: String,
    /// Type d'annotation PRC (ISO 14739-1 table 129) ; 0 pour une ligne de
    /// rappel.
    pub kind: u32,
    pub leader: bool,
    /// Affichée selon le fichier (bit Show hérité, indicateur « caché » de
    /// la tessellation).
    pub visible: bool,
    /// Dessinée par-dessus la géométrie.
    pub on_top: bool,
    /// Nœud de l'arbre (occurrence) qui porte l'annotation.
    pub node: Option<u64>,
    /// Montrée par au moins une vue d'annotations du fichier : sa
    /// visibilité suit alors la vue choisie.
    pub in_view: bool,
    /// Pour une ligne de rappel : indice de l'annotation qui la porte, dont
    /// elle suit la visibilité.
    pub owner: Option<usize>,
    pub groups: Vec<Pdf3dMarkupGroup>,
    /// Identifiant unique PRC (lien avec les vues).
    #[serde(skip)]
    pub unique_id: u32,
    /// Identifiants des lignes de rappel de l'annotation.
    #[serde(skip)]
    pub leaders: Vec<u32>,
}

/// Entités d'annotation d'un même repère et d'une même couleur.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dMarkupGroup {
    /// « scene » : coordonnées monde ; « face » : plan face à l'écran autour
    /// de `origin`, en unités du modèle ; « fixed » : idem en pixels, sans
    /// zoom ; « screen » : 2D en pixels depuis la projection de `origin`.
    pub frame: String,
    pub origin: [f32; 3],
    pub color: Option<[f32; 4]>,
    /// Segments : paires de points (x, y, z).
    pub lines: Vec<f32>,
    /// Triangles : trois points (x, y, z) chacun.
    pub triangles: Vec<f32>,
    pub texts: Vec<Pdf3dText>,
}

/// Texte : repère (en colonnes, dans le repère du groupe ; bas gauche à
/// l'origine, X le long du texte), largeur et hauteur.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dText {
    pub text: String,
    pub matrix: [f32; 16],
    pub width: f32,
    pub height: f32,
}

/// Vue enregistrée dans le PDF : caméra et projection.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dView {
    pub name: String,
    /// Caméra → monde (axes X, Y, Z puis position, en colonnes) ; la caméra
    /// regarde selon +Z, Y vers le haut.
    pub c2w: [f64; 12],
    /// Distance de la caméra au centre de rotation.
    pub co: f64,
    pub orthographic: bool,
    /// Annotations affichées par la vue (indices dans `markups`) : états
    /// des nœuds `/NA` et vues d'annotations PRC qu'elle active ; `None` si
    /// la vue n'en dit rien (visibilité du fichier).
    pub markups: Option<Vec<usize>>,
    /// Nœuds de l'arbre (occurrences) que la vue masque ou affiche ; un nœud
    /// non listé garde l'état du fichier.
    pub hidden_nodes: Vec<u64>,
    pub shown_nodes: Vec<u64>,
    /// Déplacements des nœuds de l'arbre que la vue place autrement
    /// (`/M`) : matrice monde 4×4 en colonnes à appliquer à leur contenu.
    pub node_matrices: Vec<Pdf3dNodeMatrix>,
    /// Coupes : on ôte ce qui est du côté de la normale.
    pub sections: Vec<Pdf3dSection>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dNodeMatrix {
    pub node: u64,
    pub matrix: [f32; 16],
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pdf3dSection {
    pub center: [f64; 3],
    pub normal: [f64; 3],
    /// Contour de coupe affiché (/IV) et sa couleur (/IC).
    pub outline: bool,
    pub color: Option<[f32; 3]>,
}

/// Référence PRC au bout d'un nom de nœud de vue PDF : « nom.<hex> », où
/// l'hexadécimal est la référence sérialisée en bits PRC (UUID de la
/// structure en 4 entiers, type, identifiant unique), suivie le cas échéant
/// de celle de l'occurrence qui la porte. Renvoie (type, identifiant).
fn node_reference(name: &str) -> Option<(u32, u32)> {
    let hex = name.rsplit('.').next()?;
    if hex.len() < 40 || hex.len() % 2 != 0 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16))
        .collect::<Result<_, _>>()
        .ok()?;
    let total = bytes.len() * 8;
    let mut pos = 0usize;
    let mut bit = || -> Option<u32> {
        if pos >= total {
            return None;
        }
        let b = (bytes[pos / 8] >> (7 - pos % 8)) & 1;
        pos += 1;
        Some(u32::from(b))
    };
    let mut values = Vec::with_capacity(6);
    while values.len() < 6 {
        let (mut value, mut shift) = (0u32, 0u32);
        while bit()? == 1 {
            if shift > 24 {
                return None;
            }
            let mut byte = 0u32;
            for _ in 0..8 {
                byte = byte << 1 | bit()?;
            }
            value |= byte << shift;
            shift += 8;
        }
        values.push(value);
    }
    Some((values[4], values[5]))
}

const TYPE_OCCURRENCE: u32 = 310;
const TYPE_MKP_VIEW: u32 = 501;
const TYPE_MKP_MARKUP: u32 = 502;
const TYPE_MKP_LEADER: u32 = 503;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pdf3dModel {
    pub nodes: Vec<Pdf3dNode>,
    pub meshes: Vec<Pdf3dMesh>,
    pub markups: Vec<Pdf3dMarkup>,
    /// Unité du modèle en millimètres et sa fiabilité (lue dans le fichier
    /// CAO) ; `None` sans arbre lisible.
    pub unit_mm: Option<f64>,
    pub unit_reliable: bool,
    /// Annotations 3D du document (noms) et celle qui est décodée.
    pub annotations: Vec<String>,
    pub annotation: usize,
    /// Vues du PDF et indice de la vue par défaut.
    pub views: Vec<Pdf3dView>,
    pub default_view: Option<usize>,
    /// Vues d'annotations PRC : nom, identifiant, annotations montrées.
    #[serde(skip)]
    pub annotation_views: Vec<(String, u32, Vec<u32>)>,
    /// Identifiant unique de l'occurrence de chaque nœud de l'arbre.
    #[serde(skip)]
    pub occurrence_nodes: Vec<(u32, u64)>,
    /// Chemin de chaque nœud de l'arbre : (identifiant unique, placement
    /// propre) de chaque occurrence depuis la racine.
    #[serde(skip)]
    pub node_chains: Vec<(u64, Vec<(u32, [f64; 16])>)>,
    /// Résumé de la lecture des couleurs (comptes seulement), pour le
    /// diagnostic quand un fichier s'affiche sans couleur.
    pub color_info: String,
    /// Corps B-rep exacts (avec faces) : l'export STEP n'est proposé que
    /// dans ce cas, sinon seul l'export STL l'est.
    pub brep: bool,
    /// Aperçu (maillage en cache d'une pièce CAO) : le modèle exact suit,
    /// à demander par `/api/model`.
    pub pending: bool,
    /// Montrer d'emblée les corps surfaciques visibles du fichier (pièce
    /// CAO : SolidWorks les affiche), au lieu de ne montrer que les solides.
    pub show_surfaces: bool,
    /// Fichier Rhino (.3dm) : la page le lit elle-même (rhino3dm.js) depuis
    /// `/api/raw`.
    pub rhino: bool,
}

/// Décode la première annotation 3D du PDF. Refuse un fichier sans en-tête
/// `%PDF-`.
pub fn decode_pdf3d(bytes: &[u8]) -> Result<Pdf3dModel, String> {
    decode_pdf3d_annotation(bytes, 0)
}

/// Décode l'annotation 3D d'indice `annotation` (ordre du fichier) : son flux
/// PRC et ses vues ; le modèle liste toutes les annotations du document.
pub fn decode_pdf3d_annotation(bytes: &[u8], annotation: usize) -> Result<Pdf3dModel, String> {
    if bytes.len() > MAX_PDF_BYTES {
        return Err("PDF trop volumineux (limite 512 Mo)".into());
    }
    if bytes.len() < 5 || &bytes[..5] != b"%PDF-" {
        return Err("en-tête PDF absente".into());
    }
    // Flux de l'annotation : celui que contient l'objet désigné par son
    // /3DD ; sans annotation, le premier flux 3D du fichier.
    let streams = core_pdf::stream3d::find_streams(bytes);
    let offsets: Vec<usize> = streams.iter().map(|s| s.offset).collect();
    let annotations = core_pdf::pdfobj::annotations_3d(bytes, &offsets);
    if annotation > 0 && annotation >= annotations.len() {
        return Err("annotation 3D absente".into());
    }
    let stream = match annotations.get(annotation) {
        Some(a) => a
            .stream
            .ok_or_else(|| "flux 3D de l'annotation introuvable".to_string())?,
        None => 0,
    };
    let data = streams.get(stream).map(|s| s.data.as_slice()).filter(|d| !d.is_empty());
    let data = data.ok_or_else(|| "aucun flux 3D (PRC ou U3D) dans ce PDF".to_string())?;
    let mut model = match model_from_stream(data) {
        Ok(model) => model,
        // PRC sans aucune tessellation (export « B-rep seul ») : la
        // géométrie exacte est maillée par le noyau, via l'export STEP.
        Err(err) if prc_without_tessellation(data) => {
            exact_model(bytes, annotation).map_err(|exact| format!("{err} ; géométrie exacte : {exact}"))?
        }
        Err(err) => return Err(err),
    };
    model.annotations = annotations
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let name = clean_name(&a.name);
            if name.is_empty() {
                format!("Modèle 3D {}", i + 1)
            } else {
                name
            }
        })
        .collect();
    model.annotation = annotation;
    let (views, default_view) = core_pdf::pdfobj::views_3d_of(bytes, annotation);
    model.views = views
        .into_iter()
        .map(|v| {
            let name = clean_name(&v.name);
            let (markups, hidden_nodes, shown_nodes) = view_states(&model, &name, &v.nodes);
            let node_matrices = view_node_matrices(&model, &v.nodes);
            let sections = v
                .sections
                .iter()
                .map(|s| Pdf3dSection {
                    center: s.center,
                    normal: s.normal,
                    outline: s.intersection_visible,
                    color: s.intersection_color,
                })
                .collect();
            Pdf3dView {
                name,
                c2w: v.c2w,
                co: v.co,
                orthographic: v.fov.is_none(),
                markups,
                hidden_nodes,
                shown_nodes,
                node_matrices,
                sections,
            }
        })
        .collect();
    model.default_view = default_view;
    Ok(model)
}

/// Flux PRC qui ne porte aucune tessellation mais une géométrie exacte.
fn prc_without_tessellation(data: &[u8]) -> bool {
    if looks_like_u3d(data) {
        return false;
    }
    let Ok(prc) = core_3d::parse_prc(data) else {
        return false;
    };
    let tessellated = prc
        .section(2)
        .and_then(|s| core_3d::read_prc_meshes_styled(s).ok())
        .is_some_and(|t| t.count > 0);
    !tessellated && prc.section(3).is_some_and(|s| !s.is_empty())
}

/// Modèle d'une annotation dont le PRC n'a que la géométrie exacte : ses
/// corps exportés en STEP (réparé), puis maillés face par face comme un
/// fichier STEP. Lent sur un gros modèle (le serveur garde le résultat).
fn exact_model(_bytes: &[u8], _annotation: usize) -> Result<Pdf3dModel, String> {
    // Hors périmètre OpenPRC (parité Acrobat) : l'affichage s'appuie sur la
    // tessellation stockée dans le PRC/U3D. Les modèles « B-rep seul » (sans
    // maillage) exigeraient le maillage de géométrie exacte via export STEP,
    // retiré de ce sous-ensemble.
    Err("modèle PRC sans tessellation (géométrie exacte non supportée)".into())
}

/// Matrice 4×4 en colonnes d'un `/M` (3×4 en colonnes).
fn matrix_from_12(m: &[f64; 12]) -> [f64; 16] {
    [
        m[0], m[1], m[2], 0.0, m[3], m[4], m[5], 0.0, m[6], m[7], m[8], 0.0, m[9], m[10], m[11], 1.0,
    ]
}

/// Inverse d'une matrice affine 4×4 en colonnes (`None` si singulière).
fn inverse_affine(m: &[f64; 16]) -> Option<[f64; 16]> {
    let a = [[m[0], m[4], m[8]], [m[1], m[5], m[9]], [m[2], m[6], m[10]]];
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    if det.abs() < 1e-12 {
        return None;
    }
    let mut inv = [[0.0; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            let (r1, r2, c1, c2) = ((c + 1) % 3, (c + 2) % 3, (r + 1) % 3, (r + 2) % 3);
            inv[r][c] = (a[r1][c1] * a[r2][c2] - a[r1][c2] * a[r2][c1]) / det;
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

/// Déplacements d'une vue : un nœud `/M` d'occurrence (désignée par sa
/// référence, et portant son nom) remplace son placement par rapport à son
/// parent ; chaque nœud de l'arbre touché reçoit nouveau monde × ancien
/// monde⁻¹.
fn view_node_matrices(model: &Pdf3dModel, nodes: &[core_pdf::pdfobj::ViewNode]) -> Vec<Pdf3dNodeMatrix> {
    let mut placed: std::collections::HashMap<u32, [f64; 16]> = Default::default();
    for node in nodes {
        let (Some((TYPE_OCCURRENCE, id)), Some(m)) = (node_reference(&node.name), node.matrix) else {
            continue;
        };
        let label = clean_name(node.name.rsplit_once('.').map(|(l, _)| l).unwrap_or(""));
        let named = model
            .occurrence_nodes
            .iter()
            .any(|(uid, n)| *uid == id && model.nodes.iter().any(|t| t.id == *n && clean_name(&t.name) == label));
        if named {
            placed.insert(id, matrix_from_12(&m));
        }
    }
    if placed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (node, chain) in &model.node_chains {
        if !chain.iter().any(|(uid, _)| placed.contains_key(uid)) {
            continue;
        }
        let (mut old, mut new) = (core_3d::prc_iso::tree::IDENTITY, core_3d::prc_iso::tree::IDENTITY);
        for (uid, local) in chain {
            old = core_3d::geom::multiply(&old, local);
            new = core_3d::geom::multiply(&new, placed.get(uid).unwrap_or(local));
        }
        let Some(inverse) = inverse_affine(&old) else { continue };
        let delta = core_3d::geom::multiply(&new, &inverse);
        out.push(Pdf3dNodeMatrix {
            node: *node,
            matrix: delta.map(|v| v as f32),
        });
    }
    out
}

/// États d'une vue PDF : annotations affichées, nœuds masqués et affichés.
/// Une annotation prend l'état de son nœud `/NA` ; sinon celui des vues
/// d'annotations PRC qu'il active ou masque (ou de la vue PRC du même nom
/// que la vue PDF) ; sinon celui du fichier.
fn view_states(
    model: &Pdf3dModel,
    name: &str,
    nodes: &[core_pdf::pdfobj::ViewNode],
) -> (Option<Vec<usize>>, Vec<u64>, Vec<u64>) {
    let mut markup_states: std::collections::HashMap<u32, bool> = Default::default();
    let mut view_states: Vec<(u32, bool)> = Vec::new();
    let (mut hidden, mut shown) = (Vec::new(), Vec::new());
    for node in nodes {
        let (Some((kind, id)), Some(visible)) = (node_reference(&node.name), node.visible) else {
            continue;
        };
        match kind {
            TYPE_MKP_MARKUP | TYPE_MKP_LEADER => {
                markup_states.insert(id, visible);
            }
            TYPE_MKP_VIEW => view_states.push((id, visible)),
            // Nœud d'occurrence : seulement s'il porte le nom de l'occurrence ;
            // les dossiers ajoutés par l'export (« pièce.3D PMI »,
            // « pièce.PRODUCT VIEWS ») renvoient à leur occurrence sans être
            // elle.
            TYPE_OCCURRENCE => {
                let label = clean_name(node.name.rsplit_once('.').map(|(l, _)| l).unwrap_or(""));
                let list = if visible { &mut shown } else { &mut hidden };
                list.extend(
                    model
                        .occurrence_nodes
                        .iter()
                        .filter(|(uid, node)| {
                            *uid == id
                                && model
                                    .nodes
                                    .iter()
                                    .any(|n| n.id == *node && clean_name(&n.name) == label)
                        })
                        .map(|(_, node)| *node),
                );
            }
            _ => {}
        }
    }
    // Vue PRC du même nom : activée par la vue PDF.
    for (prc_name, id, _) in &model.annotation_views {
        if clean_name(prc_name) == name && !view_states.iter().any(|(v, _)| v == id) {
            view_states.push((*id, true));
        }
    }
    if markup_states.is_empty() && view_states.is_empty() {
        return (None, hidden, shown);
    }
    let by_view = |uid: u32, wanted: bool| {
        view_states.iter().any(|(view, visible)| {
            *visible == wanted
                && model
                    .annotation_views
                    .iter()
                    .any(|(_, id, ids)| id == view && ids.contains(&uid))
        })
    };
    let markups = model
        .markups
        .iter()
        .enumerate()
        .filter(|(_, m)| match markup_states.get(&m.unique_id) {
            Some(visible) => *visible,
            None if by_view(m.unique_id, true) => true,
            None if by_view(m.unique_id, false) => false,
            None => m.visible,
        })
        .map(|(i, _)| i)
        .collect();
    (Some(markups), hidden, shown)
}

fn model_from_stream(data: &[u8]) -> Result<Pdf3dModel, String> {
    // Les PDF 3D portent un modèle PRC ou U3D (ECMA-363).
    if looks_like_u3d(data) {
        return u3d_import::model_from_u3d(data);
    }
    let prc = core_3d::parse_prc(data)?;
    let section = prc
        .section(2)
        .ok_or_else(|| "section tessellation absente".to_string())?;
    let core_3d::PrcTessSection {
        meshes,
        markups,
        count: tessellation_count,
    } = core_3d::read_prc_meshes_styled(section)?;
    // Couleurs : style du triangle, sinon celui de l'élément de l'arbre qui
    // référence la tessellation, sinon celui de la pièce.
    let styles_read = prc
        .section(0)
        .map(core_3d::read_prc_styles)
        .unwrap_or_else(|| Err("section globale absente".into()));
    let styles_note = match &styles_read {
        Ok(list) => format!(
            "{} styles ({} colorés)",
            list.len(),
            list.iter().filter(|c| c.is_some()).count()
        ),
        Err(err) => format!("styles illisibles : {err}"),
    };
    let styles = styles_read.unwrap_or_default();
    let mut schema = prc
        .section(0)
        .and_then(|sec| core_3d::read_prc_schema(sec).ok())
        .unwrap_or_default();
    // Version de format du fichier : les champs ajoutés après elle sont lus
    // par la table de schéma.
    schema.version = prc.read_version;
    // Arbre lu exactement : instances placées. Sinon, chaque tessellation est
    // montrée telle quelle, sans placement ni style (et la note le dit).
    let tree = prc
        .section(1)
        .map(|sec| core_3d::read_prc_tree_exact(sec, &schema, styles.len(), tessellation_count));
    let tree_note = match &tree {
        Some(Ok(t)) => format!(
            "arbre exact : {} pièces, {} occurrences, {} instances, {} fins non lues",
            t.parts.len(),
            t.occurrences.len(),
            t.instances().len(),
            t.resyncs
        ),
        Some(Err(err)) => format!("arbre exact illisible : {err}"),
        None => "arbre absent".into(),
    };
    let tree = tree.and_then(Result::ok);
    let bodies: std::collections::HashMap<usize, (usize, usize)> = match &tree {
        Some(t) => t
            .parts
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(|i| Some((i.tessellation?, i.body?)))
            .collect(),
        None => Default::default(),
    };
    // Styles des faces B-rep (géométrie extra) : chaque corps occupe, dans
    // la liste de son contexte, autant de faces que la tessellation qui le
    // représente, corps rangés par indice.
    let face_styles = prc.section(4).map(|sec| core_3d::read_prc_face_styles(sec, &schema));
    // Géométrie exacte (B-rep) : facultative, un échec ne bloque rien.
    let exact = prc
        .section(3)
        .map(|sec| core_3d::prc_iso::brep::read_exact_geometry(sec, &schema));
    let exact_note = match &exact {
        None => "géométrie exacte : absente".to_string(),
        Some(Ok(c)) => format!(
            "géométrie exacte : {} contextes, {} faces",
            c.len(),
            c.iter()
                .map(|c| c
                    .topology
                    .iter()
                    .filter(|t| matches!(t, core_3d::prc_iso::brep::Topo::Face { .. }))
                    .count())
                .sum::<usize>()
        ),
        Some(Err(e)) => format!("géométrie exacte illisible : {e}"),
    };
    let exact = exact.and_then(Result::ok).unwrap_or_default();
    // OpenPRC n'exporte pas de STEP (parité Acrobat) : l'indicateur « corps
    // B-rep exportable » est toujours faux. `exact`/`exact_note` restent lus
    // (section de géométrie exacte) à titre purement informatif.
    let _ = &exact;
    let brep = false;
    let mut face_offsets: std::collections::HashMap<usize, (usize, usize)> = std::collections::HashMap::new();
    let mut brep_note = match &face_styles {
        None => "faces B-rep : section absente".to_string(),
        Some(Err(err)) => format!("faces B-rep illisibles : {err}"),
        Some(Ok(contexts)) => format!(
            "faces B-rep : {} contextes, {} faces dont {} stylées",
            contexts.len(),
            contexts.iter().map(Vec::len).sum::<usize>(),
            contexts.iter().flatten().filter(|s| **s > 0).count()
        ),
    };
    if let Some(Ok(contexts)) = &face_styles {
        let face_counts: std::collections::HashMap<usize, usize> =
            meshes.iter().map(|m| (m.tessellation, m.face_count)).collect();
        let mut matched = 0usize;
        for (context, faces) in contexts.iter().enumerate() {
            let mut in_context: Vec<(usize, usize)> = bodies
                .iter()
                .filter(|(_, (c, _))| *c == context)
                .map(|(tess, (_, body))| (*body, *tess))
                .collect();
            in_context.sort_unstable();
            in_context.dedup_by_key(|(body, _)| *body);
            let total: usize = in_context
                .iter()
                .map(|(_, tess)| face_counts.get(tess).copied().unwrap_or(0))
                .sum();
            if in_context.is_empty() || total != faces.len() {
                continue;
            }
            let mut offset = 0;
            for (_, tess) in in_context {
                face_offsets.insert(tess, (context, offset));
                offset += face_counts.get(&tess).copied().unwrap_or(0);
                matched += 1;
            }
        }
        brep_note = format!("{brep_note}, {} corps liés, {matched} maillages appariés", bodies.len());
    }
    // Arbre affiché : celui de la lecture exacte (un nœud par chemin
    // d'occurrences, donc un par copie d'une pièce répétée), sinon l'ancien
    // arbre par balayage.
    let mut tree_nodes: Vec<Pdf3dNode> = Vec::new();
    let mut node_of_path: std::collections::HashMap<Vec<usize>, u64> = std::collections::HashMap::new();
    let instances = tree.as_ref().map(|t| t.instances()).unwrap_or_default();
    let markup_instances = tree.as_ref().map(|t| t.markup_instances()).unwrap_or_default();
    if let Some(tree) = &tree {
        let paths = instances
            .iter()
            .map(|i| &i.path)
            .chain(markup_instances.iter().map(|m| &m.path));
        for path in paths {
            for depth in 0..path.len() {
                let key = path[..=depth].to_vec();
                if node_of_path.contains_key(&key) {
                    continue;
                }
                let occurrence = &tree.occurrences[key[depth]];
                let part_name = occurrence
                    .part
                    .and_then(|p| tree.parts.get(p))
                    .map(|p| p.name.as_str())
                    .unwrap_or("");
                let name = [occurrence.name.as_str(), part_name]
                    .into_iter()
                    .map(clean_name)
                    .find(|n| !n.is_empty());
                let id = tree_nodes.len() as u64 + 1;
                let parent_id = depth
                    .checked_sub(1)
                    .and_then(|d| node_of_path.get(&path[..=d]).copied());
                tree_nodes.push(Pdf3dNode {
                    id,
                    parent_id,
                    name: name.unwrap_or_else(|| format!("occurrence {}", key[depth] + 1)),
                });
                node_of_path.insert(key, id);
            }
        }
    }
    let nodes = tree_nodes;
    let root_name = nodes
        .iter()
        .find(|node| node.parent_id.is_none())
        .map(|node| node.name.clone());
    // Une source par instance de l'arbre exact ; les tessellations qu'aucun
    // élément ne référence sont gardées telles quelles. Sans arbre exact :
    // une source par tessellation, sans placement ni style d'arbre.
    let by_tessellation: std::collections::HashMap<usize, usize> =
        meshes.iter().enumerate().map(|(i, m)| (m.tessellation, i)).collect();
    let mut sources: Vec<Source> = Vec::new();
    match &tree {
        Some(tree) => {
            let referenced: std::collections::HashSet<usize> = tree
                .parts
                .iter()
                .flat_map(|p| &p.items)
                .filter_map(|i| i.tessellation)
                .collect();
            for instance in instances {
                if let Some(mesh) = by_tessellation.get(&instance.tessellation) {
                    // Nom de feuille : l'élément ; à défaut, l'occurrence.
                    let item = &tree.parts[instance.part].items[instance.item];
                    let item_name = clean_name(&item.name);
                    let name = if item_name.is_empty() {
                        clean_name(&instance.name)
                    } else {
                        item_name
                    };
                    sources.push(Source {
                        mesh: *mesh,
                        matrix: Some(instance.matrix),
                        name,
                        style: instance.style,
                        override_style: instance.override_style,
                        face_overrides: instance.face_overrides,
                        visible: instance.visible,
                        node: node_of_path.get(&instance.path).copied(),
                        closed: item.closed,
                    });
                }
            }
            for (index, mesh) in meshes.iter().enumerate() {
                if !referenced.contains(&mesh.tessellation) {
                    sources.push(Source::plain(index, String::new(), 0));
                }
            }
        }
        None => {
            for index in 0..meshes.len() {
                sources.push(Source::plain(index, String::new(), 0));
            }
        }
    }
    let mut out = Vec::new();
    for (position, source) in sources.iter().enumerate() {
        let styled = &meshes[source.mesh];
        let mesh = &styled.mesh;
        let Some(tris) = mesh.best_triangles() else { continue };
        if mesh.vertex_count() < 3 || tris.values.len() < 3 {
            continue;
        }
        validate_mesh(&mesh.positions, &tris.values)?;
        let name = if !source.name.is_empty() {
            source.name.clone()
        } else if position == 0 {
            root_name.clone().unwrap_or_else(|| format!("solide {}", position + 1))
        } else {
            format!("solide {}", position + 1)
        };
        let triangle_count = tris.values.len() / 3;
        // Style de face B-rep de chaque triangle, s'il est connu.
        let brep_faces: Vec<u32> = match (&face_styles, face_offsets.get(&styled.tessellation)) {
            (Some(Ok(contexts)), Some((context, offset))) => styled
                .triangle_faces
                .iter()
                .map(|face| contexts[*context].get(offset + *face as usize).copied().unwrap_or(0))
                .collect(),
            _ => Vec::new(),
        };
        // Surcharges de face posées par l'assemblage.
        let mut face_overrides = Vec::new();
        if let Some((context, body)) = bodies.get(&styled.tessellation) {
            if !source.face_overrides.is_empty() {
                face_overrides = styled
                    .triangle_faces
                    .iter()
                    .map(|face| {
                        source
                            .face_overrides
                            .get(&(*context, *body, *face as usize))
                            .copied()
                            .unwrap_or(0)
                    })
                    .collect();
            }
        }
        let item_override = vec![source.override_style; if source.override_style > 0 { triangle_count } else { 0 }];
        let layers: [&[u32]; 4] = [&face_overrides, &item_override, &styled.triangle_styles, &brep_faces];
        let (colors, triangle_colors) = mesh_colors(&styles, &layers, source.style, triangle_count);
        let positions = match &source.matrix {
            Some(m) => transform_positions(&mesh.positions, m),
            None => mesh.positions.clone(),
        };
        let normals = if styled.corner_normals.len() == triangle_count * 9 {
            match &source.matrix {
                Some(m) => transform_normals(&styled.corner_normals, m),
                None => styled.corner_normals.clone(),
            }
        } else {
            Vec::new()
        };
        // Indicateur « fermé » du fichier ; sinon test géométrique (la
        // tessellation CAO a des jonctions en T qui le rendent approximatif).
        // Faces B-rep du corps, dans l'ordre des faces de la tessellation.
        let (mut triangle_faces, mut faces) = (Vec::new(), Vec::new());
        if let Some((context, body)) = bodies.get(&styled.tessellation) {
            if let Some(ctx) = exact.get(*context) {
                let body_faces = ctx.body_faces(*body);
                if !body_faces.is_empty()
                    && body_faces.len() == styled.face_count
                    && styled.triangle_faces.len() == triangle_count
                {
                    let matrix = source.matrix.unwrap_or(core_3d::prc_iso::tree::IDENTITY);
                    faces = body_faces
                        .iter()
                        .map(|f| {
                            let info = ctx
                                .face_surface(*f)
                                .map(|s| s.describe(ctx.scale, &matrix, &ctx.surfaces))
                                .unwrap_or_default();
                            Pdf3dFace {
                                kind: if info.kind.is_empty() {
                                    "inconnue".into()
                                } else {
                                    info.kind.into()
                                },
                                center: info.center,
                                axis: info.axis,
                                radius: info.radius,
                                radius2: info.radius2,
                                angle: info.angle,
                                degree: info.degree,
                                distance: info.distance,
                            }
                        })
                        .collect();
                    triangle_faces = styled.triangle_faces.clone();
                }
            }
        }
        let solid = source.closed.unwrap_or_else(|| is_solid(&mesh.positions, &tris.values));
        let kind = if solid { "solid" } else { "surface" };
        out.push(Pdf3dMesh {
            name,
            positions,
            indices: tris.values.clone(),
            colors,
            triangle_colors,
            visible: source.visible,
            normals,
            edges: styled.edges.clone(),
            node: source.node,
            kind: kind.into(),
            triangle_faces,
            faces,
            volume: None,
        });
    }
    if out.is_empty() {
        return Err("aucun maillage PRC décodé".into());
    }
    let triangles: usize = meshes.iter().map(|m| m.triangle_styles.len()).sum();
    let styled: usize = meshes
        .iter()
        .map(|m| m.triangle_styles.iter().filter(|s| **s > 0).count())
        .sum();
    let tree_items: Vec<&core_3d::PrcItem> = tree
        .iter()
        .flat_map(|t| t.parts.iter().flat_map(|p| &p.items))
        .filter(|i| i.tessellation.is_some())
        .collect();
    let linked_styled = tree_items.iter().filter(|i| i.style > 0).count();
    let color_info = format!(
        "{styles_note} · triangles stylés {styled}/{triangles} · éléments liés {} (stylés {linked_styled}) · {tessellation_count} tessellations",
        tree_items.len()
    );
    // Résumés des maillages, regroupés : « 3× 173 faces 12 attributs 12 ».
    let mut notes: Vec<(String, usize)> = Vec::new();
    for m in &meshes {
        match notes.iter_mut().find(|(note, _)| *note == m.color_note) {
            Some((_, count)) => *count += 1,
            None => notes.push((m.color_note.clone(), 1)),
        }
    }
    let notes: Vec<String> = notes.iter().map(|(note, count)| format!("{count}× {note}")).collect();
    let colors = prc
        .section(0)
        .and_then(|sec| core_3d::read_prc_colors(sec).ok())
        .unwrap_or_default();
    let annotation_views = tree.as_ref().map(|t| t.annotation_views()).unwrap_or_default();
    let mut markups = place_markups(&markups, &markup_instances, &styles, &colors, &node_of_path);
    for markup in &mut markups {
        markup.in_view = annotation_views
            .iter()
            .any(|(_, _, ids)| ids.contains(&markup.unique_id));
    }
    // Une ligne de rappel appartient à une annotation de la même occurrence :
    // elle n'est affichée que si l'annotation l'est.
    for index in 0..markups.len() {
        if !markups[index].leader {
            continue;
        }
        let (id, node) = (markups[index].unique_id, markups[index].node);
        let owner = markups
            .iter()
            .position(|m| !m.leader && m.node == node && m.leaders.contains(&id));
        if let Some(owner) = owner {
            markups[index].owner = Some(owner);
            markups[index].visible &= markups[owner].visible;
        }
    }
    let color_info = format!(
        "{color_info} · {tree_note} · {brep_note} · {exact_note} · annotations : {} placées · maillages : {}",
        markups.len(),
        notes.join(" ; ")
    );
    let node_chains = match &tree {
        Some(tree) => node_of_path
            .iter()
            .map(|(path, node)| {
                let chain = path
                    .iter()
                    .filter_map(|i| Some((tree.occurrences.get(*i)?.unique_id, tree.local_transform(*i))))
                    .collect();
                (*node, chain)
            })
            .collect(),
        None => Vec::new(),
    };
    let occurrence_nodes = match &tree {
        Some(tree) => node_of_path
            .iter()
            .filter_map(|(path, node)| Some((tree.occurrences.get(*path.last()?)?.unique_id, *node)))
            .collect(),
        None => Vec::new(),
    };
    let unit = tree.as_ref().and_then(|t| t.unit());
    Ok(Pdf3dModel {
        nodes,
        meshes: out,
        markups,
        unit_mm: unit.map(|(u, _)| u),
        unit_reliable: unit.is_some_and(|(_, reliable)| reliable),
        annotations: Vec::new(),
        annotation: 0,
        views: Vec::new(),
        default_view: None,
        annotation_views,
        occurrence_nodes,
        node_chains,
        color_info,
        brep,
        pending: false,
        rhino: false,
        show_surfaces: false,
    })
}

/// Annotations placées dans la scène : une par instance de l'arbre.
fn place_markups(
    tessellations: &[(usize, core_3d::MarkupTess)],
    instances: &[core_3d::PrcMarkupInstance],
    styles: &[Option<[f32; 4]>],
    colors: &[[f32; 3]],
    node_of_path: &std::collections::HashMap<Vec<usize>, u64>,
) -> Vec<Pdf3dMarkup> {
    let by_tessellation: std::collections::HashMap<usize, &core_3d::MarkupTess> =
        tessellations.iter().map(|(i, t)| (*i, t)).collect();
    // Couleur d'entité : indice dans le tableau plat des composantes RGB des
    // globales (couleur k à 3k), comme les styles.
    let entity_color = |index: u32| -> Option<[f32; 4]> {
        let index = index as usize;
        if !index.is_multiple_of(3) {
            return None;
        }
        colors.get(index / 3).map(|c| [c[0], c[1], c[2], 1.0])
    };
    let mut out = Vec::new();
    for instance in instances {
        let Some(tess) = by_tessellation.get(&instance.tessellation) else {
            continue;
        };
        if tess.groups.is_empty() {
            continue;
        }
        let style_color = (instance.style as usize)
            .checked_sub(1)
            .and_then(|s| styles.get(s).copied().flatten());
        let m = &instance.matrix;
        let world = |p: &[f64]| core_3d::prc_iso::markup::apply(m, p);
        let groups = tess
            .groups
            .iter()
            .map(|group| {
                let (frame, origin) = match group.frame {
                    core_3d::MarkupFrame::Scene => ("scene", [0.0; 3]),
                    core_3d::MarkupFrame::FaceView(o) => ("face", world(&o)),
                    core_3d::MarkupFrame::FixedSize(o) => ("fixed", world(&o)),
                    core_3d::MarkupFrame::Screen(o) => ("screen", world(&o)),
                };
                // Les points d'un repère de scène sont placés dans le monde ;
                // les autres restent dans leur repère local.
                let scene = frame == "scene";
                let points = |values: &[f64]| -> Vec<f32> {
                    if scene {
                        values
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .flat_map(|p| world(p))
                            .map(|v| v as f32)
                            .collect()
                    } else {
                        values.iter().map(|v| *v as f32).collect()
                    }
                };
                let texts = group
                    .texts
                    .iter()
                    .map(|text| {
                        let matrix = if scene {
                            core_3d::geom::multiply(m, &text.matrix)
                        } else {
                            text.matrix
                        };
                        Pdf3dText {
                            text: text.text.clone(),
                            matrix: matrix.map(|v| v as f32),
                            width: text.width as f32,
                            height: text.height as f32,
                        }
                    })
                    .collect();
                Pdf3dMarkupGroup {
                    frame: frame.into(),
                    origin: origin.map(|v| v as f32),
                    color: group.color.and_then(entity_color).or(style_color),
                    lines: points(&group.lines),
                    triangles: points(&group.triangles),
                    texts,
                }
            })
            .collect();
        out.push(Pdf3dMarkup {
            name: clean_name(&instance.name),
            kind: instance.kind,
            leader: instance.leader,
            visible: instance.visible && !tess.hidden(),
            on_top: tess.behaviour & core_3d::prc_iso::markup::MARKUP_ON_TOP != 0,
            node: node_of_path.get(&instance.path).copied(),
            in_view: false,
            owner: None,
            groups,
            unique_id: instance.unique_id,
            leaders: instance.leaders.clone(),
        });
    }
    out
}

/// Maillage à produire : tessellation, placement, nom et styles hérités.
struct Source {
    mesh: usize,
    matrix: Option<[f64; 16]>,
    name: String,
    /// Style + 1 hérité (élément, occurrence, pièce).
    style: u32,
    /// Surcharge d'assemblage sur tout l'élément.
    override_style: u32,
    face_overrides: std::collections::HashMap<(usize, usize, usize), u32>,
    visible: bool,
    node: Option<u64>,
    /// Indicateur « fermé » de l'élément PRC, s'il est connu.
    closed: Option<bool>,
}

impl Source {
    fn plain(mesh: usize, name: String, style: u32) -> Self {
        Source {
            mesh,
            matrix: None,
            name,
            style,
            override_style: 0,
            face_overrides: Default::default(),
            visible: true,
            node: None,
            closed: None,
        }
    }
}

/// Solide : maillage fermé qui enferme un volume. Les sommets confondus sont
/// fusionnés (une couture n'est pas un bord) et les triangles dégénérés
/// ignorés ; on tolère 1 % d'arêtes ouvertes, car la tessellation PRC laisse
/// quelques triangles d'aire nulle sur les solides. Sinon : surface.
pub(crate) fn is_solid(positions: &[f32], indices: &[u32]) -> bool {
    let vertex_count = positions.len() / 3;
    if vertex_count == 0 || indices.len() < 3 {
        return false;
    }
    let p = |i: u32| {
        let i = i as usize * 3;
        [
            f64::from(positions[i]),
            f64::from(positions[i + 1]),
            f64::from(positions[i + 2]),
        ]
    };
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for v in positions.chunks(3) {
        for k in 0..3 {
            lo[k] = lo[k].min(f64::from(v[k]));
            hi[k] = hi[k].max(f64::from(v[k]));
        }
    }
    let diagonal = ((0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>()).sqrt().max(1e-12);
    let step = diagonal * 1e-6;
    let mut canonical = vec![0u32; vertex_count];
    let mut seen: std::collections::HashMap<[i64; 3], u32> = std::collections::HashMap::new();
    for v in 0..vertex_count {
        let q = p(v as u32).map(|c| (c / step).round() as i64);
        canonical[v] = *seen.entry(q).or_insert(v as u32);
    }
    let tiny = 1e-10 * diagonal * diagonal;
    let mut uses: std::collections::HashMap<(u32, u32), u32> = std::collections::HashMap::new();
    let mut volume = 0.0;
    for t in indices.chunks(3) {
        let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
        volume += a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]);
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [
            u[1] * w[2] - u[2] * w[1],
            u[2] * w[0] - u[0] * w[2],
            u[0] * w[1] - u[1] * w[0],
        ];
        if (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() <= tiny {
            continue;
        }
        let corners = [
            canonical[t[0] as usize],
            canonical[t[1] as usize],
            canonical[t[2] as usize],
        ];
        for k in 0..3 {
            let (x, y) = (corners[k], corners[(k + 1) % 3]);
            if x != y {
                *uses.entry((x.min(y), x.max(y))).or_insert(0) += 1;
            }
        }
    }
    let open = uses.values().filter(|n| **n == 1).count();
    let closed = !uses.is_empty() && open as f64 <= 0.01 * uses.len() as f64;
    closed && (volume / 6.0).abs() > 1e-6 * diagonal.powi(3)
}

/// Positions placées par une matrice 4×4 en colonnes.
fn transform_positions(positions: &[f32], m: &[f64; 16]) -> Vec<f32> {
    let mut out = Vec::with_capacity(positions.len());
    for p in positions.chunks(3) {
        let (x, y, z) = (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
        for row in 0..3 {
            out.push((m[row] * x + m[4 + row] * y + m[8 + row] * z + m[12 + row]) as f32);
        }
    }
    out
}

/// Normales tournées par la partie 3×3 d'une matrice en colonnes, puis
/// renormalisées (une échelle ne change pas leur direction).
fn transform_normals(normals: &[f32], m: &[f64; 16]) -> Vec<f32> {
    let mut out = Vec::with_capacity(normals.len());
    for n in normals.chunks(3) {
        let (x, y, z) = (f64::from(n[0]), f64::from(n[1]), f64::from(n[2]));
        let v = [0, 1, 2].map(|row| m[row] * x + m[4 + row] * y + m[8 + row] * z);
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let len = if len > 0.0 { len } else { 1.0 };
        out.extend(v.map(|c| (c / len) as f32));
    }
    out
}

/// Palette et indice de couleur par triangle. Les styles sont décalés de 1
/// (0 : aucun). `layers` est rangé du plus prioritaire au moins prioritaire
/// (une couche vide est ignorée) ; à défaut, `base`.
fn mesh_colors(
    styles: &[Option<[f32; 4]>],
    layers: &[&[u32]],
    base: u32,
    triangle_count: usize,
) -> (Vec<Option<[f32; 4]>>, Vec<u16>) {
    let resolve = |biased: u32| {
        biased
            .checked_sub(1)
            .and_then(|i| styles.get(i as usize).copied().flatten())
    };
    let mut palette: Vec<Option<[f32; 4]>> = Vec::new();
    let mut per_triangle = Vec::with_capacity(triangle_count);
    for t in 0..triangle_count {
        let chosen = layers
            .iter()
            .filter_map(|layer| layer.get(t).copied())
            .find(|s| *s > 0)
            .unwrap_or(base);
        let color = resolve(chosen);
        let slot = match palette.iter().position(|c| *c == color) {
            Some(slot) => slot,
            None => {
                palette.push(color);
                palette.len() - 1
            }
        };
        per_triangle.push(slot.min(u16::MAX as usize) as u16);
    }
    if palette.iter().all(Option::is_none) {
        return (Vec::new(), Vec::new());
    }
    if palette.len() == 1 {
        return (palette, Vec::new());
    }
    (palette, per_triangle)
}

fn validate_mesh(positions: &[f32], indices: &[u32]) -> Result<(), String> {
    if !positions.len().is_multiple_of(3) {
        return Err("sommets PRC incomplets".into());
    }
    if positions.iter().any(|value| !value.is_finite()) {
        return Err("sommet PRC non fini".into());
    }
    if !indices.len().is_multiple_of(3) {
        return Err("triangles PRC incomplets".into());
    }
    let vertex_count = positions.len() / 3;
    if indices.iter().any(|index| *index as usize >= vertex_count) {
        return Err("indice PRC hors bornes".into());
    }
    Ok(())
}

fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if out.chars().count() >= 80 {
            break;
        }
        if ch.is_control() {
            continue;
        }
        out.push(ch);
    }
    out
}

