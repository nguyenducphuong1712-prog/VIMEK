use crate::{
    history::History,
    model::{self, CharGraph},
    text, Paths,
};
use anyhow::{bail, ensure, Context, Result};
use ort::{session::Session, value::Tensor};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy)]
struct RerankerCfg {
    enabled: bool,
    lm_min: f64,
    tag_min: f64,
    prior: f64,
    prior_min: f64,
    epmi: f64,
    kp_lp: f64,
    b_prior: f64,
    closure: f64,
    punct: f64,
}

impl Default for RerankerCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            lm_min: 0.22,
            tag_min: 0.08,
            prior: 0.04,
            prior_min: 0.16,
            epmi: 0.32,
            kp_lp: 0.12,
            b_prior: 0.12,
            closure: 0.18,
            punct: 1.0,
        }
    }
}

const ASCII_LOWER_BYTES: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";

fn fnv1a_vocab_hash(tokens: &[String]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for tok in tokens {
        for &b in tok.as_bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        h ^= 0x0a;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Each distinct word of the collocation tables once, numbered: the tables hold pairs of numbers.
/// 450,000 pairs keyed by two owned strings in five tables took about 420 MB; as numbers, a
/// fraction of that, with the same lookups.
#[derive(Default)]
struct Interner {
    ids: HashMap<Box<str>, u32>,
    strs: Vec<Box<str>>,
}

impl Interner {
    fn intern(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.ids.get(s) {
            return i;
        }
        let i = self.strs.len() as u32;
        self.strs.push(s.into());
        self.ids.insert(s.into(), i);
        i
    }

    fn get(&self, s: &str) -> Option<u32> {
        self.ids.get(s).copied()
    }

    fn str(&self, i: u32) -> &str {
        &self.strs[i as usize]
    }

    fn pair(&self, u: &str, v: &str) -> Option<(u32, u32)> {
        Some((self.get(u)?, self.get(v)?))
    }
}

struct Collocations {
    words: Interner,
    pairs: HashMap<(u32, u32), (f64, f64)>,
    cased_pairs: HashMap<(u32, u32), (f64, f64)>,
    pair_key_stats: HashMap<(u32, u32), (f64, f64)>,
    plain_key_counts: HashMap<(u32, u32), f64>,
    token_b_prior: HashMap<String, f64>,
    token_kn_cont: HashMap<String, f64>,
    token_kn_alpha: HashMap<String, f64>,
    plain_hash_stats: HashMap<u32, (f64, f64, f64)>,
    desig_heads: HashMap<String, (f64, f64)>,
    desig_plains: HashMap<String, (String, f64)>,
    by_plain: HashMap<(u32, u32), Vec<(u32, u32, f64, f64)>>,
    ext_vocab: HashMap<String, f64>,
    ext_plains: HashSet<String>,
}

impl Collocations {
    fn from_file(path: &std::path::Path, vocab_tokens: &[String]) -> Option<Self> {
        let raw = std::fs::read(path).ok()?;
        if raw.len() < 12 || &raw[0..4] != b"VMCL" {
            return None;
        }
        let ver = u16::from_le_bytes([raw[4], raw[5]]);
        let meta_u16 = u16::from_le_bytes([raw[6], raw[7]]) as usize;
        let v_hash = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
        if v_hash != fnv1a_vocab_hash(vocab_tokens) {
            return None;
        }
        let specials = ["<pad>", "<unk>", "<bos>", "<eos>", "<num>"];
        let mut id_to_tok: Vec<String> = specials.iter().map(|s| (*s).to_string()).collect();
        id_to_tok.extend(vocab_tokens.iter().cloned());
        let n_vocab = id_to_tok.len();

        let mut words = Interner::default();
        let mut cased_pairs: HashMap<(u32, u32), (f64, f64)> = HashMap::new();
        let mut ordered_cased: Vec<(u32, u32)> = Vec::new();
        let mut raw_key_stats: Vec<(u32, u32, f64, f64)> = Vec::new();
        let mut desig_heads: HashMap<String, (f64, f64)> = HashMap::new();
        let mut token_b_prior: HashMap<String, f64> = HashMap::new();
        let mut token_kn_cont: HashMap<String, f64> = HashMap::new();
        let mut token_kn_alpha: HashMap<String, f64> = HashMap::new();
        let mut plain_hash_stats: HashMap<u32, (f64, f64, f64)> = HashMap::new();
        let mut ext_vocab: HashMap<String, f64> = HashMap::new();
        let mut ext_plains: HashSet<String> = HashSet::new();

        if ver == 1 {
            let body = &raw[12..];
            if body.len() % 6 != 0 {
                return None;
            }
            cased_pairs.reserve(body.len() / 6);
            ordered_cased.reserve(body.len() / 6);
            for chunk in body.chunks_exact(6) {
                let u_id = u16::from_le_bytes([chunk[0], chunk[1]]) as usize;
                let v_id = u16::from_le_bytes([chunk[2], chunk[3]]) as usize;
                if u_id < n_vocab && v_id < n_vocab {
                    let key = (words.intern(&id_to_tok[u_id]), words.intern(&id_to_tok[v_id]));
                    let pmi = chunk[4] as f64 / 20.0;
                    let cnll = chunk[5] as f64 / 20.0;
                    if !cased_pairs.contains_key(&key) {
                        ordered_cased.push(key);
                    }
                    cased_pairs.insert(key, (pmi, cnll));
                }
            }
        } else if ver == 2 {
            if raw.len() < 16 {
                return None;
            }
            let n_desig = meta_u16;
            let n_pairs = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]) as usize;
            let expected = 16usize
                .checked_add(n_desig.checked_mul(4)?)?
                .checked_add(n_pairs.checked_mul(8)?)?;
            if raw.len() != expected {
                return None;
            }
            let mut off = 16usize;
            for _ in 0..n_desig {
                let u_id = u16::from_le_bytes([raw[off], raw[off + 1]]) as usize;
                let d_pmi = raw[off + 2] as f64 / 20.0;
                let d_rate = raw[off + 3] as f64 / 255.0;
                off += 4;
                if u_id < n_vocab {
                    desig_heads.insert(text::lower(&id_to_tok[u_id]), (d_pmi, d_rate));
                }
            }
            cased_pairs.reserve(n_pairs);
            ordered_cased.reserve(n_pairs);
            raw_key_stats.reserve(n_pairs);
            for chunk in raw[off..].chunks_exact(8) {
                let u_id = u16::from_le_bytes([chunk[0], chunk[1]]) as usize;
                let v_id = u16::from_le_bytes([chunk[2], chunk[3]]) as usize;
                if u_id < n_vocab && v_id < n_vocab {
                    let ut = words.intern(&id_to_tok[u_id]);
                    let vt = words.intern(&id_to_tok[v_id]);
                    let pmi = chunk[4] as f64 / 20.0;
                    let cnll = chunk[5] as f64 / 20.0;
                    let kp_prob = (-(chunk[6] as f64 / 20.0)).exp();
                    let k_cnt = ((chunk[7] as f64 / 20.0).exp() - 1.0).max(0.0);
                    let key = (ut, vt);
                    if !cased_pairs.contains_key(&key) {
                        ordered_cased.push(key);
                    }
                    cased_pairs.insert(key, (pmi, cnll));
                    raw_key_stats.push((ut, vt, kp_prob, k_cnt));
                }
            }
        } else if ver == 3 || ver == 4 {
            if raw.len() < 32 {
                return None;
            }
            let n_tok_hdr = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]) as usize;
            let n_desig = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]) as usize;
            let n_plain_pairs = u32::from_le_bytes([raw[20], raw[21], raw[22], raw[23]]) as usize;
            let n_pairs = u32::from_le_bytes([raw[24], raw[25], raw[26], raw[27]]) as usize;
            let n_ext = if ver == 4 {
                u32::from_le_bytes([raw[28], raw[29], raw[30], raw[31]]) as usize
            } else {
                0
            };
            if n_tok_hdr != n_vocab || n_tok_hdr.checked_add(n_ext)? > 65535 {
                return None;
            }
            let mut off = 32usize;
            if ver == 4 {
                ext_vocab.reserve(n_ext);
                id_to_tok.reserve(n_ext);
                for _ in 0..n_ext {
                    if off + 2 > raw.len() {
                        return None;
                    }
                    let b_len = raw[off] as usize;
                    let nll_q = raw[off + 1] as f64;
                    off += 2;
                    if b_len == 0 || b_len > 96 || off.checked_add(b_len)? > raw.len() {
                        return None;
                    }
                    let tok = std::str::from_utf8(&raw[off..off + b_len]).ok()?.to_string();
                    off += b_len;
                    let oov_nll = nll_q / 20.0;
                    let tok_low = text::lower(&tok);
                    let tok_plain = text::strip(&tok_low);
                    if !tok_plain.is_empty() {
                        ext_plains.insert(tok_plain);
                    }
                    ext_vocab
                        .entry(tok_low)
                        .and_modify(|old| *old = old.min(oov_nll))
                        .or_insert(oov_nll);
                    ext_vocab
                        .entry(tok.clone())
                        .and_modify(|old| *old = old.min(oov_nll))
                        .or_insert(oov_nll);
                    id_to_tok.push(tok);
                }
            }
            let n_all = id_to_tok.len();
            // Section 2 always occupies 6 * n_tok_hdr bytes (zero-padded when (meta_u16 & 1) == 0).
            let expected = off
                .checked_add(n_tok_hdr.checked_mul(6)?)?
                .checked_add(n_desig.checked_mul(4)?)?
                .checked_add(n_plain_pairs.checked_mul(8)?)?
                .checked_add((n_all.checked_add(1)?).checked_mul(4)?)?
                .checked_add(n_pairs.checked_mul(8)?)?;
            if raw.len() != expected {
                return None;
            }
            let has_tok_tables = ver == 3 || (meta_u16 & 1) != 0;
            if has_tok_tables {
                token_kn_cont.reserve(n_tok_hdr);
                token_kn_alpha.reserve(n_tok_hdr);
                for tid in 0..n_tok_hdr {
                    let b_prior_q = i16::from_le_bytes([raw[off], raw[off + 1]]);
                    let kn_cont_q = raw[off + 3];
                    let kn_alpha_q = raw[off + 4];
                    off += 6;
                    let tok_s = &id_to_tok[tid];
                    let is_upper_az =
                        tok_s.len() == 1 && tok_s.as_bytes()[0].is_ascii_uppercase();
                    let tl = if tok_s == "<bos>" || tok_s == "<eos>" {
                        tok_s.clone()
                    } else {
                        text::lower(tok_s)
                    };
                    if b_prior_q != 0 && !(is_upper_az && token_b_prior.contains_key(&tl)) {
                        token_b_prior.insert(tl.clone(), (b_prior_q as f64) / 256.0);
                    }
                    if !(is_upper_az && token_kn_cont.contains_key(&tl)) {
                        token_kn_cont.insert(tl.clone(), -((kn_cont_q as f64) / 20.0));
                    }
                    if !(is_upper_az && token_kn_alpha.contains_key(&tl)) {
                        token_kn_alpha.insert(tl, -((kn_alpha_q as f64) / 20.0));
                    }
                }
            } else {
                off += n_tok_hdr * 6;
            }
            for _ in 0..n_desig {
                let u_id = u16::from_le_bytes([raw[off], raw[off + 1]]) as usize;
                let d_pmi = (raw[off + 2] as f64) / 20.0;
                let d_rate = (raw[off + 3] as f64) / 255.0;
                off += 4;
                if ver == 4 && u_id >= n_all {
                    return None;
                }
                if u_id < n_all {
                    desig_heads.insert(text::lower(&id_to_tok[u_id]), (d_pmi, d_rate));
                }
            }
            plain_hash_stats.reserve(n_plain_pairs);
            for _ in 0..n_plain_pairs {
                let kp_h = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
                let kcnt_q = raw[off + 4];
                let kmass_q = raw[off + 5];
                let ksyn_q = i16::from_le_bytes([raw[off + 6], raw[off + 7]]);
                off += 8;
                let n_kp = (((kcnt_q as f64) / 20.0).exp() - 1.0).max(0.0);
                plain_hash_stats.insert(
                    kp_h,
                    (n_kp, (kmass_q as f64) / 255.0, (ksyn_q as f64) / 256.0),
                );
            }
            let mut u_offsets = Vec::with_capacity(n_all + 1);
            for _ in 0..=n_all {
                let v = u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
                    as usize;
                off += 4;
                u_offsets.push(v);
            }
            if u_offsets.first().copied() != Some(0) || u_offsets.last().copied() != Some(n_pairs) {
                return None;
            }
            cased_pairs.reserve(n_pairs);
            ordered_cased.reserve(n_pairs);
            raw_key_stats.reserve(n_pairs);
            for u_id in 0..n_all {
                let e_start = u_offsets[u_id];
                let e_end = u_offsets[u_id + 1];
                if e_end < e_start || e_end > n_pairs {
                    return None;
                }
                let ut = words.intern(&id_to_tok[u_id]);
                for e_idx in e_start..e_end {
                    let base = off + e_idx * 8;
                    let v_id = u16::from_le_bytes([raw[base], raw[base + 1]]) as usize;
                    let pmi_q = i16::from_le_bytes([raw[base + 2], raw[base + 3]]);
                    let cnll_q = raw[base + 4];
                    let kp_nll_q = raw[base + 5];
                    let kcnt_q = raw[base + 6];
                    if ver == 4 && v_id >= n_all {
                        return None;
                    }
                    if v_id < n_all {
                        let vt = words.intern(&id_to_tok[v_id]);
                        let pmi = (pmi_q as f64) / 256.0;
                        let cnll = (cnll_q as f64) / 20.0;
                        let key = (ut, vt);
                        if !cased_pairs.contains_key(&key) {
                            ordered_cased.push(key);
                        }
                        cased_pairs.insert(key, (pmi, cnll));
                        if u_id >= specials.len() && v_id >= specials.len() {
                            let kp_prob = (-((kp_nll_q as f64) / 20.0)).exp();
                            let k_cnt = (((kcnt_q as f64) / 20.0).exp() - 1.0).max(0.0);
                            raw_key_stats.push((ut, vt, kp_prob, k_cnt));
                        }
                    }
                }
            }
        } else {
            return None;
        }

        // Lowercase and unmarked forms of the words, numbered once.
        let mut lower_of: HashMap<u32, u32> = HashMap::new();
        let mut lower_id = |words: &mut Interner, w: u32| -> u32 {
            if let Some(&l) = lower_of.get(&w) {
                return l;
            }
            let l = words.intern(&text::lower(words.str(w)));
            lower_of.insert(w, l);
            l
        };
        let mut pairs: HashMap<(u32, u32), (f64, f64)> =
            HashMap::with_capacity(cased_pairs.len());
        let mut ordered_lower: Vec<(u32, u32)> = Vec::with_capacity(cased_pairs.len());
        for (u, v) in ordered_cased {
            if let Some(&(pmi, cnll)) = cased_pairs.get(&(u, v)) {
                let ul = lower_id(&mut words, u);
                let vl = lower_id(&mut words, v);
                let lkey = (ul, vl);
                match pairs.get(&lkey).copied() {
                    None => {
                        ordered_lower.push(lkey);
                        pairs.insert(lkey, (pmi, cnll));
                    }
                    Some((p_old, c_old)) => {
                        if (pmi - 0.5 * cnll) > (p_old - 0.5 * c_old) {
                            pairs.insert(lkey, (pmi, cnll));
                        }
                    }
                }
            }
        }

        let mut plain_of: HashMap<u32, u32> = HashMap::new();
        let mut plain_id = |words: &mut Interner, w: u32| -> u32 {
            if let Some(&p) = plain_of.get(&w) {
                return p;
            }
            let p = words.intern(&text::strip(words.str(w)));
            plain_of.insert(w, p);
            p
        };
        let mut pair_key_stats: HashMap<(u32, u32), (f64, f64)> =
            HashMap::with_capacity(raw_key_stats.len());
        let mut plain_key_counts: HashMap<(u32, u32), f64> = HashMap::new();
        for (u, v, kp_prob, k_cnt) in raw_key_stats {
            let ul = lower_id(&mut words, u);
            let vl = lower_id(&mut words, v);
            let lkey = (ul, vl);
            if pair_key_stats
                .get(&lkey)
                .is_none_or(|&(old_kp, _)| kp_prob > old_kp)
            {
                pair_key_stats.insert(lkey, (kp_prob, k_cnt));
            }
            let pk = (plain_id(&mut words, ul), plain_id(&mut words, vl));
            if k_cnt > plain_key_counts.get(&pk).copied().unwrap_or(0.0) {
                plain_key_counts.insert(pk, k_cnt);
            }
        }

        let mut desig_plains: HashMap<String, (String, f64)> = HashMap::new();
        let mut best_desig_key: HashMap<String, (f64, f64)> = HashMap::new();
        let mut dh_keys: Vec<&String> = desig_heads.keys().collect();
        dh_keys.sort();
        for w_low in dh_keys {
            let (d_pmi, d_rate) = desig_heads[w_low];
            let pw = text::strip(w_low);
            let better = best_desig_key.get(&pw).is_none_or(|&(old_pmi, old_rate)| {
                d_pmi
                    .total_cmp(&old_pmi)
                    .then_with(|| d_rate.total_cmp(&old_rate))
                    .is_gt()
            });
            if better {
                best_desig_key.insert(pw.clone(), (d_pmi, d_rate));
                desig_plains.insert(pw, (w_low.clone(), d_pmi));
            }
        }

        let mut by_plain: HashMap<(u32, u32), Vec<(u32, u32, f64, f64)>> = HashMap::new();
        for (u, v) in ordered_lower {
            if let Some(&(pmi, cnll)) = pairs.get(&(u, v)) {
                let pu = plain_id(&mut words, u);
                let pv = plain_id(&mut words, v);
                by_plain
                    .entry((pu, pv))
                    .or_default()
                    .push((u, v, pmi, cnll));
            }
        }
        for rows in by_plain.values_mut() {
            rows.sort_by(|a, b| {
                (b.2 - 0.5 * b.3)
                    .total_cmp(&(a.2 - 0.5 * a.3))
                    .then_with(|| words.str(a.0).cmp(words.str(b.0)))
                    .then_with(|| words.str(a.1).cmp(words.str(b.1)))
            });
            rows.truncate(8);
            rows.shrink_to_fit();
        }
        Some(Self {
            words,
            pairs,
            cased_pairs,
            pair_key_stats,
            plain_key_counts,
            token_b_prior,
            token_kn_cont,
            token_kn_alpha,
            plain_hash_stats,
            desig_heads,
            desig_plains,
            by_plain,
            ext_vocab,
            ext_plains,
        })
    }

    fn ext_oov_nll(&self, tok: &str) -> Option<f64> {
        self.ext_vocab
            .get(tok)
            .copied()
            .or_else(|| self.ext_vocab.get(&text::lower(tok)).copied())
    }

    fn has_ext_plain(&self, plain: &str) -> bool {
        self.ext_plains.contains(plain)
    }

    fn lookup(&self, u: &str, v: &str) -> Option<(f64, f64)> {
        let key = self.words.pair(&text::lower(u), &text::lower(v))?;
        self.pairs.get(&key).copied()
    }

    fn lookup_key_stats(&self, u: &str, v: &str) -> Option<(f64, f64)> {
        let key = self.words.pair(&text::lower(u), &text::lower(v))?;
        self.pair_key_stats.get(&key).copied()
    }

    fn plain_pair_stats(&self, pu: &str, pv: &str) -> (f64, f64) {
        let pu_l = text::lower(pu);
        let pv_l = text::lower(pv);
        let base = self
            .words
            .pair(&pu_l, &pv_l)
            .and_then(|key| self.plain_key_counts.get(&key))
            .copied()
            .unwrap_or(0.0);
        if !self.plain_hash_stats.is_empty() {
            if let Some(&(n_kp, kmass, _)) = self
                .plain_hash_stats
                .get(&text::fnv1a_pair_hash(&pu_l, &pv_l))
            {
                return (n_kp.max(base), kmass.clamp(0.0, 1.0));
            }
        }
        (base, if base > 0.0 { 1.0 } else { 0.0 })
    }

    fn plain_pair_count(&self, pu: &str, pv: &str) -> f64 {
        self.plain_pair_stats(pu, pv).0
    }

    fn word_b_prior(&self, word: &str) -> f64 {
        self.token_b_prior
            .get(&text::lower(word))
            .copied()
            .unwrap_or(0.0)
    }

    fn log_p_kn(&self, u: &str, v: &str) -> f64 {
        let ul = if u == "<bos>" {
            "<bos>".to_string()
        } else {
            text::lower(u)
        };
        let vl = if v == "<eos>" {
            "<eos>".to_string()
        } else {
            text::lower(v)
        };
        if let Some(&(_, cnll)) = self
            .words
            .pair(u, v)
            .and_then(|key| self.cased_pairs.get(&key))
            .or_else(|| self.words.pair(&ul, &vl).and_then(|key| self.pairs.get(&key)))
        {
            return (-cnll).max(-13.5);
        }
        if !self.token_kn_cont.is_empty() {
            let a_lp = self.token_kn_alpha.get(&ul).copied().unwrap_or(-0.35);
            let c_lp = self.token_kn_cont.get(&vl).copied().unwrap_or(-10.8);
            return (a_lp + c_lp).max(-13.5);
        }
        -10.5
    }

    fn eb_key_logprob(&self, u: &str, v: &str, p0_u_lp: f64, p0_v_lp: f64) -> f64 {
        let beta = 6.0_f64;
        let ul = text::lower(u);
        let vl = text::lower(v);
        let pu = text::strip(&ul);
        let pv = text::strip(&vl);
        let prior_prod = (p0_u_lp + p0_v_lp).max(-24.0).exp();
        if let Some(&(kp_prob, k_cnt)) = self.words.pair(&ul, &vl).and_then(|key| self.pair_key_stats.get(&key)) {
            let n_tot = k_cnt.max(self.plain_pair_count(&pu, &pv));
            let c_est = kp_prob * n_tot;
            return ((c_est + beta * prior_prod) / (n_tot + beta).max(1e-9))
                .max(1e-9)
                .ln();
        }
        let (n_tot, kmass) = self.plain_pair_stats(&pu, &pv);
        if n_tot <= 0.0 {
            return (p0_u_lp + p0_v_lp).max(-16.0);
        }
        let c_unkept = (1.0 - kmass).max(0.0) * n_tot * prior_prod;
        ((c_unkept + beta * prior_prod) / (n_tot + beta))
            .max(1e-9)
            .ln()
    }

    fn has_designator_head(&self, word: &str, min_pmi: f64) -> bool {
        self.desig_heads
            .get(&text::lower(word))
            .is_some_and(|&(d_pmi, _)| d_pmi >= min_pmi)
    }

    fn plain_designator_head(&self, plain_stem: &str, min_pmi: f64) -> Option<(&str, f64)> {
        self.desig_plains
            .get(&text::lower(plain_stem))
            .and_then(|(w, d_pmi)| (*d_pmi >= min_pmi).then_some((w.as_str(), *d_pmi)))
    }

    fn prefers_upper_designator(&self, prev_word: &str, letter_low: &str) -> bool {
        let pl = text::lower(prev_word);
        let up_l = letter_low.to_ascii_uppercase();
        let lo_c = self.words.pair(&pl, letter_low).and_then(|key| self.cased_pairs.get(&key));
        let up_c = self.words.pair(&pl, &up_l).and_then(|key| self.cased_pairs.get(&key));
        if let Some(&(up_pmi, _)) = up_c {
            if lo_c.is_none_or(|&(lo_pmi, _)| up_pmi >= lo_pmi - 0.5) {
                return true;
            }
        }
        if lo_c.is_some_and(|&(lo_pmi, _)| lo_pmi >= 2.2) {
            return false;
        }
        if self.has_designator_head(&pl, 0.85) {
            return true;
        }
        false
    }

    fn plain_candidates(&self, pu: &str, pv: &str) -> Vec<(&str, &str, f64, f64)> {
        self.words
            .pair(&pu.to_ascii_lowercase(), &pv.to_ascii_lowercase())
            .and_then(|key| self.by_plain.get(&key))
            .map_or_else(Vec::new, |rows| {
                rows.iter().map(|&(u, v, pmi, cnll)| (self.words.str(u), self.words.str(v), pmi, cnll)).collect()
            })
    }
}

fn derive_loanword_sets(
    lexicon: &HashMap<String, u64>,
    extra_words: &HashSet<String>,
    accented_plains: &HashSet<String>,
) -> (HashSet<String>, HashSet<String>) {
    let mut loanwords = HashSet::new();
    let mut prefixes = HashSet::new();
    let mut candidates: HashSet<String> = lexicon.keys().cloned().collect();
    for w in extra_words {
        candidates.insert(w.to_ascii_lowercase());
    }
    for raw_w in candidates {
        let w = raw_w.to_ascii_lowercase();
        if !(3..=18).contains(&w.len())
            || !w.bytes().all(|b| b.is_ascii_alphabetic())
            || !text::has_vowel(&w)
        {
            continue;
        }
        if accented_plains.contains(&w) {
            continue;
        }
        let is_exp = extra_words.contains(&w);
        if text::strict_vn_ascii(&w) && !is_exp {
            continue;
        }
        let cnt = lexicon.get(&w).copied().unwrap_or(0);
        let has_vn_split = (1..w.len()).any(|i| {
            let (l, r) = (&w[..i], &w[i..]);
            text::strict_vn_ascii(l)
                && text::strict_vn_ascii(r)
                && lexicon.get(l).copied().unwrap_or(0) >= 500
                && lexicon.get(r).copied().unwrap_or(0) >= 500
        }) || (w.len() >= 3
            && text::strict_vn_ascii(&w[..w.len() - 1])
            && lexicon.get(&w[..w.len() - 1]).copied().unwrap_or(0) >= 1000);
        let min_cnt = if has_vn_split { 180 } else { 5 };
        if !is_exp && cnt < min_cnt {
            continue;
        }
        for plen in 4..=w.len() {
            prefixes.insert(w[..plen].to_string());
        }
        loanwords.insert(w);
    }
    (loanwords, prefixes)
}

