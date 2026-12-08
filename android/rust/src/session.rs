//! One keyboard session: the VIMEK engine plus typo repair that looks at two syllables.
//!
//! When a word ends, every word a single slip could have come from (two keys swapped, a key
//! pressed twice, the key beside the right one, a key left out) is weighed together with the
//! word before it, using syllable counts and the table of syllable pairs. The word before may
//! change too: `con xá` can become `con cá` once `cá` is typed... and `viêtj nma` becomes
//! `việt nam` because `nam` follows `việt` so often. Backspace right after a change puts back what
//! was typed and leaves those words alone from then on.

use crate::lm::Lm;
use std::collections::HashSet;
use vimek_core::{is_syllable, typo_alternatives_with, wants_marks, Engine, Key, Options, Output, SlipKinds};

/// Costs and margins, in natural-log units of probability.
#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    /// A swapped, doubled or neighbouring key.
    pub slip_cost: f32,
    /// A key left out.
    pub missing_cost: f32,
    /// How much better a change must be when the word as typed is not a common syllable.
    pub margin: f32,
    /// ... and when it is one (`real_min` times seen or more): the context must speak clearly.
    pub real_margin: f32,
    pub real_min: u32,
    /// Words typed without any mark are tried too (`nma` → `nam`).
    pub plain: bool,
    /// ... and a plain word that is an English word, or was seen a few times (a name, a foreign
    /// word), needs this margin,
    pub plain_margin: f32,
    /// ... one that is neither a syllable nor an English word this one.
    pub unseen_margin: f32,
    /// Keys above and below count as neighbours too, at this cost.
    pub wide: bool,
    pub wide_cost: f32,
    /// Two slips in one word, at this cost.
    pub double: bool,
    pub double_cost: f32,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning { slip_cost: 3.0, missing_cost: 5.0, margin: 1.0, real_margin: 6.0, real_min: 30, plain: true, plain_margin: 10.0, unseen_margin: 5.0, wide: true, wide_cost: 4.0, double: true, double_cost: 8.0 }
    }
}

/// The last finished word, while the next one may still change it.
#[derive(Clone, Debug)]
struct Slot {
    /// Where the word starts in `tail`.
    start: usize,
    /// What it may be: first as typed (cost 0), then the repairs, with their cost.
    options: Vec<(String, f32)>,
    chosen: usize,
    /// Margin a change of this word must clear.
    margin: f32,
    /// Put back by Backspace: never changed again.
    locked: bool,
}

impl Slot {
    fn text(&self) -> &str {
        &self.options[self.chosen].0
    }
    fn end(&self) -> usize {
        self.start + self.text().chars().count()
    }
}

/// What Backspace right after a change puts back.
#[derive(Debug)]
struct Undo {
    from: usize,
    before: Vec<char>,
    /// Where the last word started before the change.
    start: usize,
    /// The words as typed that the change replaced: put back, they are the user's own words.
    typed: Vec<String>,
}

/// The word just changed and what else it could be, for the strip of choices above the keys.
#[derive(Clone, Debug)]
struct Pick {
    start: usize,
    /// Shown first: the word on screen now; then the other repairs, then the keys as typed.
    options: Vec<String>,
    /// The word is the last finished one (not the one before it).
    is_last: bool,
}

pub struct Session {
    engine: Engine,
    options: Options,
    /// The text before the cursor as far as the keyboard knows it.
    tail: Vec<char>,
    /// Text before `floor` was there before typing started: context only, never changed.
    floor: usize,
    last: Option<Slot>,
    undo: Option<Undo>,
    pick: Option<Pick>,
    /// The user's own words (lowercase), never changed: words put back with Backspace or chosen
    /// as typed from the strip.
    user_words: HashSet<String>,
    /// Words learned since the keyboard last asked, for it to keep.
    learned: Vec<String>,
    pub repair: bool,
    pub tuning: Tuning,
}

const TAIL_MAX: usize = 400;
const TAIL_KEEP: usize = 200;

