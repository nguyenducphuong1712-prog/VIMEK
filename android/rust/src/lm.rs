//! Syllable statistics for typo repair: how common each syllable is (`syllables.json`) and how
//! likely one syllable is to follow another (`collocations.bin`, the pair table of the VIMEK AI
//! bundle). Plain tables, no neural network.
//!
//! Syllables are compared lowercase with the tone kept apart, so `hoà` and `hòa` are one entry.

use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

/// `hoà`, `hòa`, `Hòa` → `hoa2`: lowercase, tone mark taken off and written as a digit at the end.
pub fn canon(word: &str) -> String {
    let mut tone = '0';
    let mut base = String::with_capacity(word.len() + 1);
    for c in word.nfd() {
        match c {
            '\u{0300}' => tone = '2',
            '\u{0301}' => tone = '1',
            '\u{0309}' => tone = '3',
            '\u{0303}' => tone = '4',
            '\u{0323}' => tone = '5',
            _ => base.extend(c.to_lowercase()),
        }
    }
    let mut out: String = base.nfc().collect();
    out.push(tone);
    out
}

pub struct Lm {
    ids: HashMap<String, u32>,
    counts: Vec<u32>,
    /// ln P(w).
    uni: Vec<f32>,
    /// ln of the share of followers a syllable leaves to those not in the pair table.
    rest: Vec<f32>,
    /// `u << 32 | v`, sorted, with ln P(v | u) beside it.
    pair_keys: Vec<u64>,
    pair_lp: Vec<f32>,
    /// ln P of a syllable never seen.
    unseen: f32,
    /// Common English words, lowercase: a plain word among them is not taken for a slip lightly.
    english: HashSet<String>,
}

impl Lm {
    /// `syllables`: `{"hoang": [["hoàng", 146999], ...]}`. `vocab`: the LM `config.json` of the
    /// bundle (its `vocab` list numbers the syllables of `collocations.bin`). Without the pair
    /// table only the counts are used.
    ///
    /// `english`: common English words, one per line.
    pub fn load(syllables: &[u8], vocab: Option<&[u8]>, pairs: Option<&[u8]>, english: Option<&[u8]>) -> Option<Lm> {
        let table: HashMap<String, Vec<(String, u32)>> = serde_json::from_slice(syllables).ok()?;
        let mut lm = Lm { ids: HashMap::new(), counts: Vec::new(), uni: Vec::new(), rest: Vec::new(), pair_keys: Vec::new(), pair_lp: Vec::new(), unseen: 0.0, english: HashSet::new() };
        for (form, n) in table.into_values().flatten() {
            let id = lm.intern(&form);
            lm.counts[id as usize] = lm.counts[id as usize].saturating_add(n);
        }
        if lm.ids.is_empty() {
            return None;
        }
        if let (Some(v), Some(p)) = (vocab, pairs) {
            lm.read_pairs(v, p);
        }
        if let Some(text) = english.and_then(|e| std::str::from_utf8(e).ok()) {
            lm.english = text.lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
            lm.english.shrink_to_fit();
        }
        let total: f64 = lm.counts.iter().map(|&n| n as f64).sum::<f64>().max(1.0);
        lm.uni = lm.counts.iter().map(|&n| ((n as f64 + 0.5) / total).ln() as f32).collect();
        lm.unseen = (0.5 / total).ln() as f32;
        lm.rest.resize(lm.counts.len(), 0.0);
        lm.ids.shrink_to_fit();
        Some(lm)
    }

    /// Hands the memory freed while reading back to the system.
    pub fn release_freed_memory() {
        release_freed_memory();
    }

    fn intern(&mut self, form: &str) -> u32 {
        let key = canon(form);
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let id = self.counts.len() as u32;
        self.ids.insert(key, id);
        self.counts.push(0);
        id
    }