#[derive(Clone)]
struct Scored {
    score: f64,
    text: String,
}

#[derive(Clone)]
struct Decoded {
    tag_sum: f64,
    tag_min: f64,
    text: String,
}

#[derive(Clone)]
struct RichCand {
    text: String,
    lm: f64,
    lm_init: f64,
    lm_min: f64,
    end_lp: f64,
    has_right_punct: bool,
    closure_active: bool,
    k_min_words: usize,
    kp_lp: f64,
    b_prior_sum: f64,
    has_trans: bool,
    tag: f64,
    tag_min: f64,
    prior: f64,
    prior_min: f64,
    epmi_mean: f64,
    parallel_bonus: f64,
    boundary: f64,
    nwords: f64,
    unk: usize,
    history: f64,
    exact_ok: bool,
    bi_stats: Option<Vec<(f64, f64, f64, bool)>>,
    has_desig_pair: bool,
    cohesive_alt: bool,
}

#[derive(Clone)]
struct TagRichRow {
    lp: Vec<f32>,
    g_u: Option<Vec<f32>>,
    g_v: Option<Vec<f32>>,
    p_up: Option<Vec<f32>>,
}

fn best(items: &mut Vec<Scored>, n: usize, lexical: bool) {
    items.sort_by(|a, b| {
        b.score.total_cmp(&a.score).then_with(|| {
            if lexical {
                b.text.cmp(&a.text)
            } else {
                std::cmp::Ordering::Equal
            }
        })
    });
    items.truncate(n);
}

#[derive(Clone)]
struct Syllable {
    form: String,
    labels: Vec<usize>,
    prior: f64,
    share: f64,
}

#[derive(Clone)]
struct Cuts {
    score: f64,
    positions: Vec<usize>,
}

#[derive(Clone)]
struct Labels {
    score: f64,
    labels: Vec<bool>,
}

/// One worker owns all sessions and the optional local history writer.
/// How sure the last suggestion request was of its first candidate, for applying it without a
/// choice (`Backend::last_top`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopInfo {
    /// The first candidate, as returned.
    pub text: String,
    /// Its ranking score minus the best score of a candidate that reads differently; 99 when
    /// there is no other candidate.
    pub margin: f64,
    /// The person chose this text for this input before and has not taken it back since.
    pub pinned: bool,
    /// Its personal-history bonus (positive: chosen before, negative: taken back).
    pub history: f64,
}

/// Hands memory freed after loading (the parsed JSON tables, about 70 MB) back to the system
/// where the allocator keeps it otherwise. Windows' heap gives large free blocks back by itself.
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

pub struct Backend {
    boundary: CharGraph,
    tagger: CharGraph,
    transitions: Option<[[f32; 30]; 30]>,
    sf_rank: usize,
    upper_head: bool,
    batch_infer: bool,
    tag_out_dim: usize,
    sf_u: Option<Vec<Vec<f32>>>,
    sf_v: Option<Vec<Vec<f32>>>,
    sf_scale: f64,
    lm: Session,
    lm_vocab: HashMap<String, i64>,
    lm_max_len: usize,
    lm_mid_id: i64,
    lm_preserve_upper_az: bool,
    collocations: Option<Collocations>,
    lexicon: HashMap<String, u64>,
    vn_non_strict: HashSet<String>,
    foreign_lexicon: HashSet<String>,
    foreign_prefixes: HashSet<String>,
    base_syllables: HashMap<String, Vec<Syllable>>,
    syllables: HashMap<String, Vec<Syllable>>,
    base_prior_map: HashMap<String, f64>,
    prior_map: HashMap<String, f64>,
    user_lexicon: HashSet<String>,
    user_forms: HashSet<String>,
    user_unigrams: HashMap<String, f64>,
    user_bigrams: HashMap<(String, String), f64>,
    user_plain_bigrams: HashMap<(String, String), f64>,
    synced_rev: u64,
    synced_at: f64,
    weights: [f64; 4],
    reranker: RerankerCfg,
    history: Option<History>,
    last_top: Option<TopInfo>,
}

impl Backend {
    pub fn load(paths: Paths) -> Result<Self> {
        ensure!(paths.threads > 0, "thread count must be positive");
        ensure!(
            !paths.lm.join("lm.cached.int8.onnx").is_file(),
            "KV cache mode requires the Python suggestion backend"
        );
        let boundary_cfg = model::json(&paths.boundary.join("config.json"))?;
        let tagger_cfg = model::json(&paths.tagger.join("config.json"))?;
        let lm_cfg = model::json(&paths.lm.join("config.json"))?;
        let lex = model::json(&paths.boundary.join("lexicon.json"))?;
        let table = model::json(&paths.lm.join("syllables.json"))?;
        for path in [
            paths.boundary.join("boundary.int8.onnx"),
            paths.tagger.join("tagger.int8.onnx"),
            paths.lm.join("lm.int8.onnx"),
        ] {
            ensure!(path.is_file(), "missing model file {}", path.display());
        }
        let mut weights = [1.0, 0.50, 0.25, 1.8];
        let mut reranker = RerankerCfg::default();
        if let Some(path) = &paths.weights {
            let data = model::json(path)?;
            if let Some(object) = data.as_object() {
                if let Some((field, value)) = object
                    .get("eos_weight")
                    .map(|v| ("eos_weight", v))
                    .or_else(|| object.get("lm_eos_weight").map(|v| ("lm_eos_weight", v)))
                {
                    let eos = value
                        .as_f64()
                        .with_context(|| format!("{field} must be a finite number"))?;
                    ensure!(eos.is_finite(), "{field} must be a finite number");
                    ensure!(
                        eos == 0.0,
                        "nonzero {field} requires the Python suggestion backend"
                    );
                }
                if let Some(rr_val) = object.get("reranker") {
                    let rr_obj = rr_val
                        .as_object()
                        .context("reranker configuration must be an object")?;
                    for (k, v) in rr_obj {
                        let val = v
                            .as_f64()
                            .with_context(|| format!("reranker.{k} must be numeric"))?;
                        ensure!(val.is_finite(), "reranker.{k} must be finite");
                    }
                    let read_f = |k: &str, def: f64| -> f64 {
                        rr_obj.get(k).and_then(|v| v.as_f64()).unwrap_or(def)
                    };
                    reranker = RerankerCfg {
                        enabled: !rr_obj.is_empty(),
                        lm_min: read_f("lm_min", 0.0),
                        tag_min: read_f("tag_min", 0.0),
                        prior: read_f("prior", 0.0),
                        prior_min: read_f("prior_min", 0.0),
                        epmi: read_f("epmi", 0.32),
                        kp_lp: read_f("kp_lp", 0.0),
                        b_prior: read_f("b_prior", 0.12),
                        closure: read_f("closure", 0.18),
                        punct: read_f("punct", 1.0),
                    };
                }
            }
            let values = if data.is_object() {
                &data["weights"]
            } else {
                &data
            };
            let values = values.as_array().context("weights must be an array")?;
            ensure!(
                values.len() == 4,
                "weights must contain four finite numbers"
            );
            for (i, w) in values.iter().enumerate() {
                weights[i] = w.as_f64().context("weights must be numeric")?;
                ensure!(weights[i].is_finite(), "weights must be finite");
            }
        }
        let exe = std::env::current_exe()?;
        let lib_name = if cfg!(windows) {
            "onnxruntime.dll"
        } else if cfg!(target_os = "macos") {
            "libonnxruntime.dylib"
        } else {
            "libonnxruntime.so"
        };
        let beside_exe = exe.with_file_name(lib_name);
        let runtime = if beside_exe.is_file() {
            beside_exe
        } else if cfg!(target_os = "macos") {
            // Inside VIMEK.app/Contents/MacOS/VIMEK, Frameworks sits at ../Frameworks/.
            exe.parent()
                .and_then(|p| p.parent())
                .map(|contents| contents.join("Frameworks").join(lib_name))
                .filter(|p| p.is_file())
                .unwrap_or(beside_exe)
        } else {
            beside_exe
        };
        ensure!(
            runtime.is_file(),
            "native runtime missing beside executable: {}",
            runtime.display()
        );
        ort::init_from(&runtime)?.with_name("VIMEK").commit();
        let boundary = CharGraph::load(
            &paths.boundary,
            "boundary.int8.onnx",
            paths.threads,
            &boundary_cfg,
        )?;
        let tagger = CharGraph::load(
            &paths.tagger,
            "tagger.int8.onnx",
            paths.threads,
            &tagger_cfg,
        )?;
        let transitions = if let Some(tr_rows) = tagger_cfg.get("transitions").and_then(|v| v.as_array()) {
            ensure!(tr_rows.len() == 30, "tagger transitions must have 30 rows");
            let mut mat = [[0.0_f32; 30]; 30];
            for (r, row) in tr_rows.iter().enumerate() {
                let arr = row.as_array().context("transition row must be an array")?;
                ensure!(arr.len() == 30, "transition row must have 30 columns");
                for (c, v) in arr.iter().enumerate() {
                    let val = v.as_f64().context("transition entry must be numeric")?;
                    ensure!(val.is_finite(), "transition entry must be finite");
                    mat[r][c] = val as f32;
                }
            }
            Some(mat)
        } else {
            None
        };
        let tag_m_cfg = &tagger_cfg["model"];
        let sf_rank = tag_m_cfg
            .get("sf_rank")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        let upper_head = tag_m_cfg
            .get("upper_head")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let batch_infer = tag_m_cfg
            .get("batch_infer")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || sf_rank > 0;
        let tag_out_dim = 30 + 2 * sf_rank + usize::from(upper_head);

        let parse_sf_mat = |field: &str| -> Result<Option<Vec<Vec<f32>>>> {
            if sf_rank == 0 {
                return Ok(None);
            }
            let Some(rows) = tagger_cfg.get(field).and_then(|v| v.as_array()) else {
                return Ok(None);
            };
            ensure!(rows.len() == 30, "tagger {field} must have 30 rows");
            let mut mat = Vec::with_capacity(30);
            for row in rows {
                let arr = row
                    .as_array()
                    .with_context(|| format!("{field} row must be an array"))?;
                ensure!(
                    arr.len() == sf_rank,
                    "{field} row must match sf_rank ({sf_rank})"
                );
                let mut vec_r = Vec::with_capacity(sf_rank);
                for v in arr {
                    let val = v
                        .as_f64()
                        .with_context(|| format!("{field} entry must be numeric"))?;
                    let val32 = val as f32;
                    ensure!(
                        val.is_finite() && val32.is_finite(),
                        "{field} entry must be finite f32"
                    );
                    vec_r.push(val32);
                }
                mat.push(vec_r);
            }
            Ok(Some(mat))
        };
        let sf_u = parse_sf_mat("sf_u")?;
        let sf_v = parse_sf_mat("sf_v")?;
        let sf_scale = if sf_rank > 0 {
            let s = tagger_cfg
                .get("sf_scale")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            ensure!(s.is_finite(), "sf_scale must be finite");
            s
        } else {
            0.0
        };

        let lm = model::session(&paths.lm.join("lm.int8.onnx"), paths.threads)?;
        let mut inputs = lm.inputs().iter().map(|i| i.name()).collect::<Vec<_>>();
        inputs.sort_unstable();
        ensure!(
            inputs == ["ids", "target_ids", "target_positions"],
            "native backend requires a full non-KV language-model graph"
        );
        ensure!(
            lm.outputs().iter().any(|out| out.name() == "token_lp"),
            "native language-model graph requires token_lp output"
        );
        let lm_max_len = lm_cfg["model"]["max_len"]
            .as_u64()
            .context("missing LM max_len")? as usize;
        ensure!(lm_max_len >= 2, "LM max_len must be at least two");
        let lm_preserve_upper_az = lm_cfg
            .get("data")
            .and_then(|d| d.get("preserve_upper_az"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut lm_vocab = HashMap::new();
        for (i, tok) in ["<pad>", "<unk>", "<bos>", "<eos>", "<num>"]
            .into_iter()
            .enumerate()
        {
            lm_vocab.insert(tok.to_string(), i as i64);
        }
        let mut lm_vocab_tokens = Vec::new();
        for (i, tok) in lm_cfg["vocab"]
            .as_array()
            .context("LM vocabulary must be an array")?
            .iter()
            .enumerate()
        {
            let s = tok.as_str().context("LM token must be text")?.to_string();
            lm_vocab.insert(s.clone(), i as i64 + 5);
            lm_vocab_tokens.push(s);
        }
        let lm_mid_id = lm_vocab.get("<mid>").copied().unwrap_or(2);
        let collocations = Collocations::from_file(&paths.lm.join("collocations.bin"), &lm_vocab_tokens);

        let mut lexicon = HashMap::new();
        for (word, count) in lex
            .as_object()
            .context("boundary lexicon must be an object")?
        {
            lexicon.insert(
                word.clone(),
                count
                    .as_u64()
                    .context("lexicon count must be nonnegative")?,
            );
        }

        let mut extra_foreign: HashSet<String> = HashSet::new();
        if let Some(arr) = boundary_cfg.get("foreign_lexicon").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    extra_foreign.insert(s.to_ascii_lowercase());
                }
            }
        }
        if let Some(colloc) = &collocations {
            for w in colloc.ext_vocab.keys() {
                if w.bytes().all(|b| b.is_ascii_lowercase()) && text::strip(w) == *w {
                    extra_foreign.insert(w.clone());
                }
            }
        }