fn apply(tail: &mut Vec<char>, out: &Output, key: Option<char>) {
    tail.truncate(tail.len().saturating_sub(out.backspaces));
    tail.extend(out.text.chars());
    if out.pass_key {
        if let Some(c) = key {
            tail.push(c);
        }
    }
}

/// What turns `old` into `new` at the end of the text.
fn diff(old: &[char], new: &[char]) -> Output {
    let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    Output { backspaces: old.len() - same, text: new[same..].iter().collect(), pass_key: false }
}

impl Session {
    pub fn new(options: Options) -> Session {
        // Repair is done here, with context; the engine's own one-word repair stays off.
        let engine = Engine::new(Options { typo_repair: false, ..options });
        Session { engine, options, tail: Vec::new(), floor: 0, last: None, undo: None, pick: None, user_words: HashSet::new(), learned: Vec::new(), repair: true, tuning: Tuning::default() }
    }

    pub fn set_options(&mut self, options: Options) {
        self.options = options;
        self.engine.set_options(Options { typo_repair: false, ..options });
    }

    /// The user's own words, one per line (kept by the keyboard between sessions).
    pub fn set_user_words(&mut self, words: &str) {
        self.user_words = words.lines().map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect();
    }

    /// Words learned since the last call, one per line, for the keyboard to keep.
    pub fn take_learned(&mut self) -> String {
        std::mem::take(&mut self.learned).join("\n")
    }

    fn learn(&mut self, word: &str) {
        let w = word.to_lowercase();
        if !w.is_empty() && self.user_words.insert(w.clone()) {
            self.learned.push(w);
        }
    }

    pub fn set_vietnamese(&mut self, on: bool) {
        self.engine.set_vietnamese(on);
    }

    /// The cursor moved or the field changed; `before` is the text now before the cursor (some
    /// of it is enough), read as context for the next word.
    pub fn reset(&mut self, before: &str) {
        self.engine.key(Key::Break);
        self.engine.reset();
        let chars: Vec<char> = before.chars().collect();
        self.tail = chars[chars.len().saturating_sub(64)..].to_vec();
        self.floor = self.tail.len();
        self.last = None;
        self.undo = None;
        self.pick = None;
    }

    fn trim(&mut self) {
        if self.tail.len() <= TAIL_MAX {
            return;
        }
        let cut = self.tail.len() - TAIL_KEEP;
        self.tail.drain(..cut);
        self.floor = self.floor.saturating_sub(cut);
        self.undo = None;
        self.pick = None;
        match &mut self.last {
            Some(s) if s.start >= cut => s.start -= cut,
            _ => self.last = None,
        }
    }

    pub fn key(&mut self, c: char, lm: Option<&Lm>) -> Output {
        self.undo = None;
        self.pick = None;
        self.trim();
        let keys: Vec<char> = self.engine.keys().to_vec();
        let old = self.tail.clone();
        let out = self.engine.key(Key::Char(c));
        apply(&mut self.tail, &out, Some(c));
        let finished = !keys.is_empty() && self.engine.keys().is_empty();
        if !finished {
            return out;
        }
        let ends_run = c != ' ';
        if let Some(lm) = lm.filter(|_| self.repair && self.engine.is_vietnamese()) {
            self.word_finished(&keys, c, lm);
        }
        if ends_run {
            self.last = None;
        }
        if self.undo.is_none() {
            return out;
        }
        diff(&old, &self.tail)
    }

    pub fn backspace(&mut self) -> Output {
        self.pick = None;
        if let Some(u) = self.undo.take() {
            let old = self.tail.clone();
            self.tail.truncate(u.from);
            self.tail.extend(u.before);
            for w in &u.typed {
                self.learn(w);
            }
            if let Some(s) = &mut self.last {
                s.chosen = 0;
                s.start = u.start;
                s.locked = true;
            }
            self.engine.key(Key::Break);
            self.engine.reset();
            return diff(&old, &self.tail);
        }
        let out = self.engine.key(Key::Backspace);
        if out.pass_key {
            self.tail.pop();
        }
        apply(&mut self.tail, &Output { pass_key: false, ..out.clone() }, None);
        self.floor = self.floor.min(self.tail.len());
        if self.last.as_ref().is_some_and(|s| self.tail.len() <= s.end()) {
            self.last = None;
        }
        out
    }

