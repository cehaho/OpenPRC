// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Pont WebAssembly d'OpenPRC.
//!
//! Décode le modèle 3D (PRC ou U3D, ECMA-363 / ISO 14739) embarqué dans un PDF
//! et le renvoie au JavaScript sous forme d'objet sérialisé (nœuds, maillages,
//! vues, coupes), pour un rendu WebGL entièrement côté client — aucun serveur,
//! aucun envoi de fichier.

use wasm_bindgen::prelude::*;

/// Décode l'annotation 3D d'indice `annotation` (0 = la première) d'un PDF et
/// renvoie le modèle en objet JavaScript. Erreur si le PDF ne contient pas de
/// flux 3D lisible.
#[wasm_bindgen]
pub fn decode(bytes: &[u8], annotation: usize) -> Result<JsValue, JsValue> {
    let model = pdf3d_load::decode_pdf3d_annotation(bytes, annotation).map_err(|e| JsValue::from_str(&e))?;
    serde_wasm_bindgen::to_value(&model).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Vrai si le PDF contient au moins un flux 3D (PRC ou U3D).
#[wasm_bindgen]
pub fn has_3d(bytes: &[u8]) -> bool {
    !core_pdf::stream3d::find_streams(bytes).is_empty()
}
