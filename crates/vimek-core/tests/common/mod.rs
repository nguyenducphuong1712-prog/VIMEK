#![allow(dead_code)]

use vimek_core::{Charset, Engine, InputMethod, Key, Options, Output};

// Explicitly spell out section 12 defaults; no implementation helpers are used.
pub fn options() -> Options {
    Options {
        method: InputMethod::Telex,
        charset: Charset::Unicode,
        spell_check: true,
        restore_invalid: true,
        typo_repair: true,
        typo_touch: false,
        modern_tone: false,
        quick_telex: false,
        quick_initial: false,
        quick_final: false,
        allow_foreign_consonants: false,
        auto_capitalize: false,
        escape_restores: false,
        macros: false,
        macro_in_english: false,
        macro_auto_caps: true,
    }
}

pub struct Document {
    pub engine: Engine,
    pub text: String,
    pub keys: String,
}

impl Document {
    pub fn new(options: Options) -> Self {
        Self { engine: Engine::new(options), text: String::new(), keys: String::new() }
    }

    pub fn key(&mut self, key: Key) -> Output {
        // Retain the natural effect before moving the key into the public API.
        let (natural_char, natural_backspace) = match &key {
            Key::Char(c) => { self.keys.push(*c); (Some(*c), false) }
            Key::Backspace => { self.keys.push_str("<Backspace>"); (None, true) }
            Key::Escape => { self.keys.push_str("<Escape>"); (None, false) }
            Key::Break => { self.keys.push_str("<Break>"); (None, false) }
        };
        let output = self.engine.key(key);
        for _ in 0..output.backspaces {
            assert!(self.text.pop().is_some(), "keys {:?}: output deletes before document start", self.keys);
        }
        self.text.push_str(&output.text);
        if output.pass_key {
            if let Some(c) = natural_char { self.text.push(c); }
            if natural_backspace { self.text.pop(); }
        }
        output
    }

    pub fn type_keys(&mut self, keys: &str) {
        for c in keys.chars() { self.key(Key::Char(c)); }
    }

    pub fn expect(&self, expected: &str) {
        assert_eq!(self.text, expected, "keys {:?}", self.keys);
    }
}

pub fn cases(make_options: impl Fn() -> Options, rows: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for &(keys, expected) in rows {
        let mut doc = Document::new(make_options());
        doc.type_keys(keys);
        if doc.text != expected {
            failures.push(format!("keys {keys:?}: actual {:?}, expected {expected:?}", doc.text));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
