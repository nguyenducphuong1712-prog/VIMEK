//! VIMEK typing engine.
//!
//! Behaviour is specified in `docs/spec/engine.md`. This crate has no platform code: a platform
//! layer feeds it keys and applies the [`Output`] it returns.

mod compose;
mod engine;
mod letter;
mod syllable;
mod typo;

pub mod charset;
pub mod convert;
pub mod macros;
pub mod shortcut;
pub mod suggest;

pub use engine::{compose_text, is_syllable, typo_alternatives, typo_alternatives_with, Engine, SlipKinds};
pub use macros::MacroTable;
pub use typo::{install_syllable_counts, wants_marks, SyllableCounts};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum InputMethod {
    #[default]
    Telex,
    Vni,
    SimpleTelex1,
    SimpleTelex2,
}

impl InputMethod {
    pub const ALL: [InputMethod; 4] =
        [InputMethod::Telex, InputMethod::Vni, InputMethod::SimpleTelex1, InputMethod::SimpleTelex2];

    pub fn name(self) -> &'static str {
        match self {
            InputMethod::Telex => "Telex",
            InputMethod::Vni => "VNI",
            InputMethod::SimpleTelex1 => "Simple Telex 1",
            InputMethod::SimpleTelex2 => "Simple Telex 2",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Charset {
    #[default]
    Unicode,
    UnicodeCombining,
    Cp1258,
    Tcvn3,
    VniWindows,
    /// For conversion; typing with it works but is rarely wanted.
    Viqr,
}

impl Charset {
    pub const ALL: [Charset; 6] = [
        Charset::Unicode,
        Charset::UnicodeCombining,
        Charset::Cp1258,
        Charset::Tcvn3,
        Charset::VniWindows,
        Charset::Viqr,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Charset::Unicode => "Unicode",
            Charset::UnicodeCombining => "Unicode tổ hợp",
            Charset::Cp1258 => "Windows CP1258",
            Charset::Tcvn3 => "TCVN3 (ABC)",
            Charset::VniWindows => "VNI Windows",
            Charset::Viqr => "VIQR",
        }
    }
}

/// Typing options. See `docs/spec/engine.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
    pub method: InputMethod,
    pub charset: Charset,
    pub spell_check: bool,
    pub restore_invalid: bool,
    /// Undo one slip of the fingers in a word that is not a valid syllable (`haongf` → `hoàng`).
    pub typo_repair: bool,
    /// Touch keyboard: typo repair also tries a key replaced by the one beside it on its row.
    pub typo_touch: bool,
    pub modern_tone: bool,
    pub quick_telex: bool,
    pub quick_initial: bool,
    pub quick_final: bool,
    pub allow_foreign_consonants: bool,
    pub auto_capitalize: bool,
    pub escape_restores: bool,
    pub macros: bool,
    pub macro_in_english: bool,
    pub macro_auto_caps: bool,
}

impl Default for Options {
    fn default() -> Options {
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
}

/// A key as the engine sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// The character the key types (after Shift and Caps Lock). `'\n'` is Enter.
    Char(char),
    Backspace,
    Escape,
    /// Navigation, a click, a shortcut: the word ends without changing.
    Break,
}

/// What the platform does for one key: delete `backspaces` characters before the caret, type
/// `text`, then let the original key through if `pass_key`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub backspaces: usize,
    pub text: String,
    pub pass_key: bool,
}

impl Output {
    pub fn pass() -> Output {
        Output { backspaces: 0, text: String::new(), pass_key: true }
    }

