// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Emilien-Etadam
//! Flux de bits U3D (ECMA-363 4e éd., clause 10 et annexe A) : valeurs
//! brutes et valeurs compressées par codage arithmétique.
//!
//! Les données d'un bloc sont lues en mots de 32 bits petit-boutistes, bit
//! de poids faible d'abord. Toute valeur, même « non compressée », passe
//! par le codeur arithmétique : un U8 brut est un symbole du contexte
//! statique à 256 valeurs. Tant que le codeur est à son état initial, ce
//! symbole vaut exactement les 8 bits suivants (raccourci du lecteur de
//! référence d'Intel, Apache 2.0, repris ici).
//!
//! Contextes : 0 = U8 ; 1 à 0x400 = histogrammes dynamiques (mis à jour à
//! chaque symbole) ; 0x401 à 0x43FE = statique à `contexte - 0x400`
//! valeurs équiprobables ; au-delà, la valeur est écrite en clair.

/// Début des contextes statiques.
pub const STATIC_FULL: u32 = 0x400;
/// Premier contexte non compressé.
const MAX_RANGE: u32 = STATIC_FULL + 0x3FFF;
/// Total des fréquences au-delà duquel un histogramme est divisé par deux.
const ELEPHANT: u32 = 0x1FFF;
/// Plus grand symbole qu'un histogramme dynamique enregistre.
const MAX_SYMBOL: u32 = 0xFFFF;

const SWAP8: [u32; 16] = [0, 8, 4, 12, 2, 10, 6, 14, 1, 9, 5, 13, 3, 11, 7, 15];
const READ_COUNT: [u32; 16] = [4, 3, 2, 2, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0];
const FAST_NOT_MASK: [u32; 5] = [0xFFFF, 0x7FFF, 0x3FFF, 0x1FFF, 0x0FFF];
const HALF_MASK: u32 = 0x8000;
const NOT_HALF_MASK: u32 = 0x7FFF;
const QUARTER_MASK: u32 = 0x4000;
const NOT_THREE_QUARTER_MASK: u32 = 0x3FFF;

/// Histogramme dynamique : fréquence de chaque symbole (le symbole 0,
/// l'échappement, part à 1), cumuls tenus par un arbre de Fenwick.
#[derive(Clone)]
struct Histogram {
    counts: Vec<u32>,
    tree: Vec<u32>,
    total: u32,
}

impl Histogram {
    fn new() -> Self {
        let mut h = Histogram {
            counts: Vec::new(),
            tree: vec![0],
            total: 0,
        };
        h.grow(64);
        h.bump(0, 1);
        h
    }

    fn grow(&mut self, len: usize) {
        if len <= self.counts.len() {
            return;
        }
        let len = len.next_power_of_two();
        self.counts.resize(len, 0);
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let n = self.counts.len();
        self.tree = vec![0; n + 1];
        for i in 0..n {
            let j = i + 1;
            self.tree[j] += self.counts[i];
            let parent = j + j.isolate_lowest_one();
            if parent <= n {
                self.tree[parent] += self.tree[j];
            }
        }
        self.total = self.counts.iter().sum();
    }

    fn bump(&mut self, symbol: usize, by: u32) {
        self.counts[symbol] += by;
        self.total += by;
        let mut j = symbol + 1;
        while j < self.tree.len() {
            self.tree[j] += by;
            j += j.isolate_lowest_one();
        }
    }

    fn freq(&self, symbol: u32) -> u32 {
        self.counts.get(symbol as usize).copied().unwrap_or(0)
    }

    /// Somme des fréquences des symboles inférieurs à `symbol`.
    fn cumulative(&self, symbol: u32) -> u32 {
        let mut j = (symbol as usize).min(self.counts.len());
        let mut sum = 0;
        while j > 0 {
            sum += self.tree[j];
            j &= j - 1;
        }
        sum
    }

