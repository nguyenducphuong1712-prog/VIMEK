//! Repairing slips of the fingers in the keys typed for one word.
//!
//! When a word ends and its keys do not make a valid Vietnamese syllable, the engine may try the
//! keys again with one slip undone: two neighbouring keys swapped (`haongf` → `hoangf`), a key
//! pressed twice (`ddid` → `ddi`), or a key left out (`ngieengs` → `nghieengs`). Only the key
//! sequence is edited; the edited keys are composed by the normal rules, so Telex and VNI work
//! the same way. No word list is needed: the syllable rules decide what is valid.
//!
//! Candidates come in two tiers: a swapped or doubled key, then a key left out, which counts for
//! less. The engine ranks the valid words they give by how common they are (`SyllableCounts`) and
//! takes the first only when it is clearly ahead; otherwise the keys stay as typed. Without counts
//! nothing is repaired, since English (`over`, `notes`) could not be told from a slip.

use crate::InputMethod;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// How often each written syllable occurs, lowercased (`hoàng` → 146999). Optional: with it, a
/// repair picks the most common of the words a slip could have come from, and keys that already
/// spell a common word (`over`, `notes`) are left alone. The AI suggestion bundle ships one
/// (`suggest/models/lm/syllables.json`).
pub struct SyllableCounts {
    counts: HashMap<String, u32>,
}

impl SyllableCounts {
    pub fn from_pairs<I: IntoIterator<Item = (String, u32)>>(pairs: I) -> SyllableCounts {
        let mut counts = HashMap::new();
        for (form, n) in pairs {
            let e = counts.entry(form.to_lowercase()).or_insert(0u32);
            *e = e.saturating_add(n);
        }
        SyllableCounts { counts }
    }

    pub fn len(&self) -> usize {
        self.counts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }

    pub fn get(&self, form: &str) -> u32 {
        self.counts.get(&form.to_lowercase()).copied().unwrap_or(0)
    }
}

impl std::fmt::Debug for SyllableCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SyllableCounts({} forms)", self.counts.len())
    }
}

static INSTALLED: OnceLock<Arc<SyllableCounts>> = OnceLock::new();

/// Makes `counts` available to every engine in the process that has none of its own. Platforms
/// call this once, from any thread, when the table has been read; later calls are ignored.
pub fn install_syllable_counts(counts: Arc<SyllableCounts>) {
    let _ = INSTALLED.set(counts);
}

pub(crate) fn installed() -> Option<Arc<SyllableCounts>> {
    INSTALLED.get().cloned()
}

/// Keys that already spell a word at least this common are not a slip (`over`, `notes`).
pub(crate) const LITERAL_MIN: u32 = 30;
/// A repair must give a word at least this common...
pub(crate) const REPAIR_MIN: u32 = 300;
/// ...at least this many times as common as the next candidate...
pub(crate) const MARGIN: u32 = 3;
/// ...and as common as the keys taken literally, times this.
pub(crate) const OVER_LITERAL: u32 = 20;
/// A key left out is a less likely slip than a swapped or doubled key: its candidates count
/// for this fraction.
pub(crate) const INSERT_DIVISOR: u32 = 20;

/// Words longer than this are not Vietnamese syllables, even with one extra key.
const MAX_KEYS: usize = 11;
/// Shorter key sequences have too little to go on.
const MIN_KEYS: usize = 4;
/// On a touch keyboard short words are worth trying too (`laf` → `là`); the syllable counts
/// keep them honest.
const TOUCH_MIN_KEYS: usize = 3;

fn same(a: char, b: char) -> bool {
    a.eq_ignore_ascii_case(&b)
}

/// Keys that undo themselves when pressed twice (`ass` → `as`, `a11` → `a1`). A doubled one was
/// most likely typed on purpose to get the plain letter, so such words are never repaired:
/// `pass`, `miss` and `off` stay English.
fn toggles(method: InputMethod, c: char) -> bool {
    match method {
        InputMethod::Vni => c.is_ascii_digit(),
        _ => matches!(c.to_ascii_lowercase(), 's' | 'f' | 'r' | 'x' | 'j' | 'z' | 'w'),
    }
}

/// Whether the keys show an intent to type Vietnamese marks, the way people type Telex: the tone
/// key last (`haongf`), a doubled vowel or `d` (`ddid`), or a horn or breve key right after its
/// vowel. With VNI, any digit. Plain letters (`khuan`, abbreviations) and English, where `s`, `r`
/// and `f` sit inside words (`also`, `first`), are left as typed.
pub fn wants_marks(keys: &[char], method: InputMethod) -> bool {
    if method == InputMethod::Vni {
        return keys.iter().any(|c| c.is_ascii_digit());
    }
    let lower: Vec<char> = keys.iter().map(|c| c.to_ascii_lowercase()).collect();
    let n = lower.len();
    let vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
    let tone_last = is_tone_key(lower[n - 1], method) && lower[..n - 1].iter().any(|&c| vowel(c));
    let doubled = lower.iter().enumerate().any(|(i, &c)| matches!(c, 'a' | 'e' | 'o' | 'd') && lower[..i].contains(&c));
    let horn = lower.windows(2).any(|w| matches!(w[0], 'u' | 'o' | 'a') && w[1] == 'w');
    tone_last || doubled || horn
}

