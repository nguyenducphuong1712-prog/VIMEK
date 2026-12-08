//! Settings shared by resident processes and settings windows across Windows and macOS.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use vimek_core::{Charset, InputMethod, MacroTable, Options};

/// Display names of modifier keys for a target platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModifierLabels {
    pub ctrl: &'static str,
    pub alt: &'static str,
    pub meta: &'static str,
    pub shift: &'static str,
}

impl ModifierLabels {
    pub const WINDOWS: Self = Self {
        ctrl: "Ctrl",
        alt: "Alt",
        meta: "Win",
        shift: "Shift",
    };

    pub const MACOS: Self = Self {
        ctrl: "Control",
        alt: "Option",
        meta: "Command",
        shift: "Shift",
    };

    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MACOS
        } else {
            Self::WINDOWS
        }
    }
}

/// A shortcut: modifier bits (`vimek_core::shortcut::CONTROL` ...) and an optional canonical key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub modifiers: u8,
    /// 0: modifiers only (fires when they are released).
    pub key: u16,
}

impl Hotkey {
    pub const CTRL_ALT: Hotkey = Hotkey {
        modifiers: 1 | 2,
        key: 0,
    };
    pub const CTRL_SHIFT: Hotkey = Hotkey {
        modifiers: 1 | 8,
        key: 0,
    };
    pub const NONE: Hotkey = Hotkey {
        modifiers: 0,
        key: 0,
    };

    pub fn is_set(&self) -> bool {
        self.modifiers != 0
    }

    pub fn label(&self) -> String {
        self.label_with(ModifierLabels::WINDOWS)
    }

    pub fn label_with(&self, labels: ModifierLabels) -> String {
        if !self.is_set() {
            return "Chưa đặt".into();
        }
        let mut parts: Vec<String> = Vec::new();
        for (bit, name) in [
            (1, labels.ctrl),
            (2, labels.alt),
            (4, labels.meta),
            (8, labels.shift),
        ] {
            if self.modifiers & bit != 0 {
                parts.push(name.into());
            }
        }
        if self.key != 0 {
            parts.push(key_name(self.key));
        }
        parts.join(" + ")
    }
}

/// A readable name for a canonical virtual key.
pub fn key_name(vk: u16) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x20 => "Space".into(),
        0xC0 => "`".into(),
        0xBD => "-".into(),
        0xBB => "=".into(),
        0xDB => "[".into(),
        0xDD => "]".into(),
        0xDC => "\\".into(),
        0xBA => ";".into(),
        0xDE => "'".into(),
        0xBC => ",".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        _ => format!("0x{vk:02X}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CaseMode {
    #[default]
    Keep,
    Upper,
    Lower,
    Sentence,
    Words,
}

impl CaseMode {
    pub const ALL: [CaseMode; 5] = [
        CaseMode::Keep,
        CaseMode::Upper,
        CaseMode::Lower,
        CaseMode::Sentence,
        CaseMode::Words,
    ];