        let mut syllables = HashMap::new();
        let mut prior_map = HashMap::new();
        for (plain, rows) in table.as_object().context("syllables must be an object")? {
            if plain.is_empty() || !plain.bytes().all(|b| b.is_ascii_lowercase()) {
                continue;
            }
            let has_v = text::has_vowel(plain);
            if !has_v && plain.len() > 1 && text::is_onset_digraph(plain) {
                continue;
            }
            let rows = rows
                .as_array()
                .context("syllable readings must be an array")?;
            let mut agg: HashMap<String, f64> = HashMap::new();
            for row in rows {
                let form = row[0].as_str().context("syllable form must be text")?;
                let cnt_f = row[1].as_f64().context("syllable count must be numeric")?;
                ensure!(
                    cnt_f.is_finite() && cnt_f >= 0.0,
                    "syllable count must be finite and nonnegative"
                );
                let cnt_i = cnt_f.trunc();
                let norm = text::lower(&UnicodeNormStr::nfc_str(form));
                if cnt_i < 1.0 || text::strip(&norm) != *plain || !text::valid_syllable(&norm) {
                    continue;
                }
                let entry = agg.entry(norm).or_insert(0.0);
                *entry += cnt_i;
                ensure!(entry.is_finite(), "syllable count sum overflowed");
            }
            if agg.is_empty() {
                continue;
            }
            let mut valid_rows: Vec<(String, f64)> = agg.into_iter().collect();
            valid_rows.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let raw_sum: f64 = valid_rows.iter().map(|r| r.1).sum();
            ensure!(raw_sum.is_finite(), "syllable family total overflowed");
            if !has_v && plain.len() > 1 && raw_sum < 50.0 {
                if !valid_rows.iter().any(|(n, _)| lm_vocab.contains_key(n)) {
                    continue;
                }
            }
            let raw_total = raw_sum.max(1.0);
            let valid_len = valid_rows.len();
            let mut kept_rows: Vec<(String, f64)> = Vec::new();
            for (norm, c) in valid_rows {
                if has_v && c < 25.0 {
                    let share = c / raw_total;
                    if norm != *plain {
                        if share < 0.0005 && !lm_vocab.contains_key(&norm) {
                            continue;
                        }
                    } else if valid_len >= 2 && share < 0.05 && !lm_vocab.contains_key(&norm) {
                        continue;
                    }
                }
                kept_rows.push((norm, c));
            }
            if kept_rows.is_empty() {
                continue;
            }
            let kept_total: f64 = kept_rows.iter().map(|r| r.1).sum::<f64>().max(1.0);
            let mut readings = Vec::with_capacity(kept_rows.len());
            for (norm, c) in kept_rows {
                let share = c.max(1.0) / kept_total;
                let prior = share.ln();
                prior_map
                    .entry(norm.clone())
                    .and_modify(|p: &mut f64| *p = p.max(prior))
                    .or_insert(prior);
                readings.push(Syllable {
                    labels: norm.chars().map(text::label).collect(),
                    form: norm,
                    prior,
                    share,
                });
            }
            syllables.insert(plain.clone(), readings);
        }
        let mut vn_non_strict: HashSet<String> = syllables
            .iter()
            .filter(|(p, rows)| rows.iter().any(|s| s.form != **p))
            .map(|(p, _)| p.clone())
            .collect();
        for p in syllables.keys() {
            let plen = p.chars().count();
            if !vn_non_strict.contains(p)
                && (2..=4).contains(&plen)
                && text::has_vowel(p)
                && text::single_vowel_cluster(p)
                && !text::strict_vn_ascii(p)
                && lexicon.get(p).copied().unwrap_or(0) >= 1000
            {
                vn_non_strict.insert(p.clone());
            }
        }
        let (foreign_lexicon, foreign_prefixes) =
            derive_loanword_sets(&lexicon, &extra_foreign, &vn_non_strict);
        let base_syllables = syllables.clone();
        let base_prior_map = prior_map.clone();
        drop((lex, table));
        release_freed_memory();
        Ok(Self {
            boundary,
            tagger,
            transitions,
            sf_rank,
            upper_head,
            batch_infer,
            tag_out_dim,
            sf_u,
            sf_v,
            sf_scale,
            lm,
            lm_vocab,
            lm_max_len,
            lm_mid_id,
            lm_preserve_upper_az,
            collocations,
            lexicon,
            vn_non_strict,
            foreign_lexicon,
            foreign_prefixes,
            base_syllables,
            syllables,
            base_prior_map,
            prior_map,
            user_lexicon: HashSet::new(),
            user_forms: HashSet::new(),
            user_unigrams: HashMap::new(),
            user_bigrams: HashMap::new(),
            user_plain_bigrams: HashMap::new(),
            synced_rev: 0,
            synced_at: f64::NEG_INFINITY,
            weights,
            reranker,
            history: paths.history.map(History::load).transpose()?,
            last_top: None,
        })
    }

    fn sync_user_vocab(&mut self) {
        let Some(history) = &self.history else {
            return;
        };
        let rev = history.revision();
        let now_t = history.clock_secs();
        if rev == self.synced_rev
            && now_t.is_finite()
            && self.synced_at.is_finite()
            && (now_t - self.synced_at).abs() < 300.0
        {
            return;
        }
        let Ok(snap) = history.snapshot() else {
            return;
        };
        let mut user_map: HashMap<String, Vec<(String, f64)>> = HashMap::new();
        for (k, items) in snap.syllables {
            let kept: Vec<(String, f64)> = items
                .into_iter()
                .filter(|(w, _)| {
                    *w != k
                        || !self.base_syllables.contains_key(&k)
                        || self
                            .base_syllables
                            .get(&k)
                            .is_some_and(|bs| bs.iter().any(|s| s.form == *w))
                })
                .collect();
            if !kept.is_empty() {
                user_map.insert(k, kept);
            }
        }
        self.user_lexicon = user_map.keys().cloned().collect();
        self.user_forms.clear();
        self.user_unigrams = snap.unigrams;
        self.user_plain_bigrams = snap.plain_bigrams;
        self.user_bigrams = history.user_bigrams().unwrap_or_default();
        self.syllables = self.base_syllables.clone();
        self.prior_map = self.base_prior_map.clone();
        for (plain, items) in user_map {
            let had_base = self
                .base_syllables
                .get(&plain)
                .is_some_and(|rows| !rows.is_empty());
            let alpha_0 = if had_base { 8.0 } else { 0.0 };
            let mut nu_map: HashMap<String, f64> = HashMap::new();
            for (form, cnt) in items {
                let norm = text::lower(&UnicodeNormStr::nfc_str(&form));
                if norm.chars().count() != plain.chars().count()
                    || text::strip(&norm) != plain
                    || !text::is_admissible_token(&norm)
                {
                    continue;
                }
                let nu = 3.5 * cnt.max(0.0).ln_1p();
                if nu > 0.0 {
                    self.user_forms.insert(norm.clone());
                    *nu_map.entry(norm).or_insert(0.0) += nu;
                }
            }
            if nu_map.is_empty() {
                continue;
            }
            let sum_nu: f64 = nu_map.values().sum();
            let denom = (alpha_0 + sum_nu).max(1e-12);
            let mut new_entry: Vec<Syllable> = Vec::new();
            if let Some(base_rows) = self.base_syllables.get(&plain) {
                for s in base_rows {
                    let nu = nu_map.remove(&s.form).unwrap_or(0.0);
                    let share = (alpha_0 * s.share + nu) / denom;
                    let prior = share.max(1e-6).ln();
                    new_entry.push(Syllable {
                        form: s.form.clone(),
                        labels: s.labels.clone(),
                        prior,
                        share,
                    });
                }
            }
            for (norm, nu) in nu_map {
                let share = nu / denom;
                let prior = share.max(1e-6).ln();
                new_entry.push(Syllable {
                    labels: norm.chars().map(text::label).collect(),
                    form: norm,
                    prior,
                    share,
                });
            }
            new_entry.sort_by(|a, b| {
                b.share
                    .total_cmp(&a.share)
                    .then_with(|| a.form.cmp(&b.form))
            });
            for s in &new_entry {
                self.prior_map.insert(s.form.clone(), s.prior);
            }
            self.syllables.insert(plain, new_entry);
        }
        self.synced_rev = rev;
        self.synced_at = if now_t.is_finite() {
            now_t
        } else {
            f64::NEG_INFINITY
        };
    }

    fn is_attested_oov(&self, tok: &str) -> bool {
        let w_low = text::lower(tok);
        self.user_forms.contains(&w_low)
            || self
                .collocations
                .as_ref()
                .is_some_and(|c| c.ext_oov_nll(&w_low).is_some())
    }

    fn is_attested_plain(&self, plain_low: &str) -> bool {
        self.user_lexicon.contains(plain_low)
            || self
                .collocations
                .as_ref()
                .is_some_and(|c| c.has_ext_plain(plain_low))
    }

    fn user_unigram_count(&self, w_low: &str) -> f64 {
        self.user_unigrams.get(w_low).copied().unwrap_or(0.0)
    }

    fn user_plain_bigram(&self, u_plain: &str, v_plain: &str) -> f64 {
        if self.user_plain_bigrams.is_empty() || u_plain.is_empty() || v_plain.is_empty() {
            return 0.0;
        }
        self.user_plain_bigrams
            .get(&(u_plain.to_ascii_lowercase(), v_plain.to_ascii_lowercase()))
            .copied()
            .unwrap_or(0.0)
    }

    fn count(&self, s: &str) -> u64 {
        self.lexicon.get(s).copied().unwrap_or(0)
    }

    fn token_cost(
        &self,
        seg: &str,
        is_run_end: bool,
        run_len: usize,
        prev_seg: &str,
        next_keep: f64,
    ) -> (f64, f64) {
        let unknown_logp = -4.0_f64;
        if run_len == 1 {
            return (
                if text::vowel(seg)
                    || self.lexicon.contains_key(seg)
                    || self.is_attested_plain(seg)
                {
                    0.0
                } else {
                    unknown_logp
                },
                1.0,
            );
        }
        if ((!self.foreign_lexicon.is_empty() && self.foreign_lexicon.contains(seg))
            || (seg.chars().count() >= 2 && self.is_attested_plain(seg)))
            && !(text::strict_vn_ascii(seg) && self.count(seg) >= 500)
        {
            return (-0.30, 0.20);
        }
        let len = seg.chars().count();
        if len >= 2 {
            if text::is_onset_digraph(seg) {
                if is_run_end && len <= 3 {
                    return ((unknown_logp * 0.75).max(-3.0), 1.0);
                }
                return (unknown_logp.min(-4.50), 1.0);
            }
            let cnt = self.count(seg);
            if !text::has_vowel(seg) {
                if (2..=6).contains(&len) && cnt >= 100 && text::is_vn_consonant_only(seg) {
                    return (-0.55, 1.0);
                }
                if is_run_end && len <= 3 {
                    return ((unknown_logp * 0.75).max(-3.0), 1.0);
                }
                return (unknown_logp.min(-4.50), 1.0);
            }
            let is_single_syl =
                text::strict_vn_ascii(seg) || self.vn_non_strict.contains(seg);
            if is_single_syl {
                if cnt >= 500 {
                    return (0.0, 1.0);
                }
                if cnt >= 50 {
                    return (-0.12 * (500.0 / (cnt as f64)).ln(), 1.0);
                }
                if cnt >= 1 && text::strict_vn_ascii(seg) {
                    return (-0.28 - 0.35 * (50.0 / (cnt as f64)).ln(), 1.0);
                }
                if cnt >= 1 && len <= 3 {
                    return (-0.45, 1.0);
                }
                return (unknown_logp, 1.0);
            }
            if len >= 4 && !self.foreign_lexicon.is_empty() {
                let is_elided_for = (is_run_end && self.foreign_prefixes.contains(seg))
                    || ASCII_LOWER_BYTES
                        .iter()
                        .any(|&b| self.foreign_lexicon.contains(&format!("{seg}{}", b as char)));
                if is_elided_for {
                    return (-1.60, 0.25);
                }
            }
            return (unknown_logp.min(-4.50), 1.0);
        }

        let prev_len = prev_seg.chars().count();
        if !prev_seg.is_empty()
            && seg.bytes().all(|b| b.is_ascii_lowercase())
            && self.user_plain_bigram(&text::strip(prev_seg), seg) >= 0.25
        {
            return (if text::vowel(seg) { -0.45 } else { -0.65 }, 1.0);
        }
        if prev_len >= 2
            && self.count(prev_seg) >= 200
            && (is_run_end || next_keep <= -0.25)
            && !{
                let joined = format!("{prev_seg}{seg}");
                text::strict_vn_ascii(&joined) && self.count(&joined) >= 500
            }
        {
            return (if text::vowel(seg) { -0.45 } else { -0.65 }, 1.0);
        }
        if text::vowel(seg) {
            if !prev_seg.is_empty() {
                let joined = format!("{prev_seg}{seg}");
                if text::strict_vn_ascii(&joined) && self.count(&joined) >= 500 {
                    return ((unknown_logp * 1.35).min(-5.4), 1.0);
                }
            }
            if self.count(seg) >= 200 {
                return ((unknown_logp * 0.2).max(-0.8), 1.0);
            }
            return ((unknown_logp * 0.45).max(-1.8), 1.0);
        }
        if is_run_end
            && !(!prev_seg.is_empty() && {
                let joined = format!("{prev_seg}{seg}");
                text::strict_vn_ascii(&joined) && self.count(&joined) >= 50
            })
        {
            return ((unknown_logp * 0.75).max(-3.0), 1.0);
        }
        (unknown_logp * 1.5, 1.0)
    }

    fn plausible(&self, s: &str) -> bool {
        if self.lexicon.is_empty() {
            return true;
        }
        let low = text::lower(s);
        let words = text::words(&low);
        for (i, &w) in words.iter().enumerate() {
            if !w.chars().all(text::alpha) {
                continue;
            }
            let last = i + 1 == words.len();
            let len = w.chars().count();
            if len == 1 {
                let prev_w = if i > 0 { words[i - 1] } else { "" };
                let user_bi_ok = !prev_w.is_empty()
                    && w.bytes().all(|b| b.is_ascii_lowercase())
                    && self.user_plain_bigram(&text::strip(prev_w), w) >= 0.25;
                if user_bi_ok {
                    continue;
                }
                let coda_break_2w = last
                    && words.len() == 2
                    && !text::vowel(w)
                    && !prev_w.is_empty()
                    && {
                        let joined = format!("{prev_w}{w}");
                        text::strict_vn_ascii(&joined) && self.count(&joined) >= 50
                    };
                let valid_desig = self.count(w) >= 50
                    && prev_w.chars().count() >= 2
                    && self.count(prev_w) >= 200
                    && !{
                        let joined = format!("{prev_w}{w}");
                        text::strict_vn_ascii(&joined) && self.count(&joined) >= 500
                    };
                if !coda_break_2w && (text::vowel(w) || (last && words.len() >= 2) || valid_desig) {
                    continue;
                }
                return false;
            }
            if self.foreign_lexicon.contains(w) || self.is_attested_plain(w) {
                continue;
            }
            if last && len <= 3 && !text::has_vowel(w) {
                continue;
            }
            if text::is_onset_digraph(w) {
                return false;
            }
            let cnt = self.count(w);
            if cnt < 50 {
                return false;
            }
            if !text::has_vowel(w) && (cnt < 100 || !text::is_vn_consonant_only(w)) {
                return false;
            }
            if text::has_vowel(w) && !(text::strict_vn_ascii(w) || self.vn_non_strict.contains(w)) {
                return false;
            }
        }
        true
    }

    fn is_code_switched_plausible(&self, s: &str) -> bool {
        if self.plausible(s) {
            return true;
        }
        if self.lexicon.is_empty() {
            return false;
        }
        let low = text::lower(s);
        let words: Vec<&str> = text::words(&low)
            .into_iter()
            .filter(|w| w.chars().all(text::alpha))
            .collect();
        for (idx, &w) in words.iter().enumerate() {
            if w.chars().count() == 1 {
                let is_last = idx + 1 == words.len();
                let prev_w = if idx > 0 { words[idx - 1] } else { "" };
                let user_bi_ok = !prev_w.is_empty()
                    && w.bytes().all(|b| b.is_ascii_lowercase())
                    && self.user_plain_bigram(&text::strip(prev_w), w) >= 0.25;
                let valid_desig = user_bi_ok
                    || (prev_w.chars().count() >= 2
                        && self.count(prev_w) >= 200
                        && !{
                            let joined = format!("{prev_w}{w}");
                            text::strict_vn_ascii(&joined) && self.count(&joined) >= 500
                        });
                if !text::vowel(w) && !(is_last && words.len() >= 2) && !valid_desig {
                    return false;
                }
            }
        }
        self.passes_elastic_gate(s)
    }

    fn passes_elastic_gate(&self, s: &str) -> bool {
        if self.lexicon.is_empty() {
            return true;
        }
        let low = text::lower(s);
        let words: Vec<&str> = text::words(&low)
            .into_iter()
            .filter(|w| w.chars().all(text::alpha))
            .collect();
        if words.is_empty() {
            return true;
        }
        let w_cnt = words.len();
        let mut n_vn = 0usize;
        let mut n_desig = 0usize;
        let mut n_acc = 0usize;
        let mut c_vn = 0usize;
        let c_tot: usize = words.iter().map(|w| w.chars().count()).sum();
        for (idx, &w) in words.iter().enumerate() {
            let is_last = idx + 1 == w_cnt;
            let w_len = w.chars().count();
            if self.is_attested_plain(w) {
                n_vn += 1;
                n_acc += 1;
                c_vn += w_len;
                continue;
            }
            if w_len == 1 {
                let prev_w = if idx > 0 { words[idx - 1] } else { "" };
                let user_bi_ok = !prev_w.is_empty()
                    && w.bytes().all(|b| b.is_ascii_lowercase())
                    && self.user_plain_bigram(&text::strip(prev_w), w) >= 0.25;
                if text::vowel(w) {
                    n_vn += 1;
                    n_acc += 1;
                    c_vn += 1;
                } else if user_bi_ok
                    || (prev_w.chars().count() >= 2
                        && self.count(prev_w) >= 200
                        && !{
                            let joined = format!("{prev_w}{w}");
                            text::strict_vn_ascii(&joined) && self.count(&joined) >= 500
                        })
                {
                    n_desig += 1;
                    n_acc += 1;
                } else if is_last
                    && w_cnt >= 2
                    && !(w_cnt == 2 && !prev_w.is_empty() && {
                        let joined = format!("{prev_w}{w}");
                        text::strict_vn_ascii(&joined) && self.count(&joined) >= 50
                    })
                {
                    n_acc += 1;
                }
                continue;
            }
            let cnt = self.count(w);
            let is_vn_word = !self.foreign_lexicon.contains(w)
                && !text::is_onset_digraph(w)
                && ((cnt >= 50
                    && text::has_vowel(w)
                    && (text::strict_vn_ascii(w) || self.vn_non_strict.contains(w)))
                    || (cnt >= 100
                        && !text::has_vowel(w)
                        && (2..=6).contains(&w_len)
                        && text::is_vn_consonant_only(w)));
            if is_vn_word {
                n_vn += 1;
                n_acc += 1;
                c_vn += w_len;
            } else if self.foreign_lexicon.contains(w)
                || (is_last
                    && w_cnt >= 2
                    && ((w_len <= 3 && !text::has_vowel(w))
                        || (w_len >= 4 && self.foreign_prefixes.contains(w))))
            {
                n_acc += 1;
            } else if w_len >= 4
                && ASCII_LOWER_BYTES
                    .iter()
                    .any(|&b| self.foreign_lexicon.contains(&format!("{w}{}", b as char)))
            {
                n_acc += 1;
            }
        }
        if n_vn < 1 {
            return false;
        }
        if w_cnt == 1 {
            return n_vn == 1;
        }
        if w_cnt == 2 {
            return n_acc == 2;
        }
        if w_cnt == 3 {
            return n_acc == 3 || (n_vn >= 2 && (c_vn as f64) / (c_tot.max(1) as f64) >= 0.50);
        }
        n_vn >= 2
            && (n_acc as f64) / (w_cnt as f64) >= 0.70
            && ((n_vn + n_desig) as f64) / (w_cnt as f64) >= 0.50
    }

    fn raw_segmentations(&mut self, context: &str, raw: &str, top_k: usize) -> Result<Vec<Scored>> {
        if raw.is_empty() {
            return Ok(vec![Scored {
                score: 0.0,
                text: String::new(),
            }]);
        }
        let raw_chars: Vec<char> = raw.chars().collect();
        let mut prefix = if self.boundary.accepts_accents {
            context.to_string()
        } else {
            text::strip(context)
        };
        if !self.boundary.vocab.contains_key(&' ') {
            prefix.retain(|c| !text::space(c));
        }
        let room = self
            .boundary
            .max_len
            .saturating_sub(raw_chars.len().min(self.boundary.max_len));
        if room == 0 {
            prefix.clear();
        } else {
            let prefix_chars: Vec<char> = prefix.chars().collect();
            if prefix_chars.len() > room {
                prefix = prefix_chars[prefix_chars.len() - room..].iter().collect();
            }
        }
        let prefix_len = prefix.chars().count();
        let logits = self.boundary.run(&(prefix + raw), 2)?;
        let n = (logits.len() / 2).saturating_sub(prefix_len);
        if n == 0 {
            return Ok(vec![Scored {
                score: 0.0,
                text: raw.to_string(),
            }]);
        }
        let (mut keep, mut cut, mut pre) = (vec![0.0; n], vec![0.0; n], vec![0.0; n + 1]);
        let mut base = vec![false; n];
        for i in 0..n {
            let j = (prefix_len + i) * 2;
            let p = (1.0 / (1.0 + ((logits[j] as f64) - (logits[j + 1] as f64)).exp()))
                .clamp(1e-9, 1.0 - 1e-9);
            keep[i] = (1.0 - p).ln();
            cut[i] = p.ln();
            pre[i + 1] = pre[i] + keep[i];
            base[i] = p > 0.5;
        }
        base[n - 1] = false;
        let beam_width = (2 * top_k).max(16).min(32);
        let max_tok_span = if !self.foreign_lexicon.is_empty() {
            14
        } else {
            24
        };
        let mut beam = vec![Labels {
            score: 0.0,
            labels: base,
        }];
        let mut a = 0;
        while a < n {
            if !text::alpha(raw_chars[a]) {
                a += 1;
                continue;
            }
            let mut b = a + 1;
            while b < n && text::alpha(raw_chars[b]) {
                b += 1;
            }
            let run_len = b - a;
            let mut dp: Vec<Vec<Cuts>> = vec![Vec::new(); b + 1];
            dp[a].push(Cuts {
                score: 0.0,
                positions: Vec::new(),
            });
            for j in a + 1..=b {
                let mut options = Vec::new();
                let lo_s = a.max(j.saturating_sub(max_tok_span));
                let next_k = if j < b { keep[j - 1] } else { -1.0 };
                for s in lo_s..j {
                    if dp[s].is_empty() {
                        continue;
                    }
                    let span_len = j - s;
                    let seg = text::lower(&raw_chars[s..j].iter().collect::<String>());
                    if span_len > 24
                        && !(self.foreign_lexicon.contains(&seg) || !text::strict_vn_ascii(&seg))
                    {
                        continue;
                    }
                    let is_end = j == b;
                    let cut_term = if j < b { cut[j - 1] } else { 0.0 };
                    let raw_keep = pre[j - 1] - pre[s];
                    if span_len >= 2 || s == a {
                        let (cost, keep_scale) =
                            self.token_cost(&seg, is_end, run_len, "", next_k);
                        let span_score = keep_scale * raw_keep + cut_term + cost;
                        let seg_plain = if s > a && !self.user_plain_bigrams.is_empty() {
                            text::strip(&seg)
                        } else {
                            String::new()
                        };
                        for prev in &dp[s] {
                            let bi_bonus = if !seg_plain.is_empty() {
                                let prev_start = if prev.positions.len() >= 2 {
                                    prev.positions[prev.positions.len() - 2] + 1
                                } else {
                                    a
                                };
                                let prev_seg = text::strip(&text::lower(
                                    &raw_chars[prev_start..s].iter().collect::<String>(),
                                ));
                                let c2 = self.user_plain_bigram(&prev_seg, &seg_plain);
                                if c2 > 0.0 {
                                    1.15 * c2.ln_1p()
                                } else {
                                    0.0
                                }
                            } else {
                                0.0
                            };
                            let mut positions = prev.positions.clone();
                            if j < b {
                                positions.push(j - 1);
                            }
                            options.push(Cuts {
                                score: prev.score + span_score + bi_bonus,
                                positions,
                            });
                        }
                    } else {
                        let seg_plain = if !self.user_plain_bigrams.is_empty() {
                            text::strip(&seg)
                        } else {
                            String::new()
                        };
                        for prev in &dp[s] {
                            let prev_start = if prev.positions.len() >= 2 {
                                prev.positions[prev.positions.len() - 2] + 1
                            } else {
                                a
                            };
                            let prev_seg =
                                text::lower(&raw_chars[prev_start..s].iter().collect::<String>());
                            let (cost, keep_scale) =
                                self.token_cost(&seg, is_end, run_len, &prev_seg, next_k);
                            let bi_bonus = if !seg_plain.is_empty() {
                                let c2 =
                                    self.user_plain_bigram(&text::strip(&prev_seg), &seg_plain);
                                if c2 > 0.0 {
                                    1.15 * c2.ln_1p()
                                } else {
                                    0.0
                                }
                            } else {
                                0.0
                            };
                            let score = keep_scale * raw_keep + cut_term + cost + bi_bonus;
                            let mut positions = prev.positions.clone();
                            if j < b {
                                positions.push(j - 1);
                            }
                            options.push(Cuts {
                                score: prev.score + score,
                                positions,
                            });
                        }
                    }
                }
                options.sort_by(|x, y| y.score.total_cmp(&x.score));
                options.truncate(beam_width);
                dp[j] = options;
            }
            if !dp[b].is_empty() {
                let mut merged = Vec::new();
                for prev in &beam {
                    for run in &dp[b] {
                        let mut labels = prev.labels.clone();
                        labels[a..b - 1].fill(false);
                        for &p in &run.positions {
                            labels[p] = true;
                        }
                        merged.push(Labels {
                            score: prev.score + run.score,
                            labels,
                        });
                    }
                }
                merged.sort_by(|x, y| y.score.total_cmp(&x.score));
                merged.truncate(beam_width);
                beam = merged;
            }
            a = b;
        }
        let mut ranked: Vec<Scored> = Vec::new();
        for item in beam {
            let mut seg = String::new();
            for (i, &c) in raw_chars[..n].iter().enumerate() {
                seg.push(c);
                if item.labels[i] && i + 1 < n {
                    seg.push(' ');
                }
            }
            seg.extend(raw_chars[n..].iter());
            if let Some(old) = ranked.iter_mut().find(|x| x.text == seg) {
                old.score = old.score.max(item.score);
            } else {
                ranked.push(Scored {
                    score: item.score,
                    text: seg,
                });
            }
        }
        ranked.sort_by(|x, y| y.score.total_cmp(&x.score));
        ranked.truncate(top_k);
        Ok(ranked)
    }

    fn segment_span_quick(&mut self, span: &str) -> Result<String> {
        if span.is_empty() {
            return Ok(String::new());
        }
        let items = self.raw_segmentations("", span, 1)?;
        Ok(items
            .into_iter()
            .next()
            .map_or_else(|| span.to_string(), |x| x.text))
    }

    fn inject_structural_segmentations(
        &mut self,
        raw: &str,
        base_items: &[Scored],
    ) -> Result<Vec<Scored>> {
        let raw_chars: Vec<char> = raw.chars().collect();
        if self.lexicon.is_empty() || raw_chars.len() < 4 || !raw_chars.iter().all(|&c| text::alpha(c)) {
            return Ok(Vec::new());
        }
        let raw_low = text::lower(raw);
        let raw_low_chars: Vec<char> = raw_low.chars().collect();
        if raw_low_chars.len() != raw_chars.len() {
            return Ok(Vec::new());
        }
        let s0 = base_items.first().map_or(0.0, |x| x.score);
        let mut extra = Vec::new();

        // 1. Loanword Re-Gluing
        for item in base_items.iter().take(3) {
            let ws = text::words(&item.text);
            if ws.len() < 2 {
                continue;
            }
            let mut changed = false;
            let mut merged_ws: Vec<String> = Vec::new();
            let mut i = 0;
            while i < ws.len() {
                if i + 1 < ws.len() {
                    let comb_raw = format!("{}{}", ws[i], ws[i + 1]);
                    let comb = text::lower(&comb_raw);
                    let comb_len = comb.chars().count();
                    let match_for = self.foreign_lexicon.contains(&comb)
                        || (i + 1 == ws.len() - 1
                            && comb_len >= 4
                            && self.foreign_prefixes.contains(&comb))
                        || (comb_len >= 4
                            && ASCII_LOWER_BYTES.iter().any(|&b| {
                                self.foreign_lexicon.contains(&format!("{comb}{}", b as char))
                            }));
                    if match_for {
                        merged_ws.push(comb_raw);
                        changed = true;
                        i += 2;
                        continue;
                    }
                }
                merged_ws.push(ws[i].to_string());
                i += 1;
            }
            if changed {
                extra.push(Scored {
                    score: (item.score + 0.8).max(s0 - 1.5),
                    text: merged_ws.join(" "),
                });
            }
        }

        // 2. Corpus-attested post-nominal designator `<stem> <d>` (standalone 2-token & multi-word tail) and repeated-stem symmetry
        let has_attested_designator = |stem_low: &str, d_low: char| -> bool {
            if stem_low.chars().count() < 2 || !d_low.is_ascii_lowercase() {
                return false;
            }
            let ds = d_low.to_string();
            if self.user_plain_bigram(stem_low, &ds) >= 0.25 {
                return true;
            }
            if self.count(stem_low) < 150 {
                return false;
            }
            let Some(colloc) = &self.collocations else {
                return false;
            };
            if colloc.plain_designator_head(stem_low, 0.85).is_some() {
                return true;
            }
            colloc
                .plain_candidates(stem_low, &ds)
                .iter()
                .any(|(_, _, pmi_v, _)| *pmi_v >= 2.5)
        };

        let n_chars = raw_chars.len();
        if n_chars >= 3 {
            let stem_2: String = raw_low_chars[..n_chars - 1].iter().collect();
            let d_ch = raw_low_chars[n_chars - 1];
            if has_attested_designator(&stem_2, d_ch) {
                let left_p: String = raw_chars[..n_chars - 1].iter().collect();
                let right_p: String = raw_chars[n_chars - 1..].iter().collect();
                extra.push(Scored {
                    score: s0 - 1.2,
                    text: format!("{left_p} {right_p}"),
                });
            }

            // Multi-word tail re-splitting (`di vao con ga` -> `di vao cong a`, `vao phongb` -> `vao phong b`)
            for item_b in base_items.iter().take(2) {
                let ws_b = text::words(&item_b.text);
                if ws_b.len() >= 2 {
                    let last_w = ws_b[ws_b.len() - 1];
                    let last_chars: Vec<char> = last_w.chars().collect();
                    let last_low = text::lower(last_w);
                    let last_low_chars: Vec<char> = last_low.chars().collect();
                    if last_low_chars.len() >= 3
                        && last_low_chars.len() == last_chars.len()
                        && last_low_chars.iter().all(|&c| text::alpha(c))
                    {
                        let st_tail: String =
                            last_low_chars[..last_low_chars.len() - 1].iter().collect();
                        let d_tail = last_low_chars[last_low_chars.len() - 1];
                        if has_attested_designator(&st_tail, d_tail) {
                            let h_raw: String =
                                last_chars[..last_chars.len() - 1].iter().collect();
                            let d_raw: String =
                                last_chars[last_chars.len() - 1..].iter().collect();
                            let mut parts: Vec<String> = ws_b[..ws_b.len() - 1]
                                .iter()
                                .map(|s| (*s).to_string())
                                .collect();
                            parts.push(h_raw);
                            parts.push(d_raw);
                            extra.push(Scored {
                                score: (item_b.score - 1.1).max(s0 - 1.5),
                                text: parts.join(" "),
                            });
                        }
                    }
                    if last_chars.len() >= 2 {
                        let comb_raw = format!("{}{}", ws_b[ws_b.len() - 2], last_w);
                        let comb_chars: Vec<char> = comb_raw.chars().collect();
                        let comb_low = text::lower(&comb_raw);
                        let comb_low_chars: Vec<char> = comb_low.chars().collect();
                        if (3..=8).contains(&comb_low_chars.len())
                            && comb_low_chars.len() == comb_chars.len()
                            && comb_low_chars.iter().all(|&c| text::alpha(c))
                        {
                            let st_comb: String =
                                comb_low_chars[..comb_low_chars.len() - 1].iter().collect();
                            let d_comb = comb_low_chars[comb_low_chars.len() - 1];
                            if text::strict_vn_ascii(&st_comb)
                                && has_attested_designator(&st_comb, d_comb)
                            {
                                let h_raw: String =
                                    comb_chars[..comb_chars.len() - 1].iter().collect();
                                let d_raw: String =
                                    comb_chars[comb_chars.len() - 1..].iter().collect();
                                let mut parts: Vec<String> = ws_b[..ws_b.len() - 2]
                                    .iter()
                                    .map(|s| (*s).to_string())
                                    .collect();
                                parts.push(h_raw);
                                parts.push(d_raw);
                                extra.push(Scored {
                                    score: (item_b.score - 1.1).max(s0 - 1.5),
                                    text: parts.join(" "),
                                });
                            }
                        }
                    }
                }
            }

            if (6..=48).contains(&n_chars) {
                let mut occ_map: HashMap<String, Vec<usize>> = HashMap::new();
                for pos in 0..(n_chars - 2) {
                    let max_h = 7.min(n_chars - pos - 1);
                    for hlen in 2..=max_h {
                        if !raw_low_chars[pos + hlen].is_ascii_lowercase() {
                            continue;
                        }
                        let st: String = raw_low_chars[pos..pos + hlen].iter().collect();
                        if text::has_vowel(&st)
                            && text::single_vowel_cluster(&st)
                            && self.count(&st) >= 200
                        {
                            occ_map.entry(st).or_default().push(pos);
                        }
                    }
                }
                let mut repeated_stems: Vec<String> = occ_map
                    .iter()
                    .filter(|(_, positions)| positions.len() >= 2)
                    .map(|(st, _)| st.clone())
                    .collect();
                repeated_stems.sort_by(|a, b| {
                    b.chars()
                        .count()
                        .cmp(&a.chars().count())
                        .then_with(|| a.cmp(b))
                });

                let mut found_parallel = false;
                for st in repeated_stems {
                    let hlen = st.chars().count();
                    let occ = occ_map[&st].clone();
                    for idx1 in 0..occ.len() {
                        for idx2 in (idx1 + 1)..occ.len() {
                            let (i1, i2) = (occ[idx1], occ[idx2]);
                            if i1 + hlen + 1 > i2 {
                                continue;
                            }
                            let d1 = raw_low_chars[i1 + hlen];
                            let d2 = raw_low_chars[i2 + hlen];
                            if d1 == d2 {
                                continue;
                            }
                            let st_d1 = format!("{st}{d1}");
                            let st_d2 = format!("{st}{d2}");
                            if text::strict_vn_ascii(&st_d1)
                                && self.count(&st_d1) >= 500
                                && text::strict_vn_ascii(&st_d2)
                                && self.count(&st_d2) >= 500
                                && (d2 as u32) != (d1 as u32) + 1
                            {
                                continue;
                            }
                            let left_raw: String = raw_chars[..i1].iter().collect();
                            let mid_raw: String =
                                raw_chars[i1 + hlen + 1..i2].iter().collect();
                            let right_raw: String = raw_chars[i2 + hlen + 1..].iter().collect();
                            let left_seg = self.segment_span_quick(&left_raw)?;
                            let mid_seg = self.segment_span_quick(&mid_raw)?;
                            let right_seg = self.segment_span_quick(&right_raw)?;

                            let mid_first = text::words(&mid_seg)
                                .first()
                                .map(|s| text::lower(s))
                                .unwrap_or_default();
                            let right_first = text::words(&right_seg)
                                .first()
                                .map(|s| text::lower(s))
                                .unwrap_or_default();
                            if !mid_first.is_empty() {
                                let joined = format!("{d1}{mid_first}");
                                if text::strict_vn_ascii(&joined) && self.count(&joined) >= 500 {
                                    continue;
                                }
                            }
                            if !right_first.is_empty() {
                                let joined = format!("{d2}{right_first}");
                                if text::strict_vn_ascii(&joined) && self.count(&joined) >= 500 {
                                    continue;
                                }
                            }
                            let h1: String = raw_chars[i1..i1 + hlen].iter().collect();
                            let l1: String =
                                raw_chars[i1 + hlen..i1 + hlen + 1].iter().collect();
                            let h2: String = raw_chars[i2..i2 + hlen].iter().collect();
                            let l2: String =
                                raw_chars[i2 + hlen..i2 + hlen + 1].iter().collect();
                            let parts: Vec<&str> = [
                                left_seg.as_str(),
                                h1.as_str(),
                                l1.as_str(),
                                mid_seg.as_str(),
                                h2.as_str(),
                                l2.as_str(),
                                right_seg.as_str(),
                            ]
                            .into_iter()
                            .filter(|p| !p.is_empty())
                            .collect();
                            let par_seg = parts.join(" ");
                            if self.plausible(&par_seg) {
                                let bonus = if (d2 as u32) == (d1 as u32) + 1 {
                                    0.6
                                } else {
                                    0.0
                                };
                                extra.push(Scored {
                                    score: s0 - 1.4 + bonus,
                                    text: par_seg,
                                });
                                found_parallel = true;
                                break;
                            }
                        }
                        if found_parallel {
                            break;
                        }
                    }
                    if found_parallel {
                        break;
                    }
                }
            }
        }

        // 3. Twin-letter Geminate Boundary Elision
        let mut geminate_injected = 0usize;
        for p in 4..n_chars.min(15) {
            let left_for: String = raw_low_chars[..p].iter().collect();
            let c = raw_low_chars[p - 1];
            let next_ch = raw_low_chars[p];
            if self.foreign_lexicon.contains(&left_for)
                && c.is_ascii_lowercase()
                && !"aeiouy".contains(c)
                && "aeiouy".contains(next_ch)
            {
                let tail_span: String = raw_chars[p - 1..].iter().collect();
                let rest_seg = self.segment_span_quick(&tail_span)?;
                let first_vn = text::words(&rest_seg)
                    .first()
                    .map(|s| text::lower(s))
                    .unwrap_or_default();
                if first_vn.chars().count() >= 2
                    && text::strict_vn_ascii(&first_vn)
                    && self.count(&first_vn) >= 1000
                {
                    let head_raw: String = raw_chars[..p].iter().collect();
                    extra.push(Scored {
                        score: s0 - 0.3,
                        text: format!("{head_raw} {rest_seg}"),
                    });
                    geminate_injected += 1;
                    break;
                }
            }
        }
        let strict_clean = |seg_txt: &str| -> bool {
            let low = text::lower(seg_txt);
            let ws: Vec<&str> = text::words(&low)
                .into_iter()
                .filter(|w| w.chars().all(text::alpha))
                .collect();
            !ws.is_empty()
                && ws.iter().all(|&w| {
                    let wlen = w.chars().count();
                    (ws.len() == 1 && wlen == 1 && text::vowel(w))
                        || (self.foreign_lexicon.contains(w) && self.count(w) >= 1500)
                        || (!text::is_onset_digraph(w)
                            && !text::has_vowel(w)
                            && (2..=6).contains(&wlen)
                            && text::is_vn_consonant_only(w)
                            && self.count(w) >= 100)
                        || ((wlen >= 2 || ws.len() == 1)
                            && text::has_vowel(w)
                            && (text::strict_vn_ascii(w) || self.vn_non_strict.contains(w))
                            && self.count(w) >= 150)
                })
        };
        let has_clean_exact = base_items
            .first()
            .is_some_and(|item| strict_clean(&item.text));
        if !has_clean_exact && geminate_injected == 0 && (4..=24).contains(&n_chars) {
            for p in 2..(n_chars - 1) {
                let c = raw_low_chars[p];
                if !c.is_ascii_lowercase() || "aeiouy".contains(c) {
                    continue;
                }
                let mut left_w: String = raw_low_chars[..p].iter().collect();
                left_w.push(c);
                if text::strict_vn_ascii(&left_w) && self.count(&left_w) >= 500 {
                    let tail_span: String = raw_chars[p..].iter().collect();
                    let rest_seg = self.segment_span_quick(&tail_span)?;
                    if self.plausible(&rest_seg) {
                        let mut head_raw: String = raw_chars[..p].iter().collect();
                        head_raw.push(raw_chars[p]);
                        extra.push(Scored {
                            score: s0 - 1.2,
                            text: format!("{head_raw} {rest_seg}"),
                        });
                        break;
                    }
                }
            }
        }
        Ok(extra)
    }

    fn align_pinned_segmentation(raw: &str, cand_low: &str) -> Option<String> {
        let raw_chars: Vec<char> = raw.chars().collect();
        let plain_words: Vec<String> = text::words(cand_low).into_iter().map(text::strip).collect();
        if plain_words.is_empty() {
            return None;
        }
        let total_plain: usize = plain_words.iter().map(|w| w.chars().count()).sum();
        if total_plain == raw_chars.len() {
            let mut pos = 0usize;
            let mut pieces = Vec::with_capacity(plain_words.len());
            for pw in &plain_words {
                let len = pw.chars().count();
                let seg: String = raw_chars[pos..pos + len].iter().collect();
                if text::lower(&text::strip(&seg)) != *pw {
                    return None;
                }
                pieces.push(seg);
                pos += len;
            }
            return Some(pieces.join(" "));
        }
        let raw_plain = text::lower(&text::strip(raw));
        if crate::history::is_geminate_elision(&raw_plain, cand_low) {
            let mut out = plain_words.join(" ");
            if raw_chars.first().is_some_and(|c| c.is_uppercase()) {
                let mut cs = out.chars();
                if let Some(first) = cs.next() {
                    out = first.to_uppercase().collect::<String>() + cs.as_str();
                }
            }
            return Some(out);
        }
        None
    }

    fn project_pinned_case(raw: &str, cand_low: &str) -> String {
        let raw_chars: Vec<char> = raw.chars().collect();
        let cand_words = text::words(cand_low);
        if cand_words.is_empty() {
            return String::new();
        }
        let total_chars: usize = cand_words.iter().map(|w| w.chars().count()).sum();
        if total_chars == raw_chars.len() {
            let mut pos = 0usize;
            let mut projected = Vec::with_capacity(cand_words.len());
            for cw in cand_words {
                let mut w_out = String::new();
                for cc in cw.chars() {
                    if raw_chars[pos].is_uppercase() {
                        w_out.extend(cc.to_uppercase());
                    } else {
                        w_out.push(cc);
                    }
                    pos += 1;
                }
                projected.push(w_out);
            }
            return projected.join(" ");
        }
        let joined = cand_words.join(" ");
        if raw_chars.first().is_some_and(|c| c.is_uppercase()) {
            let mut cs = joined.chars();
            if let Some(first) = cs.next() {
                return first.to_uppercase().collect::<String>() + cs.as_str();
            }
        }
        joined
    }

    fn propose_segmentations(
        &mut self,
        context: &str,
        raw: &str,
        pinned: &[String],
    ) -> Result<Vec<Scored>> {
        let items = self.raw_segmentations(context, raw, 16)?;
        if items.is_empty() {
            return Ok(vec![Scored {
                score: 0.0,
                text: raw.to_string(),
            }]);
        }
        let s0 = items[0].score;
        let raw_len = raw.chars().count();
        let prune_gap = (4.2 + 0.08 * (raw_len.saturating_sub(10) as f64)).min(7.0);
        let base_cap = if raw_len >= 28 { 2 } else { 4 };
        let total_seg_cap = if raw_len >= 28 { 4 } else { 6 };
        let mut kept = vec![items[0].clone()];
        let mut seen = HashSet::new();
        seen.insert(items[0].text.clone());
        let mut pinned_added = 0usize;
        for p_cand in pinned {
            if let Some(p_seg) = Self::align_pinned_segmentation(raw, p_cand) {
                if seen.insert(p_seg.clone()) {
                    kept.push(Scored {
                        score: s0,
                        text: p_seg,
                    });
                    pinned_added += 1;
                }
            }
        }
        for item in items.iter().skip(1) {
            if (s0 - item.score) > prune_gap {
                continue;
            }
            if self.is_code_switched_plausible(&item.text) {
                if seen.insert(item.text.clone()) {
                    kept.push(item.clone());
                    if kept.len() >= base_cap + pinned_added {
                        break;
                    }
                }
            }
        }
        let max_total = total_seg_cap.max(kept.len());
        for inj in self.inject_structural_segmentations(raw, &items)? {
            if seen.insert(inj.text.clone()) {
                kept.push(inj);
                if kept.len() >= max_total {
                    break;
                }
            }
        }
        Ok(kept)
    }

    fn tag_rich_batch(&mut self, texts: &[String]) -> Result<Vec<TagRichRow>> {
        let out_dim = self.tag_out_dim;
        let (raw_rows, _) = self.tagger.run_batch(texts, out_dim, self.batch_infer)?;
        let r_dim = self.sf_rank;
        let has_up = self.upper_head;
        let mut out = Vec::with_capacity(texts.len());
        for (idx, raw) in raw_rows.into_iter().enumerate() {
            let l = raw.len() / out_dim;
            let mut lp = vec![f32::NEG_INFINITY; l * 30];
            let mut g_u = (r_dim > 0).then(|| vec![0.0_f32; l * r_dim]);
            let mut g_v = (r_dim > 0).then(|| vec![0.0_f32; l * r_dim]);
            let mut p_up = has_up.then(|| vec![0.0_f32; l]);
            for (i, c) in texts[idx].chars().take(l).enumerate() {
                let row = &raw[i * out_dim..(i + 1) * out_dim];
                let valid = text::valid(c);
                let maximum = valid
                    .iter()
                    .map(|&lab| row[lab])
                    .fold(f32::NEG_INFINITY, f32::max);
                let sum: f32 = valid.iter().map(|&lab| (row[lab] - maximum).exp()).sum();
                let denom = sum.ln();
                let lp_dst = &mut lp[i * 30..(i + 1) * 30];
                for lab in valid {
                    lp_dst[lab] = (row[lab] - maximum) - denom;
                }
                if let (Some(gu_dst), Some(gv_dst)) = (&mut g_u, &mut g_v) {
                    gu_dst[i * r_dim..(i + 1) * r_dim]
                        .copy_from_slice(&row[30..30 + r_dim]);
                    gv_dst[i * r_dim..(i + 1) * r_dim]
                        .copy_from_slice(&row[30 + r_dim..30 + 2 * r_dim]);
                }
                if let Some(pu_dst) = &mut p_up {
                    let z = row[30 + 2 * r_dim].clamp(-30.0, 30.0);
                    pu_dst[i] = 1.0 / (1.0 + (-z).exp());
                }
            }
            out.push(TagRichRow { lp, g_u, g_v, p_up });
        }
        Ok(out)
    }

    fn crf_candidates(
        chars: &[char],
        forms: &[Syllable],
        lp: &[f32],
        tag_pos: &[usize],
        transitions: &[[f32; 30]; 30],
    ) -> Vec<Scored> {
        let adj_pairs: Vec<usize> = (0..chars.len().saturating_sub(1))
            .filter(|&i| text::taggable(chars[i]) && text::taggable(chars[i + 1]))
            .collect();
        let mut mass_lp = 0.0_f64;
        for &pos in tag_pos {
            let mut seen = [false; 30];
            let mut pos_mass = 0.0_f64;
            for f in forms {
                let lab = f.labels[pos];
                if !seen[lab] {
                    seen[lab] = true;
                    pos_mass += (lp[pos * 30 + lab] as f64).exp().max(1e-12);
                }
            }
            mass_lp += pos_mass.clamp(1e-12, 1.0).ln();
        }
        let mut raw_scores = Vec::with_capacity(forms.len());
        let mut m_max = f64::NEG_INFINITY;
        for f in forms {
            let mut sc: f64 = tag_pos.iter().map(|&i| lp[i * 30 + f.labels[i]] as f64).sum();
            sc += adj_pairs
                .iter()
                .map(|&i| transitions[f.labels[i]][f.labels[i + 1]] as f64)
                .sum::<f64>();
            m_max = m_max.max(sc);
            raw_scores.push(sc);
        }
        let log_z = m_max
            + raw_scores
                .iter()
                .map(|&s| (s - m_max).exp())
                .sum::<f64>()
                .max(1e-12)
                .ln();
        forms
            .iter()
            .zip(raw_scores)
            .map(|(f, raw_sc)| {
                let txt: String = chars
                    .iter()
                    .zip(&f.labels)
                    .map(|(&c, &l)| {
                        if text::taggable(c) {
                            text::apply(c, l)
                        } else {
                            c.to_string()
                        }
                    })
                    .collect();
                Scored {
                    score: (raw_sc - log_z) + mass_lp + 0.03 * f.prior,
                    text: txt,
                }
            })
            .collect()
    }

    fn raked_candidates(
        chars: &[char],
        forms: &[Syllable],
        lp: &[f32],
        tag_pos: &[usize],
    ) -> Vec<Scored> {
        let mut q: Vec<f64> = forms.iter().map(|f| f.share.powf(0.12)).collect();
        let z0 = q.iter().sum::<f64>().max(1e-12);
        for x in &mut q {
            *x /= z0;
        }
        let mut target_m: Vec<[f64; 30]> = Vec::with_capacity(tag_pos.len());
        let mut mass_lp = 0.0_f64;
        for &pos in tag_pos {
            let mut seen = [false; 30];
            let mut probs = [0.0_f64; 30];
            let mut pos_mass = 0.0_f64;
            for f in forms {
                let lab = f.labels[pos];
                if !seen[lab] {
                    seen[lab] = true;
                    let p = (lp[pos * 30 + lab] as f64).exp().max(1e-12);
                    probs[lab] = p;
                    pos_mass += p;
                }
            }
            mass_lp += pos_mass.clamp(1e-12, 1.0).ln();
            let inv = 1.0 / pos_mass.max(1e-12);
            for p in &mut probs {
                *p *= inv;
            }
            target_m.push(probs);
        }
        for _ in 0..3 {
            for (ti, &pos) in tag_pos.iter().enumerate() {
                let mut sums = [0.0_f64; 30];
                for (wi, f) in forms.iter().enumerate() {
                    sums[f.labels[pos]] += q[wi];
                }
                let tm = &target_m[ti];
                for (wi, f) in forms.iter().enumerate() {
                    let lab = f.labels[pos];
                    if sums[lab] > 1e-12 {
                        q[wi] *= tm[lab] / sums[lab];
                    }
                }
            }
            let z = q.iter().sum::<f64>().max(1e-12);
            for x in &mut q {
                *x /= z;
            }
        }
        forms
            .iter()
            .zip(q)
            .map(|(f, prob)| {
                let txt: String = chars
                    .iter()
                    .zip(&f.labels)
                    .map(|(&c, &l)| {
                        if text::taggable(c) {
                            text::apply(c, l)
                        } else {
                            c.to_string()
                        }
                    })
                    .collect();
                Scored {
                    score: prob.max(1e-12).ln() + mass_lp + 0.03 * f.prior,
                    text: txt,
                }
            })
            .collect()
    }

    fn stratify_onset_d(scored: &[Scored], max_cands: usize) -> Vec<Scored> {
        let plain_d: Vec<Scored> = scored
            .iter()
            .filter(|x| x.text.starts_with('d') || x.text.starts_with('D'))
            .cloned()
            .collect();
        let stroke_d: Vec<Scored> = scored
            .iter()
            .filter(|x| x.text.starts_with('đ') || x.text.starts_with('Đ'))
            .cloned()
            .collect();
        if plain_d.is_empty() || stroke_d.is_empty() {
            return scored[..scored.len().min(max_cands)].to_vec();
        }
        let quota = (max_cands / 3)
            .max(2)
            .min(plain_d.len())
            .min(stroke_d.len());
        let top_len = max_cands.min(scored.len());
        let n_plain = scored[..top_len]
            .iter()
            .filter(|x| x.text.starts_with('d') || x.text.starts_with('D'))
            .count();
        let n_stroke = top_len - n_plain;
        if n_plain >= quota && n_stroke >= quota {
            return scored[..top_len].to_vec();
        }
        let mut picked = if n_stroke < quota {
            let mut v = plain_d[..plain_d.len().min(max_cands.saturating_sub(quota))].to_vec();
            v.extend_from_slice(&stroke_d[..quota]);
            v
        } else {
            let mut v = stroke_d[..stroke_d.len().min(max_cands.saturating_sub(quota))].to_vec();
            v.extend_from_slice(&plain_d[..quota]);
            v
        };
        picked.sort_by(|a, b| b.score.total_cmp(&a.score));
        picked.truncate(max_cands);
        picked
    }

    fn stratify_orthographic_families(
        &self,
        scored: &[Scored],
        max_cands: usize,
    ) -> Vec<Scored> {
        if scored.len() <= max_cands {
            return scored.to_vec();
        }
        let best_sc = scored[0].score;
        let mut skel_leaders: Vec<Scored> = Vec::new();
        let mut seen_skels: HashSet<String> = HashSet::new();
        let max_reserved = max_cands.saturating_sub(1).max(2).min(4);
        for item in scored {
            let sk = text::phonemic_skeleton(&item.text);
            if seen_skels.contains(&sk) {
                continue;
            }
            let prior_v = self
                .prior_map
                .get(&text::lower(&item.text))
                .copied()
                .unwrap_or(-7.5);
            if ((best_sc - item.score) <= 8.0 && prior_v >= -5.8)
                || ((best_sc - item.score) <= 18.0 && prior_v >= -4.5)
            {
                seen_skels.insert(sk);
                skel_leaders.push(item.clone());
                if skel_leaders.len() >= max_reserved {
                    break;
                }
            }
        }
        let first_ch = scored[0].text.chars().next().unwrap_or('\0');
        let is_d_family = matches!(first_ch, 'd' | 'D' | 'đ' | 'Đ');
        if seen_skels.len() <= 1 {
            if is_d_family {
                return Self::stratify_onset_d(scored, max_cands);
            }
            return scored[..max_cands].to_vec();
        }
        let mut picked = skel_leaders;
        let mut picked_words: HashSet<String> = picked.iter().map(|s| s.text.clone()).collect();
        if is_d_family {
            for is_stroke in [false, true] {
                let matches_branch = |s: &str| -> bool {
                    s.chars().next().is_some_and(|c| {
                        if is_stroke {
                            matches!(c, 'đ' | 'Đ')
                        } else {
                            matches!(c, 'd' | 'D')
                        }
                    })
                };
                let mut branch_cnt = picked.iter().filter(|x| matches_branch(&x.text)).count();
                if branch_cnt < 2 {
                    for item in scored {
                        if picked.len() >= max_cands {
                            break;
                        }
                        let prior_b = self
                            .prior_map
                            .get(&text::lower(&item.text))
                            .copied()
                            .unwrap_or(-7.5);
                        if matches_branch(&item.text)
                            && !picked_words.contains(&item.text)
                            && ((best_sc - item.score) <= 9.5
                                || ((best_sc - item.score) <= 18.0 && prior_b >= -4.5))
                        {
                            picked_words.insert(item.text.clone());
                            picked.push(item.clone());
                            branch_cnt += 1;
                            if branch_cnt >= 2 {
                                break;
                            }
                        }
                    }
                }
            }
        }
        for item in scored {
            if picked.len() >= max_cands {
                break;
            }
            if picked_words.insert(item.text.clone()) {
                picked.push(item.clone());
            }
        }
        picked.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.text.cmp(&b.text)));
        picked.truncate(max_cands);
        picked
    }

    fn word_candidates(
        &self,
        word: &str,
        lp: &[f32],
        max_cands: usize,
        forced_forms: &HashSet<String>,
    ) -> Vec<Scored> {
        let chars: Vec<char> = word.chars().collect();
        let low = text::lower(word);
        if let Some(forms) = self.syllables.get(&low) {
            let tag_pos: Vec<usize> = chars
                .iter()
                .enumerate()
                .filter_map(|(i, &c)| text::taggable(c).then_some(i))
                .collect();
            let mut scored = if forms.len() > 1 && tag_pos.len() >= 2 {
                if let Some(tr) = &self.transitions {
                    Self::crf_candidates(&chars, forms, lp, &tag_pos, tr)
                } else {
                    Self::raked_candidates(&chars, forms, lp, &tag_pos)
                }
            } else {
                let prior_w = if chars.len() >= 2 && !text::has_vowel(&low) {
                    0.35
                } else {
                    0.03
                };
                let mut v = Vec::with_capacity(forms.len());
                for form in forms {
                    let mut score = 0.0;
                    let mut txt = String::new();
                    for (i, (&c, &l)) in chars.iter().zip(&form.labels).enumerate() {
                        if text::taggable(c) {
                            score += lp[i * 30 + l] as f64;
                            txt.push_str(&text::apply(c, l));
                        } else {
                            txt.push(c);
                        }
                    }
                    v.push(Scored {
                        score: score + prior_w * form.prior,
                        text: txt,
                    });
                }
                v
            };
            scored.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.text.cmp(&b.text)));
            let mut base_out = if max_cands >= 4 {
                self.stratify_orthographic_families(&scored, max_cands)
            } else {
                scored[..scored.len().min(max_cands)].to_vec()
            };
            if !forced_forms.is_empty() && scored.len() > base_out.len() {
                let best_sc = scored[0].score;
                let mut have: HashSet<String> =
                    base_out.iter().map(|s| text::lower(&s.text)).collect();
                let mut added = 0usize;
                for item in &scored {
                    let w_low = text::lower(&item.text);
                    if forced_forms.contains(&w_low)
                        && !have.contains(&w_low)
                        && (best_sc - item.score) <= 16.0
                    {
                        have.insert(w_low);
                        base_out.push(item.clone());
                        added += 1;
                        if added >= 4 {
                            break;
                        }
                    }
                }
            }
            return base_out;
        }

        if low.len() >= 4
            && low.bytes().all(|b| b.is_ascii_alphabetic())
            && !text::strict_vn_ascii(&low)
        {
            return vec![Scored {
                score: -0.15,
                text: word.to_string(),
            }];
        }

        let mut beam = vec![Scored {
            score: 0.0,
            text: String::new(),
        }];
        for (i, &c) in chars.iter().enumerate() {
            if !text::taggable(c) {
                for item in &mut beam {
                    item.text.push(c);
                }
                continue;
            }
            let mut valid = text::valid(c);
            valid.sort_by(|&a, &b| lp[i * 30 + b].total_cmp(&lp[i * 30 + a]));
            valid.truncate(4);
            let mut next = Vec::new();
            for prev in &beam {
                for &l in &valid {
                    next.push(Scored {
                        score: prev.score + lp[i * 30 + l] as f64,
                        text: prev.text.clone() + &text::apply(c, l),
                    });
                }
            }
            best(&mut next, (2 * max_cands).max(8), true);
            beam = next;
        }
        let valid_ortho: Vec<Scored> = beam
            .iter()
            .filter(|x| !text::stacked(&x.text) && text::valid_syllable(&x.text))
            .cloned()
            .collect();
        let mut pool = if !valid_ortho.is_empty() {
            valid_ortho
        } else {
            let clean: Vec<Scored> = beam
                .iter()
                .filter(|x| !text::stacked(&x.text))
                .cloned()
                .collect();
            if !clean.is_empty() {
                clean
            } else {
                beam
            }
        };
        pool.truncate(max_cands);
        pool
    }

    fn is_ascii_locked_token(&self, piece_low: &str) -> bool {
        if self.user_lexicon.contains(piece_low) || piece_low.chars().count() <= 1 {
            return false;
        }
        if self.syllables.contains_key(piece_low) {
            return false;
        }
        if text::strict_vn_ascii(piece_low) {
            return false;
        }
        true
    }

    fn decode(
        &self,
        seg: &str,
        rich: &TagRichRow,
        start: usize,
        budget: usize,
        per_word: usize,
        prev_ctx_word: &str,
    ) -> Vec<Decoded> {
        let chars: Vec<char> = seg.chars().collect();
        let n = (rich.lp.len() / 30).saturating_sub(start).min(chars.len());
        let beam_width = (2 * budget).max(28);

        let mut pieces: Vec<(String, bool, usize, usize)> = Vec::new();
        let mut pos = 0;
        while pos < n {
            let is_ascii_alpha = chars[pos].is_ascii_alphabetic();
            let mut end = pos + 1;
            while end < n && chars[end].is_ascii_alphabetic() == is_ascii_alpha {
                end += 1;
            }
            let piece: String = chars[pos..end].iter().collect();
            let is_alpha = text::alpha(chars[pos]);
            pieces.push((piece, is_alpha, pos, end));
            pos = end;
        }
        let alpha_indices: Vec<usize> = pieces
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.1.then_some(i))
            .collect();
        let mut alpha_pos_map = HashMap::with_capacity(alpha_indices.len());
        for (a_idx, &p_idx) in alpha_indices.iter().enumerate() {
            alpha_pos_map.insert(p_idx, a_idx);
        }
        let alpha_lows: Vec<String> = alpha_indices
            .iter()
            .map(|&i| text::lower(&pieces[i].0))
            .collect();
        let mut parallel_label_p_indices = HashSet::new();
        let mut parallel_head_p_indices = HashSet::new();
        let mut parallel_first_heads = HashSet::new();
        let mut parallel_second_heads = HashSet::new();
        if alpha_lows.len() >= 4 {
            for ai in 0..(alpha_lows.len() - 3) {
                let wi = &alpha_lows[ai];
                let ci = &alpha_lows[ai + 1];
                if wi.chars().count() < 2
                    || ci.len() != 1
                    || !ci.as_bytes()[0].is_ascii_lowercase()
                {
                    continue;
                }
                for aj in (ai + 2)..(alpha_lows.len() - 1) {
                    if &alpha_lows[aj] == wi {
                        let cj = &alpha_lows[aj + 1];
                        if cj.len() == 1
                            && cj.as_bytes()[0].is_ascii_lowercase()
                            && cj != ci
                        {
                            parallel_head_p_indices.insert(alpha_indices[ai]);
                            parallel_head_p_indices.insert(alpha_indices[aj]);
                            parallel_first_heads.insert(alpha_indices[ai]);
                            parallel_second_heads.insert(alpha_indices[aj]);
                            parallel_label_p_indices.insert(alpha_indices[ai + 1]);
                            parallel_label_p_indices.insert(alpha_indices[aj + 1]);
                        }
                    }
                }
            }
        }

        let r_dim = self.sf_rank;
        let use_sf = r_dim > 0
            && self.sf_u.is_some()
            && self.sf_v.is_some()
            && rich.g_u.is_some()
            && rich.g_v.is_some()
            && self.sf_scale.abs() > 1e-6;
        let inv_r4 = if r_dim > 0 {
            1.0 / (r_dim as f64).powf(0.25)
        } else {
            1.0
        };
        let prev_ctx_plain = text::strip(&text::lower(prev_ctx_word));

        #[derive(Clone)]
        struct RichWordOpt {
            score: f64,
            text: String,
            u_vec: Option<Vec<f64>>,
            v_vec: Option<Vec<f64>>,
        }

        // Pass 1: Build per-piece candidate lists & SF-CRF vectors
        let mut piece_meta: Vec<(bool, bool, String, Vec<RichWordOpt>)> =
            Vec::with_capacity(pieces.len());
        for (p_idx, (piece, is_alpha, p_start, p_end)) in pieces.iter().enumerate() {
            if !*is_alpha {
                piece_meta.push((false, false, piece.clone(), Vec::new()));
                continue;
            }
            let p_low = text::lower(piece);
            let p_low_len = p_low.chars().count();
            let plen = *p_end - *p_start;
            let ascii_locked = self.is_ascii_locked_token(&p_low);
            let a_idx = alpha_pos_map[&p_idx];
            let prev_plain: &str = if a_idx > 0
                && pieces[alpha_indices[a_idx - 1] + 1..p_idx]
                    .iter()
                    .all(|x| x.0.trim_matches(text::space).is_empty())
            {
                &alpha_lows[a_idx - 1]
            } else {
                &prev_ctx_plain
            };
            let next_plain: &str = if a_idx + 1 < alpha_indices.len()
                && pieces[p_idx + 1..alpha_indices[a_idx + 1]]
                    .iter()
                    .all(|x| x.0.trim_matches(text::space).is_empty())
            {
                &alpha_lows[a_idx + 1]
            } else {
                ""
            };

            let word_opts = if ascii_locked {
                vec![Scored {
                    score: -0.15,
                    text: piece.clone(),
                }]
            } else {
                let mut forced = HashSet::new();
                if p_low_len == 1 {
                    forced.insert(p_low.clone());
                }
                if let Some(colloc) = &self.collocations {
                    if !next_plain.is_empty() {
                        for (u_f, v_f, pmi_v, cnll_v) in
                            colloc.plain_candidates(&p_low, next_plain)
                        {
                            let ks = colloc.lookup_key_stats(u_f, v_f);
                            if (pmi_v >= 1.8 && cnll_v <= 4.8)
                                || ks.is_some_and(|(kp, kc)| kp >= 0.015 && kc >= 12.0)
                            {
                                forced.insert(u_f.to_string());
                            }
                        }
                        if next_plain.len() == 1 && next_plain.as_bytes()[0].is_ascii_lowercase() {
                            if let Some((dh_w, _)) = colloc.plain_designator_head(&p_low, 0.85) {
                                forced.insert(dh_w.to_string());
                            }
                        }
                    }
                    if !prev_plain.is_empty() {
                        for (u_f, v_f, pmi_v, cnll_v) in
                            colloc.plain_candidates(prev_plain, &p_low)
                        {
                            let ks = colloc.lookup_key_stats(u_f, v_f);
                            if (pmi_v >= 1.8 && cnll_v <= 4.8)
                                || ks.is_some_and(|(kp, kc)| kp >= 0.015 && kc >= 12.0)
                            {
                                forced.insert(v_f.to_string());
                            }
                        }
                    }
                }
                if !self.user_bigrams.is_empty() {
                    for ((ub_u, ub_v), &ub_c) in &self.user_bigrams {
                        if ub_c >= 0.5 {
                            let pu_ub = text::strip(ub_u);
                            let pv_ub = text::strip(ub_v);
                            if !next_plain.is_empty() && pu_ub == p_low && pv_ub == next_plain {
                                forced.insert(ub_u.clone());
                            }
                            if !prev_plain.is_empty() && pu_ub == prev_plain && pv_ub == p_low {
                                forced.insert(ub_v.clone());
                            }
                        }
                    }
                }
                let mut opts = self.word_candidates(
                    piece,
                    &rich.lp[(start + *p_start) * 30..(start + *p_end) * 30],
                    per_word,
                    &forced,
                );
                if parallel_label_p_indices.contains(&p_idx) && !opts.is_empty() {
                    let best_wsc = opts[0].score;
                    let lbl_sc = best_wsc - 0.10;
                    let mut saw_plain = false;
                    for item in &mut opts {
                        if text::lower(&item.text) == p_low {
                            item.score = item.score.max(lbl_sc);
                            saw_plain = true;
                        }
                    }
                    if !saw_plain {
                        opts.push(Scored {
                            score: lbl_sc,
                            text: piece.clone(),
                        });
                    }
                    opts.sort_by(|a, b| b.score.total_cmp(&a.score));
                    let plain_only: Vec<Scored> = opts
                        .iter()
                        .filter(|r| text::lower(&r.text) == p_low)
                        .take(1)
                        .cloned()
                        .collect();
                    opts = if !plain_only.is_empty() {
                        plain_only
                    } else {
                        opts.into_iter().take(1).collect()
                    };
                } else if p_low.len() == 1
                    && p_low.as_bytes()[0].is_ascii_lowercase()
                    && prev_plain.chars().count() >= 2
                {
                    let p_up_val = rich
                        .p_up
                        .as_ref()
                        .and_then(|pu| pu.get(start + *p_start).copied())
                        .unwrap_or(0.0) as f64;
                    let has_desig_prev = self
                        .collocations
                        .as_ref()
                        .is_some_and(|c| c.plain_designator_head(prev_plain, 0.85).is_some())
                        || self.user_plain_bigram(prev_plain, &p_low) >= 0.25;
                    if p_up_val >= 0.22 || has_desig_prev {
                        let best_wsc = opts.first().map_or(0.0, |x| x.score);
                        let desig_floor = best_wsc - 0.30 + 1.4 * p_up_val;
                        let mut saw_plain = false;
                        for item in &mut opts {
                            if text::lower(&item.text) == p_low {
                                item.score = item.score.max(desig_floor);
                                saw_plain = true;
                            }
                        }
                        if !saw_plain {
                            opts.push(Scored {
                                score: desig_floor,
                                text: piece.clone(),
                            });
                        }
                        opts.sort_by(|a, b| b.score.total_cmp(&a.score));
                        opts.truncate(per_word.max(4));
                    }
                }
                opts
            };
            let finite_opts: Vec<Scored> = word_opts
                .iter()
                .filter(|wo| wo.score.is_finite())
                .cloned()
                .collect();
            let word_opts = if !finite_opts.is_empty() {
                finite_opts
            } else if let Some(first) = word_opts.first() {
                vec![Scored {
                    score: -1.0e6,
                    text: first.text.clone(),
                }]
            } else {
                vec![Scored {
                    score: -1.0e6,
                    text: piece.clone(),
                }]
            };

            let p_chars = &chars[*p_start..*p_end];
            let t_offs: Vec<usize> = if use_sf && !ascii_locked {
                p_chars
                    .iter()
                    .enumerate()
                    .filter_map(|(off, &c)| text::taggable(c).then_some(off))
                    .collect()
            } else {
                Vec::new()
            };
            let rich_opts = if !t_offs.is_empty() {
                let sf_u = self.sf_u.as_ref().unwrap();
                let sf_v = self.sf_v.as_ref().unwrap();
                let gu_all = rich.g_u.as_ref().unwrap();
                let gv_all = rich.g_v.as_ref().unwrap();
                let scale_w = inv_r4 / (t_offs.len() as f64);
                let mut gu_tanh = vec![0.0_f32; t_offs.len() * r_dim];
                let mut gv_tanh = vec![0.0_f32; t_offs.len() * r_dim];
                for (ti, &off) in t_offs.iter().enumerate() {
                    let g_idx = (start + *p_start + off) * r_dim;
                    for d in 0..r_dim {
                        gu_tanh[ti * r_dim + d] = gu_all[g_idx + d].tanh();
                        gv_tanh[ti * r_dim + d] = gv_all[g_idx + d].tanh();
                    }
                }
                word_opts
                    .into_iter()
                    .map(|wo| {
                        let w_chars: Vec<char> = wo.text.chars().collect();
                        if w_chars.len() == plen {
                            let mut u_vec32 = vec![0.0_f32; r_dim];
                            let mut v_vec32 = vec![0.0_f32; r_dim];
                            for (ti, &off) in t_offs.iter().enumerate() {
                                let lab = text::label(w_chars[off]);
                                let su = &sf_u[lab];
                                let sv = &sf_v[lab];
                                let g_base = ti * r_dim;
                                for d in 0..r_dim {
                                    u_vec32[d] += gu_tanh[g_base + d] * su[d];
                                    v_vec32[d] += gv_tanh[g_base + d] * sv[d];
                                }
                            }
                            let u_vec: Vec<f64> =
                                u_vec32.into_iter().map(|x| (x as f64) * scale_w).collect();
                            let v_vec: Vec<f64> =
                                v_vec32.into_iter().map(|x| (x as f64) * scale_w).collect();
                            RichWordOpt {
                                score: wo.score,
                                text: wo.text,
                                u_vec: Some(u_vec),
                                v_vec: Some(v_vec),
                            }
                        } else {
                            RichWordOpt {
                                score: wo.score,
                                text: wo.text,
                                u_vec: None,
                                v_vec: None,
                            }
                        }
                    })
                    .collect()
            } else {
                word_opts
                    .into_iter()
                    .map(|wo| RichWordOpt {
                        score: wo.score,
                        text: wo.text,
                        u_vec: None,
                        v_vec: None,
                    })
                    .collect()
            };
            piece_meta.push((true, ascii_locked, p_low, rich_opts));
        }

        // Pass 2: Exact SF-CRF Forward-Backward (`delta_log_z_sf`)
        let lse_1d = |arr: &[f64]| -> f64 {
            let m = arr.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if !m.is_finite() {
                return m;
            }
            let s: f64 = arr.iter().map(|&v| (v - m).exp()).sum();
            m + s.max(1e-12).ln()
        };
        let mut delta_log_z_sf = 0.0_f64;
        let alpha_p_indices: Vec<usize> = piece_meta
            .iter()
            .enumerate()
            .filter_map(|(pi, pm)| (pm.0 && !pm.3.is_empty()).then_some(pi))
            .collect();
        let w_n = alpha_p_indices.len();
        let mut conn_w = vec![false; w_n];
        let mut sf_trans_mats: Vec<Option<(usize, usize, Vec<f64>)>> = vec![None; w_n];
        for wi in 1..w_n {
            let p_prev = alpha_p_indices[wi - 1];
            let p_cur = alpha_p_indices[wi];
            conn_w[wi] = pieces[p_prev + 1..p_cur]
                .iter()
                .all(|x| x.0.trim_matches(text::space).is_empty());
            if use_sf && conn_w[wi] {
                let prev_opts = &piece_meta[p_prev].3;
                let cur_opts = &piece_meta[p_cur].3;
                if prev_opts[0].u_vec.is_some() && cur_opts[0].v_vec.is_some() {
                    let rows = prev_opts.len();
                    let cols = cur_opts.len();
                    let mut mat = vec![0.0_f64; rows * cols];
                    for (ri, po) in prev_opts.iter().enumerate() {
                        if let Some(u) = &po.u_vec {
                            for (ci, co) in cur_opts.iter().enumerate() {
                                if let Some(v) = &co.v_vec {
                                    let mut dot = 0.0_f64;
                                    for d in 0..r_dim {
                                        dot += u[d] * v[d];
                                    }
                                    mat[ri * cols + ci] = self.sf_scale * dot;
                                }
                            }
                        }
                    }
                    sf_trans_mats[wi] = Some((rows, cols, mat));
                }
            }
        }

        let mut sf_marginals: HashMap<usize, Vec<f64>> = HashMap::new();
        if use_sf && w_n >= 2 {
            let unaries: Vec<Vec<f64>> = alpha_p_indices
                .iter()
                .map(|&pi| piece_meta[pi].3.iter().map(|o| o.score).collect())
                .collect();
            let log_z_unary: f64 = unaries.iter().map(|u| lse_1d(u)).sum();
            let mut fwd: Vec<Vec<f64>> = unaries.iter().map(|u| vec![0.0; u.len()]).collect();
            fwd[0].clone_from(&unaries[0]);
            for wi in 1..w_n {
                if let Some((rows, cols, mat)) = &sf_trans_mats[wi] {
                    for ci in 0..*cols {
                        let mut m = f64::NEG_INFINITY;
                        for ri in 0..*rows {
                            m = m.max(fwd[wi - 1][ri] + mat[ri * *cols + ci]);
                        }
                        if !m.is_finite() {
                            fwd[wi][ci] = unaries[wi][ci] + m;
                        } else {
                            let mut s = 0.0_f64;
                            for ri in 0..*rows {
                                s += (fwd[wi - 1][ri] + mat[ri * *cols + ci] - m).exp();
                            }
                            fwd[wi][ci] = unaries[wi][ci] + m + s.max(1e-12).ln();
                        }
                    }
                } else {
                    let z_prev = lse_1d(&fwd[wi - 1]);
                    for (ci, &u_val) in unaries[wi].iter().enumerate() {
                        fwd[wi][ci] = u_val + z_prev;
                    }
                }
            }
            let log_z_sf = lse_1d(&fwd[w_n - 1]);
            delta_log_z_sf = if log_z_sf.is_finite() && log_z_unary.is_finite() {
                log_z_sf - log_z_unary
            } else {
                0.0
            };

            let mut bwd: Vec<Vec<f64>> = unaries.iter().map(|u| vec![0.0; u.len()]).collect();
            for wi in (0..w_n - 1).rev() {
                let nxt_term: Vec<f64> = unaries[wi + 1]
                    .iter()
                    .zip(&bwd[wi + 1])
                    .map(|(&u, &b)| u + b)
                    .collect();
                if let Some((rows, cols, mat)) = &sf_trans_mats[wi + 1] {
                    for ri in 0..*rows {
                        let mut m = f64::NEG_INFINITY;
                        for ci in 0..*cols {
                            m = m.max(mat[ri * *cols + ci] + nxt_term[ci]);
                        }
                        if !m.is_finite() {
                            bwd[wi][ri] = m;
                        } else {
                            let mut s = 0.0_f64;
                            for ci in 0..*cols {
                                s += (mat[ri * *cols + ci] + nxt_term[ci] - m).exp();
                            }
                            bwd[wi][ri] = m + s.max(1e-12).ln();
                        }
                    }
                } else {
                    let z_nxt = lse_1d(&nxt_term);
                    bwd[wi].fill(z_nxt);
                }
            }
            if log_z_sf.is_finite() {
                for (wi, &pi) in alpha_p_indices.iter().enumerate() {
                    let margs: Vec<f64> = fwd[wi]
                        .iter()
                        .zip(&bwd[wi])
                        .enumerate()
                        .map(|(ci, (&f, &b))| {
                            let raw_m = f + b - log_z_sf;
                            if raw_m.is_finite() {
                                raw_m
                            } else {
                                unaries[wi][ci]
                            }
                        })
                        .collect();
                    sf_marginals.insert(pi, margs);
                }
            }
        }

        // Pass 2B: Exact O(W * K^2) Joint Max-Marginal Viterbi + Node-Cover Witnesses
        let lam_tag = (self.weights[1] / self.weights[0].max(0.25)).clamp(0.28, 0.65);
        let lam_bi = if self
            .collocations
            .as_ref()
            .is_some_and(|c| !c.token_kn_cont.is_empty())
        {
            0.25
        } else {
            0.0
        };
        let eta_reg = 0.45_f64;
        let ctx_prev_tok = if prev_ctx_word.is_empty() {
            "<bos>".to_string()
        } else {
            text::lower(prev_ctx_word)
        };

        let mut u_joint: Vec<Vec<f64>> = Vec::with_capacity(w_n);
        for (wi, &pi) in alpha_p_indices.iter().enumerate() {
            let (_, a_locked, _, r_opts) = &piece_meta[pi];
            let margs_w = sf_marginals.get(&pi);
            let mut uj_w = Vec::with_capacity(r_opts.len());
            for (m_i, opt) in r_opts.iter().enumerate() {
                let wl = text::lower(&opt.text);
                let bp = if !*a_locked {
                    self.collocations
                        .as_ref()
                        .map_or(0.0, |c| c.word_b_prior(&wl))
                } else {
                    0.0
                };
                let m_shift = if let Some(mg) = margs_w {
                    if mg[m_i].is_finite() && opt.score.is_finite() {
                        0.25 * (mg[m_i] - opt.score)
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                let mut u_val = lam_tag * (opt.score + eta_reg * bp) + m_shift;
                if wi == 0 && lam_bi > 0.0 && !*a_locked && wl.chars().count() >= 2 {
                    if let Some(colloc) = &self.collocations {
                        u_val += 0.35 * lam_bi * colloc.log_p_kn(&ctx_prev_tok, &wl).max(-8.2);
                    }
                }
                uj_w.push(u_val);
            }
            u_joint.push(uj_w);
        }

        let mut t_joint: Vec<Option<(usize, usize, Vec<f64>)>> = vec![None; w_n];
        for wi in 1..w_n {
            if !conn_w[wi] {
                continue;
            }
            let pi_prev = alpha_p_indices[wi - 1];
            let pi_cur = alpha_p_indices[wi];
            let (_, prev_locked, _, prev_opts) = &piece_meta[pi_prev];
            let (_, cur_locked, _, cur_opts) = &piece_meta[pi_cur];
            let rows = prev_opts.len();
            let cols = cur_opts.len();
            let mut mat_w = vec![0.0_f64; rows * cols];
            let sf_tm = sf_trans_mats[wi].as_ref();
            for (r_i, u_opt) in prev_opts.iter().enumerate() {
                let ul = text::lower(&u_opt.text);
                let ul_len = ul.chars().count();
                for (c_i, v_opt) in cur_opts.iter().enumerate() {
                    let vl = text::lower(&v_opt.text);
                    let vl_len = vl.chars().count();
                    let psi_v = sf_tm.map_or(0.0, |(_, c_cnt, m)| m[r_i * *c_cnt + c_i]);
                    let mut edge_v = lam_tag * psi_v;
                    if let Some(colloc) = &self.collocations {
                        if !*cur_locked && !parallel_head_p_indices.contains(&pi_cur) {
                            if let Some((pmi, _)) = colloc.lookup(&ul, &vl) {
                                edge_v += 0.28 * pmi.clamp(0.0, 6.0);
                            } else if vl.len() == 1
                                && vl.as_bytes()[0].is_ascii_lowercase()
                                && colloc.has_designator_head(&ul, 0.85)
                            {
                                edge_v += 1.4;
                            }
                            if lam_bi > 0.0 && !*prev_locked && ul_len >= 2 && vl_len >= 2 {
                                edge_v += lam_bi * colloc.log_p_kn(&ul, &vl).max(-8.2);
                            }
                        }
                    }
                    if !self.user_bigrams.is_empty() {
                        if let Some(&ub_c) = self.user_bigrams.get(&(ul.clone(), vl)) {
                            if ub_c > 0.0 {
                                edge_v += 0.85 * ub_c.ln_1p();
                            }
                        }
                    }
                    mat_w[r_i * cols + c_i] = edge_v;
                }
            }
            t_joint[wi] = Some((rows, cols, mat_w));
        }

        let mut v_bwd: Vec<Vec<f64>> = u_joint.iter().map(|u| vec![0.0; u.len()]).collect();
        let mut bwd_ptr: Vec<Vec<usize>> = u_joint.iter().map(|u| vec![0; u.len()]).collect();
        if w_n >= 2 {
            for wi in (0..w_n - 1).rev() {
                let nxt_u = &u_joint[wi + 1];
                let nxt_b = &v_bwd[wi + 1].clone();
                let nxt_opts = &piece_meta[alpha_p_indices[wi + 1]].3;
                let tj = t_joint[wi + 1].as_ref();
                for r_i in 0..u_joint[wi].len() {
                    let mut best_v = f64::NEG_INFINITY;
                    let mut best_c = 0usize;
                    for c_i in 0..nxt_u.len() {
                        let t_e = tj.map_or(0.0, |(_, cols, m)| m[r_i * *cols + c_i]);
                        let sc_c = t_e + nxt_u[c_i] + nxt_b[c_i];
                        if sc_c > best_v
                            || (sc_c == best_v && nxt_opts[c_i].text < nxt_opts[best_c].text)
                        {
                            best_v = sc_c;
                            best_c = c_i;
                        }
                    }
                    v_bwd[wi][r_i] = if best_v.is_finite() { best_v } else { 0.0 };
                    bwd_ptr[wi][r_i] = best_c;
                }
            }
        }

        let mut witness_hyps: Vec<(f64, f64, f64, String)> = Vec::new();
        if w_n >= 2 && parallel_head_p_indices.is_empty() {
            let mut v_fwd: Vec<Vec<f64>> = u_joint.iter().map(|u| vec![0.0; u.len()]).collect();
            let mut fwd_ptr: Vec<Vec<usize>> = u_joint.iter().map(|u| vec![0; u.len()]).collect();
            v_fwd[0].clone_from(&u_joint[0]);
            for wi in 1..w_n {
                let prev_f = v_fwd[wi - 1].clone();
                let prev_opts = &piece_meta[alpha_p_indices[wi - 1]].3;
                let tj = t_joint[wi].as_ref();
                for c_i in 0..u_joint[wi].len() {
                    let mut best_v = f64::NEG_INFINITY;
                    let mut best_r = 0usize;
                    for (r_i, &pf_val) in prev_f.iter().enumerate() {
                        let t_e = tj.map_or(0.0, |(_, cols, m)| m[r_i * *cols + c_i]);
                        let sc_r = pf_val + t_e;
                        if sc_r > best_v
                            || (sc_r == best_v && prev_opts[r_i].text < prev_opts[best_r].text)
                        {
                            best_v = sc_r;
                            best_r = r_i;
                        }
                    }
                    v_fwd[wi][c_i] =
                        u_joint[wi][c_i] + if best_v.is_finite() { best_v } else { 0.0 };
                    fwd_ptr[wi][c_i] = best_r;
                }
            }

            let m_best = v_fwd[w_n - 1]
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max);
            let mut node_list: Vec<(f64, usize, usize, String, String)> = Vec::new();
            for (wi, &pi) in alpha_p_indices.iter().enumerate() {
                for (c_i, opt) in piece_meta[pi].3.iter().enumerate() {
                    let ms = v_fwd[wi][c_i] + v_bwd[wi][c_i];
                    if (m_best - ms) <= 13.5 {
                        node_list.push((
                            ms,
                            wi,
                            c_i,
                            text::phonemic_skeleton(&opt.text),
                            text::lower(&opt.text),
                        ));
                    }
                }
            }
            node_list.sort_by(|a, b| {
                b.0.total_cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.4.cmp(&b.4))
            });

            let reconstruct = |anchor_wi: usize, anchor_ci: usize| -> (f64, f64, f64, String, Vec<String>) {
                let mut choice = vec![0usize; w_n];
                choice[anchor_wi] = anchor_ci;
                for w_k in (0..anchor_wi).rev() {
                    choice[w_k] = fwd_ptr[w_k + 1][choice[w_k + 1]];
                }
                for w_k in (anchor_wi + 1)..w_n {
                    choice[w_k] = bwd_ptr[w_k - 1][choice[w_k - 1]];
                }
                let mut chain_sc = 0.0_f64;
                let mut tmin_v = 0.0_f64;
                let mut hw_v = false;
                let mut a_cursor = 0usize;
                let mut out_s = String::new();
                let mut alpha_toks: Vec<String> = Vec::with_capacity(w_n);
                for (is_a, a_lock, p_l, r_o) in &piece_meta {
                    if !*is_a {
                        out_s.push_str(p_l);
                        continue;
                    }
                    let c_sel = choice[a_cursor];
                    let opt_sel = &r_o[c_sel];
                    let psi_sel = if a_cursor > 0 {
                        sf_trans_mats[a_cursor].as_ref().map_or(0.0, |(_, cols, m)| {
                            m[choice[a_cursor - 1] * *cols + c_sel]
                        })
                    } else {
                        0.0
                    };
                    let step_s = opt_sel.score + psi_sel;
                    chain_sc += step_s;
                    if !(*a_lock || p_l.chars().count() == 1) {
                        tmin_v = if !hw_v { step_s } else { tmin_v.min(step_s) };
                        hw_v = true;
                    }
                    out_s.push_str(&opt_sel.text);
                    alpha_toks.push(opt_sel.text.clone());
                    a_cursor += 1;
                }
                (
                    v_fwd[anchor_wi][anchor_ci] + v_bwd[anchor_wi][anchor_ci],
                    chain_sc,
                    tmin_v,
                    out_s,
                    alpha_toks,
                )
            };

            let mut covered_skels: HashSet<(usize, String)> = HashSet::new();
            let mut covered_words: HashSet<(usize, String)> = HashSet::new();
            let mut seen_w_txt: HashSet<String> = HashSet::new();
            let b_cover = (beam_width / 4).max(4).min(10);

            for &(_, wi, c_i, ref sk, _) in &node_list {
                if witness_hyps.len() >= b_cover {
                    break;
                }
                if covered_skels.contains(&(wi, sk.clone())) {
                    continue;
                }
                let (pr_w, sc_w, tm_w, tx_w, alpha_toks) = reconstruct(wi, c_i);
                if seen_w_txt.insert(tx_w.clone()) {
                    for (w_k, tok_k) in alpha_toks.iter().enumerate() {
                        covered_skels.insert((w_k, text::phonemic_skeleton(tok_k)));
                        covered_words.insert((w_k, text::lower(tok_k)));
                    }
                    witness_hyps.push((pr_w, sc_w, tm_w, tx_w));
                }
            }
            for &(ms, wi, c_i, _, ref wl) in &node_list {
                if witness_hyps.len() >= b_cover {
                    break;
                }
                if (m_best - ms) > 9.5 || covered_words.contains(&(wi, wl.clone())) {
                    continue;
                }
                let (pr_w, sc_w, tm_w, tx_w, alpha_toks) = reconstruct(wi, c_i);
                if seen_w_txt.insert(tx_w.clone()) {
                    for (w_k, tok_k) in alpha_toks.iter().enumerate() {
                        covered_words.insert((w_k, text::lower(tok_k)));
                    }
                    witness_hyps.push((pr_w, sc_w, tm_w, tx_w));
                }
            }
        }

        // Pass 3: Exact A* Left-to-Right Beam Search (`f_star = g_joint + v_bwd`) with Per-Prefix Fan-Out Capping
        #[derive(Clone)]
        struct BeamHyp {
            fs: f64,
            gj: f64,
            sc: f64,
            tmin: f64,
            plw: String,
            lw: String,
            lc: Option<usize>,
            ph: String,
            hw: bool,
            txt: String,
            p_rank: usize,
        }

        let mut beam = vec![BeamHyp {
            fs: 0.0,
            gj: 0.0,
            sc: 0.0,
            tmin: 0.0,
            plw: String::new(),
            lw: String::new(),
            lc: None,
            ph: String::new(),
            hw: false,
            txt: String::new(),
            p_rank: 0,
        }];
        let max_per_prefix = if w_n == 2 { 4usize } else { 3usize };
        let max_per_interior_bi = 4usize;
        let mut alpha_seen = 0usize;

        for (p_idx, (is_alpha, ascii_locked, p_low, rich_opts)) in piece_meta.iter().enumerate() {
            if !*is_alpha {
                let sep_clean = p_low.trim_matches(text::space).is_empty();
                for item in &mut beam {
                    if !sep_clean {
                        item.plw.clear();
                        item.lw.clear();
                        item.lc = None;
                    }
                    item.txt.push_str(p_low);
                }
                continue;
            }
            let wi = alpha_seen;
            alpha_seen += 1;
            let p_low_len = p_low.chars().count();
            let uj_cur = &u_joint[wi];
            let tj_cur = t_joint[wi].as_ref();
            let vb_cur = &v_bwd[wi];
            let sf_tm_cur = sf_trans_mats[wi].as_ref();
            let mut next_beam = Vec::with_capacity(beam.len() * rich_opts.len());

            for (p_rank, prev) in beam.iter().enumerate() {
                for (m_idx, word) in rich_opts.iter().enumerate() {
                    let w_low = text::lower(&word.text);
                    let psi = match (sf_tm_cur, prev.lc) {
                        (Some((_, cols, m)), Some(lc_i)) => m[lc_i * *cols + m_idx],
                        _ => 0.0,
                    };
                    let t_edge = match (tj_cur, prev.lc) {
                        (Some((_, cols, m)), Some(lc_i)) => m[lc_i * *cols + m_idx],
                        _ => 0.0,
                    };
                    let par_b = if parallel_second_heads.contains(&p_idx)
                        && !prev.ph.is_empty()
                        && w_low == prev.ph
                    {
                        2.5
                    } else {
                        0.0
                    };
                    let new_gj = prev.gj + t_edge + uj_cur[m_idx] + par_b;
                    let f_star = new_gj + vb_cur[m_idx];
                    let new_ph = if parallel_first_heads.contains(&p_idx) && prev.ph.is_empty() {
                        w_low.clone()
                    } else {
                        prev.ph.clone()
                    };
                    let step_sc = word.score + psi;
                    let new_sc = prev.sc + step_sc;
                    let (new_tmin, new_hw) = if *ascii_locked || p_low_len == 1 {
                        (prev.tmin, prev.hw)
                    } else if !prev.hw {
                        (step_sc, true)
                    } else {
                        (prev.tmin.min(step_sc), true)
                    };
                    next_beam.push(BeamHyp {
                        fs: f_star,
                        gj: new_gj,
                        sc: new_sc,
                        tmin: new_tmin,
                        plw: prev.lw.clone(),
                        lw: w_low,
                        lc: Some(m_idx),
                        ph: new_ph,
                        hw: new_hw,
                        txt: prev.txt.clone() + &word.text,
                        p_rank,
                    });
                }
            }

            next_beam.sort_by(|a, b| b.fs.total_cmp(&a.fs).then_with(|| a.txt.cmp(&b.txt)));
            if w_n >= 2
                && wi >= 1
                && next_beam.len() > beam_width
                && rich_opts.len() >= 2
                && !parallel_head_p_indices.contains(&p_idx)
            {
                let mut parent_cnt: HashMap<usize, usize> = HashMap::new();
                let mut bi_cnt: HashMap<(String, String), usize> = HashMap::new();
                let mut kept_b = Vec::with_capacity(beam_width);
                let mut deferred_b = Vec::new();
                let is_interior = wi + 1 < w_n;
                for item in next_beam {
                    if parent_cnt.get(&item.p_rank).copied().unwrap_or(0) >= max_per_prefix {
                        deferred_b.push(item);
                        continue;
                    }
                    if is_interior && !item.plw.is_empty() {
                        let bk = (item.plw.clone(), item.lw.clone());
                        if bi_cnt.get(&bk).copied().unwrap_or(0) >= max_per_interior_bi {
                            deferred_b.push(item);
                            continue;
                        }
                        *bi_cnt.entry(bk).or_default() += 1;
                    }
                    *parent_cnt.entry(item.p_rank).or_default() += 1;
                    kept_b.push(item);
                    if kept_b.len() >= beam_width {
                        break;
                    }
                }
                if kept_b.len() < beam_width && !deferred_b.is_empty() {
                    let need = beam_width - kept_b.len();
                    kept_b.extend(deferred_b.into_iter().take(need));
                }
                beam = kept_b;
            } else {
                next_beam.truncate(beam_width);
                beam = next_beam;
            }
        }

        let overflow: String = chars[n..].iter().collect();
        let mut merged_out: Vec<Decoded> = Vec::with_capacity(budget + 4);
        let mut seen_final: HashSet<String> = HashSet::new();
        if let Some(b0) = beam.first() {
            let c0 = format!("{}{overflow}", b0.txt);
            seen_final.insert(c0.clone());
            merged_out.push(Decoded {
                tag_sum: b0.sc - delta_log_z_sf,
                tag_min: b0.tmin,
                text: c0,
            });
        }
        for (_, sc_w, tm_w, tx_w) in witness_hyps {
            let cw = format!("{tx_w}{overflow}");
            if seen_final.insert(cw.clone()) {
                merged_out.push(Decoded {
                    tag_sum: sc_w - delta_log_z_sf,
                    tag_min: tm_w,
                    text: cw,
                });
            }
        }
        for b_it in beam.into_iter().skip(1) {
            let cb = format!("{}{overflow}", b_it.txt);
            if seen_final.insert(cb.clone()) {
                merged_out.push(Decoded {
                    tag_sum: b_it.sc - delta_log_z_sf,
                    tag_min: b_it.tmin,
                    text: cb,
                });
            }
        }
        merged_out.truncate(budget);
        merged_out
    }

    fn lm_budgets(n_words: usize, k: usize, elastic: bool) -> (usize, usize, usize, usize) {
        if n_words <= 1 {
            if elastic {
                let b = k.max(24).min(32);
                return (b, 8, b, b);
            }
            return ((2 * k).max(12), k.max(4), 12, (3 * k).max(16));
        }
        if n_words <= 4 {
            return (26, 6, 12, 34);
        }
        (26, 5, 11, 34)
    }

    fn lm_id(&self, tok: &str) -> i64 {
        self.lm_vocab.get(tok).copied().unwrap_or(1)
    }

    fn split_trailing_punct(s: &str) -> (String, String) {
        if s.is_empty() {
            return (String::new(), String::new());
        }
        let chars: Vec<char> = s.chars().collect();
        let mut i = chars.len();
        while i > 0 && matches!(chars[i - 1], '?' | '!' | '.' | ',' | ';' | ':') {
            i -= 1;
        }
        if i < chars.len() && chars[..i].iter().any(|&c| text::alpha(c)) {
            (chars[..i].iter().collect(), chars[i..].iter().collect())
        } else {
            (s.to_string(), String::new())
        }
    }

    fn split_neural_context(&self, context: &str) -> (String, String, bool) {
        if context.is_empty() {
            return (String::new(), String::new(), false);
        }
        let chars: Vec<char> = context.chars().collect();
        let trail_sp = if chars.last().copied().is_some_and(text::space) {
            " "
        } else {
            ""
        };
        let near_of = |s: &str| -> String {
            let ws: Vec<&str> = s.split(' ').collect();
            ws[ws.len().saturating_sub(7)..].join(" ")
        };
        let mut last_sent_end: Option<usize> = None;
        let mut idx = 0usize;
        while idx < chars.len() {
            if matches!(chars[idx], '\r' | '\n') {
                let mut j = idx + 1;
                while j < chars.len() && (matches!(chars[j], '\r' | '\n') || text::space(chars[j]))
                {
                    j += 1;
                }
                last_sent_end = Some(j);
                idx = j;
                continue;
            }
            if matches!(chars[idx], '.' | '!' | '?' | '…') {
                let mut j = idx + 1;
                while j < chars.len() && matches!(chars[j], '.' | '!' | '?' | '…') {
                    j += 1;
                }
                if j < chars.len() && (matches!(chars[j], '\r' | '\n') || text::space(chars[j])) {
                    while j < chars.len()
                        && (matches!(chars[j], '\r' | '\n') || text::space(chars[j]))
                    {
                        j += 1;
                    }
                    last_sent_end = Some(j);
                    idx = j;
                    continue;
                }
            }
            idx += 1;
        }
        if let Some(end_c) = last_sent_end {
            let sub: String = chars[end_c..].iter().collect();
            let trimmed = sub.trim_matches(|c| matches!(c, '\r' | '\n') || text::space(c));
            if trimmed.is_empty() {
                return (String::new(), String::new(), false);
            }
            let lm_ctx = format!("{trimmed}{trail_sp}");
            let tag_ctx = near_of(&lm_ctx);
            return (tag_ctx, lm_ctx, false);
        }
        let mut left_clipped = false;
        let mut ctx_work = context.to_string();
        if chars.len() >= 128 && !chars[0].is_uppercase() && !text::space(chars[0]) {
            if let Some(sp_pos) = chars.iter().position(|&c| c == ' ') {
                if sp_pos > 0 && sp_pos < 16 {
                    let first_frag: String = chars[..sp_pos].iter().collect();
                    let frag_plain = text::strip(&text::lower(&first_frag));
                    if !self.lexicon.contains_key(&frag_plain) {
                        left_clipped = true;
                        ctx_work = chars[sp_pos + 1..].iter().collect();
                    }
                }
            }
        }
        let mut lm_ctx = ctx_work
            .trim_matches(|c| matches!(c, '\r' | '\n') || text::space(c))
            .to_string();
        if !lm_ctx.is_empty() && !trail_sp.is_empty() {
            lm_ctx.push(' ');
        }
        let tag_ctx = near_of(&lm_ctx);
        (tag_ctx, lm_ctx, left_clipped)
    }

    fn lm_scores_v8(
        &mut self,
        context: &str,
        candidates: &[String],
        right_punct: &str,
        ctx_left_clipped: bool,
    ) -> Result<Vec<(f64, f64, f64, f64, bool, usize)>> {
        let keep_az = self.lm_preserve_upper_az;
        let all_ctx = text::tokenize_opts(context, keep_az);
        let ctx_count = all_ctx.len();
        let ctx_empty = ctx_count == 0 && !ctx_left_clipped;
        let ctx_truncated = ctx_left_clipped || ctx_count > 12;
        let ctx = if ctx_count > 12 {
            all_ctx[ctx_count - 12..].to_vec()
        } else {
            all_ctx.clone()
        };
        let mid_id = self.lm_mid_id;
        let base_start_id = if ctx_truncated { mid_id } else { 2 };
        let mut ctx_ids = Vec::with_capacity(1 + ctx.len());
        ctx_ids.push(base_start_id);
        ctx_ids.extend(ctx.iter().map(|t| self.lm_id(t)));

        let end_id = if let Some(ch_p) = right_punct.chars().next() {
            self.lm_vocab
                .get(&ch_p.to_string())
                .copied()
                .unwrap_or(3_i64)
        } else {
            3_i64
        };

        struct V8Item {
            orig_idx: usize,
            full: Vec<i64>,
            cand_ids: Vec<i64>,
            cand_raw_toks: Vec<String>,
            unks: usize,
            stub_pen: f64,
        }

        let mut by_start: BTreeMap<usize, Vec<V8Item>> = BTreeMap::new();
        let mut out = vec![(0.0, 0.0, 0.0, -8.0, false, 0usize); candidates.len()];

        for (idx, cand) in candidates.iter().enumerate() {
            let raw_toks = if ctx_count > 0 {
                text::tokenize_opts(&format!("{context} {cand}"), keep_az)
            } else {
                text::tokenize_opts(cand, keep_az)
            };
            let mut cand_raw_toks = if ctx_count > 0 && raw_toks.len() >= ctx_count {
                raw_toks[ctx_count..].to_vec()
            } else if ctx_count > 0 {
                Vec::new()
            } else {
                raw_toks
            };
            let mut toks = cand_raw_toks.clone();
            if keep_az && !toks.is_empty() {
                let mut par_let_idx: HashSet<usize> = HashSet::new();
                if toks.len() >= 4 {
                    for pi in 0..(toks.len() - 3) {
                        if toks[pi].chars().count() >= 2
                            && toks[pi].chars().all(text::alpha)
                            && toks[pi + 1].len() == 1
                            && toks[pi + 1].as_bytes()[0].is_ascii_alphabetic()
                        {
                            for pj in (pi + 2)..(toks.len() - 1) {
                                if text::lower(&toks[pj]) == text::lower(&toks[pi])
                                    && toks[pj + 1].len() == 1
                                    && toks[pj + 1].as_bytes()[0].is_ascii_alphabetic()
                                    && !toks[pj + 1].eq_ignore_ascii_case(&toks[pi + 1])
                                {
                                    par_let_idx.insert(pi + 1);
                                    par_let_idx.insert(pj + 1);
                                }
                            }
                        }
                    }
                }
                for ti in 0..toks.len() {
                    if toks[ti].len() == 1 && toks[ti].as_bytes()[0].is_ascii_lowercase() {
                        let prev_tk = if ti > 0 {
                            toks[ti - 1].clone()
                        } else if let Some(c_last) = all_ctx.last() {
                            c_last.clone()
                        } else {
                            String::new()
                        };
                        if prev_tk.chars().count() >= 2 && prev_tk.chars().all(text::alpha) {
                            let up_tk = toks[ti].to_ascii_uppercase();
                            if self.lm_vocab.contains_key(&up_tk) {
                                let promote = par_let_idx.contains(&ti)
                                    || self.collocations.as_ref().is_some_and(|c| {
                                        c.prefers_upper_designator(&prev_tk, &toks[ti])
                                    });
                                if promote {
                                    toks[ti] = up_tk;
                                }
                            }
                        }
                    }
                }
            }
            let mut stub_pen = 0.0;
            if let Some(last) = (toks.len() >= 2).then(|| toks.last()).flatten() {
                let p_last = text::strip(&text::lower(last));
                let prev_tok = if cand_raw_toks.len() >= 2 {
                    cand_raw_toks[cand_raw_toks.len() - 2].as_str()
                } else if let Some(c_last) = all_ctx.last() {
                    c_last.as_str()
                } else {
                    ""
                };
                if p_last.chars().all(text::alpha) && !text::has_vowel(&p_last) {
                    let prev_plain_stub = text::strip(&text::lower(prev_tok));
                    let is_orphan_stub = if self.is_attested_oov(last)
                        || (p_last.chars().count() == 1
                            && !prev_plain_stub.is_empty()
                            && self.user_plain_bigram(&prev_plain_stub, &p_last) >= 0.25)
                    {
                        false
                    } else if p_last.chars().count() >= 2 {
                        !self.lm_vocab.contains_key(&text::lower(last))
                            && !self.lm_vocab.contains_key(last)
                    } else {
                        let has_colloc = !prev_tok.is_empty()
                            && self.collocations.as_ref().is_some_and(|c| {
                                c.lookup(prev_tok, last).is_some()
                                    || c.has_designator_head(prev_tok, 0.85)
                            });
                        let prev_low = text::lower(prev_tok);
                        let has_parallel = !prev_tok.is_empty()
                            && cand_raw_toks.len() >= 4
                            && (0..cand_raw_toks.len() - 3).any(|i| {
                                text::lower(&cand_raw_toks[i]) == prev_low
                                    && cand_raw_toks[i + 1].chars().count() == 1
                                    && cand_raw_toks[i + 1].chars().all(text::alpha)
                            });
                        !(has_colloc || has_parallel)
                    };
                    if is_orphan_stub {
                        let was_two = cand_raw_toks.len() == 2;
                        let is_coda_split = p_last.chars().count() == 1
                            && !prev_tok.is_empty()
                            && prev_tok.chars().all(text::alpha)
                            && text::strict_vn_ascii(&format!(
                                "{}{}",
                                text::strip(&text::lower(prev_tok)),
                                p_last
                            ));
                        toks.pop();
                        cand_raw_toks.pop();
                        if !toks.is_empty() {
                            stub_pen = if is_coda_split {
                                -9.5
                            } else if was_two {
                                -5.8
                            } else {
                                -2.8
                            };
                        }
                    }
                }
            }
            if toks.is_empty() {
                continue;
            }
            let mut cand_ids: Vec<i64> = toks.iter().map(|t| self.lm_id(t)).collect();
            let prefix = if cand_ids.len() >= self.lm_max_len {
                let keep_n = self.lm_max_len - 1;
                let drop_n = cand_ids.len() - keep_n;
                cand_ids.drain(..drop_n);
                cand_raw_toks.drain(..drop_n);
                vec![if ctx_count > 0 { mid_id } else { 2 }]
            } else if self.lm_max_len - cand_ids.len() == 1 {
                vec![if ctx_count > 0 { mid_id } else { 2 }]
            } else {
                let room = self.lm_max_len - cand_ids.len();
                let n = (ctx_ids.len() - 1).min(room - 1);
                let start_id = if ctx_truncated || n < ctx_ids.len() - 1 {
                    mid_id
                } else {
                    2
                };
                let mut p = Vec::with_capacity(1 + n);
                p.push(start_id);
                p.extend_from_slice(&ctx_ids[ctx_ids.len() - n..]);
                p
            };
            let unks = cand_ids
                .iter()
                .zip(&cand_raw_toks)
                .filter(|(&id, tok)| id == 1 && !self.is_attested_oov(tok))
                .count();
            let start = prefix.len() - 1;
            let mut full = prefix;
            full.extend_from_slice(&cand_ids);
            by_start.entry(start).or_default().push(V8Item {
                orig_idx: idx,
                full,
                cand_ids,
                cand_raw_toks,
                unks,
                stub_pen,
            });
        }

        for (start, items) in by_start {
            let batch = items.len();
            let max_m = items.iter().map(|it| it.cand_ids.len()).max().unwrap_or(0);
            if max_m == 0 {
                continue;
            }
            let seq_max = start + 1 + max_m;
            let tgt_width = max_m + 1;
            let mut ids = Vec::with_capacity(batch * seq_max);
            let mut targets = Vec::with_capacity(batch * tgt_width);
            for it in &items {
                ids.extend_from_slice(&it.full);
                ids.resize(ids.len() + (seq_max - it.full.len()), 3_i64);
                targets.extend_from_slice(&it.cand_ids);
                targets.push(end_id);
                targets.resize(targets.len() + (tgt_width - (it.cand_ids.len() + 1)), 3_i64);
            }
            let positions: Vec<i64> = (start..start + tgt_width).map(|p| p as i64).collect();
            let (lp, batch_ok) = {
                let outputs = self.lm.run(ort::inputs![
                    "ids" => Tensor::from_array(([batch, seq_max], ids))?,
                    "target_positions" => Tensor::from_array(([tgt_width], positions))?,
                    "target_ids" => Tensor::from_array(([batch, tgt_width], targets))?
                ])?;
                let (shape, lp_ref) = outputs["token_lp"].try_extract_tensor::<f32>()?;
                let ok = shape.len() == 2 && shape[0] == batch as i64 && shape[1] == tgt_width as i64;
                (lp_ref.to_vec(), ok)
            };
            ensure!(batch_ok, "unexpected LM output shape");
            for (row_i, it) in items.iter().enumerate() {
                let m = it.cand_ids.len();
                let row_base = row_i * tgt_width;
                let row_lps = &lp[row_base..row_base + m];
                let end_lp = lp[row_base + m] as f64;
                let mut adj: Vec<f64> = row_lps
                    .iter()
                    .zip(&it.cand_ids)
                    .zip(&it.cand_raw_toks)
                    .map(|((&v, &cid), tok)| {
                        if cid == 1 {
                            if self.is_attested_oov(tok) {
                                let t_low = text::lower(tok);
                                let oov_nll = self
                                    .collocations
                                    .as_ref()
                                    .and_then(|c| c.ext_oov_nll(&t_low))
                                    .unwrap_or(12.75);
                                let c1 = self.user_unigram_count(&t_low);
                                let from_ext = (v as f64) - oov_nll;
                                let from_user = -6.2 + 0.85 * c1.ln_1p();
                                from_ext.max(from_user).min(-2.2)
                            } else {
                                ((v as f64) - 3.5).min(-13.5)
                            }
                        } else {
                            v as f64
                        }
                    })
                    .collect();
                let n_tok = it.cand_raw_toks.len();
                if n_tok >= 4 && adj.len() == n_tok {
                    for i in 0..(n_tok - 3) {
                        let wi = &it.cand_raw_toks[i];
                        let ci = &it.cand_raw_toks[i + 1];
                        if wi.chars().count() < 2
                            || ci.len() != 1
                            || !ci.as_bytes()[0].is_ascii_lowercase()
                        {
                            continue;
                        }
                        for j in (i + 2)..(n_tok - 1) {
                            if &it.cand_raw_toks[j] != wi {
                                continue;
                            }
                            let cj = &it.cand_raw_toks[j + 1];
                            if cj.len() == 1
                                && cj.as_bytes()[0].is_ascii_lowercase()
                                && cj != ci
                            {
                                let lbl_floor =
                                    if cj.as_bytes()[0] == ci.as_bytes()[0].wrapping_add(1) {
                                        -3.4
                                    } else {
                                        -4.4
                                    };
                                if adj[i + 1] < lbl_floor {
                                    adj[i + 1] = lbl_floor;
                                }
                                if adj[j + 1] < lbl_floor {
                                    adj[j + 1] = lbl_floor;
                                }
                            }
                        }
                    }
                }
                let total = adj.iter().sum::<f64>() + it.stub_pen;
                if adj.is_empty() {
                    out[it.orig_idx] = (total, 0.0, 0.0, end_lp, false, it.unks);
                    continue;
                }
                let mut l_eff = adj.clone();
                for k in 0..adj.len().saturating_sub(1) {
                    if adj[k + 1] > -5.2 && adj[k + 1] > adj[k] + 3.0 {
                        let avg2 = 0.5 * (adj[k] + adj[k + 1]);
                        if avg2 > l_eff[k] {
                            l_eff[k] = avg2;
                        }
                    }
                    if adj[k + 1] <= -2.2 {
                        continue;
                    }
                    let tight = if let Some(colloc) = &self.collocations {
                        if k + 1 < it.cand_raw_toks.len() {
                            colloc
                                .lookup(&it.cand_raw_toks[k], &it.cand_raw_toks[k + 1])
                                .is_some_and(|(pmi, _)| pmi >= 2.8)
                        } else {
                            adj[k + 1] > -1.2
                        }
                    } else {
                        adj[k + 1] > -1.2
                    };
                    if tight {
                        let avg2 = 0.5 * (adj[k] + adj[k + 1]);
                        if avg2 > l_eff[k] {
                            l_eff[k] = avg2;
                        }
                        if avg2 > l_eff[k + 1] {
                            l_eff[k + 1] = avg2;
                        }
                    }
                }
                if ctx_empty {
                    let lm_init = l_eff[0];
                    if l_eff.len() >= 2 {
                        let tmin = l_eff[1..].iter().copied().fold(f64::INFINITY, f64::min);
                        out[it.orig_idx] = (total, lm_init, tmin, end_lp, true, it.unks);
                    } else {
                        out[it.orig_idx] = (total, lm_init, 0.0, end_lp, false, it.unks);
                    }
                } else {
                    let tmin = l_eff.iter().copied().fold(f64::INFINITY, f64::min);
                    out[it.orig_idx] = (total, 0.0, tmin, end_lp, true, it.unks);
                }
            }
        }
        Ok(out)
    }

    fn prior_and_colloc_stats(&self, cand: &str) -> (f64, f64, f64, f64) {
        let mut words: Vec<String> = Vec::new();
        let mut cur = String::new();
        for ch in cand.chars().chain(std::iter::once(' ')) {
            if text::alpha(ch) {
                cur.push(ch);
            } else if !cur.is_empty() {
                words.push(text::lower(&std::mem::take(&mut cur)));
            }
        }
        if words.is_empty() {
            return (0.0, 0.0, 0.0, 0.0);
        }

        let mut par_bonus = 0.0;
        let mut stem_letters: HashMap<&str, HashSet<&str>> = HashMap::new();
        for i in 0..words.len().saturating_sub(1) {
            if words[i].chars().count() >= 2
                && words[i + 1].len() == 1
                && words[i + 1].as_bytes()[0].is_ascii_lowercase()
            {
                stem_letters
                    .entry(words[i].as_str())
                    .or_default()
                    .insert(words[i + 1].as_str());
            }
        }
        let par_stems: HashSet<&str> = stem_letters
            .into_iter()
            .filter_map(|(st, lets)| (lets.len() >= 2).then_some(st))
            .collect();
        if !par_stems.is_empty() {
            par_bonus = 1.6;
        }

        let epmi_mean = if let Some(colloc) = &self.collocations {
            if words.len() >= 2 {
                let sum: f64 = (0..words.len() - 1)
                    .map(|i| {
                        if i + 2 < words.len()
                            && par_stems.contains(words[i + 1].as_str())
                            && words[i + 2].len() == 1
                            && words[i + 2].as_bytes()[0].is_ascii_lowercase()
                        {
                            return 0.0;
                        }
                        colloc
                            .lookup(&words[i], &words[i + 1])
                            .map_or(0.0, |(pmi, _)| (pmi - 2.5).clamp(0.0, 6.0))
                    })
                    .sum();
                sum / ((words.len() - 1) as f64)
            } else {
                0.0
            }
        } else {
            0.0
        };

        let mut raw_priors: Vec<Option<f64>> = Vec::with_capacity(words.len());
        for (idx, w) in words.iter().enumerate() {
            let p_w = text::strip(w);
            let p_w_len = p_w.chars().count();
            let is_last = idx + 1 == words.len();
            if w.chars().count() <= 1
                || self.foreign_lexicon.contains(&p_w)
                || (self.is_attested_oov(w) && !self.prior_map.contains_key(w))
                || (is_last
                    && words.len() >= 2
                    && ((p_w_len <= 3 && !text::has_vowel(&p_w))
                        || self.foreign_prefixes.contains(&p_w)))
            {
                raw_priors.push(None);
            } else if self.is_ascii_locked_token(&p_w) {
                raw_priors.push(Some(-4.5));
            } else {
                let p = self.prior_map.get(w).copied().unwrap_or(-7.5);
                raw_priors.push(Some(p));
            }
        }

        let mut eff_priors = raw_priors.clone();
        if let Some(colloc) = &self.collocations {
            for i in 0..words.len().saturating_sub(1) {
                if let (Some(p_a), Some(p_b)) = (raw_priors[i], raw_priors[i + 1]) {
                    if let Some((pmi, cnll)) = colloc.lookup(&words[i], &words[i + 1]) {
                        if pmi >= 2.8 && cnll <= 2.2 {
                            let amort = (0.5 * (p_a + p_b) + 0.25 * pmi.min(6.0)).min(-0.5);
                            eff_priors[i] = Some(eff_priors[i].unwrap().max(amort));
                            eff_priors[i + 1] = Some(eff_priors[i + 1].unwrap().max(amort));
                        }
                    }
                }
            }
        }

        let valid_raw: Vec<f64> = raw_priors.into_iter().flatten().collect();
        let valid_eff: Vec<f64> = eff_priors.into_iter().flatten().collect();
        if valid_raw.is_empty() {
            return (0.0, 0.0, epmi_mean, par_bonus);
        }
        let p_sum: f64 = valid_raw.into_iter().sum();
        let p_min: f64 = valid_eff.into_iter().fold(f64::INFINITY, f64::min);
        (p_sum, p_min, epmi_mean, par_bonus)
    }

    fn base_score(&self, c: &RichCand) -> f64 {
        let mut total = self.weights[0] * c.lm
            + self.weights[1] * c.tag
            + self.weights[2] * c.boundary
            + self.weights[3] * c.nwords;
        let rr = &self.reranker;
        let epmi_w = if rr.enabled { rr.epmi } else { 0.32 };
        if rr.enabled {
            total += rr.lm_min * c.lm_min
                + 0.06 * c.lm_init
                + rr.tag_min * c.tag_min
                + rr.prior * c.prior
                + rr.prior_min * c.prior_min
                + rr.kp_lp * c.kp_lp
                + rr.b_prior * c.b_prior_sum;
        }
        total += c.parallel_bonus + epmi_w * c.epmi_mean;
        if c.has_right_punct {
            let w_punct = if rr.enabled { rr.punct } else { 1.0 };
            let safe_end = if c.end_lp.is_finite() { c.end_lp } else { -8.0 };
            total += w_punct * safe_end;
        } else if c.closure_active {
            let w_cl = if rr.enabled { rr.closure } else { 0.18 };
            if w_cl > 0.0 {
                let k_min = c.k_min_words.max(1) as f64;
                let pi_k = 0.35 * (-0.55 * (k_min - 1.0)).exp();
                let safe_end = if c.end_lp.is_finite() { c.end_lp } else { -8.0 };
                let cl_shift = (safe_end - (-2.2)).clamp(-4.0, 4.0);
                total += w_cl * ((1.0 - pi_k) + pi_k * cl_shift.exp()).max(1e-9).ln();
            }
        }
        total
    }

    fn row_score(&self, c: &RichCand) -> f64 {
        self.base_score(c) + c.history
    }

    fn diversify(&self, ranked: Vec<RichCand>, k: usize) -> Vec<RichCand> {
        let max_same_tail = 3usize;
        let penalty = 4.5_f64;
        if k == 0 || ranked.len() <= 1 {
            return ranked;
        }
        let mut chosen: Vec<RichCand> = Vec::with_capacity(ranked.len());
        let mut remaining = ranked;
        let mut onset_tail_counts: HashMap<(char, String), usize> = HashMap::new();
        let mut global_tail_counts: HashMap<String, usize> = HashMap::new();
        let mut onset_counts: HashMap<char, usize> = HashMap::new();
        let mut end2_counts: HashMap<String, usize> = HashMap::new();
        let mut pos_word_counts: HashMap<(usize, String), usize> = HashMap::new();
        let mut seen_segs: HashSet<Vec<String>> = HashSet::new();
        let has_cohesive_alt = remaining.iter().skip(1).any(|r| r.cohesive_alt);

        while !remaining.is_empty() && chosen.len() < k {
            let pick_idx = if chosen.is_empty() {
                0
            } else {
                let mut best_idx = 0usize;
                let mut best_sc = f64::NEG_INFINITY;
                for (idx, row) in remaining.iter().enumerate() {
                    let mut sc = self.row_score(row);
                    let low = text::lower(&row.text);
                    let words = text::words(&low);
                    if words.len() >= 2 {
                        let tail = words[1..].join(" ");
                        let ch0 = words[0].chars().next().unwrap_or('\0');
                        let onset_cls = if matches!(ch0, 'd' | 'đ') { ch0 } else { '\0' };
                        let ex_otail = onset_tail_counts
                            .get(&(onset_cls, tail.clone()))
                            .copied()
                            .unwrap_or(0)
                            .saturating_sub(max_same_tail - 1);
                        let ex_gtail = global_tail_counts
                            .get(&tail)
                            .copied()
                            .unwrap_or(0)
                            .saturating_sub(max_same_tail - 1);
                        let ex_onset = if onset_cls != '\0' {
                            let other = if onset_cls == 'đ' { 'd' } else { 'đ' };
                            if onset_counts.get(&other).copied().unwrap_or(0) == 0 {
                                onset_counts
                                    .get(&onset_cls)
                                    .copied()
                                    .unwrap_or(0)
                                    .saturating_sub(1)
                            } else {
                                0
                            }
                        } else {
                            0
                        };
                        let ex_end2 = if has_cohesive_alt && !row.cohesive_alt {
                            if words.len() >= 3 {
                                let end2 = words[words.len() - 2..].join(" ");
                                end2_counts.get(&end2).copied().unwrap_or(0)
                            } else if words.len() == 2
                                && (pos_word_counts
                                    .get(&(0, words[0].to_string()))
                                    .copied()
                                    .unwrap_or(0)
                                    >= 2
                                    || pos_word_counts
                                        .get(&(1, words[1].to_string()))
                                        .copied()
                                        .unwrap_or(0)
                                        >= 2)
                            {
                                1
                            } else {
                                0
                            }
                        } else {
                            0
                        };
                        let mut novel_gain = 0.0_f64;
                        let inv_sqrt_w = 1.35 / (words.len() as f64).sqrt();
                        for (idx_w, &w_tok) in words.iter().enumerate() {
                            if !pos_word_counts.contains_key(&(idx_w, w_tok.to_string())) {
                                novel_gain += inv_sqrt_w;
                            }
                        }
                        let plain_seg: Vec<String> = words.iter().map(|w| text::strip(w)).collect();
                        if !seen_segs.contains(&plain_seg) {
                            novel_gain += 0.65;
                        }
                        let w_div_scale = self.weights[0].max(1.0);
                        sc += w_div_scale * novel_gain;
                        if row.cohesive_alt && novel_gain > 0.0 {
                            sc += w_div_scale * 2.2;
                        }
                        if ex_otail > 0 || ex_gtail > 0 || ex_onset > 0 || ex_end2 > 0 {
                            sc -= w_div_scale
                                * (penalty * (ex_gtail.max(ex_otail) as f64)
                                    + 2.0 * (ex_onset as f64)
                                    + 3.2 * (ex_end2 as f64));
                        }
                    }
                    if sc > best_sc
                        || (sc == best_sc && row.text < remaining[best_idx].text)
                    {
                        best_sc = sc;
                        best_idx = idx;
                    }
                }
                best_idx
            };
            let picked = remaining.remove(pick_idx);
            let low = text::lower(&picked.text);
            let words = text::words(&low);
            if words.len() >= 2 {
                let tail = words[1..].join(" ");
                let ch0 = words[0].chars().next().unwrap_or('\0');
                let onset_cls = if matches!(ch0, 'd' | 'đ') { ch0 } else { '\0' };
                *onset_tail_counts.entry((onset_cls, tail.clone())).or_default() += 1;
                *global_tail_counts.entry(tail).or_default() += 1;
                if onset_cls != '\0' {
                    *onset_counts.entry(onset_cls).or_default() += 1;
                }
                if words.len() >= 3 {
                    let end2 = words[words.len() - 2..].join(" ");
                    *end2_counts.entry(end2).or_default() += 1;
                }
                for (idx_w, &w_tok) in words.iter().enumerate() {
                    *pos_word_counts.entry((idx_w, w_tok.to_string())).or_default() += 1;
                }
                seen_segs.insert(words.iter().map(|w| text::strip(w)).collect());
            }
            chosen.push(picked);
        }
        chosen.extend(remaining);
        chosen
    }

    fn prune_elastic(
        &self,
        ranked: Vec<RichCand>,
        max_k: usize,
        raw: &str,
        screen: &str,
    ) -> Vec<RichCand> {
        if ranked.is_empty() || max_k == 0 {
            return Vec::new();
        }
        let top = &ranked[0];
        if !top.exact_ok && top.history <= 0.0 {
            return Vec::new();
        }
        let n_top_words = (top.nwords.round() as usize).max(1);
        if raw.chars().count() >= 4
            && top.unk >= n_top_words
            && top.history <= 0.0
            && top.prior_min < -6.5
        {
            return Vec::new();
        }

        let w_scale = self.weights[0].max(1.0);
        if n_top_words == 1 && !top.text.trim_matches(text::space).contains(' ') {
            let single_base = |r: &RichCand| -> f64 {
                self.weights[0] * r.lm + 0.12 * self.weights[1] * r.tag + 0.65 * r.prior
            };
            let single_sc = |r: &RichCand| -> f64 { single_base(r) + r.history };
            let mut single = ranked;
            single.sort_by(|a, b| {
                single_sc(b)
                    .total_cmp(&single_sc(a))
                    .then_with(|| a.text.cmp(&b.text))
            });
            let s_base_best = single
                .iter()
                .map(single_base)
                .fold(f64::NEG_INFINITY, f64::max);
            let s_full_best = single
                .iter()
                .map(|r| self.base_score(r))
                .fold(f64::NEG_INFINITY, f64::max);
            let top_unk = single[0].unk;
            let cap_1 = max_k.min(24);
            let mut kept = vec![single[0].clone()];
            for row in single.into_iter().skip(1) {
                if kept.len() >= cap_1 {
                    break;
                }
                if row.history <= 0.0 {
                    if row.text.trim_matches(text::space).contains(' ') {
                        let r_low = text::lower(&row.text);
                        let rw_sp = text::words(&r_low);
                        let last_sp = rw_sp.last().map(|w| text::strip(w)).unwrap_or_default();
                        let split_cap = if row.has_desig_pair {
                            4.2
                        } else if last_sp.chars().count() == 1 && !text::has_vowel(&last_sp) {
                            2.5
                        } else {
                            5.5
                        };
                        if ((s_full_best - self.base_score(&row)) / w_scale) > split_cap {
                            continue;
                        }
                    } else if ((s_base_best - single_base(&row)) / w_scale) > 11.0 {
                        continue;
                    }
                    if row.unk > top_unk || row.prior_min < -8.8 {
                        continue;
                    }
                }
                kept.push(row);
            }
            if kept.len() == 1
                && kept[0].history <= 0.25
                && !screen.is_empty()
                && kept[0].text.is_ascii()
                && text::lower(&kept[0].text) == text::lower(screen.trim_matches(text::space))
            {
                return Vec::new();
            }
            return kept;
        }

        let base_scores: Vec<f64> = ranked.iter().map(|r| self.base_score(r)).collect();
        let s_best_open = base_scores
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let use_closed_horizon = !top.has_right_punct && top.closure_active;
        let alpha_eos = 0.85 * self.weights[0];
        let closed_scores: Vec<f64> = ranked
            .iter()
            .zip(&base_scores)
            .map(|(r, &sc)| {
                let e_lp = if r.end_lp.is_finite() { r.end_lp } else { -8.0 };
                sc + if use_closed_horizon {
                    alpha_eos * e_lp
                } else {
                    0.0
                }
            })
            .collect();
        let s_best_closed = closed_scores
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);

        let l_words = n_top_words;
        let (cap_n, delta_max, tau, min_share): (usize, f64, f64, f64) = if l_words <= 2 {
            (max_k.min(12), 7.4, 1.9, 0.010)
        } else if l_words == 3 {
            (max_k.min(10), 6.4, 1.65, 0.014)
        } else {
            (
                max_k.min(6),
                (5.8 - 0.30 * ((l_words as f64) - 3.0)).max(4.2),
                1.40,
                0.025,
            )
        };

        let top_end_lp = if top.end_lp.is_finite() {
            top.end_lp
        } else {
            -8.0
        };
        let top_unk = top.unk;
        let top_pmin = top.prior_min;
        let top_tmin = top.lm_min;
        let top_has_trans = top.has_trans;
        let top_low = text::lower(&top.text);
        let top_words: Vec<String> = text::words(&top_low).into_iter().map(str::to_string).collect();
        let top_plain: Vec<String> = top_words.iter().map(|w| text::strip(w)).collect();
        let mut top_bi_set: HashSet<(String, String)> = HashSet::new();
        for w in top_words.windows(2) {
            top_bi_set.insert((w[0].clone(), w[1].clone()));
        }

        type KeptMeta = (
            Vec<String>,
            Vec<String>,
            f64,
            Option<Vec<(f64, f64, f64, bool)>>,
        );
        let mut kept = vec![top.clone()];
        let mut kept_meta: Vec<KeptMeta> = vec![(
            top_words.clone(),
            top_plain.clone(),
            base_scores[0],
            top.bi_stats.clone(),
        )];
        let mut seen_segs_kept: HashSet<Vec<String>> = HashSet::new();
        seen_segs_kept.insert(top_plain.clone());
        let mut z_kept = ((base_scores[0] - s_best_open) / tau).max(-60.0).exp();
        let mut kept_diff_sets: Vec<(Vec<usize>, f64)> = Vec::new();
        let mut cohesive_extra = 0usize;

        for ((row, &sc_base), &sc_closed) in ranked
            .iter()
            .skip(1)
            .zip(base_scores.iter().skip(1))
            .zip(closed_scores.iter().skip(1))
        {
            if kept.len() >= cap_n && cohesive_extra >= 2 {
                break;
            }
            let has_hist = row.history > 0.25;
            let gap_open = (s_best_open - sc_base) / w_scale;
            let r_end_lp = if row.end_lp.is_finite() {
                row.end_lp
            } else {
                -8.0
            };
            let is_complete_utt = (use_closed_horizon
                && ((r_end_lp >= -2.65 && row.lm_min >= -8.8)
                    || (l_words <= 3
                        && r_end_lp >= -1.85
                        && row.lm_min >= -10.6
                        && row.tag >= -2.2 * (l_words as f64))))
                || (top.has_right_punct
                    && ((r_end_lp >= top_end_lp - 0.5 && row.lm_min >= -8.8)
                        || (l_words <= 3
                            && r_end_lp >= top_end_lp - 0.8
                            && row.lm_min >= -10.6
                            && row.tag >= -2.2 * (l_words as f64))));
            let gap = if use_closed_horizon && is_complete_utt {
                gap_open.min(((s_best_closed - sc_closed) / w_scale) + 1.25)
            } else {
                gap_open
            };
            let r_low = text::lower(&row.text);
            let r_words: Vec<String> = text::words(&r_low).into_iter().map(str::to_string).collect();
            let r_plain: Vec<String> = r_words.iter().map(|w| text::strip(w)).collect();
            let same_seg = r_plain == top_plain;
            let mut is_cohesive_mode = false;
            let mut cohesive_pmi = 0.0_f64;

            if !has_hist {
                let mut is_chimera = false;
                for (ref_words, ref_plain, ref_sc, ref_bi) in &kept_meta {
                    if r_plain == *ref_plain
                        && r_words.len() == ref_words.len()
                        && r_words.len() >= 2
                    {
                        let d_pos: Vec<usize> = r_words
                            .iter()
                            .zip(ref_words)
                            .enumerate()
                            .filter_map(|(iw, (wa, wb))| (wa != wb).then_some(iw))
                            .collect();
                        if d_pos.len() == 1 && ((*ref_sc - sc_base) / w_scale) > 0.75 {
                            if let (Some(r_b), Some(rf_b)) = (&row.bi_stats, ref_bi) {
                                let p_mut = d_pos[0];
                                for b_i_opt in [p_mut.checked_sub(1), Some(p_mut)] {
                                    if let Some(b_i) = b_i_opt {
                                        if b_i < r_b.len() && b_i < rf_b.len() {
                                            let (ref_pmi, ref_kp, ref_kc, has_disjoint_mode) =
                                                rf_b[b_i];
                                            let (r_pmi, r_kp, _, _) = r_b[b_i];
                                            if has_disjoint_mode
                                                && ((ref_kp >= 0.08 && ref_kc >= 50.0)
                                                    || ref_pmi >= 3.0)
                                                && r_kp < 0.006
                                                && r_pmi < 1.5
                                                && !is_complete_utt
                                            {
                                                is_chimera = true;
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        if is_chimera {
                            break;
                        }
                    }
                }
                if !is_chimera
                    && same_seg
                    && r_words.len() == 2
                    && row
                        .bi_stats
                        .as_ref()
                        .is_some_and(|rb| !rb.is_empty() && rb[0].0 < 1.2 && rb[0].1 < 0.008)
                {
                    for (wa, pa, sca, _) in &kept_meta {
                        if *pa == r_plain
                            && wa.len() == 2
                            && ((s_best_open - *sca) / w_scale) <= 4.0
                            && wa[0] == r_words[0]
                            && wa[1] != r_words[1]
                        {
                            for (wb, pb, scb, _) in &kept_meta {
                                if *pb == r_plain
                                    && wb.len() == 2
                                    && ((s_best_open - *scb) / w_scale) <= 4.0
                                    && wb[1] == r_words[1]
                                    && wb[0] != wa[0]
                                    && ((sca.min(*scb) - sc_base) / w_scale) > 0.5
                                {
                                    is_chimera = true;
                                    break;
                                }
                            }
                        }
                        if is_chimera {
                            break;
                        }
                    }
                }
                if is_chimera {
                    continue;
                }

                if same_seg && r_words.len() == top_words.len() {
                    let diff_set: HashSet<usize> = r_words
                        .iter()
                        .zip(&top_words)
                        .enumerate()
                        .filter_map(|(iw, (wa, wb))| (wa != wb).then_some(iw))
                        .collect();
                    if is_complete_utt && !diff_set.is_empty() && l_words <= 3 {
                        is_cohesive_mode = true;
                        cohesive_pmi = cohesive_pmi.max(2.0);
                    }
                    if let Some(r_b) = &row.bi_stats {
                        if !diff_set.is_empty() {
                            for (b_i, &(r_pmi, r_kp, r_kc, _)) in r_b.iter().enumerate() {
                                let touches_diff = if diff_set.len() >= 2 {
                                    diff_set.contains(&b_i) && diff_set.contains(&(b_i + 1))
                                } else {
                                    diff_set.contains(&b_i) || diff_set.contains(&(b_i + 1))
                                };
                                if touches_diff
                                    && ((r_kp >= 0.015 && r_kc >= 15.0) || r_pmi >= 2.0)
                                {
                                    is_cohesive_mode = true;
                                    if r_kc >= 25.0 || r_pmi >= 2.4 {
                                        cohesive_pmi = cohesive_pmi.max(r_pmi);
                                    }
                                }
                            }
                        }
                    }
                } else if !same_seg && !seen_segs_kept.contains(&r_plain) {
                    if row.has_desig_pair {
                        is_cohesive_mode = true;
                        cohesive_pmi = cohesive_pmi.max(2.5);
                    } else if row.epmi_mean >= 0.45 {
                        is_cohesive_mode = true;
                        cohesive_pmi = cohesive_pmi.max(row.epmi_mean);
                    }
                    if let Some(r_b) = &row.bi_stats {
                        for (b_i, pair_w) in r_words.windows(2).enumerate() {
                            if !top_bi_set.contains(&(pair_w[0].clone(), pair_w[1].clone()))
                                && b_i < r_b.len()
                            {
                                let (r_pmi, r_kp, r_kc, _) = r_b[b_i];
                                if (r_kp >= 0.02 && r_kc >= 15.0) || r_pmi >= 2.0 {
                                    is_cohesive_mode = true;
                                    if r_kc >= 25.0 || r_pmi >= 2.4 {
                                        cohesive_pmi = cohesive_pmi.max(r_pmi);
                                    }
                                }
                            }
                        }
                    }
                }

                let mut eff_max = delta_max;
                let mut eff_share = min_share;
                if kept.len() >= cap_n && !(l_words <= 3 && is_cohesive_mode) {
                    continue;
                }
                if is_cohesive_mode {
                    eff_max += 2.8 + (1.35 * (cohesive_pmi - 0.5).max(0.0)).min(5.5);
                    eff_share = min_share.min(0.002);
                } else if !same_seg || row.epmi_mean >= 0.8 {
                    eff_max += 1.0;
                } else if l_words >= 4 {
                    eff_max -= 0.7;
                }
                if gap > eff_max {
                    continue;
                }
                let eff_tau = if is_cohesive_mode {
                    tau.max(2.2 + 0.35 * cohesive_pmi.min(4.0))
                } else {
                    tau
                };
                let w_i = (-gap / eff_tau).max(-60.0).exp();
                if (w_i / (z_kept + w_i)) < eff_share {
                    continue;
                }
                if row.unk > top_unk {
                    continue;
                }
                if row.has_trans && top_has_trans {
                    let (theta_abs, delta_rel) = if is_cohesive_mode {
                        (-10.6, 5.2)
                    } else if l_words <= 3 {
                        (-9.0, 3.8)
                    } else {
                        (-8.4, 3.0)
                    };
                    if (row.lm_min < theta_abs && row.lm_min < top_tmin - delta_rel)
                        || (!is_cohesive_mode && row.lm_min < -10.8 && row.lm_min < top_tmin - 1.5)
                    {
                        continue;
                    }
                }
                if !is_cohesive_mode
                    && row.prior_min < -5.8
                    && row.prior_min < (top_pmin - 3.5)
                    && (!row.has_trans || row.lm_min < top_tmin - 2.5)
                {
                    continue;
                }
                if l_words >= 4 && same_seg && r_words.len() == top_words.len() {
                    let diff_pos: Vec<usize> = r_words
                        .iter()
                        .zip(&top_words)
                        .enumerate()
                        .filter_map(|(i, (a, b))| (a != b).then_some(i))
                        .collect();
                    if diff_pos.len() >= 2 && !is_cohesive_mode {
                        let non_adj = diff_pos.windows(2).all(|w| w[1] - w[0] >= 2);
                        if non_adj && gap > 1.8 {
                            let is_cartesian = (0..kept_diff_sets.len()).any(|ia| {
                                ((ia + 1)..kept_diff_sets.len()).any(|ib| {
                                    let (da, ga) = &kept_diff_sets[ia];
                                    let (db, gb) = &kept_diff_sets[ib];
                                    da.iter().all(|x| !db.contains(x))
                                        && {
                                            let mut union = da.clone();
                                            union.extend_from_slice(db);
                                            union.sort_unstable();
                                            union == diff_pos
                                        }
                                        && gap >= (*ga + *gb - 0.5)
                                })
                            });
                            if is_cartesian || gap > 3.2 {
                                continue;
                            }
                        }
                    }
                    kept_diff_sets.push((diff_pos, gap));
                }
                z_kept += w_i;
            }
            let mut accepted = row.clone();
            accepted.cohesive_alt = !has_hist && is_cohesive_mode;
            if kept.len() >= cap_n {
                if let Some(ev_idx) = (1..kept.len()).rev().find(|&ix| {
                    !kept[ix].cohesive_alt
                        && !kept[ix].has_desig_pair
                        && kept[ix].parallel_bonus <= 0.0
                        && kept[ix].history <= 0.25
                }) {
                    kept.remove(ev_idx);
                    kept_meta.remove(ev_idx);
                    cohesive_extra += 1;
                } else {
                    break;
                }
            }
            kept.push(accepted);
            kept_meta.push((r_words, r_plain.clone(), sc_base, row.bi_stats.clone()));
            seen_segs_kept.insert(r_plain);
        }
        kept.truncate(cap_n);
        kept
    }

    fn run_pipeline(
        &mut self,
        context: &str,
        screen: &str,
        raw: &str,
        k: usize,
        elastic: bool,
    ) -> Result<Vec<String>> {
        if k == 0 {
            return Ok(Vec::new());
        }
        ensure!(k <= 40, "native candidate budget exceeds 40");
        text::supported(context)?;
        text::supported(screen)?;
        text::supported(raw)?;
        let raw_in = if raw.is_empty() {
            text::strip(screen)
        } else {
            raw.to_string()
        };
        let raw_full: String = raw_in.chars().filter(|c| !text::space(*c)).collect();
        let (raw_body, raw_punct) = Self::split_trailing_punct(&raw_full);
        let (scr_body, scr_punct) = Self::split_trailing_punct(screen.trim_matches(text::space));
        let right_punct = if !scr_punct.is_empty() {
            scr_punct.clone()
        } else {
            raw_punct
        };
        let raw = if !right_punct.is_empty() {
            raw_body
        } else {
            raw_full
        };
        let eff_screen = if !scr_punct.is_empty() {
            scr_body.as_str()
        } else {
            screen
        };
        if raw.is_empty() {
            return Ok(Vec::new());
        }
        self.last_top = None;
        self.sync_user_vocab();
        let pinned = self
            .history
            .as_ref()
            .and_then(|h| h.pinned_candidates(context, &raw).ok())
            .unwrap_or_default();
        let plain = text::strip(eff_screen);
        if plain != eff_screen
            && !eff_screen.trim_matches(text::space).contains(' ')
            && text::lower(&plain) != text::lower(&raw)
            && self.lexicon.contains_key(&text::lower(&plain))
            && !self.is_attested_plain(&text::lower(&raw))
            && pinned.is_empty()
        {
            return Ok(Vec::new());
        }

        let search_k = if elastic { k.max(16) } else { k };
        let (near, lm_ctx, left_clipped) = self.split_neural_context(context);
        let segs = self.propose_segmentations(&near, &raw, &pinned)?;

        let attested = |seg_txt: &str| -> bool {
            let low = text::lower(seg_txt);
            let ws = text::words(&low);
            !ws.is_empty()
                && ws.iter().all(|&w| {
                    self.is_attested_plain(w)
                        || self.foreign_lexicon.contains(w)
                        || self.count(w) >= 50
                        || (w.chars().count() == 1 && text::vowel(w))
                })
        };
        let exact_ok = segs.iter().any(|s| attested(&s.text));
        let plausible_typing = exact_ok
            || !pinned.is_empty()
            || segs.iter().any(|s| self.passes_elastic_gate(&s.text));
        if elastic && !plausible_typing {
            return Ok(Vec::new());
        }

        let tag_context = if self.tagger.accepts_accents {
            near.clone()
        } else {
            text::strip(&near)
        };
        let start = tag_context.chars().count();
        let prev_ctx_word = if lm_ctx.ends_with(' ') {
            let mut last_alpha = String::new();
            let mut cur_alpha = String::new();
            for ch in lm_ctx.chars().chain(std::iter::once(' ')) {
                if text::alpha(ch) {
                    cur_alpha.push(ch);
                } else if !cur_alpha.is_empty() {
                    last_alpha = std::mem::take(&mut cur_alpha);
                }
            }
            last_alpha
        } else {
            String::new()
        };
        let n_words_est = segs
            .first()
            .map_or(1, |s| text::words(&s.text).len().max(1));
        let k_min_words = segs
            .iter()
            .map(|s| text::words(&s.text).len().max(1))
            .min()
            .unwrap_or(1);
        let single_syl = segs.len() == 1 && n_words_est == 1;
        let (lead_budget, alt_budget, per_word, mut total_cap) = Self::lm_budgets(
            if single_syl { 1 } else { n_words_est.max(2) },
            search_k,
            elastic,
        );

        let has_parallel_labels = |seg_str: &str| -> bool {
            let low = text::lower(seg_str);
            let ws: Vec<&str> = text::words(&low)
                .into_iter()
                .filter(|w| w.chars().all(text::alpha))
                .collect();
            if ws.len() < 4 {
                return false;
            }
            for i in 0..(ws.len() - 3) {
                if ws[i].chars().count() >= 2
                    && ws[i + 1].len() == 1
                    && ws[i + 1].as_bytes()[0].is_ascii_lowercase()
                {
                    for j in (i + 2)..(ws.len() - 1) {
                        if ws[j] == ws[i]
                            && ws[j + 1].len() == 1
                            && ws[j + 1].as_bytes()[0].is_ascii_lowercase()
                            && ws[j + 1] != ws[i + 1]
                        {
                            return true;
                        }
                    }
                }
            }
            false
        };

        let seg_parallel: Vec<bool> = segs.iter().map(|s| has_parallel_labels(&s.text)).collect();
        if seg_parallel.iter().skip(1).any(|&b| b) {
            total_cap = total_cap.max(36);
        }

        let tag_inputs: Vec<String> = segs
            .iter()
            .map(|seg| format!("{tag_context}{}", seg.text))
            .collect();
        let rich_rows = self.tag_rich_batch(&tag_inputs)?;

        let mut seg_decoded: Vec<Vec<(f64, f64, String, f64)>> = Vec::with_capacity(segs.len());
        for ((idx, seg), rich_row) in segs.iter().enumerate().zip(&rich_rows) {
            let budget = if idx == 0 {
                lead_budget
            } else if seg_parallel[idx] {
                alt_budget.max(10)
            } else {
                alt_budget
            };
            let hyps = self.decode(&seg.text, rich_row, start, budget, per_word, &prev_ctx_word);
            seg_decoded.push(
                hyps.into_iter()
                    .map(|h| (h.tag_sum, h.tag_min, h.text, seg.score))
                    .collect(),
            );
        }

        let mut cand_texts: Vec<String> = Vec::with_capacity(total_cap + 8);
        let mut components: Vec<(f64, f64, f64)> = Vec::with_capacity(total_cap + 8);
        let mut cand_idx: HashMap<String, usize> = HashMap::with_capacity(total_cap + 8);

        let upsert = |tag_lp: f64,
                          tag_min: f64,
                          cand: String,
                          bnd_lp: f64,
                          allow_new: bool,
                          cand_texts: &mut Vec<String>,
                          components: &mut Vec<(f64, f64, f64)>,
                          cand_idx: &mut HashMap<String, usize>|
         -> bool {
            if let Some(&i) = cand_idx.get(&cand) {
                if tag_lp + bnd_lp > components[i].0 + components[i].2 {
                    components[i] = (tag_lp, tag_min, bnd_lp);
                }
                false
            } else if allow_new {
                let i = cand_texts.len();
                cand_idx.insert(cand.clone(), i);
                cand_texts.push(cand);
                components.push((tag_lp, tag_min, bnd_lp));
                true
            } else {
                false
            }
        };

        if seg_decoded.len() > 1 {
            let reserved_alt: usize = seg_parallel
                .iter()
                .skip(1)
                .map(|&is_par| if is_par { 8 } else { 4 })
                .sum();
            let lead_first = total_cap.saturating_sub(reserved_alt).max(6);
            for (tag_lp, tag_min, cand, bnd_lp) in
                seg_decoded[0].iter().take(lead_first).cloned()
            {
                upsert(
                    tag_lp,
                    tag_min,
                    cand,
                    bnd_lp,
                    true,
                    &mut cand_texts,
                    &mut components,
                    &mut cand_idx,
                );
            }
            for (alt_list, &is_par) in seg_decoded.iter().skip(1).zip(seg_parallel.iter().skip(1)) {
                let min_keep = if is_par { 8 } else { 3 };
                let mut added_alt = 0usize;
                for (tag_lp, tag_min, cand, bnd_lp) in alt_list.iter().cloned() {
                    let allow = cand_texts.len() < total_cap || added_alt < min_keep;
                    if upsert(
                        tag_lp,
                        tag_min,
                        cand,
                        bnd_lp,
                        allow,
                        &mut cand_texts,
                        &mut components,
                        &mut cand_idx,
                    ) {
                        added_alt += 1;
                    }
                }
            }
            for (tag_lp, tag_min, cand, bnd_lp) in
                seg_decoded[0].iter().skip(lead_first).cloned()
            {
                if cand_texts.len() >= total_cap && !cand_idx.contains_key(&cand) {
                    if cand_texts.len() >= total_cap {
                        break;
                    }
                }
                upsert(
                    tag_lp,
                    tag_min,
                    cand,
                    bnd_lp,
                    cand_texts.len() < total_cap,
                    &mut cand_texts,
                    &mut components,
                    &mut cand_idx,
                );
            }
        } else if let Some(first_list) = seg_decoded.first() {
            for (tag_lp, tag_min, cand, bnd_lp) in first_list.iter().take(total_cap).cloned() {
                upsert(
                    tag_lp,
                    tag_min,
                    cand,
                    bnd_lp,
                    true,
                    &mut cand_texts,
                    &mut components,
                    &mut cand_idx,
                );
            }
        }

        if !pinned.is_empty() {
            let lead_bnd = segs.first().map_or(0.0, |s| s.score);
            for p_cand in &pinned {
                let p_surf = Self::project_pinned_case(&raw, p_cand);
                if p_surf.is_empty() || cand_idx.contains_key(&p_surf) {
                    continue;
                }
                let p_seg = Self::align_pinned_segmentation(&raw, p_cand);
                let (tag_lp, tag_min, bnd_lp) = if let Some((si, seg_item)) = p_seg
                    .as_ref()
                    .and_then(|ps| segs.iter().enumerate().find(|(_, s)| &s.text == ps))
                {
                    let row_lp = &rich_rows[si].lp;
                    let max_pos = row_lp.len() / 30;
                    let mut sum_lp = 0.0_f64;
                    let mut min_w_lp = 0.0_f64;
                    let mut has_w = false;
                    let mut cur_w_lp = 0.0_f64;
                    let mut cur_w_len = 0usize;
                    for (ci, ch) in p_surf.chars().enumerate() {
                        if text::alpha(ch) {
                            cur_w_len += 1;
                            if text::taggable(ch) && start + ci < max_pos {
                                let v = row_lp[(start + ci) * 30 + text::label(ch)] as f64;
                                cur_w_lp += if v.is_finite() { v.max(-12.0) } else { -6.0 };
                            }
                        } else if cur_w_len > 0 {
                            sum_lp += cur_w_lp;
                            if cur_w_len >= 2 {
                                min_w_lp = if has_w { min_w_lp.min(cur_w_lp) } else { cur_w_lp };
                                has_w = true;
                            }
                            cur_w_lp = 0.0;
                            cur_w_len = 0;
                        }
                    }
                    if cur_w_len > 0 {
                        sum_lp += cur_w_lp;
                        if cur_w_len >= 2 {
                            min_w_lp = if has_w { min_w_lp.min(cur_w_lp) } else { cur_w_lp };
                        }
                    }
                    (sum_lp, min_w_lp, seg_item.score)
                } else {
                    let nw = text::words(&p_surf).len().max(1) as f64;
                    (-0.15 * nw, -0.15, lead_bnd - 0.5)
                };
                upsert(
                    tag_lp,
                    tag_min,
                    p_surf,
                    bnd_lp,
                    true,
                    &mut cand_texts,
                    &mut components,
                    &mut cand_idx,
                );
            }
        }

        if cand_texts.is_empty() {
            return Ok(Vec::new());
        }
        let v8_details =
            self.lm_scores_v8(&lm_ctx, &cand_texts, &right_punct, left_clipped)?;
        let bonuses = if let Some(history) = &self.history {
            history.bonuses(context, &raw, &cand_texts)?
        } else {
            vec![0.0; cand_texts.len()]
        };

        let mut rich: Vec<RichCand> = cand_texts
            .into_iter()
            .enumerate()
            .map(|(i, txt)| {
                let (p_sum, p_min, epmi_mean, par_bonus) = self.prior_and_colloc_stats(&txt);
                let c_words = text::words(&txt);
                let mut eff_nwords = c_words.len();
                if eff_nwords >= 2 {
                    let w_last = text::lower(c_words[eff_nwords - 1]);
                    let p_last = text::strip(&w_last);
                    let w_prev = text::lower(c_words[eff_nwords - 2]);
                    if p_last.chars().all(text::alpha)
                        && !text::has_vowel(&p_last)
                        && !self.is_attested_oov(&w_last)
                        && !(p_last.chars().count() == 1
                            && self.user_plain_bigram(&text::strip(&w_prev), &p_last) >= 0.25)
                    {
                        let is_orphan = if p_last.chars().count() >= 2 {
                            !self.lm_vocab.contains_key(&w_last)
                        } else {
                            let has_colloc = self.collocations.as_ref().is_some_and(|c| {
                                c.lookup(&w_prev, &w_last).is_some()
                                    || c.has_designator_head(&w_prev, 0.85)
                            });
                            let has_par = eff_nwords >= 4
                                && (0..eff_nwords - 3).any(|k_i| {
                                    text::lower(c_words[k_i]) == w_prev
                                        && c_words[k_i + 1].chars().count() == 1
                                        && c_words[k_i + 1].chars().all(text::alpha)
                                });
                            !(has_colloc || has_par)
                        };
                        if is_orphan {
                            eff_nwords -= 1;
                        }
                    }
                    for k_w in 1..c_words.len() {
                        if c_words[k_w].chars().count() == 1 && eff_nwords > 1 {
                            let vp_w = text::strip(&text::lower(c_words[k_w]));
                            let up_w = text::strip(&text::lower(c_words[k_w - 1]));
                            if text::vowel(&vp_w)
                                && up_w.chars().all(text::alpha)
                                && {
                                    let joined = format!("{up_w}{vp_w}");
                                    text::strict_vn_ascii(&joined) && self.count(&joined) >= 500
                                }
                                && !self.collocations.as_ref().is_some_and(|c| {
                                    c.has_designator_head(&text::lower(c_words[k_w - 1]), 0.85)
                                })
                            {
                                eff_nwords -= 1;
                            }
                        }
                    }
                }
                let mut bi_stats: Option<Vec<(f64, f64, f64, bool)>> = None;
                let mut has_desig_pair = false;
                let mut kp_lp_sum = 0.0_f64;
                let mut b_prior_sum = 0.0_f64;
                if let Some(colloc) = &self.collocations {
                    for &w_c in &c_words {
                        let wl_c = text::lower(w_c);
                        if wl_c.chars().count() >= 2 && wl_c.chars().all(text::alpha) {
                            b_prior_sum += colloc.word_b_prior(&wl_c);
                        }
                    }
                    if c_words.len() >= 2 {
                        let low_ws: Vec<String> =
                            c_words.iter().map(|w| text::lower(w)).collect();
                        let mut par_s: HashMap<&str, HashSet<&str>> = HashMap::new();
                        for w_pair in low_ws.windows(2) {
                            if w_pair[0].chars().count() >= 2
                                && w_pair[1].len() == 1
                                && w_pair[1].as_bytes()[0].is_ascii_lowercase()
                            {
                                par_s
                                    .entry(w_pair[0].as_str())
                                    .or_default()
                                    .insert(w_pair[1].as_str());
                            }
                        }
                        let par_heads: HashSet<&str> = par_s
                            .into_iter()
                            .filter_map(|(st, ls)| (ls.len() >= 2).then_some(st))
                            .collect();
                        let mut b_vec = Vec::with_capacity(low_ws.len() - 1);
                        for b_i in 0..(low_ws.len() - 1) {
                            let uw = &low_ws[b_i];
                            let vw = &low_ws[b_i + 1];
                            let pu = text::strip(uw);
                            let pv = text::strip(vw);
                            let crosses_par_np = b_i + 2 < low_ws.len()
                                && par_heads.contains(low_ws[b_i + 1].as_str())
                                && low_ws[b_i + 2].len() == 1
                                && low_ws[b_i + 2].as_bytes()[0].is_ascii_lowercase();
                            if crosses_par_np {
                                b_vec.push((0.0, 0.0, 0.0, false));
                                continue;
                            }
                            let mut pmi_b = colloc.lookup(uw, vw).map_or(0.0, |(p, _)| p);
                            let (mut kp_b, kc_b) =
                                if let Some((kp, kc)) = colloc.lookup_key_stats(uw, vw) {
                                    (kp, kc)
                                } else {
                                    (0.0, colloc.plain_pair_count(&pu, &pv))
                                };
                            if uw.chars().count() >= 2
                                && vw.chars().count() >= 2
                                && uw.chars().all(text::alpha)
                                && vw.chars().all(text::alpha)
                            {
                                let p0_u = self.prior_map.get(uw).copied().unwrap_or(-7.5);
                                let p0_v = self.prior_map.get(vw).copied().unwrap_or(-7.5);
                                kp_lp_sum +=
                                    colloc.eb_key_logprob(uw, vw, p0_u, p0_v) - (p0_u + p0_v);
                            }
                            let has_disjoint = colloc
                                .plain_candidates(&pu, &pv)
                                .iter()
                                .any(|&(u_alt, v_alt, pmi_alt, _)| {
                                    u_alt != uw && v_alt != vw && pmi_alt >= 2.2
                                });
                            if uw.chars().count() >= 2
                                && vw.len() == 1
                                && vw.as_bytes()[0].is_ascii_lowercase()
                                && colloc.has_designator_head(uw, 0.85)
                            {
                                has_desig_pair = true;
                                pmi_b = pmi_b.max(2.5);
                                kp_b = kp_b.max(0.05);
                            }
                            b_vec.push((pmi_b, kp_b, kc_b, has_disjoint));
                        }
                        bi_stats = Some(b_vec);
                    }
                }
                let nwords = eff_nwords as f64;
                let (lm_lp, lm_init, lm_tmin, end_lp, has_trans, unk_cnt) = v8_details[i];
                let kp_denom = c_words.len().saturating_sub(1).max(1) as f64;
                RichCand {
                    text: txt,
                    lm: lm_lp,
                    lm_init,
                    lm_min: lm_tmin,
                    end_lp,
                    has_right_punct: !right_punct.is_empty(),
                    closure_active: right_punct.is_empty(),
                    k_min_words,
                    kp_lp: kp_lp_sum / kp_denom,
                    b_prior_sum,
                    has_trans,
                    tag: components[i].0,
                    tag_min: components[i].1,
                    prior: p_sum,
                    prior_min: p_min,
                    epmi_mean,
                    parallel_bonus: par_bonus,
                    boundary: components[i].2,
                    nwords,
                    unk: unk_cnt,
                    history: bonuses[i],
                    exact_ok: plausible_typing,
                    bi_stats,
                    has_desig_pair,
                    cohesive_alt: false,
                }
            })
            .collect();

        rich.sort_by(|a, b| {
            self.row_score(b)
                .total_cmp(&self.row_score(a))
                .then_with(|| a.text.cmp(&b.text))
        });
        let ranked_scores: Vec<(String, f64, f64)> = rich
            .iter()
            .map(|c| (text::lower(&c.text), self.row_score(c), c.history))
            .collect();
        let pinned_lower: Vec<String> = pinned.iter().map(|p| text::lower(p)).collect();
        let top_info = |v: &[RichCand]| -> Option<TopInfo> {
            let first = v.first()?;
            let key = text::lower(&first.text);
            let (_, score, history) = ranked_scores.iter().find(|e| e.0 == key)?.clone();
            let rival = ranked_scores
                .iter()
                .filter(|e| e.0 != key)
                .map(|e| e.1)
                .fold(f64::NEG_INFINITY, f64::max);
            let margin = if rival.is_finite() { score - rival } else { 99.0 };
            let text = if right_punct.is_empty() { first.text.clone() } else { format!("{}{right_punct}", first.text) };
            Some(TopInfo { text, margin, pinned: pinned_lower.contains(&key), history })
        };
        let attach_punct = |v: Vec<RichCand>| -> Vec<String> {
            if right_punct.is_empty() {
                v.into_iter().map(|c| c.text).collect()
            } else {
                v.into_iter()
                    .map(|c| format!("{}{right_punct}", c.text))
                    .collect()
            }
        };
        if elastic {
            rich = self.prune_elastic(rich, k, &raw, eff_screen);
            if rich.len() > 1 {
                let n_w = (rich[0].nwords.round() as usize).max(1);
                if n_w >= 2 {
                    rich = self.diversify(rich, k);
                }
            }
            rich.truncate(k);
            self.last_top = top_info(&rich);
            return Ok(attach_punct(rich));
        }
        if search_k > 3 && rich.len() > 3 {
            rich = self.diversify(rich, search_k);
        }
        rich.truncate(k);
        self.last_top = top_info(&rich);
        Ok(attach_punct(rich))
    }

    /// How sure the last `suggest`/`suggest_elastic` call was of its first candidate; `None`
    /// when it returned nothing.
    pub fn last_top(&self) -> Option<TopInfo> {
        self.last_top.clone()
    }

    pub fn suggest(
        &mut self,
        context: &str,
        screen: &str,
        raw: &str,
        k: usize,
    ) -> Result<Vec<String>> {
        ensure!(k <= 32, "native candidate budget exceeds 32");
        self.run_pipeline(context, screen, raw, k, false)
    }

    pub fn suggest_elastic(
        &mut self,
        context: &str,
        screen: &str,
        raw: &str,
        max_k: usize,
    ) -> Result<Vec<String>> {
        self.run_pipeline(context, screen, raw, max_k.min(40), true)
    }

    pub fn select(&mut self, context: &str, raw: &str, candidate: &str) -> Result<()> {
        self.select_choice(context, raw, candidate, None)
    }

    pub fn select_choice(
        &mut self,
        context: &str,
        raw: &str,
        candidate: &str,
        rejected: Option<&str>,
    ) -> Result<()> {
        match &mut self.history {
            Some(history) => history.record_choice(context, raw, candidate, rejected),
            None => bail!("native personal history is disabled"),
        }
    }

    pub fn commit(&mut self, committed: &str) -> Result<usize> {
        match &mut self.history {
            Some(history) => history.record_commit(committed),
            None => bail!("native personal history is disabled"),
        }
    }

    pub fn record_override(
        &mut self,
        context: &str,
        raw: &str,
        committed: &str,
        rejected: Option<&str>,
    ) -> Result<()> {
        match &mut self.history {
            Some(history) => history.record_override(context, raw, committed, rejected, 1.25),
            None => bail!("native personal history is disabled"),
        }
    }

    pub fn retract_choice(&mut self, context: &str, raw: &str, candidate: &str) -> Result<()> {
        match &mut self.history {
            Some(history) => history.retract_choice(context, raw, candidate),
            None => bail!("native personal history is disabled"),
        }
    }
}

struct UnicodeNormStr;
impl UnicodeNormStr {
    fn nfc_str(s: &str) -> String {
        use unicode_normalization::UnicodeNormalization;
        s.nfc().collect()
    }
}

#[cfg(test)]
mod continual_pipeline_tests {
    use super::*;

    fn build_vmcl_v4(
        vocab: &[String],
        ext: &[(&str, u8)],
        desig: &[(u16, u8, u8)],
        pairs: &[(u16, u16, i16, u8, u8, u8, u8)],
    ) -> Vec<u8> {
        let n_vocab = 5usize + vocab.len();
        let n_all = n_vocab + ext.len();
        let mut sorted = pairs.to_vec();
        sorted.sort_by_key(|p| (p.0, p.1));
        let mut u_offsets = vec![0u32; n_all + 1];
        let mut cur = 0usize;
        for uid in 0..n_all {
            u_offsets[uid] = cur as u32;
            while cur < sorted.len() && sorted[cur].0 as usize == uid {
                cur += 1;
            }
        }
        u_offsets[n_all] = sorted.len() as u32;

        let mut buf = Vec::new();
        buf.extend_from_slice(b"VMCL");
        buf.extend_from_slice(&4u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&fnv1a_vocab_hash(vocab).to_le_bytes());
        buf.extend_from_slice(&(n_vocab as u32).to_le_bytes());
        buf.extend_from_slice(&(desig.len() as u32).to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(ext.len() as u32).to_le_bytes());
        for &(tok, q) in ext {
            let b = tok.as_bytes();
            buf.push(b.len() as u8);
            buf.push(q);
            buf.extend_from_slice(b);
        }
        buf.resize(buf.len() + 6 * n_vocab, 0);
        for &(u, p, r) in desig {
            buf.extend_from_slice(&u.to_le_bytes());
            buf.push(p);
            buf.push(r);
        }
        for off in u_offsets {
            buf.extend_from_slice(&off.to_le_bytes());
        }
        for (_, v, pmi_q, cnll_q, kp_nll_q, kcnt_q, fl) in sorted {
            buf.extend_from_slice(&v.to_le_bytes());
            buf.extend_from_slice(&pmi_q.to_le_bytes());
            buf.extend_from_slice(&[cnll_q, kp_nll_q, kcnt_q, fl]);
        }
        buf
    }

    #[test]
    fn vmcl_v4_loads_extension_oovs_and_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("collocations.bin");
        let vocab = vec!["đi".to_string(), "cổng".to_string(), "a".to_string()];
        // Base IDs: 0..5 specials, 5="đi", 6="cổng", 7="a"; Extension IDs: 8="check", 9="var".
        let raw = build_vmcl_v4(
            &vocab,
            &[("check", 40), ("var", 50)],
            &[(6, 40, 128)],
            &[(6, 7, 896, 20, 40, 80, 0), (8, 9, 1024, 18, 30, 60, 0)],
        );
        std::fs::write(&file, &raw).unwrap();

        let colloc = Collocations::from_file(&file, &vocab).expect("valid VMCL v4 must load");
        assert_eq!(colloc.ext_oov_nll("check"), Some(2.0));
        assert_eq!(colloc.ext_oov_nll("var"), Some(2.5));
        assert!(colloc.has_ext_plain("check") && colloc.has_ext_plain("var"));
        assert_eq!(colloc.lookup("check", "var"), Some((4.0, 0.9)));
        assert!(!colloc.prefers_upper_designator("cổng", "a"));

        // Truncated or mismatched hash returns None cleanly.
        std::fs::write(&file, &raw[..raw.len() - 2]).unwrap();
        assert!(Collocations::from_file(&file, &vocab).is_none());
    }

    #[test]
    fn pinned_segmentation_and_case_projection() {
        assert_eq!(
            Backend::align_pinned_segmentation("Conga", "cổng a").as_deref(),
            Some("Cong a")
        );
        assert_eq!(Backend::project_pinned_case("Conga", "cổng a"), "Cổng a");
        assert_eq!(Backend::project_pinned_case("conga", "cổng a"), "cổng a");
    }
}