fn is_tone_key(c: char, method: InputMethod) -> bool {
    match method {
        InputMethod::Vni => matches!(c, '1'..='5'),
        _ => matches!(c.to_ascii_lowercase(), 's' | 'f' | 'r' | 'x' | 'j'),
    }
}

/// A syllable takes one tone. Once a vowel is typed, every tone key in Telex is a tone, so two of
/// them mean the edit swallowed a letter (`just` → `ujst` → `út`).
pub(crate) fn one_tone(keys: &[char], method: InputMethod) -> bool {
    let vowel = |c: &char| matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
    match keys.iter().position(vowel) {
        Some(v) => keys[v..].iter().filter(|&&c| is_tone_key(c, method)).count() <= 1,
        None => true,
    }
}

fn has_doubled_toggle(keys: &[char], method: InputMethod) -> bool {
    keys.windows(2).any(|w| same(w[0], w[1]) && toggles(method, w[0]))
}

/// Letters a fast typist tends to leave out of a Telex or VNI syllable besides a doubled vowel or
/// `d`: the second letter of `ch gh kh nh ph th ngh`, the `g` of `ng`, the horn key.
fn insertable(method: InputMethod) -> &'static [char] {
    match method {
        InputMethod::Vni => &['h', 'g', 'u', 'i', 'n'],
        _ => &['h', 'g', 'w'],
    }
}

/// QWERTY rows: on a touch screen the key hit by mistake is most often the one beside the
/// intended one, keys being narrow and close together across.
const ROWS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];

/// The keys left and right of `c` on its QWERTY row.
fn row_neighbours(c: char) -> Vec<char> {
    let l = c.to_ascii_lowercase();
    for row in ROWS {
        let keys: Vec<char> = row.chars().collect();
        if let Some(i) = keys.iter().position(|&k| k == l) {
            let mut out = Vec::new();
            if i > 0 {
                out.push(keys[i - 1]);
            }
            if i + 1 < keys.len() {
                out.push(keys[i + 1]);
            }
            return out
                .into_iter()
                .map(|k| if c.is_ascii_uppercase() { k.to_ascii_uppercase() } else { k })
                .collect();
        }
    }
    Vec::new()
}

/// How far each QWERTY row is shifted right, in keys (the rows are staggered).
const ROW_OFFSETS: [f32; 3] = [0.0, 0.5, 1.5];

/// The keys touching `c` on the rows above and below (`o` → `k l`, `k` → `i o m`).
fn column_neighbours(c: char) -> Vec<char> {
    let l = c.to_ascii_lowercase();
    let Some((r, i)) = ROWS.iter().enumerate().find_map(|(r, row)| row.chars().position(|k| k == l).map(|i| (r, i))) else {
        return Vec::new();
    };
    let x = ROW_OFFSETS[r] + i as f32;
    let mut out = Vec::new();
    for other in [r.wrapping_sub(1), r + 1] {
        let Some(row) = ROWS.get(other) else { continue };
        for (j, k) in row.chars().enumerate() {
            if (ROW_OFFSETS[other] + j as f32 - x).abs() < 1.0 {
                out.push(if c.is_ascii_uppercase() { k.to_ascii_uppercase() } else { k });
            }
        }
    }
    out
}

/// Which slips to try.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Slips {
    /// A key left out (tier 2).
    pub insertions: bool,
    /// Touch keyboard: a key replaced by the one beside it on its row, tried with the swapped
    /// and doubled keys, and words of three keys too. Words still need a sign of Vietnamese
    /// marks: without it, 58 of 4,911 common English words changed (`had` → `hà`) and 14 of
    /// 5,934 correctly typed Vietnamese words; with it, 12 and none, for 49.9% of slips fixed
    /// instead of 60.7% (weighted by use).
    pub touch: bool,
    /// Words without any sign of Vietnamese marks (`nma`, `thro`) are tried as well: only for a
    /// caller that weighs them with the words around them.
    pub plain: bool,
    /// Touch keyboard: also the keys above and below (a third tier).
    pub wide: bool,
}