    /// Plus grand symbole dont le cumul ne dépasse pas `frequency`.
    fn symbol_from(&self, frequency: u32) -> u32 {
        if frequency >= self.total {
            return 0;
        }
        let n = self.counts.len();
        let (mut index, mut rest) = (0usize, frequency);
        let mut step = n.next_power_of_two();
        while step > 0 {
            let next = index + step;
            if next <= n && self.tree[next] <= rest {
                index = next;
                rest -= self.tree[next];
            }
            step >>= 1;
        }
        index as u32
    }

    /// Ajoute une occurrence ; divise d'abord tout par deux quand le total
    /// atteint le seuil (l'échappement garde au moins 1).
    fn add(&mut self, symbol: u32) {
        if symbol > MAX_SYMBOL {
            return;
        }
        if self.total >= ELEPHANT {
            for c in &mut self.counts {
                *c >>= 1;
            }
            self.counts[0] += 1;
            self.rebuild();
        }
        self.grow(symbol as usize + 1);
        self.bump(symbol as usize, 1);
    }
}

/// Lecteur du champ Data d'un bloc.
pub struct BitReader {
    words: Vec<u32>,
    position: usize,
    bit: u32,
    local: u32,
    next: u32,
    low: u32,
    high: u32,
    underflow: u32,
    contexts: Vec<Option<Histogram>>,
    no_compression: bool,
}

impl BitReader {
    pub fn new(data: &[u8], no_compression: bool) -> Self {
        let words = data
            .chunks(4)
            .map(|c| {
                let mut b = [0u8; 4];
                b[..c.len()].copy_from_slice(c);
                u32::from_le_bytes(b)
            })
            .collect();
        let mut r = BitReader {
            words,
            position: 0,
            bit: 0,
            local: 0,
            next: 0,
            low: 0,
            high: 0xFFFF,
            underflow: 0,
            contexts: Vec::new(),
            no_compression,
        };
        r.load();
        r
    }

    fn word(&self, i: usize) -> u32 {
        self.words.get(i).copied().unwrap_or(0)
    }

    fn load(&mut self) {
        self.local = self.word(self.position);
        self.next = self.word(self.position + 1);
    }

    fn advance(&mut self) {
        self.position += 1;
        self.local = self.next;
        self.next = self.word(self.position + 1);
    }

    fn skip(&mut self, bits: u32) {
        self.bit += bits;
        while self.bit >= 32 {
            self.bit -= 32;
            self.advance();
        }
    }

    fn bit_count(&self) -> usize {
        (self.position << 5) + self.bit as usize
    }

    fn seek(&mut self, position: usize) {
        self.position = position >> 5;
        self.bit = (position & 31) as u32;
        self.load();
    }

    /// Lecture au-delà des données du bloc.
    fn check(&self) -> Result<(), String> {
        if self.position > self.words.len() || (self.position == self.words.len() && self.bit > 0) {
            Err("U3D : bloc tronqué".into())
        } else {
            Ok(())
        }
    }

    /// Octets du bloc pas encore lus.
    pub fn remaining_bytes(&self) -> usize {
        (self.words.len() * 4).saturating_sub(self.bit_count() / 8)
    }

    fn read_bit(&mut self) -> u32 {
        let v = (self.local >> self.bit) & 1;
        self.skip(1);
        v
    }

    /// 15 bits suivants, le premier lu en poids fort.
    fn read15(&mut self) -> u32 {
        let mut v = self.local >> self.bit;
        if self.bit > 17 {
            v |= self.next << (32 - self.bit);
        }
        v = v.wrapping_add(v);
        v = SWAP8[((v >> 12) & 0xF) as usize]
            | (SWAP8[((v >> 8) & 0xF) as usize] << 4)
            | (SWAP8[((v >> 4) & 0xF) as usize] << 8)
            | (SWAP8[(v & 0xF) as usize] << 12);
        self.skip(15);
        v
    }

    fn is_static(context: u32) -> bool {
        context == 0 || context > STATIC_FULL
    }

    fn histogram(&mut self, context: u32) -> &mut Histogram {
        let i = context as usize;
        if i >= self.contexts.len() {
            self.contexts.resize(i + 1, None);
        }
        self.contexts[i].get_or_insert_with(Histogram::new)
    }