    /// What the word just changed could be instead, the one on screen first; empty when no
    /// word was just changed.
    pub fn suggestions(&self) -> Vec<String> {
        self.pick.as_ref().map(|p| p.options.clone()).unwrap_or_default()
    }

    /// Puts choice `index` of `suggestions` in place of the word just changed. That word is then
    /// left alone.
    pub fn choose(&mut self, index: usize) -> Output {
        let Some(p) = self.pick.take() else { return Output::default() };
        let (Some(now), Some(new)) = (p.options.first(), p.options.get(index)) else { return Output::default() };
        let now: Vec<char> = now.chars().collect();
        let end = p.start + now.len();
        if end > self.tail.len() || self.tail[p.start..end] != now[..] {
            return Output::default();
        }
        let old = self.tail.clone();
        let new_chars: Vec<char> = new.chars().collect();
        let delta = new_chars.len() as isize - now.len() as isize;
        self.tail.splice(p.start..end, new_chars);
        // The last choice is the word as typed: the user's own word from now on.
        if index + 1 == p.options.len() {
            self.learn(new);
        }
        if let Some(last) = &mut self.last {
            if p.is_last {
                if let Some(i) = last.options.iter().position(|o| &o.0 == new) {
                    last.chosen = i;
                }
                last.locked = true;
            } else {
                last.start = (last.start as isize + delta) as usize;
            }
        }
        self.undo = None;
        self.engine.key(Key::Break);
        self.engine.reset();
        diff(&old, &self.tail)
    }

    /// The word right before `pos` when one space separates them.
    fn word_before(&self, pos: usize) -> Option<String> {
        if pos < 2 || self.tail[pos - 1] != ' ' || !self.tail[pos - 2].is_alphabetic() {
            return None;
        }
        let end = pos - 1;
        let start = self.tail[..end].iter().rposition(|c| !c.is_alphabetic()).map_or(0, |i| i + 1);
        Some(self.tail[start..end].iter().collect())
    }