    pub fn name(self) -> &'static str {
        match self {
            CaseMode::Keep => "Giữ nguyên",
            CaseMode::Upper => "CHỮ HOA",
            CaseMode::Lower => "chữ thường",
            CaseMode::Sentence => "Hoa đầu câu",
            CaseMode::Words => "Hoa Đầu Từ",
        }
    }

    pub fn core(self) -> vimek_core::convert::Case {
        use vimek_core::convert::Case;
        match self {
            CaseMode::Keep => Case::Keep,
            CaseMode::Upper => Case::Upper,
            CaseMode::Lower => Case::Lower,
            CaseMode::Sentence => Case::Sentence,
            CaseMode::Words => Case::Words,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConvertSettings {
    pub from: Charset,
    pub to: Charset,
    pub case: CaseMode,
    pub strip_marks: bool,
    pub hotkey: Hotkey,
}

impl Default for ConvertSettings {
    fn default() -> Self {
        ConvertSettings {
            from: Charset::Tcvn3,
            to: Charset::Unicode,
            case: CaseMode::Keep,
            strip_marks: false,
            hotkey: Hotkey::NONE,
        }
    }
}

/// The ways of typing offered in settings and menu bar/tray: Telex or VNI, each with or without
/// AI suggestions, or AI alone. Stored as `method`, `ai_suggest` and `ai_only`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typing {
    Ai,
    TelexAi,
    VniAi,
    Telex,
    Vni,
}

impl Typing {
    pub const ALL: [Typing; 5] = [
        Typing::Ai,
        Typing::TelexAi,
        Typing::VniAi,
        Typing::Telex,
        Typing::Vni,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Typing::Ai => "AI",
            Typing::TelexAi => "Telex + AI",
            Typing::VniAi => "VNI + AI",
            Typing::Telex => "Telex",
            Typing::Vni => "VNI",
        }
    }

    pub fn has_ai(self) -> bool {
        !matches!(self, Typing::Telex | Typing::Vni)
    }

    pub fn is_telex(self) -> bool {
        matches!(self, Typing::Telex | Typing::TelexAi)
    }
}

/// Telex sub-option: standard Telex, Simple Telex 1, or Simple Telex 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TelexVariant {
    Standard,
    Simple1,
    Simple2,
}

impl TelexVariant {
    pub const ALL: [TelexVariant; 3] = [
        TelexVariant::Standard,
        TelexVariant::Simple1,
        TelexVariant::Simple2,
    ];