    /// Fréquence cumulée désignée par le mot de code. Bornée au total : un
    /// flux valide y est toujours ; un flux corrompu ne doit pas déborder.
    fn code_frequency(total: u32, code: u32, low: u32, range: u32) -> u32 {
        let offset = 1u64 + u64::from(code.wrapping_sub(low) & 0xFFFF);
        let f = (u64::from(total) * offset).saturating_sub(1) / u64::from(range.max(1));
        (f as u32).min(total.saturating_sub(1))
    }

    /// Décode un symbole du contexte (clause 10.5 ; annexe A.3.2).
    fn read_symbol(&mut self, context: u32) -> u32 {
        // Mot de code : un bit, les bits de débordement sautés, 15 bits ;
        // puis retour à la position de départ.
        let start = self.bit_count();
        let mut code = self.read_bit();
        self.skip(self.underflow);
        code = (code << 15) | self.read15();
        self.seek(start);

        let range = (self.high + 1).saturating_sub(self.low).max(1);
        let (value, value_cum, value_freq, total);
        if Self::is_static(context) {
            total = if context == 0 { 256 } else { context - STATIC_FULL };
            let code_cum = Self::code_frequency(total, code, self.low, range);
            value = code_cum + 1;
            value_cum = value - 1;
            value_freq = 1;
        } else {
            let low = self.low;
            let h = self.histogram(context);
            total = h.total;
            let code_cum = Self::code_frequency(total, code, low, range);
            value = h.symbol_from(code_cum);
            value_cum = h.cumulative(value);
            value_freq = h.freq(value);
            h.add(value);
        }
        let mut high = (self.low + range * (value_cum + value_freq).min(total) / total).wrapping_sub(1) & 0xFFFF;
        let mut low = (self.low + range * value_cum.min(total) / total) & 0xFFFF;

        // Bits identiques en tête de low et high : émis (lus).
        let mut bit_count = READ_COUNT[(((low >> 12) ^ (high >> 12)) & 0xF) as usize];
        low &= FAST_NOT_MASK[bit_count as usize];
        high &= FAST_NOT_MASK[bit_count as usize];
        high <<= bit_count;
        low <<= bit_count;
        high |= (1 << bit_count) - 1;
        let mut masked_low = HALF_MASK & low;
        let mut masked_high = HALF_MASK & high;
        while (masked_low | masked_high) == 0 || (masked_low == HALF_MASK && masked_high == HALF_MASK) {
            low = (NOT_HALF_MASK & low) << 1;
            high = ((NOT_HALF_MASK & high) << 1) | 1;
            masked_low = HALF_MASK & low;
            masked_high = HALF_MASK & high;
            bit_count += 1;
        }
        let (saved_low, saved_high) = (masked_low, masked_high);
        if bit_count > 0 {
            bit_count += self.underflow;
            self.underflow = 0;
        }
        // Débordement : low = 01…, high = 10….
        masked_low = QUARTER_MASK & low;
        masked_high = QUARTER_MASK & high;
        let mut underflow = 0;
        while masked_low == 0x4000 && masked_high == 0 {
            low &= NOT_THREE_QUARTER_MASK;
            high &= NOT_THREE_QUARTER_MASK;
            low += low;
            high += high;
            high |= 1;
            masked_low = QUARTER_MASK & low;
            masked_high = QUARTER_MASK & high;
            underflow += 1;
        }
        self.underflow += underflow;
        self.low = low | saved_low;
        self.high = high | saved_high;
        self.skip(bit_count);
        value
    }

    pub fn read_u8(&mut self) -> Result<u8, String> {
        let v = if self.high == 0xFFFF && self.low == 0 && self.underflow == 0 {
            let mut v = self.local >> self.bit;
            if self.bit > 24 {
                v |= self.next << (32 - self.bit);
            }
            self.skip(8);
            v & 0xFF
        } else {
            let s = self.read_symbol(0).wrapping_sub(1) & 0xFF;
            (SWAP8[(s & 0xF) as usize] << 4) | SWAP8[(s >> 4) as usize]
        };
        self.check()?;
        Ok(v as u8)
    }