    fn word_finished(&mut self, keys: &[char], sep: char, lm: &Lm) {
        // The word sits right before the separator.
        let Some(sep_at) = self.tail.len().checked_sub(1).filter(|&i| self.tail[i] == sep) else { return };
        // Digits too: VNI keys left as typed (`hpang2`) are part of the word.
        let start = self.tail[..sep_at].iter().rposition(|c| !c.is_alphanumeric()).map_or(0, |i| i + 1);
        if start >= sep_at || start < self.floor {
            self.last = None;
            return;
        }
        let typed: String = self.tail[start..sep_at].iter().collect();
        let t = self.tuning;
        let mut options = vec![(typed.clone(), 0.0)];
        let kinds = SlipKinds { plain: t.plain, wide: t.wide, double: t.double };
        for (text, tier) in typo_alternatives_with(keys, &self.options, kinds) {
            if lm.count(&text) > 0 && !options.iter().any(|o| o.0 == text) {
                let cost = match tier {
                    0 => t.slip_cost,
                    1 => t.missing_cost,
                    2 => t.wide_cost,
                    _ => t.double_cost,
                };
                options.push((text, cost));
            }
        }
        let seen = lm.count(&typed);
        // An English word, by the keys pressed (`hour` shows as `hỏu`) or by what shows.
        let raw: String = keys.iter().collect();
        let english = lm.is_english(&raw) || lm.is_english(&typed);
        let syllable = is_syllable(&typed, false);
        let margin = if self.user_words.contains(&typed.to_lowercase()) {
            // The user's own word: left as typed.
            f32::INFINITY
        } else if seen >= t.real_min && (syllable || english) {
            // A common syllable or English word: only clear context changes it. Something seen
            // often that is neither (`csis`, an abbreviation in the news) does not count.
            t.real_margin
        } else if english {
            t.plain_margin
        } else if wants_marks(keys, self.options.method) {
            t.margin
        } else if seen == 0 || !syllable {
            // Neither a Vietnamese syllable nor an English word (`caid`): surely a slip.
            t.unseen_margin
        } else {
            // A rare syllable, maybe a name.
            t.plain_margin
        };
        let cur = Slot { start, margin, options, chosen: 0, locked: false };

        // The word before, if it may still change.
        let prev = self.last.take().filter(|p| !p.locked && p.end() + 1 == start && p.start >= self.floor);
        let fixed_before = if prev.is_none() { self.word_before(start) } else { None };
        let before_prev = prev.as_ref().and_then(|p| self.word_before(p.start));

        let prev_opts: Vec<(usize, &str, f32)> = match &prev {
            Some(p) => p.options.iter().enumerate().map(|(i, o)| (i, o.0.as_str(), o.1)).collect(),
            None => vec![(0, "", 0.0)],
        };
        let score = |pi: usize, ptext: &str, pcost: f32, ci: usize| -> f32 {
            let (ctext, ccost) = (&cur.options[ci].0, cur.options[ci].1);
            let mut s = -ccost;
            match &prev {
                Some(p) => {
                    s += lm.logp(before_prev.as_deref(), ptext) - pcost + lm.logp(Some(ptext), ctext);
                    // Any repair pays the margin, so going from one repair to another (`cái` →
                    // `cài` once `đặt` follows) is decided by the words alone.
                    if pi != 0 {
                        s -= p.margin;
                    }
                }
                None => s += lm.logp(fixed_before.as_deref(), ctext),
            }
            if ci != 0 {
                s -= cur.margin;
            }
            s
        };
        let keep_p = prev.as_ref().map_or(0, |p| p.chosen);
        let keep = score(keep_p, prev_opts[keep_p].1, prev_opts[keep_p].2, 0);
        let mut best = (keep, keep_p, 0);
        for &(pi, ptext, pcost) in &prev_opts {
            for ci in 0..cur.options.len() {
                let s = score(pi, ptext, pcost, ci);
                if s > best.0 {
                    best = (s, pi, ci);
                }
            }
        }
        let (_, pi, ci) = best;
        let mut cur = cur;
        let changed_prev = prev.as_ref().is_some_and(|p| p.chosen != pi);
        if !changed_prev && ci == 0 {
            self.last = Some(cur);
            return;
        }
        let from = if changed_prev { prev.as_ref().map_or(start, |p| p.start) } else { start };
        let before: Vec<char> = self.tail[from..].to_vec();
        let mut new: Vec<char> = Vec::new();
        if changed_prev {
            let p = prev.as_ref().expect("changed_prev");
            new.extend(p.options[pi].0.chars());
            new.push(' ');
        }
        cur.start = from + new.len();
        cur.chosen = ci;
        // The strip offers the other choices for the word changed: the last one if it changed,
        // else the one before.
        let order = |opts: &[(String, f32)], chosen: usize| -> Vec<String> {
            let mut rest: Vec<&(String, f32)> = opts.iter().enumerate().filter(|(i, _)| *i != chosen && *i != 0).map(|(_, o)| o).collect();
            // Fewer slips first, then the more common word.
            rest.sort_by(|a, b| a.1.total_cmp(&b.1).then(lm.count(&b.0).cmp(&lm.count(&a.0))));
            let mut list = vec![opts[chosen].0.clone()];
            list.extend(rest.into_iter().take(3).map(|o| o.0.clone()));
            list.push(opts[0].0.clone());
            list
        };
        self.pick = if ci != 0 {
            Some(Pick { start: cur.start, options: order(&cur.options, ci), is_last: true })
        } else {
            prev.as_ref().map(|p| Pick { start: from, options: order(&p.options, pi), is_last: false })
        };
        new.extend(cur.text().chars());
        new.push(sep);
        self.tail.truncate(from);
        self.tail.extend(new);
        let mut typed_words = vec![];
        if ci != 0 {
            typed_words.push(cur.options[0].0.clone());
        }
        if let Some(p) = prev.as_ref().filter(|_| changed_prev && pi != 0) {
            typed_words.push(p.options[0].0.clone());
        }
        self.undo = Some(Undo { from, before, start, typed: typed_words });
        self.last = Some(cur);
    }
}