    /// Nothing to do but let the key through.
    pub fn is_pass(&self) -> bool {
        self.pass_key && self.backspaces == 0 && self.text.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Types `keys` into a simulated document.
    fn type_keys(engine: &mut Engine, keys: &str) -> String {
        let mut doc: Vec<char> = Vec::new();
        for c in keys.chars() {
            let key = match c {
                '\u{8}' => Key::Backspace,
                '\u{1b}' => Key::Escape,
                c => Key::Char(c),
            };
            let out = engine.key(key);
            assert!(out.backspaces <= doc.len(), "{keys}: too many backspaces");
            doc.truncate(doc.len() - out.backspaces);
            doc.extend(out.text.chars());
            if out.pass_key {
                match key {
                    Key::Char(c) => doc.push(c),
                    Key::Backspace => {
                        doc.pop();
                    }
                    _ => {}
                }
            }
        }
        doc.into_iter().collect()
    }

    fn typed(method: InputMethod, keys: &str) -> String {
        let mut e = Engine::new(Options { method, ..Options::default() });
        type_keys(&mut e, keys)
    }

    #[test]
    fn regression_cases() {
        use InputMethod::*;
        let cases: &[(InputMethod, &str, &str)] = &[
            (Telex, "as", "á"),
            (Telex, "af", "à"),
            (Telex, "ar", "ả"),
            (Telex, "ax", "ã"),
            (Telex, "aj", "ạ"),
            (Telex, "aa", "â"),
            (Telex, "aw", "ă"),
            (Telex, "ee", "ê"),
            (Telex, "oo", "ô"),
            (Telex, "ow", "ơ"),
            (Telex, "uw", "ư"),
            (Telex, "dd", "đ"),
            (Vni, "a1", "á"),
            (Vni, "a2", "à"),
            (Vni, "a3", "ả"),
            (Vni, "a4", "ã"),
            (Vni, "a5", "ạ"),
            (Vni, "a6", "â"),
            (Vni, "a8", "ă"),
            (Vni, "e6", "ê"),
            (Vni, "o6", "ô"),
            (Vni, "o7", "ơ"),
            (Vni, "u7", "ư"),
            (Vni, "d9", "đ"),
            (Telex, "tieengs Vieetj", "tiếng Việt"),
            (Vni, "tie6ng1 Vie6t5", "tiếng Việt"),
            (Telex, "Tooi yeeu tieengs Vieetj", "Tôi yêu tiếng Việt"),
            (Telex, "dduwowngf", "đường"),
            (Vni, "d9u7o7ng2", "đường"),
            (Telex, "hoaf", "hòa"),
            (Vni, "hoa2", "hòa"),
            (Telex, "aas", "ấ"),
            (Vni, "a61", "ấ"),
            (Telex, "aaa", "aa"),
            (Telex, "ass", "as"),
            (Telex, "asz", "a"),
            (Vni, "a10", "a"),
            (Telex, "as\u{8}f", "f"),
            (Telex, "hello world ", "hello world "),
            (Telex, "VIMEK 2026", "VIMEK 2026"),
            (SimpleTelex1, "tieengs Vieetj", "tiếng Việt"),
            (SimpleTelex2, "tieengs Vieetj", "tiếng Việt"),
            (Telex, "aa ", "aa "),
            (Telex, "dd ", "đ "),
            (Telex, "thuowr ", "thuở "),
            (Telex, "tieeng \u{8}s", "tiếng"),
            (Telex, "hoans\u{8}", "hóa"),
            (Telex, "windows ", "windows "),
            (Telex, "what were ", "what were "),
            (Telex, "gieengs gieeng gieengf gieets", "giếng giêng giềng giết"),
        ];
        for &(method, keys, want) in cases {
            assert_eq!(typed(method, keys), want, "{method:?} {keys:?}");
        }
    }

    #[test]
    fn escape_keeps_the_word_literal() {
        let mut e = Engine::new(Options { escape_restores: true, ..Options::default() });
        assert_eq!(type_keys(&mut e, "tieeng\u{1b}s"), "tieengs");
        // Backspace over the space revives the word as it was: still literal.
        let mut e = Engine::new(Options { escape_restores: true, ..Options::default() });
        assert_eq!(type_keys(&mut e, "tieeng\u{1b} \u{8}s"), "tieengs");
    }

    #[test]
    fn backspace_forgets_the_sentence_start() {
        let mut e = Engine::new(Options { auto_capitalize: true, ..Options::default() });
        assert_eq!(type_keys(&mut e, "a. \u{8}\u{8}x"), "ax");
    }

    #[test]
    fn plain_letters_pass_through() {
        let mut e = Engine::new(Options::default());
        assert!(e.key(Key::Char('t')).is_pass());
        assert!(e.key(Key::Char('o')).is_pass());
        assert!(!e.key(Key::Char('o')).is_pass());
    }

    #[test]
    fn legacy_charsets_backspace_whole_letters() {
        let mut e = Engine::new(Options { charset: Charset::VniWindows, ..Options::default() });
        assert_eq!(type_keys(&mut e, "as"), "a\u{F9}");
        let out = e.key(Key::Backspace);
        assert_eq!((out.backspaces, out.pass_key), (2, false));
    }

    #[test]
    fn macros_and_capitals() {
        let mut table = MacroTable::new();
        table.insert("vn", "Việt Nam");
        let mut e = Engine::new(Options { macros: true, auto_capitalize: true, ..Options::default() });
        e.set_macros(table);
        assert_eq!(type_keys(&mut e, "o vn. vn "), "o Việt Nam. Việt Nam ");
    }
}
