// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
pub mod geom;
pub mod prc;
#[rustfmt::skip] // table générée, une entrée par ligne
mod prc_double_table;
pub mod prc_iso;
pub mod u3d;

pub use prc::{parse_prc, PrcDoc};
pub use prc_iso::markup::{MarkupFrame, MarkupGroup, MarkupTess, MarkupText};
pub use prc_iso::tree::{
    read_prc_tree_exact, PrcCamera, PrcInstance, PrcItem, PrcMarkup, PrcMarkupInstance, PrcOccurrence, PrcPart,
    PrcTree, PrcView,
};
pub use prc_iso::write::{write_prc, PrcBody};
pub use prc_iso::{
    read_prc_body_types, read_prc_colors, read_prc_face_styles, read_prc_meshes, read_prc_meshes_styled,
    read_prc_schema, read_prc_styles, EntityReference, PrcMesh, PrcSchema, PrcTessSection, ReferenceTarget,
};