/// Edited key sequences, most likely slip first. Empty when the keys should not be repaired.
pub(crate) fn candidates(keys: &[char], method: InputMethod, slips: Slips) -> Vec<Vec<Vec<char>>> {
    let n = keys.len();
    let min = if slips.touch { TOUCH_MIN_KEYS } else { MIN_KEYS };
    if !(min..=MAX_KEYS).contains(&n) || has_doubled_toggle(keys, method) {
        return Vec::new();
    }
    if keys.iter().any(|c| !c.is_ascii_alphanumeric()) || (!slips.plain && !wants_marks(keys, method)) {
        return Vec::new();
    }

    // Tier 1: two neighbouring keys swapped, or one key pressed twice.
    let mut first = Vec::new();
    for i in 0..n - 1 {
        if !same(keys[i], keys[i + 1]) {
            let mut k = keys.to_vec();
            k.swap(i, i + 1);
            first.push(k);
        }
    }
    for i in 0..n {
        let doubled = (i > 0 && same(keys[i - 1], keys[i])) || (i + 1 < n && same(keys[i + 1], keys[i]));
        if doubled {
            let mut k = keys.to_vec();
            k.remove(i);
            first.push(k);
        }
    }

    if slips.touch {
        for i in 0..n {
            for c in row_neighbours(keys[i]) {
                let mut k = keys.to_vec();
                k[i] = c;
                first.push(k);
            }
        }
    }

    let mut vertical = Vec::new();
    if slips.wide {
        for i in 0..n {
            for c in column_neighbours(keys[i]) {
                let mut k = keys.to_vec();
                k[i] = c;
                vertical.push(k);
            }
        }
    }

    if !slips.insertions {
        return if slips.wide { vec![first, Vec::new(), vertical] } else { vec![first] };
    }

    // Tier 2: one key left out: a doubled vowel or `d` (Telex), or a common second letter.
    let mut second = Vec::new();
    let telex = method != InputMethod::Vni;
    for i in 0..=n {
        let mut letters: Vec<char> = insertable(method).to_vec();
        if telex {
            for j in [i.wrapping_sub(1), i] {
                if let Some(&c) = keys.get(j) {
                    if matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'o' | 'd') {
                        letters.push(c);
                    }
                }
            }
        }
        for c in letters {
            // Keep the case of the neighbours: `NGIEENG` gets an `H`.
            let upper = keys.get(i.wrapping_sub(1)).or(keys.get(i)).is_some_and(|k| k.is_ascii_uppercase());
            let c = if upper { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() };
            let mut k = keys.to_vec();
            k.insert(i, c);
            second.push(k);
        }
    }
    if slips.wide {
        vec![first, second, vertical]
    } else {
        vec![first, second]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn swaps_and_doubles_come_first() {
        let tiers = candidates(&keys("haongf"), InputMethod::Telex, Slips::default());
        assert!(tiers[0].contains(&keys("hoangf")));
        let tiers = candidates(&keys("ddid"), InputMethod::Telex, Slips::default());
        assert!(tiers[0].contains(&keys("did")));
    }

    #[test]
    fn deliberate_undo_and_odd_lengths_are_left_alone() {
        assert!(candidates(&keys("pass"), InputMethod::Telex, Slips { insertions: true, touch: false, plain: false, wide: false }).is_empty());
        assert!(candidates(&keys("a11"), InputMethod::Vni, Slips { insertions: true, touch: false, plain: false, wide: false }).is_empty());
        assert!(candidates(&keys("abs"), InputMethod::Telex, Slips { insertions: true, touch: false, plain: false, wide: false }).is_empty());
        assert!(candidates(&keys("khuan"), InputMethod::Telex, Slips { insertions: true, touch: false, plain: false, wide: false }).is_empty());
        assert!(candidates(&keys("abcdefghijkl"), InputMethod::Telex, Slips { insertions: true, touch: false, plain: false, wide: false }).is_empty());
    }

    #[test]
    fn insertions_keep_case() {
        let tiers = candidates(&keys("NGIEENGS"), InputMethod::Telex, Slips { insertions: true, touch: false, plain: false, wide: false });
        assert!(tiers[1].contains(&keys("NGHIEENGS")));
    }

    #[test]
    fn touch_tries_the_keys_beside() {
        let tiers = candidates(&keys("tpis"), InputMethod::Telex, Slips { insertions: false, touch: true, plain: false, wide: false });
        assert!(tiers[0].contains(&keys("tois")));
        assert_eq!(row_neighbours('a'), vec!['s']);
        assert_eq!(row_neighbours('S'), vec!['A', 'D']);
        assert_eq!(row_neighbours('p'), vec!['o']);
        // Not on a desktop keyboard (three keys, and no key beside).
        assert!(candidates(&keys("tpis"), InputMethod::Telex, Slips::default()).iter().all(|t| !t.contains(&keys("tois"))));
    }

    #[test]
    fn counts_are_case_blind() {
        let c = SyllableCounts::from_pairs([("Hoàng".to_string(), 5), ("hoàng".to_string(), 2)]);
        assert_eq!(c.get("HOÀNG"), 7);
        assert_eq!(c.get("hoang"), 0);
    }
}