    /// Reads the pair section of `collocations.bin` (format 3 or 4, see `vimek-onnx`).
    fn read_pairs(&mut self, vocab_json: &[u8], raw: &[u8]) -> Option<()> {
        let cfg: serde_json::Value = serde_json::from_slice(vocab_json).ok()?;
        let mut tokens: Vec<String> = ["<pad>", "<unk>", "<bos>", "<eos>", "<num>"].iter().map(|s| s.to_string()).collect();
        tokens.extend(cfg["vocab"].as_array()?.iter().filter_map(|t| t.as_str().map(str::to_string)));
        let u32_at = |o: usize| -> Option<u32> { Some(u32::from_le_bytes(raw.get(o..o + 4)?.try_into().ok()?)) };
        if raw.get(0..4)? != b"VMCL" {
            return None;
        }
        let ver = u16::from_le_bytes([raw[4], raw[5]]);
        if ver != 3 && ver != 4 {
            return None;
        }
        let n_tok = u32_at(12)? as usize;
        let n_desig = u32_at(16)? as usize;
        let n_plain = u32_at(20)? as usize;
        let n_pairs = u32_at(24)? as usize;
        let n_ext = if ver == 4 { u32_at(28)? as usize } else { 0 };
        if n_tok != tokens.len() {
            return None;
        }
        let mut off = 32;
        for _ in 0..n_ext {
            let len = *raw.get(off)? as usize;
            let t = std::str::from_utf8(raw.get(off + 2..off + 2 + len)?).ok()?;
            tokens.push(t.to_string());
            off += 2 + len;
        }
        off += 6 * n_tok + 4 * n_desig + 8 * n_plain;
        let n_all = tokens.len();
        let mut starts = Vec::with_capacity(n_all + 1);
        for i in 0..=n_all {
            starts.push(u32_at(off + 4 * i)? as usize);
        }
        off += 4 * (n_all + 1);
        if raw.len() < off + 8 * n_pairs {
            return None;
        }
        // Only syllables of letters; the same pair in other letter cases keeps its best figure.
        let word_id: Vec<Option<u32>> = tokens
            .iter()
            .enumerate()
            .map(|(i, t)| (i >= 5 && t.chars().all(char::is_alphabetic)).then(|| self.intern(t)))
            .collect();
        let mut best: HashMap<u64, f32> = HashMap::with_capacity(n_pairs);
        for u in 0..n_all {
            let Some(uid) = word_id[u] else { continue };
            for e in starts[u]..starts[u + 1].min(n_pairs) {
                let b = off + 8 * e;
                let v = u16::from_le_bytes([raw[b], raw[b + 1]]) as usize;
                let Some(vid) = word_id.get(v).copied().flatten() else { continue };
                let lp = -(raw[b + 4] as f32) / 20.0;
                let key = (uid as u64) << 32 | vid as u64;
                let e = best.entry(key).or_insert(f32::NEG_INFINITY);
                *e = e.max(lp);
            }
        }
        let mut all: Vec<(u64, f32)> = best.into_iter().collect();
        all.sort_unstable_by_key(|e| e.0);
        let mut mass: HashMap<u32, f32> = HashMap::new();
        for &(k, lp) in &all {
            *mass.entry((k >> 32) as u32).or_default() += lp.exp();
        }
        self.pair_keys = all.iter().map(|e| e.0).collect();
        self.pair_lp = all.iter().map(|e| e.1).collect();
        self.rest = vec![0.0; self.counts.len()];
        for (u, m) in mass {
            self.rest[u as usize] = (1.0 - m).max(0.05).ln();
        }
        Some(())
    }

    pub fn count_syllables(&self) -> usize {
        self.counts.iter().filter(|&&n| n > 0).count()
    }

    /// A common English word (letter case ignored).
    pub fn is_english(&self, word: &str) -> bool {
        self.english.contains(&word.to_lowercase())
    }

    pub fn pairs(&self) -> usize {
        self.pair_keys.len()
    }

    fn id(&self, word: &str) -> Option<u32> {
        self.ids.get(&canon(word)).copied()
    }

    /// How often the syllable was seen (all tone placements and letter cases together).
    pub fn count(&self, word: &str) -> u32 {
        self.id(word).map_or(0, |i| self.counts[i as usize])
    }

    /// ln P(word), or ln P(word | prev) when the syllable before is known.
    pub fn logp(&self, prev: Option<&str>, word: &str) -> f32 {
        let Some(w) = self.id(word) else { return self.unseen };
        let uni = self.uni[w as usize];
        let Some(u) = prev.and_then(|p| self.id(p)) else { return uni };
        let key = (u as u64) << 32 | w as u64;
        match self.pair_keys.binary_search(&key) {
            Ok(i) => self.pair_lp[i],
            Err(_) => self.rest[u as usize] + uni,
        }
    }
}

/// Gives free heap memory back to the system after reading the tables.
fn release_freed_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: glibc's malloc_trim only returns free heap memory to the system.
        unsafe {
            malloc_trim(0);
        }
    }
    #[cfg(target_os = "android")]
    {
        extern "C" {
            fn mallopt(param: i32, value: i32) -> i32;
        }
        const M_PURGE: i32 = -101;
        // SAFETY: bionic's M_PURGE only releases free memory.
        unsafe {
            mallopt(M_PURGE, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_placement_and_case_are_one_syllable() {
        assert_eq!(canon("hoà"), canon("Hòa"));
        assert_eq!(canon("hoà"), "hoa2");
        assert_eq!(canon("việt"), "viêt5");
        assert_ne!(canon("hoa"), canon("hóa"));
    }
}
