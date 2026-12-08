//! The typing engine: takes keys one at a time and says what to change on screen.

use crate::charset::encode;
use crate::compose::{compose, keys_for, Rules, Word};
use crate::letter::{upper, Mark};
use crate::macros::MacroTable;
use crate::syllable::{check, split};
use crate::typo::{self, SyllableCounts};
use crate::{Charset, InputMethod, Key, Options, Output};
use std::sync::Arc;

#[derive(Clone, Debug)]
struct Saved {
    keys: Vec<char>,
    word: Word,
    shown: Vec<char>,
    escaped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sentence {
    /// Nothing known about the text before the caret.
    Unknown,
    /// Inside a sentence.
    Middle,
    /// `.`, `!` or `?` just typed.
    AfterEnd,
    /// The next letter starts a sentence.
    Start,
}

#[derive(Clone, Debug)]
struct PrefixSegment {
    raw: Vec<char>,
    unicode: Vec<char>,
    shown_len: usize,
}

enum BreakMacro {
    None,
    Defer,
    Expand {
        backspaces: usize,
        expansion: String,
        word_only: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Engine {
    options: Options,
    macros: MacroTable,
    vietnamese: bool,
    keys: Vec<char>,
    word: Word,
    /// What the engine put on screen for the current word, in charset characters.
    shown: Vec<char>,
    /// The word before a single space, revived by Backspace.
    previous: Option<Saved>,
    /// Esc put the keys back: the word stays literal until it ends.
    escaped: bool,
    sentence: Sentence,
    /// Segments before the current word since the last whitespace, for symbol/digit macros.
    prefix: Vec<PrefixSegment>,
    token_too_long: bool,
    max_macro_len: usize,
    /// Syllable frequencies for typo repair; the process-wide table when `None`.
    counts: Option<Arc<SyllableCounts>>,
}

impl Engine {
    pub fn new(options: Options) -> Engine {
        Engine {
            options,
            macros: MacroTable::new(),
            vietnamese: true,
            keys: Vec::new(),
            word: Word::default(),
            shown: Vec::new(),
            previous: None,
            escaped: false,
            sentence: Sentence::Unknown,
            prefix: Vec::new(),
            token_too_long: false,
            max_macro_len: 0,
            counts: None,
        }
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Changes the options; the current word ends.
    pub fn set_options(&mut self, options: Options) {
        self.options = options;
        self.end_word();
        self.clear_macro_prefix();
    }

    pub fn set_macros(&mut self, macros: MacroTable) {
        self.max_macro_len = macros.max_key_chars();
        self.macros = macros;
        self.clear_macro_prefix();
    }

    pub fn macros(&self) -> &MacroTable {
        &self.macros
    }

    /// Syllable frequencies for this engine's typo repair, instead of the process-wide table.
    pub fn set_syllable_counts(&mut self, counts: Option<Arc<SyllableCounts>>) {
        self.counts = counts;
    }

    pub fn is_vietnamese(&self) -> bool {
        self.vietnamese
    }

    /// Switches between Vietnamese and English; the current word ends.
    pub fn set_vietnamese(&mut self, on: bool) {
        self.vietnamese = on;
        self.end_word();
        self.clear_macro_prefix();
    }

    /// The caret moved or the focus changed: forget the word and what came before it.
    pub fn reset(&mut self) {
        self.end_word();
        self.clear_macro_prefix();
        self.sentence = Sentence::Unknown;
    }

    /// The current word as shown, in Unicode.
    /// The keys typed for the word in progress, as pressed.
    pub fn keys(&self) -> &[char] {
        &self.keys
    }

    pub fn word(&self) -> String {
        self.word.render(self.options.modern_tone)
    }

    pub fn key(&mut self, key: Key) -> Output {
        match key {
            Key::Char('\r') => self.break_key('\n'),
            Key::Char(c) if self.is_word_char(c) => self.word_key(c),
            Key::Char(c) => self.break_key(c),
            Key::Backspace => self.backspace(),
            Key::Escape => self.escape(),
            Key::Break => {
                self.reset();
                Output::pass()
            }
        }
    }

    fn end_word(&mut self) {
        self.keys.clear();
        self.word = Word::default();
        self.shown.clear();
        self.previous = None;
        self.escaped = false;
    }

    fn clear_macro_prefix(&mut self) {
        self.prefix.clear();
        self.token_too_long = false;
    }

    fn macros_active(&self) -> bool {
        self.options.macros && (self.vietnamese || self.options.macro_in_english) && !self.macros.is_empty()
    }

    fn prefix_unicode(&self) -> String {
        self.prefix.iter().flat_map(|s| s.unicode.iter()).collect()
    }

    fn prefix_raw(&self) -> String {
        self.prefix.iter().flat_map(|s| s.raw.iter()).collect()
    }

    fn prefix_shown_len(&self) -> usize {
        self.prefix.iter().map(|s| s.shown_len).sum()
    }

    fn prefix_unicode_len(&self) -> usize {
        self.prefix.iter().map(|s| s.unicode.len()).sum()
    }

    pub fn has_macro_prefix(&self) -> bool {
        !self.prefix.is_empty()
    }

    pub fn pop_macro_prefix_char(&mut self) -> bool {
        let updated_text = {
            let Some(last) = self.prefix.last_mut() else {
                return false;
            };
            if last.raw.len() == last.unicode.len() {
                last.raw.pop();
                last.unicode.pop();
            } else {
                last.unicode.pop();
                last.raw = last.unicode.clone();
            }
            if last.unicode.is_empty() {
                None
            } else {
                Some(last.unicode.iter().collect::<String>())
            }
        };
        match updated_text {
            None => {
                self.prefix.pop();
            }
            Some(text) => {
                let len = self.units(&text).len();
                if let Some(last) = self.prefix.last_mut() {
                    last.shown_len = len;
                }
            }
        }
        true
    }

    pub fn would_expand_macro(&self, break_char: char) -> bool {
        if !self.macros_active() {
            return false;
        }
        let (_, _, word_unicode) = if self.keys.is_empty() {
            (Vec::new(), Word::default(), String::new())
        } else {
            self.word_finished()
        };
        matches!(self.classify_break_macro(break_char, &word_unicode), BreakMacro::Expand { .. })
    }

    fn rules(&self) -> Rules {
        rules_of(&self.options)
    }

    fn is_word_char(&self, c: char) -> bool {
        if c.is_ascii_alphabetic() {
            return true;
        }
        if !self.vietnamese {
            return c.is_ascii_digit();
        }
        match self.options.method {
            InputMethod::Vni => c.is_ascii_digit(),
            InputMethod::Telex => matches!(c, '[' | ']' | '{' | '}'),
            _ => false,
        }
    }

    fn compose_keys(&self, keys: &[char]) -> Word {
        if self.vietnamese && !self.escaped {
            compose(keys, &self.rules())
        } else {
            Word::literal(keys)
        }
    }

    fn units(&self, text: &str) -> Vec<char> {
        let charset = if self.vietnamese { self.options.charset } else { Charset::Unicode };
        encode(text, charset).chars().collect()
    }

    fn render_units(&self, word: &Word) -> Vec<char> {
        self.units(&word.render(self.options.modern_tone))
    }

    /// Replaces the shown word with `new`, as backspaces and text.
    fn change_to(&mut self, new: Vec<char>) -> (usize, String) {
        let same = self.shown.iter().zip(&new).take_while(|(a, b)| a == b).count();
        let change = (self.shown.len() - same, new[same..].iter().collect());
        self.shown = new;
        change
    }

    fn word_key(&mut self, typed: char) -> Output {
        let mut c = typed;
        let mut forced = false;
        if self.options.auto_capitalize
            && self.sentence == Sentence::Start
            && self.keys.is_empty()
            && c.is_lowercase()
        {
            c = upper(c);
            forced = true;
        }
        self.sentence = Sentence::Middle;
        self.previous = None;
        self.keys.push(c);
        self.word = self.compose_keys(&self.keys);
        let new = self.render_units(&self.word);
        let (backspaces, text) = self.change_to(new);
        if !forced && backspaces == 0 && text.chars().eq(std::iter::once(typed)) {
            return Output::pass();
        }
        Output { backspaces, text, pass_key: false }
    }

    /// The word as it stands when it ends: `ươ` completed and restored if misspelled, without macro
    /// lookup.
    fn word_finished(&self) -> (Vec<char>, Word, String) {
        let mut word = self.word.clone();
        if self.vietnamese && !word.literal {
            complete_uo(&mut word);
            let o = &self.options;
            if o.spell_check
                && o.restore_invalid
                && word.transformed
                && word.has_vowel()
                && !check(&word.letters, word.tone, true, o.allow_foreign_consonants)
            {
                word = Word::literal(&self.keys);
            }
        }
        if let Some(repaired) = self.repair_typo(&word) {
            word = repaired;
        }
        let text = word.render(self.options.modern_tone);
        (self.units(&text), word, text)
    }

    /// The word with one slip of the fingers undone, when the word as typed is not a valid
    /// syllable: the most common word a swapped, doubled or missing key could have come from, if
    /// it is clearly more common than the other candidates and than the keys taken literally.
    /// Needs syllable counts; without them nothing is repaired.
    fn repair_typo(&self, word: &Word) -> Option<Word> {
        let o = &self.options;
        if !o.typo_repair || !o.spell_check || !self.vietnamese || self.escaped {
            return None;
        }
        // Without syllable counts, English words (`over`, `notes`) cannot be told from slips: off.
        let counts = self.counts.clone().or_else(typo::installed)?;
        // Words without a vowel are abbreviations (`ddc` → `đc`): never touched.
        if !word.letters.iter().any(|l| l.is_vowel()) {
            return None;
        }
        if !word.literal && check(&word.letters, word.tone, true, o.allow_foreign_consonants) {
            return None;
        }
        // A tone or horn undone on purpose by pressing its key twice (`ass` → `as`) gets no
        // candidates (`typo::candidates`); a doubled `d` undone (`ddid`) is still a slip.
        let rules = self.rules();
        let valid = |keys: &[char]| -> Option<Word> {
            if !typo::one_tone(keys, o.method) {
                return None;
            }
            let mut w = compose(keys, &rules);
            if w.literal {
                return None;
            }
            complete_uo(&mut w);
            check(&w.letters, w.tone, true, o.allow_foreign_consonants).then_some(w)
        };
        let literal: String = self.keys.iter().collect();
        let literal_count = counts.get(&literal);
        if literal_count >= typo::LITERAL_MIN {
            return None;
        }
        let count = |w: &Word| counts.get(&w.render(false)).max(counts.get(&w.render(true)));
        // Best score per written word (old-style tone placement as the key).
        let mut scored: Vec<(u32, u32, String, Word)> = Vec::new();
        for (tier, keys_list) in typo::candidates(&self.keys, o.method, typo::Slips { insertions: true, touch: o.typo_touch, plain: false, wide: false }).into_iter().enumerate() {
            for keys in keys_list {
                let Some(w) = valid(&keys) else { continue };
                let n = count(&w);
                if n == 0 {
                    continue;
                }
                let score = if tier == 0 { n } else { n / typo::INSERT_DIVISOR };
                let key = w.render(false).to_lowercase();
                match scored.iter_mut().find(|e| e.2 == key) {
                    Some(e) if e.0 >= score => {}
                    Some(e) => *e = (score, n, key, w),
                    None => scored.push((score, n, key, w)),
                }
            }
        }
        scored.sort_by_key(|e| std::cmp::Reverse(e.0));
        let (score, n, _, w) = scored.first()?.clone();
        let runner_up = scored.get(1).map_or(0, |e| e.0);
        let clear = score >= typo::REPAIR_MIN
            && score >= runner_up.saturating_mul(typo::MARGIN)
            && n >= literal_count.saturating_mul(typo::OVER_LITERAL);
        clear.then_some(w)
    }

    fn classify_break_macro(&self, c: char, word_unicode: &str) -> BreakMacro {
        if !self.macros_active() {
            return BreakMacro::None;
        }
        let auto = self.options.macro_auto_caps;
        let word_raw: String = self.keys.iter().collect();
        let mut full_unicode = self.prefix_unicode();
        full_unicode.push_str(word_unicode);
        let mut full_raw = self.prefix_raw();
        full_raw.push_str(&word_raw);

        if !matches!(c, ' ' | '\n' | '\t') && !self.token_too_long {
            let mut next_unicode = full_unicode.clone();
            next_unicode.push(c);
            let mut next_raw = full_raw.clone();
            next_raw.push(c);
            if self.macros.has_prefix(&next_unicode, auto) || self.macros.has_prefix(&next_raw, auto) {
                return BreakMacro::Defer;
            }
        }
        if !self.token_too_long && !self.prefix.is_empty() {
            if let Some(expansion) = self.macros.lookup(&full_unicode, auto).or_else(|| self.macros.lookup(&full_raw, auto)) {
                return BreakMacro::Expand {
                    backspaces: self.prefix_shown_len() + self.shown.len(),
                    expansion,
                    word_only: false,
                };
            }
        }
        if !self.keys.is_empty() {
            if let Some(expansion) = self.macros.lookup(word_unicode, auto).or_else(|| self.macros.lookup(&word_raw, auto)) {
                return BreakMacro::Expand {
                    backspaces: 0,
                    expansion,
                    word_only: true,
                };
            }
        } else if !self.token_too_long && self.prefix.len() >= 2 {
            // If a word macro was deferred because `word + break` started a longer symbol macro
            // that was never completed (e.g. `tp` + `.` before Space when `tp.hcm` exists), fall
            // back to expanding the deferred word macro followed by that break character.
            let pen = &self.prefix[self.prefix.len() - 2];
            let last = &self.prefix[self.prefix.len() - 1];
            if last.unicode.len() == 1 && !pen.unicode.is_empty() {
                let pen_unicode: String = pen.unicode.iter().collect();
                let pen_raw: String = pen.raw.iter().collect();
                if let Some(expansion) = self.macros.lookup(&pen_unicode, auto).or_else(|| self.macros.lookup(&pen_raw, auto)) {
                    return BreakMacro::Expand {
                        backspaces: pen.shown_len + last.shown_len,
                        expansion: format!("{expansion}{}", last.unicode[0]),
                        word_only: false,
                    };
                }
            }
        }
        BreakMacro::None
    }

    fn break_key(&mut self, c: char) -> Output {
        let mut out = Output::pass();
        let mut saved = None;
        let (word_units, word, word_unicode) = if self.keys.is_empty() {
            (Vec::new(), Word::default(), String::new())
        } else {
            self.word_finished()
        };
        match self.classify_break_macro(c, &word_unicode) {
            BreakMacro::Expand { backspaces, expansion, word_only } => {
                let units = self.units(&expansion);
                out = if word_only {
                    let (bs, text) = self.change_to(units);
                    Output { backspaces: bs, text, pass_key: true }
                } else {
                    let text: String = units.into_iter().collect();
                    Output { backspaces, text, pass_key: true }
                };
                self.end_word();
                self.clear_macro_prefix();
            }
            BreakMacro::Defer | BreakMacro::None => {
                let shown_word_len = if !self.keys.is_empty() {
                    let (backspaces, text) = self.change_to(word_units);
                    out = Output { backspaces, text, pass_key: true };
                    if c == ' ' {
                        saved = Some(Saved { keys: self.keys.clone(), word, shown: self.shown.clone(), escaped: self.escaped });
                    }
                    self.shown.len()
                } else {
                    0
                };
                if matches!(c, ' ' | '\n' | '\t') {
                    self.clear_macro_prefix();
                } else if self.macros_active() && !self.token_too_long {
                    if !self.keys.is_empty() {
                        self.prefix.push(PrefixSegment {
                            raw: self.keys.clone(),
                            unicode: word_unicode.chars().collect(),
                            shown_len: shown_word_len,
                        });
                    }
                    let char_len = self.units(&c.to_string()).len();
                    self.prefix.push(PrefixSegment {
                        raw: vec![c],
                        unicode: vec![c],
                        shown_len: char_len,
                    });
                    if self.prefix_unicode_len() > self.max_macro_len {
                        self.token_too_long = true;
                        self.prefix.clear();
                    }
                }
                self.end_word();
                self.previous = saved;
            }
        }
        self.sentence = match c {
            '.' | '!' | '?' => Sentence::AfterEnd,
            ' ' if matches!(self.sentence, Sentence::AfterEnd | Sentence::Start) => Sentence::Start,
            '\n' => Sentence::Start,
            ' ' | '\t' if self.sentence == Sentence::Unknown => Sentence::Unknown,
            _ => Sentence::Middle,
        };
        out
    }

    fn backspace(&mut self) -> Output {
        if self.keys.is_empty() {
            if let Some(saved) = self.previous.take() {
                // The Backspace deletes the space; the word before it is current again.
                self.keys = saved.keys;
                self.word = saved.word;
                self.shown = saved.shown;
                self.escaped = saved.escaped;
            } else {
                if !self.prefix.is_empty() {
                    self.pop_macro_prefix_char();
                }
                // Something before the caret is gone: what the sentence looks like is unknown.
                self.sentence = Sentence::Unknown;
            }
            return Output::pass();
        }
        self.previous = None;
        let mut expected = self.word.clone();
        expected.letters.pop();
        if !expected.has_vowel() {
            expected.tone = crate::letter::Tone::None;
        }
        if expected.letters.is_empty() {
            let shown = self.shown.len();
            self.end_word();
            return if shown == 1 { Output::pass() } else { Output { backspaces: shown, text: String::new(), pass_key: false } };
        }
        let modern = self.options.modern_tone;
        let want = expected.render(modern);
        // Usually the last key typed the last letter: drop it.
        let shorter = &self.keys[..self.keys.len() - 1];
        let candidate = self.compose_keys(shorter);
        let (keys, word) = if candidate.render(modern) == want && candidate.literal == expected.literal {
            (shorter.to_vec(), candidate)
        } else if expected.literal || !self.vietnamese {
            (want.chars().collect(), expected)
        } else {
            let keys = keys_for(&expected, self.options.method);
            let again = self.compose_keys(&keys);
            if again.render(modern) == want {
                (keys, again)
            } else {
                let mut literal = expected;
                literal.literal = true;
                (want.chars().collect(), literal)
            }
        };
        self.keys = keys;
        self.word = word;
        let new = self.render_units(&self.word);
        let (backspaces, text) = self.change_to(new);
        if backspaces == 1 && text.is_empty() {
            return Output::pass();
        }
        Output { backspaces, text, pass_key: false }
    }

    fn escape(&mut self) -> Output {
        if !self.options.escape_restores || !self.vietnamese || self.keys.is_empty() {
            return Output::pass();
        }
        let literal = Word::literal(&self.keys);
        let new = self.render_units(&literal);
        if new == self.shown {
            return Output::pass();
        }
        self.word = literal;
        self.escaped = true;
        let (backspaces, text) = self.change_to(new);
        Output { backspaces, text, pass_key: false }
    }
}

/// A word ending in the vowel group `ươ` with no final becomes `uơ` (`thuowr` → `thuở`).
fn complete_uo(word: &mut Word) {
    if let Some(s) = split(&word.letters) {
        let group = &word.letters[s.vowels.clone()];
        let is_uo = group.len() == 2
            && group[0].base == 'u'
            && group[0].mark == Mark::Horn
            && group[1].base == 'o'
            && group[1].mark == Mark::Horn;
        if is_uo && s.finals.is_empty() {
            word.letters[s.vowels.start].mark = Mark::None;
        }
    }
}

fn rules_of(o: &Options) -> Rules {
    Rules {
        method: o.method,
        spell: o.spell_check,
        restore: o.restore_invalid,
        modern: o.modern_tone,
        quick_telex: o.quick_telex,
        quick_initial: o.quick_initial,
        quick_final: o.quick_final,
        foreign: o.allow_foreign_consonants,
    }
}

/// What `keys` typed as one word show on screen.
pub fn compose_text(keys: &[char], options: &Options) -> String {
    compose(keys, &rules_of(options)).render(options.modern_tone)
}

/// Every Vietnamese word that one slip on `keys` (two keys swapped, a key pressed twice, a key
/// beside the right one when `options.typo_touch`, or a key left out) could have come from, as it
/// would show on screen, with its tier: 0 for a swapped, doubled or neighbouring key, 1 for a
/// missing one. No counts are used: the caller ranks them.
///
/// `plain`: words with no sign of Vietnamese marks are tried too (`nma` → `nam`), for a caller
/// that checks them against the words around them.
pub fn typo_alternatives(keys: &[char], options: &Options, plain: bool) -> Vec<(String, u8)> {
    typo_alternatives_with(keys, options, SlipKinds { plain, wide: false, double: false })
}

/// Which slips [`typo_alternatives_with`] tries beyond one swapped, doubled, missing or
/// row-neighbour key.
#[derive(Clone, Copy, Debug, Default)]
pub struct SlipKinds {
    /// Words with no sign of Vietnamese marks.
    pub plain: bool,
    /// The keys above and below on a touch keyboard (tier 2).
    pub wide: bool,
    /// Two slips in one word (tier 3), e.g. `rokfi` → `rồi`.
    pub double: bool,
}

/// Like [`typo_alternatives`], with tiers 2 (key above or below) and 3 (two slips) as asked.
pub fn typo_alternatives_with(keys: &[char], options: &Options, kinds: SlipKinds) -> Vec<(String, u8)> {
    let rules = rules_of(options);
    let literal = compose(keys, &rules).render(options.modern_tone);
    let slips = typo::Slips { insertions: true, touch: options.typo_touch, plain: kinds.plain, wide: kinds.wide };
    let mut best: Vec<(String, u8)> = Vec::new();
    let add = |k: &[char], tier: u8, best: &mut Vec<(String, u8)>| {
        if !typo::one_tone(k, options.method) {
            return;
        }
        let mut w = compose(k, &rules);
        if w.literal {
            return;
        }
        complete_uo(&mut w);
        if !check(&w.letters, w.tone, true, options.allow_foreign_consonants) {
            return;
        }
        let text = w.render(options.modern_tone);
        if text == literal {
            return;
        }
        match best.iter_mut().find(|e| e.0 == text) {
            Some(e) => e.1 = e.1.min(tier),
            None => best.push((text, tier)),
        }
    };
    let first = typo::candidates(keys, options.method, slips);
    for (tier, list) in first.iter().enumerate() {
        for k in list {
            add(k, tier as u8, &mut best);
        }
    }
    if kinds.double {
        // A second slip on top of the first (swaps, neighbours, a missing key; not wide twice).
        let again = typo::Slips { wide: false, ..slips };
        let mut seen: std::collections::HashSet<Vec<char>> = std::collections::HashSet::new();
        for list in &first {
            for k1 in list {
                for list2 in typo::candidates(k1, options.method, again) {
                    for k2 in list2 {
                        if k2 != keys && seen.insert(k2.clone()) {
                            add(&k2, 3, &mut best);
                        }
                    }
                }
            }
        }
    }
    best
}

/// Whether `text` is one well-formed Vietnamese syllable (`cái`, `nam`), as opposed to an
/// abbreviation or a foreign word (`csis`, `kind`). `foreign`: allow the consonants of loanwords.
pub fn is_syllable(text: &str, foreign: bool) -> bool {
    let mut letters = Vec::new();
    let mut tone = crate::letter::Tone::None;
    for c in text.chars() {
        let Some(p) = crate::letter::decompose(c) else { return false };
        if p.tone != crate::letter::Tone::None {
            if tone != crate::letter::Tone::None {
                return false;
            }
            tone = p.tone;
        }
        letters.push(crate::letter::Letter::marked(p.base, p.mark, p.upper));
    }
    !letters.is_empty() && check(&letters, tone, true, foreign)
}
