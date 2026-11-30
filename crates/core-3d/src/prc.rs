// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Conteneur PRC (en-tête, versions et sections zlib) et maillage décodé.
//!
//! Les sections sont lues par `prc_iso` (ISO 14739-1) : globales, arbre,
//! tessellations, géométrie extra.

use flate2::Decompress;

/// Document PRC : sections décompressées, mises bout à bout.
#[derive(Debug)]
pub struct PrcDoc {
    /// Versions de l'en-tête : format minimal pour la lecture, auteur.
    pub read_version: u32,
    pub authoring_version: u32,
    pub sections: Vec<Vec<u8>>,
    /// Sections décompressées concaténées.
    pub stream: Vec<u8>,
    /// Début de chaque section dans `stream`.
    pub section_offsets: Vec<usize>,
}

impl PrcDoc {
    pub fn section(&self, i: usize) -> Option<&[u8]> {
        let a = self.section_offsets.get(i)?;
        let b = self.section_offsets.get(i + 1).copied().unwrap_or(self.stream.len());
        Some(&self.stream[*a..b])
    }
}

/// Parse l'en-tête PRC et décompresse les 4 sections zlib.
pub fn parse_prc(bytes: &[u8]) -> Result<PrcDoc, String> {
    if crate::u3d::looks_like_u3d(bytes) {
        return Err("flux U3D et non PRC : à lire avec core_3d::u3d".into());
    }
    if bytes.len() < 0x67 || &bytes[0..3] != b"PRC" {
        return Err(format!("PRC : magic invalide ({} o.)", bytes.len()));
    }
    let u32 = |o: usize| -> Result<u32, String> {
        bytes
            .get(o..o + 4)
            .ok_or_else(|| "PRC : en-tête tronqué".into())
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    };
    // Offsets de sections (FORMAT.md) : 0x4b s1, 0x4f s2, 0x53 s3, 0x57 s4, 0x5b fin s4.
    let starts = [u32(0x4b)?, u32(0x4f)?, u32(0x53)?, u32(0x57)?, u32(0x5b)?];
    let mut sections = Vec::with_capacity(4);
    for i in 0..4 {
        let (a, b) = (starts[i] as usize, starts[i + 1] as usize);
        let data = bytes.get(a..b).ok_or_else(|| {
            format!(
                "PRC : section {i} hors limites [{a:#x}..{b:#x}] (fichier {} o.)",
                bytes.len()
            )
        })?;
        sections.push(zlib_inflate(data).map_err(|e| format!("PRC : section {i} (zlib) : {e}"))?);
    }
    // Cinquième section : géométrie extra (résumé et graphiques des faces
    // B-rep). Facultative : un échec ne bloque pas la lecture.
    if let Ok(end) = u32(0x5f) {
        let (a, b) = (starts[4] as usize, end as usize);
        if let Some(extra) = bytes
            .get(a..b)
            .filter(|d| !d.is_empty())
            .and_then(|d| zlib_inflate(d).ok())
        {
            sections.push(extra);
        }
    }
    let mut stream = Vec::with_capacity(sections.iter().map(|s| s.len()).sum::<usize>());
    let mut section_offsets = Vec::with_capacity(6);
    for s in &sections {
        section_offsets.push(stream.len());
        stream.extend_from_slice(s);
    }
    section_offsets.push(stream.len());
    Ok(PrcDoc {
        read_version: u32(3)?,
        authoring_version: u32(7)?,
        sections,
        stream,
        section_offsets,
    })
}

/// Plus grande section décompressée acceptée : borne les bombes zlib.
const MAX_SECTION: usize = 1 << 30;

fn zlib_inflate(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut d = Decompress::new(true);
    let mut out = Vec::with_capacity(data.len().saturating_mul(4).clamp(64, MAX_SECTION));
    let mut buf = [0u8; 64 * 1024];
    loop {
        let before_in = d.total_in();
        let before_out = d.total_out();
        let status = d
            .decompress(data, &mut buf, flate2::FlushDecompress::None)
            .map_err(|e| e.to_string())?;
        let consumed = (d.total_in() - before_in) as usize;
        let produced = (d.total_out() - before_out) as usize;
        if out.len() + produced > MAX_SECTION {
            return Err(format!("section de plus de {MAX_SECTION} octets décompressés"));
        }
        out.extend_from_slice(&buf[..produced]);
        data = &data[consumed..];
        if status == flate2::Status::StreamEnd {
            return Ok(out);
        }
        if consumed == 0 && produced == 0 {
            return Err("flux zlib inattendu".into());
        }
    }
}

/// Maillage décodé : positions et jeux d'indices.
#[derive(Debug, Clone, Default)]
pub struct Polyhedron {
    /// Positions xyz entrelacées (n×3 f32).
    pub positions: Vec<f32>,
    /// minmax d'encodage (si connu).
    pub minmax: Option<[f32; 6]>,
    /// Jeux d'indices (le premier : triangles).
    pub index_sets: Vec<IndexSet>,
}

impl Polyhedron {
    pub fn vertex_count(&self) -> usize {
        self.positions.len() / 3
    }

    /// Premier jeu d'indices plausible comme triangles (count > 0, valeurs < n).
    pub fn best_triangles(&self) -> Option<&IndexSet> {
        let n = self.vertex_count();
        self.index_sets
            .iter()
            .find(|s| !s.values.is_empty() && s.values.iter().all(|&v| v < n as u32))
    }
}

#[derive(Debug, Clone)]
pub struct IndexSet {
    pub comp: u8,
    /// Indecies bruts (2 blocs concaténés, voir `read_index_set`).
    pub values: Vec<u32>,
}