    pub fn name(self) -> &'static str {
        match self {
            TelexVariant::Standard => "Telex",
            TelexVariant::Simple1 => "Telex đơn giản 1",
            TelexVariant::Simple2 => "Telex đơn giản 2",
        }
    }

    pub fn method(self) -> InputMethod {
        match self {
            TelexVariant::Standard => InputMethod::Telex,
            TelexVariant::Simple1 => InputMethod::SimpleTelex1,
            TelexVariant::Simple2 => InputMethod::SimpleTelex2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // Typing
    pub vietnamese: bool,
    pub method: InputMethod,
    pub charset: Charset,
    pub spell_check: bool,
    pub restore_invalid: bool,
    /// Undo one slip of the fingers when a word ends (`haongf` → `hoàng`); needs the AI bundle.
    pub typo_repair: bool,
    pub modern_tone: bool,
    pub quick_telex: bool,
    pub quick_initial: bool,
    pub quick_final: bool,
    pub allow_foreign_consonants: bool,
    pub auto_capitalize: bool,
    pub escape_restores: bool,
    // Macros
    pub macros_enabled: bool,
    pub macro_in_english: bool,
    pub macro_auto_caps: bool,
    pub macros: Vec<(String, String)>,
    // Switching
    pub switch_hotkey: Hotkey,
    pub sound: bool,
    /// Remember Vietnamese/English per application.
    pub per_app: bool,
    pub app_modes: BTreeMap<String, bool>,
    /// Applications (lowercase executable on Windows, bundle ID or app name on macOS)
    /// where VIMEK always types English.
    pub english_apps: Vec<String>,
    /// Applications where VIMEK lets every key through as it is and fixes the text right after,
    /// so a game sees W/A/S/D while its chat still gets Vietnamese.
    pub game_apps: Vec<String>,
    /// Popular games get game mode without being added to `game_apps`.
    pub known_games: bool,
    /// Let keys through when the active keyboard layout is not English.
    pub only_english_layout: bool,
    /// Work around browser address-bar (and Spotlight on macOS) autocomplete swallowing Backspace.
    pub fix_browser: bool,
    // System
    pub start_with_windows: bool,
    pub run_as_admin: bool,
    /// macOS LaunchAgent login startup.
    pub start_at_login: bool,
    // AI suggestions
    pub ai_suggest: bool,
    /// Typing "AI": keys reach the screen as typed, without Telex or VNI, and AI suggestions add
    /// the marks. `ai_suggest` is on with it.
    pub ai_only: bool,
    pub ai_personalize: bool,
    /// AI applies its first suggestion by itself when Space ends an unspaced chunk and it is sure
    /// enough: 1 (bold) to 10 (only when nearly certain); 0 shows the numbered list instead.
    /// Backspace right after gives back the keys as typed and teaches the model.
    pub ai_auto_level: u8,
    /// Automatic mode: at a punctuation mark, read the whole clause typed since the last one
    /// again and replace it when the model is sure (Backspace right after gives it back).
    pub ai_reread_clause: bool,
    pub ai_suggest_port: u16,
    // OS IME (TSF on Windows, InputMethodKit on macOS)
    pub ime_enabled: bool,
    pub ime_underline: bool,
    pub ime_fallback_hook: bool,
    /// Check GitHub once a day for a newer release and offer it.
    pub check_updates: bool,
    /// Opt-in anonymous data sharing (`docs/data-sharing.md`).
    pub sharing: vimek_insights::Sharing,
    pub convert: ConvertSettings,
}

impl Default for Settings {
    fn default() -> Self {
        let o = Options::default();
        Settings {
            vietnamese: true,
            method: o.method,
            charset: o.charset,
            spell_check: o.spell_check,
            restore_invalid: o.restore_invalid,
            typo_repair: o.typo_repair,
            modern_tone: o.modern_tone,
            quick_telex: o.quick_telex,
            quick_initial: o.quick_initial,
            quick_final: o.quick_final,
            allow_foreign_consonants: o.allow_foreign_consonants,
            auto_capitalize: o.auto_capitalize,
            escape_restores: o.escape_restores,
            macros_enabled: false,
            macro_in_english: false,
            macro_auto_caps: true,
            macros: Vec::new(),
            switch_hotkey: Hotkey::CTRL_ALT,
            sound: true,
            per_app: false,
            app_modes: BTreeMap::new(),
            english_apps: Vec::new(),
            game_apps: Vec::new(),
            known_games: true,
            only_english_layout: true,
            fix_browser: true,
            start_with_windows: false,
            run_as_admin: false,
            start_at_login: false,
            ai_suggest: false,
            ai_only: false,
            ai_personalize: true,
            ai_auto_level: 5,
            ai_reread_clause: true,
            ai_suggest_port: 8765,
            ime_enabled: false,
            ime_underline: true,
            ime_fallback_hook: true,
            check_updates: true,
            sharing: vimek_insights::Sharing::default(),
            convert: ConvertSettings::default(),
        }
    }
}

impl Settings {
    /// The way of typing chosen.
    pub fn typing(&self) -> Typing {
        match (self.ai_only, self.method == InputMethod::Vni, self.ai_suggest) {
            (true, _, _) => Typing::Ai,
            (false, true, true) => Typing::VniAi,
            (false, true, false) => Typing::Vni,
            (false, false, true) => Typing::TelexAi,
            (false, false, false) => Typing::Telex,
        }
    }

    /// AI alone reads the keys as Telex does, so suggestions are chosen with 1-5.
    /// Switching between `Telex` and `Telex + AI` preserves the chosen Telex variant.
    pub fn set_typing(&mut self, typing: Typing) {
        self.ai_only = typing == Typing::Ai;
        self.ai_suggest = typing.has_ai();
        self.method = match typing {
            Typing::VniAi | Typing::Vni => InputMethod::Vni,
            Typing::Ai => InputMethod::Telex,
            Typing::TelexAi | Typing::Telex => match self.method {
                InputMethod::SimpleTelex1 | InputMethod::SimpleTelex2 => self.method,
                _ => InputMethod::Telex,
            },
        };
    }

    pub fn telex_variant(&self) -> TelexVariant {
        match self.method {
            InputMethod::SimpleTelex1 => TelexVariant::Simple1,
            InputMethod::SimpleTelex2 => TelexVariant::Simple2,
            _ => TelexVariant::Standard,
        }
    }

    pub fn set_telex_variant(&mut self, variant: TelexVariant) {
        if self.typing().is_telex() {
            self.method = variant.method();
        }
    }

    pub fn typing_label(&self) -> &'static str {
        match (self.typing(), self.telex_variant()) {
            (Typing::Telex, TelexVariant::Simple1) => "Telex đơn giản 1",
            (Typing::Telex, TelexVariant::Simple2) => "Telex đơn giản 2",
            (Typing::TelexAi, TelexVariant::Simple1) => "Telex đơn giản 1 + AI",
            (Typing::TelexAi, TelexVariant::Simple2) => "Telex đơn giản 2 + AI",
            (typing, _) => typing.name(),
        }
    }

    pub fn options(&self) -> Options {
        Options {
            method: self.method,
            charset: self.charset,
            spell_check: self.spell_check,
            restore_invalid: self.restore_invalid,
            typo_repair: self.typo_repair,
            typo_touch: false, // physical keyboards
            modern_tone: self.modern_tone,
            quick_telex: self.quick_telex,
            quick_initial: self.quick_initial,
            quick_final: self.quick_final,
            allow_foreign_consonants: self.allow_foreign_consonants,
            auto_capitalize: self.auto_capitalize,
            escape_restores: self.escape_restores,
            macros: self.macros_enabled,
            // Typing "AI" turns composition off, as English does; text expansion still belongs
            // to Vietnamese there.
            macro_in_english: self.macro_in_english || (self.ai_only && self.vietnamese),
            macro_auto_caps: self.macro_auto_caps,
        }
    }

    pub fn macro_table(&self) -> MacroTable {
        let mut t = MacroTable::new();
        for (k, v) in &self.macros {
            t.insert(k, v);
        }
        t
    }

    pub fn dir() -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            if let Some(dir) = std::env::var_os("VIMEK_DATA_DIR") {
                return PathBuf::from(dir);
            }
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            return home
                .join("Library")
                .join("Application Support")
                .join("VIMEK");
        }
        #[cfg(windows)]
        {
            let base = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            return base.join("VIMEK");
        }
        #[cfg(all(not(windows), not(target_os = "macos")))]
        {
            let base = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .unwrap_or_else(|| PathBuf::from("."));
            base.join("VIMEK")
        }
    }

    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("VIMEK_SETTINGS") {
            return PathBuf::from(p);
        }
        Settings::dir().join("settings.json")
    }

    /// Reads settings from `path`. Damaged JSON is backed up as `<file>.bak`.
    pub fn load_from(path: &Path) -> Settings {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Settings::default();
        };
        match serde_json::from_str::<Settings>(&text) {
            Ok(mut s) => {
                if s.ai_only {
                    s.set_typing(Typing::Ai);
                }
                s
            }
            Err(_) => {
                let _ = std::fs::copy(path, path.with_extension("json.bak"));
                Settings::default()
            }
        }
    }

    pub fn load() -> Settings {
        Self::load_from(&Settings::path())
    }

    /// Writes atomically to `path`: temporary file, then rename.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)?;
            }
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_string_pretty(self).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&tmp, path)
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Settings::path())
    }

    pub fn modified_at(path: &Path) -> Option<std::time::SystemTime> {
        std::fs::metadata(path).and_then(|m| m.modified()).ok()
    }

    pub fn modified() -> Option<std::time::SystemTime> {
        Self::modified_at(&Settings::path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_modifier_labels() {
        assert_eq!(Hotkey::CTRL_ALT.label_with(ModifierLabels::MACOS), "Control + Option");
        assert_eq!(Hotkey::CTRL_SHIFT.label_with(ModifierLabels::MACOS), "Control + Shift");
        assert_eq!(
            Hotkey {
                modifiers: 4 | 8,
                key: 0x56
            }
            .label_with(ModifierLabels::MACOS),
            "Command + Shift + V"
        );
    }
}