    pub fn read_u16(&mut self) -> Result<u16, String> {
        let lo = self.read_u8()? as u16;
        let hi = self.read_u8()? as u16;
        Ok(lo | hi << 8)
    }

    pub fn read_u32(&mut self) -> Result<u32, String> {
        let lo = self.read_u16()? as u32;
        let hi = self.read_u16()? as u32;
        Ok(lo | hi << 16)
    }

    pub fn read_u64(&mut self) -> Result<u64, String> {
        let lo = self.read_u32()? as u64;
        let hi = self.read_u32()? as u64;
        Ok(lo | hi << 32)
    }

    pub fn read_i32(&mut self) -> Result<i32, String> {
        Ok(self.read_u32()? as i32)
    }

    pub fn read_f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_bits(self.read_u32()?))
    }

    pub fn read_f64(&mut self) -> Result<f64, String> {
        Ok(f64::from_bits(self.read_u64()?))
    }

    /// Chaîne : longueur U16 puis octets UTF-8.
    pub fn read_string(&mut self) -> Result<String, String> {
        let len = self.read_u16()? as usize;
        let mut bytes = Vec::with_capacity(len);
        for _ in 0..len {
            bytes.push(self.read_u8()?);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Valeur compressée : symbole du contexte, ou échappement (0) suivi de
    /// la valeur en clair, qu'un contexte dynamique apprend alors.
    fn read_compressed(&mut self, context: u32, raw: impl Fn(&mut Self) -> Result<u32, String>) -> Result<u32, String> {
        if self.no_compression || context == 0 || context >= MAX_RANGE {
            return raw(self);
        }
        let symbol = self.read_symbol(context);
        self.check()?;
        if symbol != 0 {
            return Ok(symbol - 1);
        }
        let value = raw(self)?;
        if !Self::is_static(context) {
            self.histogram(context).add(value.wrapping_add(1));
        }
        Ok(value)
    }

    pub fn read_compressed_u32(&mut self, context: u32) -> Result<u32, String> {
        self.read_compressed(context, |r| r.read_u32())
    }

    pub fn read_compressed_u16(&mut self, context: u32) -> Result<u16, String> {
        self.read_compressed(context, |r| r.read_u16().map(u32::from))
            .map(|v| v as u16)
    }

    pub fn read_compressed_u8(&mut self, context: u32) -> Result<u8, String> {
        self.read_compressed(context, |r| r.read_u8().map(u32::from))
            .map(|v| v as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_values_are_little_endian_bytes() {
        let data = [0x34, 0x12, 0x78, 0x56, 3, 0, b'a', b'b', b'c', 0, 0, 0x80, 0x3F];
        let mut r = BitReader::new(&data, false);
        assert_eq!(r.read_u16().unwrap(), 0x1234);
        assert_eq!(r.read_u16().unwrap(), 0x5678);
        assert_eq!(r.read_string().unwrap(), "abc");
        assert_eq!(r.read_f32().unwrap(), 1.0);
        assert!(r.read_u32().is_err());
    }

    #[test]
    fn histogram_cumulates_and_finds() {
        let mut h = Histogram::new();
        h.add(3);
        h.add(3);
        h.add(70);
        assert_eq!(h.total, 4);
        assert_eq!(h.cumulative(3), 1);
        assert_eq!(h.cumulative(4), 3);
        assert_eq!(h.symbol_from(0), 0);
        assert_eq!(h.symbol_from(1), 3);
        assert_eq!(h.symbol_from(2), 3);
        assert_eq!(h.symbol_from(3), 70);
        assert_eq!(h.freq(70), 1);
    }

    #[test]
    fn histogram_halves_at_threshold() {
        let mut h = Histogram::new();
        for _ in 0..ELEPHANT {
            h.add(5);
        }
        // Total 1 + 0x1FFE avant le dernier ajout, qui déclenche la division.
        assert!(h.total < ELEPHANT);
        assert_eq!(h.counts[0], 1);
    }
}
