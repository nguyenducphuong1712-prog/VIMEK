//! The hook's key handling, end to end: physical key events in, the keys VIMEK sends applied to a
//! simulated text field. No global input is touched.

use super::*;
use crate::keymap::{classify, KeyKind};
use windows::Win32::UI::Input::KeyboardAndMouse::{KEYEVENTF_KEYUP, KEYEVENTF_UNICODE};

const SHIFT_VK: u16 = 0xA0;
const CTRL_VK: u16 = 0xA2;
const ALT_VK: u16 = 0xA4;

/// The settings are process-wide: one field at a time.
/// Process-wide settings synchronization is shared via `crate::state::TEST_LOCK`.

struct Field {
    hook: HookState,
    text: Vec<char>,
    shift: bool,
    /// Ctrl or Alt held: the field runs a shortcut instead of typing.
    command: bool,
    /// Keys that reached the application, in order: let through or sent as keys (not text).
    reached: Vec<u16>,
    previous_settings: Settings,
    _serial: std::sync::MutexGuard<'static, ()>,
}

impl Field {
    fn new(settings: Settings) -> Field {
        let serial = crate::state::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (previous_settings, _) = crate::state::snapshot();
        crate::state::update(|s| *s = settings.clone());
        Field { hook: HookState::new(false), text: Vec::new(), shift: false, command: false, reached: Vec::new(), previous_settings, _serial: serial }
    }

    /// One physical key event, as the hook gets it. Returns whether the hook swallowed it.
    fn event(&mut self, vk: u16, down: bool) -> bool {
        if vk == SHIFT_VK {
            self.shift = down;
        }
        if vk == CTRL_VK || vk == ALT_VK {
            self.command = down;
        }
        SENT.with(|s| s.borrow_mut().clear());
        let swallowed = self.hook.key(vk, 0, false, down);
        if !swallowed && down {
            self.reached.push(vk);
            self.natural(vk);
        }
        let sent = SENT.with(|s| std::mem::take(&mut *s.borrow_mut()));
        for input in sent {
            let ki = unsafe { input.Anonymous.ki };
            if ki.dwFlags.0 & KEYEVENTF_KEYUP.0 != 0 {
                continue;
            }
            if ki.dwFlags.0 & KEYEVENTF_UNICODE.0 != 0 {
                self.text.push(char::from_u32(ki.wScan as u32).unwrap());
            } else {
                if ki.wVk.0 != 0x08 {
                    self.reached.push(ki.wVk.0);
                }
                self.natural(ki.wVk.0);
            }
        }
        swallowed
    }

    /// What the field does with a key VIMEK let through or sent.
    fn natural(&mut self, vk: u16) {
        if self.command {
            return;
        }
        match classify(vk, self.shift, false) {
            KeyKind::Char(c) => self.text.push(c),
            KeyKind::Backspace => {
                self.text.pop();
            }
            _ => {}
        }
    }

    fn tap(&mut self, vk: u16) -> bool {
        let swallowed = self.event(vk, true);
        self.event(vk, false);
        swallowed
    }

    fn chord(&mut self, a: u16, b: u16) {
        self.event(a, true);
        self.event(b, true);
        self.event(b, false);
        self.event(a, false);
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            let _ = match c {
                'a'..='z' => self.tap(c.to_ascii_uppercase() as u16),
                'A'..='Z' => {
                    self.event(SHIFT_VK, true);
                    self.tap(c as u16);
                    self.event(SHIFT_VK, false)
                }
                '0'..='9' => self.tap(c as u16),
                ' ' => self.tap(0x20),
                '.' => self.tap(0xBE),
                '/' => self.tap(0xBF),
                '-' => self.tap(0xBD),
                '[' => self.tap(0xDB),
                ']' => self.tap(0xDD),
                '{' | '}' => {
                    self.event(SHIFT_VK, true);
                    self.tap(if c == '{' { 0xDB } else { 0xDD });
                    self.event(SHIFT_VK, false)
                }
                '\u{8}' => self.tap(0x08),
                _ => panic!("no key for {c:?}"),
            };
        }
    }

    fn text(&self) -> String {
        self.text.iter().collect()
    }
}

impl Drop for Field {
    fn drop(&mut self) {
        crate::state::update(|settings| *settings = self.previous_settings.clone());
    }
}

fn settings() -> Settings {
    Settings { only_english_layout: false, fix_browser: false, ..Settings::default() }
}

#[test]
fn typing_through_the_hook() {
    let mut f = Field::new(settings());
    f.type_text("Tooi yeeu tieengs Vieetj. ");
    f.type_text("dduwowngf windows hoans\u{8}");
    assert_eq!(f.text(), "Tôi yêu tiếng Việt. đường windows hóa");
}

#[test]
fn vni_through_the_hook() {
    let mut f = Field::new(Settings { method: vimek_core::InputMethod::Vni, ..settings() });
    f.type_text("tie6ng1 Vie6t5 2026");
    assert_eq!(f.text(), "tiếng Việt 2026");
}

#[test]
fn ctrl_alt_switches_to_english_and_back() {
    let mut f = Field::new(settings());
    f.chord(CTRL_VK, ALT_VK);
    f.type_text("tieengs ");
    f.chord(CTRL_VK, ALT_VK);
    f.type_text("tieengs");
    assert_eq!(f.text(), "tieengs tiếng");
}

#[test]
fn ctrl_shift_preset_and_custom_key() {
    let mut f = Field::new(Settings { switch_hotkey: crate::settings::Hotkey::CTRL_SHIFT, ..settings() });
    f.chord(CTRL_VK, ALT_VK); // not the shortcut any more
    f.type_text("aa");
    f.chord(CTRL_VK, SHIFT_VK);
    f.type_text(" aa");
    assert_eq!(f.text(), "â aa");
    drop(f);

    let custom = crate::settings::Hotkey { modifiers: vimek_core::shortcut::ALT, key: 0x5A };
    let mut f = Field::new(Settings { switch_hotkey: custom, ..settings() });
    f.chord(ALT_VK, 0x5A); // Alt+Z, swallowed
    f.type_text("aa");
    assert_eq!(f.text(), "aa");
}

#[test]
fn shortcuts_with_ctrl_type_nothing_and_end_the_word() {
    let mut f = Field::new(settings());
    f.type_text("tiee");
    f.chord(CTRL_VK, 0x43); // Ctrl+C
    f.type_text("s");
    assert_eq!(f.text(), "tiês");
}

#[test]
fn english_only_applications() {
    let mut f = Field::new(Settings { english_apps: vec!["code.exe".into()], ..settings() });
    f.hook.exe = "code.exe".into();
    f.hook.english_app = true;
    f.hook.engine.set_vietnamese(false);
    f.type_text("tieengs");
    assert_eq!(f.text(), "tieengs");
}

#[test]
fn macros_through_the_hook() {
    let macros = vec![("vn".to_string(), "Việt Nam".to_string())];
    let mut f = Field::new(Settings { macros_enabled: true, macros, ..settings() });
    f.type_text("vn VN ");
    assert_eq!(f.text(), "Việt Nam VIỆT NAM ");
}

#[test]
fn symbol_and_digit_macros_expand_through_the_hook() {
    for (keys, expected) in [("/- ", "divider "), ("/wb ", "welcome back "),
        ("/in41\u{8}2 ", "info two ")] {
        let macros = vec![("/-".into(), "divider".into()), ("/wb".into(), "welcome back".into()),
            ("/in41".into(), "info one".into()), ("/in42".into(), "info two".into())];
        let mut f = Field::new(Settings { macros_enabled: true, macros, ..settings() });
        f.type_text(keys);
        assert_eq!(f.text(), expected, "keys {keys:?}");
    }
}

#[test]
fn telex_bracket_undo_and_simple_bracket_passthrough_reach_the_field() {
    let mut f = Field::new(settings());
    f.type_text("[["); assert_eq!(f.text(), "[");
    drop(f);
    for method in [vimek_core::InputMethod::SimpleTelex1, vimek_core::InputMethod::SimpleTelex2] {
        let mut f = Field::new(Settings { method, ..settings() });
        f.type_text("[ ] { } [[ ]]");
        assert_eq!(f.text(), "[ ] { } [[ ]]", "method {method:?}");
    }
}

#[test]
fn legacy_charset_through_the_hook() {
    let mut f = Field::new(Settings { charset: vimek_core::Charset::VniWindows, ..settings() });
    f.type_text("as");
    assert_eq!(f.text(), "a\u{F9}");
}

#[test]
fn settings_changed_elsewhere_reach_the_hook() {
    let mut f = Field::new(settings());
    f.type_text("caan ");
    crate::state::update(|s| s.method = vimek_core::InputMethod::Vni);
    f.type_text("ca6n caan");
    assert_eq!(f.text(), "cân cân caan");
}

#[test]
fn a_modifier_released_out_of_sight_does_not_stick() {
    let mut f = Field::new(settings());
    f.event(0x5B, true); // Win down, then Win+L: the release happens on the lock screen
    PHYSICAL.with(|p| *p.borrow_mut() = Some([0, 0]));
    f.type_text("aa");
    PHYSICAL.with(|p| *p.borrow_mut() = None);
    assert_eq!(f.text(), "â");
}

#[test]
fn a_shortcut_needs_a_modifier() {
    let bare = crate::settings::Hotkey { modifiers: 0, key: 0x43 };
    let convert = crate::settings::ConvertSettings { hotkey: bare, ..Default::default() };
    let mut f = Field::new(Settings { switch_hotkey: bare, convert, ..settings() });
    f.type_text("cc");
    assert_eq!(f.text(), "cc");
}

#[test]
fn altgr_is_not_ctrl_alt() {
    let mut f = Field::new(settings());
    // AltGr: a made-up left Ctrl (scan code 0x21D) and the right Alt.
    for down in [true, false] {
        if down {
            f.hook.key(CTRL_VK, 0x21D, false, true);
            f.event(0xA5, true);
        } else {
            f.event(0xA5, false);
            f.hook.key(CTRL_VK, 0x21D, false, false);
        }
    }
    f.type_text("aa");
    assert_eq!(f.text(), "â");
}

#[test]
fn punctuation_takes_the_place_of_the_space_after_a_suggestion() {
    let mut f = Field::new(settings());
    // As left by a chosen suggestion: the text, then the space VIMEK typed.
    f.text.extend("xin chào ".chars());
    f.hook.auto_space = true;
    f.type_text(".");
    assert_eq!(f.text(), "xin chào.");
}

#[test]
fn other_keys_keep_the_space_after_a_suggestion() {
    let mut f = Field::new(settings());
    f.text.extend("xin chào ".chars());
    f.hook.auto_space = true;
    f.type_text("baan");
    assert_eq!(f.text(), "xin chào bân");
    // Only the key right after the suggestion counts.
    f.type_text(" .");
    assert_eq!(f.text(), "xin chào bân .");
}

#[test]
fn a_space_right_after_a_suggestion_is_not_doubled() {
    let mut f = Field::new(settings());
    f.text.extend("xin chào ".chars());
    f.hook.auto_space = true;
    f.type_text(" baan");
    assert_eq!(f.text(), "xin chào bân");
}

#[test]
fn telex_brackets_after_a_suggestion_are_letters() {
    let mut f = Field::new(settings());
    f.text.extend("xin chào ".chars());
    f.hook.auto_space = true;
    f.tap(0xDD); // `]`: ư in Telex
    assert_eq!(f.text(), "xin chào ư");
}

#[test]
fn punctuation_stays_in_the_suggestion_chunk() {
    let mut f = Field::new(Settings { ai_suggest: true, ..settings() });
    f.type_text("Hello xinchao");
    f.tap(0xBC); // `,`
    f.type_text("toilaGia");
    assert_eq!(f.text(), "Hello xinchao,toilaGia");
    assert_eq!(f.hook.run.window(), "xinchao,toilaGia");
    assert_eq!(f.hook.run.model_raw(), "xinchao,toilaGia");
    assert_eq!(f.hook.run.context(), "Hello ");
    // Enter still ends everything.
    f.tap(0x0D);
    assert!(f.hook.run.is_empty());
    crate::suggest::hide();
}

#[test]
fn password_fields_get_no_suggestions() {
    let mut f = Field::new(Settings { ai_suggest: true, ..settings() });
    f.type_text("xin");
    assert_eq!(f.hook.run.window(), "xin");
    PASSWORD_FOCUS.with(|p| p.set(true));
    f.type_text("chao");
    let kept = f.hook.run.is_empty();
    PASSWORD_FOCUS.with(|p| p.set(false));
    crate::suggest::hide();
    // Nothing typed in the field is kept for a suggestion request; typing itself is unchanged.
    assert!(kept);
    assert_eq!(f.text(), "xinchao");
}

const WIN_VK: u16 = 0x5B;
const F1_VK: u16 = 0x70;
const F2_VK: u16 = 0x71;
const F3_VK: u16 = 0x72;
const F4_VK: u16 = 0x73;
const F5_VK: u16 = 0x74;
const ESC_VK: u16 = 0x1B;

fn vni_ai_settings() -> Settings {
    Settings {
        method: vimek_core::InputMethod::Vni,
        ai_suggest: true,
        charset: vimek_core::Charset::Unicode,
        ..settings()
    }
}

#[test]
fn vni_ai_enabled_vietnamese_unicode_collects_run() {
    let mut f = Field::new(vni_ai_settings());
    f.type_text("To6i ye6u tie6ng1");
    assert_eq!(f.text(), "Tôi yêu tiếng");
    assert_eq!(f.hook.run.context(), "Tôi yêu ");
    assert_eq!(f.hook.run.window(), "tiếng");
    assert_eq!(f.hook.run.model_raw(), "tieng");
    crate::suggest::hide();
}

#[test]
fn vni_ai_disabled_english_and_non_unicode_collect_no_run() {
    // AI disabled.
    {
        let mut f = Field::new(Settings { ai_suggest: false, ..vni_ai_settings() });
        f.type_text("tie6ng1");
        assert_eq!(f.text(), "tiếng");
        assert!(f.hook.run.is_empty());
        crate::suggest::hide();
    }
    // English mode (toggled via Ctrl+Alt).
    {
        let mut f = Field::new(vni_ai_settings());
        f.chord(CTRL_VK, ALT_VK);
        f.type_text("tie6ng1");
        assert_eq!(f.text(), "tie6ng1");
        assert!(f.hook.run.is_empty());
        crate::suggest::hide();
    }
    // Non-Unicode charset.
    for charset in [vimek_core::Charset::VniWindows, vimek_core::Charset::Tcvn3] {
        let mut f = Field::new(Settings { charset, ..vni_ai_settings() });
        f.type_text("tie6ng1");
        assert!(f.hook.run.is_empty(), "charset {charset:?} should not collect run");
        crate::suggest::hide();
    }
}

#[test]
fn vni_digits_remain_normal_keys_when_suggestions_are_shown() {
    let candidates = ["cand1", "cand2", "cand3", "cand4", "cand5"];
    let cases = [
        ("tie6ng", '1', "tiếng"),
        ("ta", '2', "tà"),
        ("ta", '3', "tả"),
        ("ta", '4', "tã"),
        ("ta", '5', "tạ"),
        ("ta", '6', "tâ"),
        ("to", '7', "tơ"),
        ("ta", '8', "tă"),
        ("d", '9', "đ"),
        ("ta1", '0', "ta"),
        ("v", '1', "v1"),
    ];

    for (prefix, digit, want) in cases {
        let mut f = Field::new(vni_ai_settings());
        f.type_text(prefix);
        crate::suggest::test_show(&f.hook.run, &candidates);
        f.tap(digit as u16);
        assert_eq!(f.text(), want, "prefix={prefix:?} digit={digit:?}");
        crate::suggest::hide();
    }
}

#[test]
fn vni_bare_f1_to_f5_select_all_five_candidates() {
    let candidates = ["xin chào", "xín chảo", "xìn chào", "xin chảo", "xin cháo"];
    let keys = [F1_VK, F2_VK, F3_VK, F4_VK, F5_VK];

    for (vk, cand) in keys.into_iter().zip(candidates) {
        let mut f = Field::new(vni_ai_settings());
        f.type_text("xinchao");
        crate::suggest::test_show(&f.hook.run, &candidates);
        f.tap(vk);
        assert_eq!(f.text(), format!("{cand} "), "vk={vk:#x}");
        crate::suggest::hide();
    }
}

#[test]
fn vni_modified_fn_keys_do_not_select() {
    let candidates = ["xin chào", "xin cháo"];
    for modifier in [SHIFT_VK, CTRL_VK, ALT_VK, WIN_VK] {
        let mut f = Field::new(vni_ai_settings());
        f.type_text("xinchao");
        crate::suggest::test_show(&f.hook.run, &candidates);
        f.chord(modifier, F1_VK);
        assert_eq!(f.text(), "xinchao", "modifier={modifier:#x} + F1 must not select");
        crate::suggest::hide();
    }
}

#[test]
fn telex_f1_does_not_select_and_digits_1_to_5_still_select() {
    let candidates = ["xin chào", "xín chảo", "xìn chào", "xin chảo", "xin cháo"];
    // F1 must not select in Telex.
    {
        let mut f = Field::new(Settings { ai_suggest: true, ..settings() });
        f.type_text("xinchao");
        crate::suggest::test_show(&f.hook.run, &candidates);
        f.tap(F1_VK);
        assert_eq!(f.text(), "xinchao");
        crate::suggest::hide();
    }
    // Digits 1-5 still select in Telex.
    for (digit, cand) in ('1'..='5').zip(candidates) {
        let mut f = Field::new(Settings { ai_suggest: true, ..settings() });
        f.type_text("xinchao");
        crate::suggest::test_show(&f.hook.run, &candidates);
        f.tap(digit as u16);
        assert_eq!(f.text(), format!("{cand} "), "telex digit={digit}");
        crate::suggest::hide();
    }
}

#[test]
fn vni_esc_keeps_typed_text_and_dismisses_popup() {
    let mut f = Field::new(vni_ai_settings());
    f.type_text("xinchao");
    crate::suggest::test_show(&f.hook.run, &["xin chào", "xin cháo"]);
    f.tap(ESC_VK);
    assert_eq!(f.text(), "xinchao");
    // Popup is dismissed, so a subsequent F1 must not replace text.
    f.tap(F1_VK);
    assert_eq!(f.text(), "xinchao");
    crate::suggest::hide();
}

#[test]
fn vni_space_acts_normally_when_suggestions_shown() {
    let mut f = Field::new(vni_ai_settings());
    f.type_text("xinchao");
    crate::suggest::test_show(&f.hook.run, &["xin chào"]);
    f.tap(0x20);
    assert_eq!(f.text(), "xinchao ");
    crate::suggest::hide();
}

#[test]
fn vni_selection_handles_double_space_suppression_and_punctuation_substitution() {
    // Double-space suppression right after VNI F1 selection.
    {
        let mut f = Field::new(vni_ai_settings());
        f.type_text("xinchao");
        crate::suggest::test_show(&f.hook.run, &["xin chào"]);
        f.tap(F1_VK);
        assert_eq!(f.text(), "xin chào ");
        f.type_text(" ba6n");
        assert_eq!(f.text(), "xin chào bân");
        crate::suggest::hide();
    }
    // Punctuation substitution right after VNI F1 selection.
    {
        let mut f = Field::new(vni_ai_settings());
        f.type_text("xinchao");
        crate::suggest::test_show(&f.hook.run, &["xin chào"]);
        f.tap(F1_VK);
        assert_eq!(f.text(), "xin chào ");
        f.type_text(".");
        assert_eq!(f.text(), "xin chào.");
        crate::suggest::hide();
    }
}

#[test]
fn vni_missing_index_and_stale_popup_do_not_replace_text() {
    // Missing candidate index (only 2 candidates shown, press F3/F4/F5):
    // keys must be swallowed and leave both text and run unchanged.
    {
        let mut f = Field::new(vni_ai_settings());
        f.type_text("xinchao");
        crate::suggest::test_show(&f.hook.run, &["xin chào", "xin cháo"]);
        assert!(f.tap(F3_VK), "missing-index F3 must be swallowed while popup is visible");
        assert!(f.tap(F4_VK), "missing-index F4 must be swallowed while popup is visible");
        assert!(f.tap(F5_VK), "missing-index F5 must be swallowed while popup is visible");
        assert_eq!(f.text(), "xinchao");
        assert_eq!(f.hook.run.window(), "xinchao");
        assert_eq!(f.hook.run.model_raw(), "xinchao");
        crate::suggest::hide();
    }
    // Stale popup snapshot (run advanced after test_show):
    // bare F1/F5 must still be swallowed and leave both text and run unchanged.
    {
        let mut f = Field::new(vni_ai_settings());
        f.type_text("xin");
        crate::suggest::test_show(&f.hook.run, &["xịn", "xỉn"]);
        f.type_text("chao");
        assert!(f.tap(F1_VK), "stale-popup F1 must be swallowed while popup is visible");
        assert!(f.tap(F5_VK), "stale-popup F5 must be swallowed while popup is visible");
        assert_eq!(f.text(), "xinchao");
        assert_eq!(f.hook.run.window(), "xinchao");
        assert_eq!(f.hook.run.model_raw(), "xinchao");
        crate::suggest::hide();
    }
}

#[test]
fn vni_fn_keys_pass_through_when_no_popup_visible() {
    let mut f = Field::new(vni_ai_settings());
    crate::suggest::hide();
    f.type_text("tie6ng1");
    assert!(!f.tap(F1_VK), "F1 must pass through when no popup is visible");
    assert!(!f.tap(F5_VK), "F5 must pass through when no popup is visible");
    assert_eq!(f.text(), "tiếng");
    crate::suggest::hide();
}

#[test]
fn switching_input_method_mid_chunk_clears_suggestion_run() {
    // VNI -> Telex mid-chunk.
    {
        let mut f = Field::new(vni_ai_settings());
        f.type_text("xinchao");
        assert_eq!(f.hook.run.window(), "xinchao");
        crate::state::update(|s| s.method = vimek_core::InputMethod::Telex);
        f.type_text("ta");
        assert_eq!(f.hook.run.window(), "ta");
        crate::suggest::hide();
    }
    // Telex -> VNI mid-chunk.
    {
        let mut f = Field::new(Settings { ai_suggest: true, ..settings() });
        f.type_text("xinchao");
        assert_eq!(f.hook.run.window(), "xinchao");
        crate::state::update(|s| s.method = vimek_core::InputMethod::Vni);
        f.type_text("ta1");
        assert_eq!(f.hook.run.window(), "tá");
        assert_eq!(f.hook.run.model_raw(), "ta");
        crate::suggest::hide();
    }
}

#[test]
fn vni_password_fields_never_collect_suggestion_runs() {
    let mut f = Field::new(vni_ai_settings());
    f.type_text("tie6ng1 ");
    assert_eq!(f.hook.run.context(), "tiếng ");
    PASSWORD_FOCUS.with(|p| p.set(true));
    f.type_text("Vie6t5");
    let empty = f.hook.run.is_empty();
    PASSWORD_FOCUS.with(|p| p.set(false));
    crate::suggest::hide();
    assert!(empty);
    assert_eq!(f.text(), "tiếng Việt");
}

impl Field {
    /// Presses a key; whether the application got that key itself first (let through or sent
    /// back as a key), before any text VIMEK typed.
    fn key_reaches(&mut self, vk: u16) -> bool {
        let before = self.reached.len();
        self.event(vk, true);
        self.reached.get(before) == Some(&vk)
    }
}

fn game_field() -> Field {
    let mut f = Field::new(Settings { game_apps: vec!["game.exe".into()], ..settings() });
    f.hook.exe = "game.exe".into();
    f.hook.game_app = true;
    f
}

#[test]
fn game_mode_w_reaches_the_game_and_types_u_horn() {
    let mut f = game_field();
    assert!(f.key_reaches(0x57), "the game must get the W key in game mode");
    assert!(!f.event(0x57, false), "W keyup must not be swallowed in game mode");
    assert_eq!(f.text(), "ư");
    drop(f); // one field at a time: each holds the settings lock

    let mut f2 = game_field();
    f2.type_text("w");
    assert_eq!(f2.text(), "ư");
}

#[test]
fn game_mode_telex_sentence_every_key_reaches_the_game() {
    let mut f = game_field();
    for c in "dduwowngf tieengs Vieetj".chars() {
        match c {
            'a'..='z' => {
                let vk = c.to_ascii_uppercase() as u16;
                assert!(f.key_reaches(vk), "the game must get the key for {c:?}");
                assert!(!f.event(vk, false), "keyup for {c:?} must not be swallowed in game mode");
            }
            'A'..='Z' => {
                let vk = c as u16;
                assert!(!f.event(SHIFT_VK, true), "shift keydown must not be swallowed in game mode");
                assert!(f.key_reaches(vk), "the game must get the key for {c:?}");
                assert!(!f.event(vk, false), "keyup for {c:?} must not be swallowed in game mode");
                assert!(!f.event(SHIFT_VK, false), "shift keyup must not be swallowed in game mode");
            }
            ' ' => {
                assert!(f.key_reaches(0x20), "the game must get Space");
                assert!(!f.event(0x20, false), "space keyup must not be swallowed in game mode");
            }
            _ => panic!("unexpected test char {c:?}"),
        }
    }
    assert_eq!(f.text(), "đường tiếng Việt");
}

#[test]
fn game_mode_held_w_auto_repeat_passes_through_and_resets_word() {
    let mut f = game_field();
    assert!(f.key_reaches(0x57), "the game must get the first W");
    assert_eq!(f.text(), "ư");
    assert!(!f.event(0x57, true), "first W repeat must not be swallowed");
    assert!(!f.event(0x57, true), "second W repeat must not be swallowed");
    assert!(!f.event(0x57, true), "third W repeat must not be swallowed");
    assert!(!f.event(0x57, false), "W keyup must not be swallowed");
    assert_eq!(f.text(), "ưwww");

    // Typing "a" afterwards starts a fresh word rather than continuing the pre-repeat word.
    f.type_text("a");
    assert_eq!(f.text(), "ưwwwa");
    f.type_text("s");
    assert_eq!(f.text(), "ưwwwá");
}

struct KeyReleasedUnseenGuard;

impl KeyReleasedUnseenGuard {
    fn set(value: bool) -> Self {
        KEY_RELEASED_UNSEEN.with(|k| k.set(value));
        Self
    }
}

impl Drop for KeyReleasedUnseenGuard {
    fn drop(&mut self) {
        KEY_RELEASED_UNSEEN.with(|k| k.set(false));
    }
}

#[test]
fn game_consumed_suggestion_digit_stays_held_when_windows_reports_up() {
    let mut f = game_ai_field();
    crate::suggest::hide();
    f.tap(0x0D);
    f.type_text("hello");
    crate::suggest::test_show(&f.hook.run, &["chosen"]);
    let reached_before = f.reached.len();

    assert!(f.event(0x31, true), "selection digit must be consumed");
    assert_eq!(f.text(), "\nchosen ");
    assert!(!f.reached[reached_before..].contains(&0x31), "selection must not inject the digit into the game");
    assert!(f.hook.game_chat);

    let _guard = KeyReleasedUnseenGuard::set(true);
    assert!(!f.event(0x31, true), "the consumed digit is still physically held");
    assert_eq!(f.reached.last(), Some(&0x31));
    assert_eq!(f.text(), "\nchosen 1");
    assert!(!f.hook.game_chat, "a raw held repeat ends tracked game chat");
    assert!(f.hook.run.is_empty());
    f.event(0x31, false);
    crate::suggest::hide();
}

#[test]
fn game_consumed_popup_escape_stays_held_when_windows_reports_up() {
    let mut f = Field::new(Settings {
        ai_suggest: true,
        escape_restores: true,
        game_apps: vec!["game.exe".into()],
        ..settings()
    });
    f.hook.exe = "game.exe".into();
    f.hook.game_app = true;
    crate::suggest::hide();
    f.tap(0x0D);
    f.type_text("w");
    assert_eq!(f.text(), "\n\u{01b0}");
    crate::suggest::test_show(&f.hook.run, &["chosen"]);
    let reached_before = f.reached.len();

    assert!(f.event(0x1B, true), "first Esc dismisses the popup");
    assert_eq!(f.reached.len(), reached_before, "popup Esc must not reach the game");
    assert_eq!(f.text(), "\n\u{01b0}", "dismissing the popup must not restore text");
    assert!(f.hook.game_chat);

    let _guard = KeyReleasedUnseenGuard::set(true);
    assert!(!f.event(0x1B, true), "held Esc must pass through instead of restoring text");
    assert_eq!(f.reached.last(), Some(&0x1B));
    assert_eq!(f.text(), "\n\u{01b0}");
    assert!(f.hook.run.is_empty());
    f.event(0x1B, false);
    crate::suggest::hide();
}

#[test]
fn game_forwarded_w_recovers_fresh_chat_input_when_windows_reports_up() {
    let mut f = game_ai_field();
    crate::suggest::hide();
    f.tap(0x0D);
    assert!(f.event(0x57, true), "first W is processed and re-injected");
    assert_eq!(f.reached.last(), Some(&0x57), "the game receives the physical W as an injected key");
    assert_eq!(f.text(), "\n\u{01b0}");
    f.tap(0x20);

    let _guard = KeyReleasedUnseenGuard::set(true);
    assert!(f.event(0x57, true), "forwarded W recovers as a fresh press after a missed release");
    assert_eq!(f.reached.last(), Some(&0x57));
    assert_eq!(f.text(), "\n\u{01b0} \u{01b0}", "fresh W must produce Vietnamese text");
    assert!(f.hook.game_chat, "fresh input keeps tracked chat active");
    assert!(!f.hook.run.is_empty());
    f.event(0x57, false);
    crate::suggest::hide();
}

#[test]
fn game_mode_missed_w_keyup_handles_next_press_as_fresh() {
    let mut f = game_field();
    assert!(f.key_reaches(0x57), "the game must get the first W");
    assert_eq!(f.text(), "ư");
    f.tap(0x20);
    assert_eq!(f.text(), "ư ");
    let _guard = KeyReleasedUnseenGuard::set(true);
    assert!(f.key_reaches(0x57), "the game must get the fresh W after a missed keyup");
    assert_eq!(
        f.text(),
        "ư ư",
        "second W after missed keyup must be handled as a fresh press producing ư"
    );
    assert!(!f.event(0x57, false), "W keyup must not be swallowed in game mode");
    drop(f);
    drop(_guard);

    let mut baseline = game_field();
    baseline.tap(0x57);
    baseline.tap(0x57);
    let expected_two_fresh = baseline.text();
    drop(baseline);
    assert_ne!(expected_two_fresh, "ưw", "two fresh W presses must differ from held-repeat passthrough");

    let mut f2 = game_field();
    assert!(f2.key_reaches(0x57), "the game must get the first W");
    assert_eq!(f2.text(), "ư");
    let _guard2 = KeyReleasedUnseenGuard::set(true);
    assert!(f2.key_reaches(0x57), "the game must get the second fresh W");
    assert_eq!(
        f2.text(),
        expected_two_fresh,
        "immediate second W after missed keyup must match a fresh press, not held repeat"
    );
    assert!(!f2.event(0x57, false), "W keyup must not be swallowed in game mode");
}

#[test]
fn game_mode_held_w_repeat_unchanged_when_key_released_unseen_is_false() {
    assert!(!KEY_RELEASED_UNSEEN.with(|k| k.get()), "KEY_RELEASED_UNSEEN must default to false");
    let _guard = KeyReleasedUnseenGuard::set(false);

    let mut f = game_field();
    assert!(f.key_reaches(0x57), "the game must get the first W");
    assert_eq!(f.text(), "ư");
    assert!(!f.event(0x57, true), "held W repeat must not be swallowed");
    assert_eq!(
        f.text(),
        "ưw",
        "second W down must pass through untouched when KEY_RELEASED_UNSEEN is false"
    );
    assert!(!f.event(0x57, false), "W keyup must not be swallowed");
    drop(f);

    let mut f2 = game_field();
    assert!(f2.key_reaches(0x57));
    assert_eq!(f2.text(), "ư");
    f2.tap(0x20);
    assert_eq!(f2.text(), "ư ");
    assert!(!f2.event(0x57, true), "held W repeat must not be swallowed");
    assert_eq!(
        f2.text(),
        "ư w",
        "second W down after space without keyup must still pass through when KEY_RELEASED_UNSEEN is false"
    );
    assert!(!f2.event(0x57, false));
}

#[test]
fn non_game_app_still_swallows_w_and_produces_u_horn() {
    let mut f = Field::new(Settings { game_apps: vec!["game.exe".into()], ..settings() });
    f.hook.exe = "notepad.exe".into();
    f.hook.game_app = false;
    let swallowed = f.event(0x57, true);
    f.event(0x57, false);
    assert!(swallowed, "W keydown must be swallowed outside game apps");
    assert_eq!(f.text(), "ư");
}


fn game_ai_field() -> Field {
    let mut f = Field::new(Settings {
        ai_suggest: true,
        game_apps: vec!["game.exe".into()],
        ..settings()
    });
    f.hook.exe = "game.exe".into();
    f.hook.game_app = true;
    f
}

#[test]
fn game_ai_stays_inactive_before_chat_opens() {
    let mut f = game_ai_field();
    f.type_text("xinchao");
    assert!(f.hook.run.is_empty(), "AI must stay inactive before game chat opens");
    crate::suggest::hide();
}

#[test]
fn game_ai_activates_in_chat_and_preserves_vietnamese_typing() {
    let mut f = game_ai_field();
    f.tap(0x0D);
    assert!(f.hook.game_chat, "Enter must open game chat");
    let before_chat = f.text();
    f.type_text("xinchao");
    assert!(!f.hook.run.is_empty(), "AI must collect input while game chat is open");
    f.type_text(" tieengs Vieetj");
    assert_eq!(f.text(), format!("{before_chat}xinchao tiếng Việt"));
    crate::suggest::hide();
}

#[test]
fn game_ai_resets_when_enter_sends_chat() {
    let mut f = game_ai_field();
    f.tap(0x0D);
    assert!(f.hook.game_chat, "Enter must open game chat");
    f.type_text("xin");
    assert!(!f.hook.run.is_empty(), "Open chat must have an active AI run");
    f.tap(0x0D);
    assert!(!f.hook.game_chat, "Enter must close chat when sending");
    assert!(f.hook.run.is_empty(), "Sending chat must reset the AI run");
    f.type_text("chao");
    assert!(f.hook.run.is_empty(), "AI must stay inactive after chat is sent");
    crate::suggest::hide();
}

#[test]
fn game_ai_resets_when_escape_closes_chat() {
    let mut f = game_ai_field();
    f.tap(0x0D);
    assert!(f.hook.game_chat, "Enter must open game chat");
    f.type_text("xin");
    assert!(!f.hook.run.is_empty(), "Open chat must have an active AI run");
    f.tap(0x1B);
    assert!(!f.hook.game_chat, "Escape must close game chat");
    assert!(f.hook.run.is_empty(), "Escape must reset the AI run");
    crate::suggest::hide();
}

#[test]
fn game_ai_resets_when_held_w_repeats() {
    let mut f = game_ai_field();
    f.tap(0x0D);
    assert!(f.hook.game_chat, "Enter must open game chat");
    f.type_text("xin");
    assert!(!f.hook.run.is_empty(), "Open chat must have an active AI run");
    f.event(0x57, true);
    f.event(0x57, true);
    assert!(!f.hook.game_chat, "A repeated held W keydown must close game chat");
    assert!(f.hook.run.is_empty(), "A repeated held W keydown must reset the AI run");
    f.event(0x57, false);
    crate::suggest::hide();
}

#[test]
fn game_ai_chat_stays_open_after_missed_w_keyup() {
    let mut f = game_ai_field();
    f.tap(0x0D);
    assert!(f.hook.game_chat, "Enter must open game chat");
    f.type_text("xin");
    assert!(!f.hook.run.is_empty(), "Open chat must have an active AI run");
    f.event(0x57, true);
    let _guard = KeyReleasedUnseenGuard::set(true);
    f.event(0x57, true);
    assert!(f.hook.game_chat, "A fresh W after a missed keyup must keep game chat open");
    assert!(!f.hook.run.is_empty(), "A fresh W after a missed keyup must keep the AI run active");
    f.event(0x57, false);
    crate::suggest::hide();
}

#[test]
fn non_game_ai_activates_without_enter() {
    let mut f = game_ai_field();
    f.hook.exe = "notepad.exe".into();
    f.hook.game_app = false;
    f.hook.game_chat = false;
    f.type_text("xinchao");
    assert!(!f.hook.run.is_empty(), "AI must collect input outside games without opening chat");
    crate::suggest::hide();
}

#[test]
fn game_chat_stays_open_while_backspace_is_held() {
    let mut f = game_ai_field();
    f.tap(0x0D);
    f.type_text("xinchao");
    f.event(0x08, true);
    f.event(0x08, true); // held: repeats
    f.event(0x08, false);
    assert!(f.hook.game_chat, "a held Backspace edits the chat; it does not close it");
    f.tap(0x0D);
    assert!(!f.hook.game_chat, "Enter sends the chat");
    crate::suggest::hide();
}

#[test]
fn shift_enter_opens_the_game_chat_too() {
    let mut f = game_ai_field();
    f.event(SHIFT_VK, true);
    f.tap(0x0D);
    f.event(SHIFT_VK, false);
    assert!(f.hook.game_chat, "Shift+Enter (all chat) opens the chat");
    f.tap(0x0D);
    assert!(!f.hook.game_chat, "Enter sends it");
    crate::suggest::hide();
}

#[test]
fn known_games_default_is_enabled() {
    assert!(Settings::default().known_games);
}

#[test]
fn known_games_matches_known_and_ignores_ordinary_apps() {
    let f = Field::new(settings());
    assert!(f.hook.is_game("league of legends.exe"));
    assert!(f.hook.is_game("valorant-win64-shipping.exe"));
    assert!(f.hook.is_game("cs2.exe"));
    assert!(!f.hook.is_game("chrome.exe"));
    assert!(!f.hook.is_game("zalo.exe"));
    assert!(!f.hook.is_game("javaw.exe"));
    assert!(!f.hook.is_game(""));
}

#[test]
fn known_games_disabled_falls_back_to_game_apps() {
    let f = Field::new(Settings {
        known_games: false,
        game_apps: vec!["mygame.exe".into(), "OtherGame.exe".into()],
        ..settings()
    });
    assert!(!f.hook.is_game("league of legends.exe"));
    assert!(!f.hook.is_game("valorant-win64-shipping.exe"));
    assert!(!f.hook.is_game("cs2.exe"));
    assert!(f.hook.is_game("mygame.exe"));
    assert!(f.hook.is_game("othergame.exe"));
    assert!(!f.hook.is_game("chrome.exe"));
    assert!(!f.hook.is_game(""));
}

#[test]
fn slash_opens_the_game_chat_and_enter_sends_it() {
    let mut f = game_ai_field();
    f.tap(0xBF); // /
    assert!(f.hook.game_chat, "/ opens the chat in games such as Roblox");
    f.tap(0x0D);
    assert!(!f.hook.game_chat, "Enter sends it");
    crate::suggest::hide();
}

#[test]
fn escape_still_restores_in_games_when_set_to() {
    let mut f = Field::new(Settings { escape_restores: true, game_apps: vec!["game.exe".into()], ..settings() });
    f.hook.exe = "game.exe".into();
    f.hook.game_app = true;
    f.type_text("w");
    assert_eq!(f.text(), "ư");
    f.tap(0x1B);
    assert_eq!(f.text(), "w", "Esc gives back the keys typed, as outside games");
}

#[test]
fn escape_that_restores_keeps_the_game_chat_open() {
    let mut f = Field::new(Settings { escape_restores: true, game_apps: vec!["game.exe".into()], ..settings() });
    f.hook.exe = "game.exe".into();
    f.hook.game_app = true;
    f.tap(0x0D);
    f.type_text("w");
    f.tap(0x1B); // restores the word, does not reach the game
    assert!(f.hook.game_chat, "the chat is still open");
    f.tap(0x1B); // nothing to restore: reaches the game
    assert!(!f.hook.game_chat, "Esc closed the chat");
    crate::suggest::hide();
}


#[test]
fn ai_only_keeps_physical_text_literal_in_vietnamese_mode() {
    let mut s = settings();
    s.vietnamese = true;
    s.set_typing(crate::settings::Typing::Ai);
    let mut f = Field::new(s);
    crate::suggest::hide();

    let typed = "aa w dd tieengs Vieetj AA W DD 12345.";
    f.type_text(typed);
    assert_eq!(f.text(), typed, "AI mode must not apply Telex transformations");
    crate::suggest::hide();
}

#[test]
fn ai_only_collects_literal_input_for_suggestions() {
    let mut s = settings();
    s.vietnamese = true;
    s.set_typing(crate::settings::Typing::Ai);
    let mut f = Field::new(s);
    crate::suggest::hide();

    f.type_text("aawwdd");
    assert_eq!(f.text(), "aawwdd");
    assert!(!f.hook.run.is_empty(), "AI mode must still collect a suggestion run");
    crate::suggest::hide();
}

#[test]
fn ai_only_digits_select_all_five_visible_suggestions() {
    let candidates = ["xin chào", "xín chảo", "xìn chào", "xin chảo", "xin cháo"];
    for (digit, candidate) in ('1'..='5').zip(candidates) {
        let mut s = settings();
        s.vietnamese = true;
        s.set_typing(crate::settings::Typing::Ai);
        let mut f = Field::new(s);
        crate::suggest::hide();

        f.type_text("aawwdd");
        assert_eq!(f.text(), "aawwdd");
        assert!(!f.hook.run.is_empty(), "AI must collect text before showing suggestions");
        crate::suggest::test_show(&f.hook.run, &candidates);
        f.tap(digit as u16);
        assert_eq!(f.text(), format!("{candidate} "), "AI suggestion digit={digit}");
        crate::suggest::hide();
    }
}

#[test]
fn switching_from_ai_only_to_telex_restores_composition() {
    let mut s = settings();
    s.vietnamese = true;
    s.set_typing(crate::settings::Typing::Ai);
    let mut f = Field::new(s);
    crate::suggest::hide();

    f.type_text("aa w dd ");
    assert_eq!(f.text(), "aa w dd ");
    crate::state::update(|s| s.set_typing(crate::settings::Typing::Telex));
    // "â" alone is not a word, so spell checking would give "aa" back on Space: use real words.
    f.type_text("tieengs Vieetj");
    assert_eq!(f.text(), "aa w dd tiếng Việt", "Telex must resume after leaving AI mode");
    crate::suggest::hide();
}

#[test]
fn right_and_middle_mouse_down_keep_game_chat_open_and_end_the_word() {
    // Both right and middle buttons use the public mouse_down(false) contract.
    for button in ["right", "middle"] {
        let mut f = game_ai_field();
        crate::suggest::hide();
        f.tap(0x0D);
        assert!(f.hook.game_chat, "chat must be open before the {button} click");
        let before_chat = f.text();
        f.type_text("a");
        assert!(!f.hook.run.is_empty());

        f.hook.mouse_down(false);
        assert!(f.hook.game_chat, "{button} click must keep chat open");
        assert!(f.hook.run.is_empty(), "{button} click must end the suggestion run");
        f.type_text("a");
        assert_eq!(f.text(), format!("{before_chat}aa"), "{button} click must end the Telex word");
        assert!(!f.hook.run.is_empty(), "AI must remain active after the {button} click");
        f.type_text("a");
        assert_eq!(f.text(), format!("{before_chat}aâ"), "Telex must still work in chat");
        crate::suggest::hide();
    }
}

#[test]
fn left_mouse_down_closes_game_chat_and_ends_the_word() {
    let mut f = game_ai_field();
    crate::suggest::hide();
    f.tap(0x0D);
    assert!(f.hook.game_chat);
    let before_chat = f.text();
    f.type_text("a");
    assert!(!f.hook.run.is_empty());

    f.hook.mouse_down(true);
    assert!(!f.hook.game_chat, "left click must close game chat");
    assert!(f.hook.run.is_empty(), "left click must end the suggestion run");
    f.type_text("a");
    assert_eq!(f.text(), format!("{before_chat}aa"), "left click must end the Telex word");
    assert!(f.hook.run.is_empty(), "AI must stay inactive until chat opens again");
    crate::suggest::hide();
}

#[test]
fn every_mouse_down_ends_the_word_outside_games_too() {
    for left in [false, true] {
        let mut s = settings();
        s.vietnamese = true;
        s.set_typing(crate::settings::Typing::TelexAi);
        let mut f = Field::new(s);
        crate::suggest::hide();
        f.type_text("a");
        assert!(!f.hook.run.is_empty());

        f.hook.mouse_down(left);
        assert!(f.hook.run.is_empty(), "mouse down must end the suggestion run (left={left})");
        f.type_text("a");
        assert_eq!(f.text(), "aa", "mouse down must end the Telex word (left={left})");
        assert!(!f.hook.run.is_empty(), "AI must remain active outside games");
        crate::suggest::hide();
    }
}

/// Restore foreground overrides even if an assertion unwinds. Field owns SERIAL
/// while these overrides and the process-wide settings are in use.
struct ImeForegroundGuard {
    claimed: bool,
    english: bool,
    profile: bool,
}

impl ImeForegroundGuard {
    fn new(claimed: bool, english: bool, profile: bool) -> Self {
        Self {
            claimed: TEST_IME_CLAIMS_FOREGROUND.with(|flag| flag.replace(claimed)),
            english: TEST_ENGLISH_LAYOUT.with(|flag| flag.replace(english)),
            profile: TEST_VIMEK_PROFILE.with(|flag| flag.replace(profile)),
        }
    }
}

impl Drop for ImeForegroundGuard {
    fn drop(&mut self) {
        TEST_IME_CLAIMS_FOREGROUND.with(|flag| flag.set(self.claimed));
        TEST_ENGLISH_LAYOUT.with(|flag| flag.set(self.english));
        TEST_VIMEK_PROFILE.with(|flag| flag.set(self.profile));
    }
}

#[test]
fn ime_foreground_owner_prevents_hook_typing_with_either_fallback_setting() {
    for fallback in [false, true] {
        let mut f = Field::new(Settings {
            vietnamese: true, ime_enabled: true, ime_fallback_hook: fallback,
            method: vimek_core::InputMethod::Telex, auto_capitalize: false,
            ..settings()
        });
        let _foreground = ImeForegroundGuard::new(true, true, true);
        assert!(!f.tap(0x41));
        assert!(!f.tap(0x53));
        assert_eq!(f.text(), "as", "IME ownership must leave physical keys for TSF");
        assert_eq!(f.reached, [0x41, 0x53]);
    }
}

#[test]
fn ime_fallback_obeys_english_layout_and_vimek_profile_matrix() {
    for enabled in [false, true] {
        for fallback in [false, true] {
            for english in [false, true] {
                for profile in [false, true] {
                    let mut f = Field::new(Settings {
                        vietnamese: true, ime_enabled: enabled, ime_fallback_hook: fallback,
                        only_english_layout: true, method: vimek_core::InputMethod::Telex,
                        auto_capitalize: false, ..settings()
                    });
                    let _foreground = ImeForegroundGuard::new(false, english, profile);
                    f.type_text("as");
                    let expected = if english || (enabled && fallback && profile) { "á" } else { "as" };
                    assert_eq!(f.text(), expected, "enabled={enabled}, fallback={fallback}, english={english}, profile={profile}");
                }
            }
        }
    }
}

#[test]
fn disabled_ime_ignores_foreground_claim_and_keeps_regular_hook_typing() {
    let mut f = Field::new(Settings {
        vietnamese: true, ime_enabled: false, method: vimek_core::InputMethod::Telex,
        auto_capitalize: false, ..settings()
    });
    let _foreground = ImeForegroundGuard::new(true, true, true);
    f.type_text("as");
    assert_eq!(f.text(), "á");
}

#[test]
fn unclaimed_ime_keeps_hook_typing_when_layout_filter_is_disabled() {
    for fallback in [false, true] {
        let mut f = Field::new(Settings {
            vietnamese: true, ime_enabled: true, ime_fallback_hook: fallback,
            only_english_layout: false, method: vimek_core::InputMethod::Telex,
            auto_capitalize: false, ..settings()
        });
        let _foreground = ImeForegroundGuard::new(false, false, false);
        f.type_text("as");
        assert_eq!(f.text(), "á");
    }
}


/// Applies hook output to a browser control with a real caret and selection.
/// The selection anchor may be on either side of the active caret.
struct BrowserContractField {
    field: Field,
    caret: usize,
    anchor: Option<usize>,
    shift_left: bool,
    shift_right: bool,
    control: bool,
    alt: bool,
    is_web_page: bool,
    delete_downs: usize,
    previous_address_bar: crate::browser::AddressBarState,
}

impl BrowserContractField {
    fn new(address_bar: crate::browser::AddressBarState, fix_browser: bool, game: bool) -> Self {
        let mut field = Field::new(Settings {
            vietnamese: true,
            method: vimek_core::InputMethod::Telex,
            auto_capitalize: false,
            fix_browser,
            ..settings()
        });
        field.hook.exe = "chrome.exe".into();
        field.hook.game_app = game;
        let previous_address_bar = TEST_BROWSER_ADDRESS_BAR.with(|state| state.replace(address_bar));
        Self {
            field, caret: 0, anchor: None, shift_left: false, shift_right: false,
            control: false, alt: false,
            is_web_page: address_bar == crate::browser::AddressBarState::NotAddressBar,
            delete_downs: 0, previous_address_bar,
        }
    }

    fn seed(&mut self, text: &str, caret: usize) {
        self.field.text = text.chars().collect();
        self.caret = caret;
        self.anchor = None;
        assert!(caret <= self.field.text.len());
    }

    fn remove_selection(&mut self) -> bool {
        let Some(anchor) = self.anchor.take() else { return false };
        let start = anchor.min(self.caret);
        let end = anchor.max(self.caret);
        self.field.text.drain(start..end);
        self.caret = start;
        start != end
    }

    fn insert(&mut self, c: char) {
        assert_ne!(c, '\u{200B}', "Browser input must never contain a zero-width space");
        self.remove_selection();
        self.field.text.insert(self.caret, c);
        self.caret += 1;
    }

    fn apply_key(&mut self, vk: u16, down: bool) {
        match vk {
            0xA0 => { self.shift_left = down; return; }
            0xA1 => { self.shift_right = down; return; }
            CTRL_VK => { self.control = down; return; }
            ALT_VK => { self.alt = down; return; }
            _ => {}
        }
        if !down { return; }
        if self.control || self.alt {
            if (self.control && vk == 0x41)
                || (!self.is_web_page && ((self.control && vk == 0x4C) || (self.alt && vk == 0x44)))
            {
                self.anchor = Some(0);
                self.caret = self.field.text.len();
            }
            return;
        }
        match vk {
            0x2E => {
                assert!(!self.shift_left && !self.shift_right, "Shift+Delete reached the browser");
                self.delete_downs += 1;
                if !self.remove_selection() && self.caret < self.field.text.len() {
                    self.field.text.remove(self.caret);
                }
            }
            0x08 => {
                if !self.remove_selection() && self.caret > 0 {
                    self.caret -= 1;
                    self.field.text.remove(self.caret);
                }
            }
            0x25 => {
                self.caret = self.anchor.take().map_or(self.caret.saturating_sub(1), |a| a.min(self.caret));
            }
            0x27 => {
                self.caret = self.anchor.take().map_or((self.caret + 1).min(self.field.text.len()), |a| a.max(self.caret));
            }
            0x24 => { self.caret = 0; self.anchor = None; }
            0x23 => { self.caret = self.field.text.len(); self.anchor = None; }
            _ => {
                if let KeyKind::Char(c) = classify(vk, self.shift_left || self.shift_right, false) {
                    self.insert(c);
                }
            }
        }
    }

    fn event(&mut self, vk: u16, down: bool) {
        SENT.with(|sent| sent.borrow_mut().clear());
        let swallowed = self.field.hook.key(vk, 0, false, down);
        if !swallowed { self.apply_key(vk, down); }
        let sent = SENT.with(|sent| std::mem::take(&mut *sent.borrow_mut()));
        for input in sent {
            let key = unsafe { input.Anonymous.ki };
            let down = key.dwFlags.0 & KEYEVENTF_KEYUP.0 == 0;
            if key.dwFlags.0 & KEYEVENTF_UNICODE.0 != 0 {
                assert_ne!(key.wScan, 0x200B, "Zero-width space was emitted");
                if down { self.insert(char::from_u32(key.wScan as u32).unwrap()); }
            } else {
                if key.wVk.0 == 0x2E {
                    assert_ne!(key.dwFlags.0 & windows::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_EXTENDEDKEY.0, 0,
                        "Delete must be an extended key on both down and up");
                    assert!(!self.shift_left && !self.shift_right, "Shift held during Delete");
                }
                self.apply_key(key.wVk.0, down);
            }
        }
    }

    fn tap(&mut self, vk: u16) {
        self.event(vk, true);
        self.event(vk, false);
    }

    fn chord(&mut self, modifier: u16, vk: u16) {
        self.event(modifier, true);
        self.tap(vk);
        self.event(modifier, false);
    }

    fn autocomplete(&mut self, suffix: &str, reversed: bool) {
        assert!(self.anchor.is_none());
        assert_eq!(self.caret, self.field.text.len());
        let start = self.caret;
        self.field.text.extend(suffix.chars());
        let end = self.field.text.len();
        (self.caret, self.anchor) = if reversed { (start, Some(end)) } else { (end, Some(start)) };
    }

    fn assert_content(&self, text: &str, caret: usize) {
        assert_eq!(self.field.text(), text);
        assert_eq!(self.caret, caret);
        assert_eq!(self.anchor, None);
    }

    fn assert_state(&self, expected: crate::browser::AddressBarState) {
        TEST_BROWSER_ADDRESS_BAR.with(|state| assert_eq!(state.get(), expected));
    }
}

impl Drop for BrowserContractField {
    fn drop(&mut self) {
        TEST_BROWSER_ADDRESS_BAR.with(|state| state.set(self.previous_address_bar));
    }
}

#[test]
fn browser_inline_autocomplete_dd_handles_both_selection_directions() {
    use crate::browser::AddressBarState::AddressBarAtEnd;
    for reversed in [true, false] {
        let mut field = BrowserContractField::new(AddressBarAtEnd, true, false);
        field.tap(0x44);
        field.autocomplete("ocs.google.com", reversed);
        field.tap(0x44);
        field.assert_content("\u{0111}", 1);
        assert!(field.delete_downs > 0, "Autocomplete must be cleared with Delete");
    }
}

#[test]
fn browser_uppercase_dd_never_delivers_shift_delete_and_restores_modifiers() {
    use crate::browser::AddressBarState::AddressBarAtEnd;
    for reversed in [true, false] {
        for (left, right) in [(true, false), (false, true), (true, true)] {
            let mut field = BrowserContractField::new(AddressBarAtEnd, true, false);
            if left { field.event(0xA0, true); }
            if right { field.event(0xA1, true); }
            field.tap(0x44);
            field.autocomplete("ocs.google.com", reversed);
            field.tap(0x44);
            field.assert_content("\u{0110}", 1);
            assert!(field.delete_downs > 0);
            assert_eq!((field.shift_left, field.shift_right), (left, right));
            // A subsequent physical letter also observes the restored Shift state (valid syllable ĐA).
            field.tap(0x41);
            field.assert_content("\u{0110}A", 2);
            if left { field.event(0xA0, false); }
            if right { field.event(0xA1, false); }
        }
    }
}

#[test]
fn browser_multikey_vietnamese_words_survive_repeated_inline_autocomplete() {
    use crate::browser::AddressBarState::AddressBarAtEnd;
    for reversed in [true, false] {
        for (typed, expected) in [("dduwowngf", "\u{0111}\u{01B0}\u{1EDD}ng"), ("tieengs", "ti\u{1EBF}ng")] {
            let mut field = BrowserContractField::new(AddressBarAtEnd, true, false);
            for (index, byte) in typed.bytes().enumerate() {
                field.tap(byte.to_ascii_uppercase() as u16);
                if index + 1 < typed.len() { field.autocomplete(".example.test", reversed); }
            }
            field.assert_content(expected, expected.chars().count());
            assert!(field.delete_downs > 0);
        }
    }
}

#[test]
fn browser_address_bar_at_end_without_selection_keeps_the_transformed_letter() {
    use crate::browser::AddressBarState::AddressBarAtEnd;
    let mut field = BrowserContractField::new(AddressBarAtEnd, true, false);
    field.tap(0x44);
    field.assert_content("d", 1);
    field.tap(0x44);
    field.assert_content("\u{0111}", 1);
}

#[test]
fn browser_mid_url_transformation_preserves_the_following_character() {
    use crate::browser::AddressBarState::{AddressBarAtEnd, AddressBarMidText};
    for navigation in [None, Some(0x25), Some(0x24)] {
        let mut field = BrowserContractField::new(
            if navigation.is_some() { AddressBarAtEnd } else { AddressBarMidText }, true, false,
        );
        let url = "https://ocs.google.com";
        field.seed(url, if navigation.is_some() { url.len() } else { 8 });
        match navigation {
            Some(0x25) => { for _ in 8..url.len() { field.tap(0x25); } }
            Some(0x24) => { field.tap(0x24); for _ in 0..8 { field.tap(0x27); } }
            _ => {}
        }
        field.assert_state(AddressBarMidText);
        field.tap(0x44);
        field.assert_content("https://docs.google.com", 9);
        field.tap(0x44);
        field.assert_content("https://\u{0111}ocs.google.com", 9);
        assert_eq!(field.delete_downs, 0, "Mid-URL Delete would remove the next character");
    }
}

#[test]
fn browser_end_and_address_shortcuts_restore_autocomplete_safe_typing() {
    use crate::browser::AddressBarState::{AddressBarAtEnd, AddressBarMidText};
    for reversed in [true, false] {
        for shortcut in [(None, 0x23), (Some(CTRL_VK), 0x4C), (Some(ALT_VK), 0x44), (Some(CTRL_VK), 0x41)] {
            let mut field = BrowserContractField::new(AddressBarMidText, true, false);
            field.seed("old", 1);
            if let Some(modifier) = shortcut.0 { field.chord(modifier, shortcut.1); }
            else { field.tap(shortcut.1); }
            field.assert_state(AddressBarAtEnd);
            let prefix = if shortcut.0.is_none() { "old" } else { "" };
            field.tap(0x44);
            field.autocomplete("ocs.google.com", reversed);
            field.tap(0x44);
            let expected = format!("{prefix}\u{0111}");
            field.assert_content(&expected, expected.chars().count());
            assert!(field.delete_downs > 0);
        }
    }
}

#[test]
fn browser_web_content_mid_text_uses_no_delete_or_zero_width_space() {
    use crate::browser::AddressBarState::NotAddressBar;
    let mut field = BrowserContractField::new(NotAddressBar, true, false);
    field.seed("hello  world", 6);
    field.tap(0x44);
    field.assert_content("hello d world", 7);
    field.tap(0x44);
    field.assert_content("hello \u{0111} world", 7);
    assert_eq!(field.delete_downs, 0);
}

#[test]
fn disabled_browser_fix_and_game_mode_never_emit_selection_delete() {
    use crate::browser::AddressBarState::AddressBarAtEnd;
    for (fix_browser, game) in [(false, false), (false, true), (true, true)] {
        for reversed in [true, false] {
            let mut field = BrowserContractField::new(AddressBarAtEnd, fix_browser, game);
            field.tap(0x44);
            field.autocomplete("ocs.google.com", reversed);
            field.tap(0x44);
            assert_eq!(field.delete_downs, 0, "fix_browser={fix_browser}, game={game}");
        }
    }
}

#[test]
fn browser_web_shortcuts_keep_not_address_bar_while_ctrl_nav_and_f6_update_state() {
    use crate::browser::AddressBarState::{AddressBarAtEnd, AddressBarMidText, NotAddressBar};
    // Ctrl+L, Ctrl+E, Ctrl+K inside web content (e.g. Google Docs) must not assume AddressBarAtEnd.
    for vk in [0x4C, 0x45, 0x4B] {
        let mut field = BrowserContractField::new(NotAddressBar, true, false);
        field.seed("hello  world", 6);
        field.chord(CTRL_VK, vk);
        field.assert_state(NotAddressBar);
        field.tap(0x44);
        field.tap(0x44);
        field.assert_content("hello \u{0111} world", 7);
        assert_eq!(field.delete_downs, 0);
    }

    // Ctrl+T, Alt+D, and F6 move directly to the end of the address bar.
    for shortcut in [(Some(CTRL_VK), 0x54), (Some(ALT_VK), 0x44), (None, 0x75)] {
        let mut field = BrowserContractField::new(NotAddressBar, true, false);
        if let Some(m) = shortcut.0 { field.chord(m, shortcut.1); } else { field.tap(shortcut.1); }
        field.assert_state(AddressBarAtEnd);
    }

    // Ctrl+Left and Ctrl+Home mark MidText; Ctrl+End restores AtEnd.
    for nav_vk in [0x25, 0x24] {
        let mut field = BrowserContractField::new(AddressBarAtEnd, true, false);
        field.seed("https://ocs", 11);
        field.chord(CTRL_VK, nav_vk);
        field.assert_state(AddressBarMidText);
        field.chord(CTRL_VK, 0x23);
        field.assert_state(AddressBarAtEnd);
    }
}


#[test]
fn browser_autocomplete_tone_and_undo_keep_the_typed_prefix_exactly_once() {
    use crate::browser::AddressBarState::AddressBarAtEnd;

    for reversed in [true, false] {
        let mut field = BrowserContractField::new(AddressBarAtEnd, true, false);
        field.tap(0x4D);
        field.tap(0x55);
        field.assert_content("mu", 2);

        field.autocomplete("sic.youtube.com", reversed);
        field.tap(0x53);
        field.assert_content("m\u{00fa}", 2);
        assert_eq!(field.delete_downs, 1, "reversed={reversed}");

        field.tap(0x53);
        field.assert_content("mus", 3);
        field.autocomplete(".youtube.com", reversed);
        field.tap(0x49);
        field.tap(0x43);
        field.assert_content("music", 5);
    }
}

#[test]
fn browser_probe_runs_once_on_first_character_and_rearms_after_mouse_up() {
    use crate::browser::AddressBarState::NotAddressBar;

    TEST_BROWSER_PROBE_CALLS.with(|calls| calls.set(0));
    let mut field = BrowserContractField::new(NotAddressBar, true, false);
    field.field.hook.mouse_up_left();
    let baseline = TEST_BROWSER_PROBE_CALLS.with(|calls| calls.get());

    field.tap(0x4D);
    assert_eq!(TEST_BROWSER_PROBE_CALLS.with(|calls| calls.get()), baseline + 1);
    field.tap(0x55);
    assert_eq!(TEST_BROWSER_PROBE_CALLS.with(|calls| calls.get()), baseline + 1);
    field.tap(0x53);
    assert_eq!(TEST_BROWSER_PROBE_CALLS.with(|calls| calls.get()), baseline + 1);

    field.chord(CTRL_VK, 0x4C);
    let rearmed_baseline = TEST_BROWSER_PROBE_CALLS.with(|calls| calls.get());
    field.tap(0x4D);
    assert_eq!(TEST_BROWSER_PROBE_CALLS.with(|calls| calls.get()), rearmed_baseline + 1);
    field.tap(0x55);
    assert_eq!(TEST_BROWSER_PROBE_CALLS.with(|calls| calls.get()), rearmed_baseline + 1);
    field.tap(0x53);
    assert_eq!(TEST_BROWSER_PROBE_CALLS.with(|calls| calls.get()), rearmed_baseline + 1);
}

#[test]
fn hook_undo_repair_within_ten_seconds_and_expiry_after_ten_seconds() {
    use crate::suggest::FeedbackKind;

    TEST_NOW_MS.with(|t| t.set(10_000));
    let mut f = Field::new(Settings {
        ai_suggest: true,
        ai_personalize: true,
        ..settings()
    });
    let _ = crate::suggest::take_test_feedbacks();

    f.type_text("ddi vaof conga");
    assert_eq!(f.text(), "đi vào conga");
    crate::suggest::test_show(&f.hook.run, &["con gà", "cổng a"]);
    f.type_text("1");
    assert_eq!(f.text(), "đi vào con gà ");

    // Within 10s: Backspace into "con gà " immediately emits Retract, then Telex "coongr a " emits undo_repair.
    TEST_NOW_MS.with(|t| t.set(12_000));
    f.type_text("\u{8}");
    assert_eq!(
        crate::suggest::take_test_feedbacks(),
        vec![FeedbackKind::Retract {
            context: "đi vào ".into(),
            raw: "conga".into(),
            candidate: "con gà".into(),
        }]
    );
    f.type_text("\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}");
    assert_eq!(f.text(), "đi vào ");
    f.type_text("coongr a ");
    assert_eq!(f.text(), "đi vào cổng a ");
    assert_eq!(
        crate::suggest::take_test_feedbacks(),
        vec![FeedbackKind::Override {
            context: "đi vào ".into(),
            raw: "conga".into(),
            committed: "cổng a".into(),
            rejected: Some("con gà".into()),
            reason: "undo_repair".into(),
        }]
    );

    // After > 10s: Backspace does NOT retract.
    f.type_text("xinchao");
    crate::suggest::test_show(&f.hook.run, &["xin chào"]);
    TEST_NOW_MS.with(|t| t.set(20_000));
    f.type_text("1");
    TEST_NOW_MS.with(|t| t.set(31_000));
    f.type_text("\u{8}");
    assert!(crate::suggest::take_test_feedbacks().is_empty());
    crate::suggest::hide();
}

#[test]
fn hook_manual_telex_override_dismissed_typed_empty_miss_and_password_gating() {
    use crate::suggest::FeedbackKind;

    TEST_NOW_MS.with(|t| t.set(1_000));
    let mut f = Field::new(Settings {
        ai_suggest: true,
        ai_personalize: true,
        ..settings()
    });
    let _ = crate::suggest::take_test_feedbacks();

    // 1. Telex override after popup shown
    f.type_text("conga");
    crate::suggest::test_show(&f.hook.run, &["con gà"]);
    f.type_text("\u{8}\u{8}\u{8}\u{8}\u{8}coongr a ");
    assert_eq!(f.text(), "cổng a ");
    assert_eq!(
        crate::suggest::take_test_feedbacks(),
        vec![FeedbackKind::Override {
            context: "".into(),
            raw: "conga".into(),
            committed: "cổng a".into(),
            rejected: Some("con gà".into()),
            reason: "telex_override".into(),
        }]
    );

    // 2. Escape-dismissed popup followed by Space
    f.type_text("vibe");
    crate::suggest::test_show(&f.hook.run, &["vì bé"]);
    f.tap(ESC_VK);
    f.type_text(" ");
    assert_eq!(
        crate::suggest::take_test_feedbacks(),
        vec![FeedbackKind::Override {
            context: "cổng a ".into(),
            raw: "vibe".into(),
            committed: "vibe".into(),
            rejected: Some("vì bé".into()),
            reason: "dismissed_typed".into(),
        }]
    );

    // 3. Empty miss on unaccented chunk
    f.type_text("jztr");
    crate::suggest::test_empty(&f.hook.run);
    f.type_text(" ");
    assert_eq!(
        crate::suggest::take_test_feedbacks(),
        vec![FeedbackKind::Override {
            context: "cổng a vibe ".into(),
            raw: "jztr".into(),
            committed: "jztr".into(),
            rejected: None,
            reason: "empty_miss".into(),
        }]
    );

    // 4. Password focus never emits overrides
    PASSWORD_FOCUS.with(|p| p.set(true));
    f.type_text("secret ");
    PASSWORD_FOCUS.with(|p| p.set(false));
    assert!(crate::suggest::take_test_feedbacks().is_empty());

    // 5. Ignoring a visible popup with Space (no Telex edit) must NOT emit a false telex_override
    f.type_text("toi");
    crate::suggest::test_show(&f.hook.run, &["tôi"]);
    f.type_text(" ");
    assert!(
        crate::suggest::take_test_feedbacks().is_empty(),
        "pressing Space on an unedited chunk while popup is shown must not emit telex_override"
    );

    // 6. Deleting past span_start into earlier words or typing unrelated text abandons undo_repair
    TEST_NOW_MS.with(|t| t.set(40_000));
    f.type_text("conga");
    crate::suggest::test_show(&f.hook.run, &["con gà"]);
    f.type_text("1");
    TEST_NOW_MS.with(|t| t.set(41_000));
    // Delete "con gà " (7 chars) PLUS 2 chars of earlier context -> abandons repair lease!
    f.type_text("\u{8}");
    assert_eq!(crate::suggest::take_test_feedbacks().len(), 1); // Retract emitted once
    f.type_text("\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}ra ");
    assert!(
        crate::suggest::take_test_feedbacks().is_empty(),
        "deleting past context and typing unrelated text must not emit bogus undo_repair"
    );
    crate::suggest::hide();
}

// ---------------------------------------------------------------- automatic mode

fn auto_settings() -> Settings {
    Settings { ai_suggest: true, ai_auto_level: 5, ..settings() }
}

fn sure(text: &str) -> crate::suggest::AutoTop {
    crate::suggest::AutoTop { text: text.to_string(), margin: 9.0, pinned: false, history: 0.0 }
}

impl Field {
    /// Runs `f` on the hook outside a key event (a reply arriving) and applies what it sent.
    fn outside_key(&mut self, f: impl FnOnce(&mut HookState)) {
        SENT.with(|s| s.borrow_mut().clear());
        f(&mut self.hook);
        let sent = SENT.with(|s| std::mem::take(&mut *s.borrow_mut()));
        for input in sent {
            let ki = unsafe { input.Anonymous.ki };
            if ki.dwFlags.0 & KEYEVENTF_KEYUP.0 != 0 {
                continue;
            }
            if ki.dwFlags.0 & KEYEVENTF_UNICODE.0 != 0 {
                self.text.push(char::from_u32(ki.wScan as u32).unwrap());
            } else {
                self.natural(ki.wVk.0);
            }
        }
    }
}

#[test]
fn automatic_mode_applies_a_sure_choice_on_space_without_a_list() {
    let mut f = Field::new(auto_settings());
    f.type_text("xinchao");
    crate::suggest::test_auto(&f.hook.run, Some(sure("xin chào")));
    f.type_text(" ");
    assert_eq!(f.text(), "xin chào ");
    // Digits are digits: there is no list to choose from.
    f.type_text("2");
    assert_eq!(f.text(), "xin chào 2");
    crate::suggest::test_auto_clear();
}

#[test]
fn automatic_mode_leaves_unsure_choices_and_level_zero_alone() {
    let mut f = Field::new(auto_settings());
    f.type_text("ban");
    crate::suggest::test_auto(&f.hook.run, Some(crate::suggest::AutoTop { margin: 1.0, ..sure("bạn") }));
    f.type_text(" ");
    assert_eq!(f.text(), "ban ");
    drop(f);
    let mut f = Field::new(Settings { ai_auto_level: 0, ..auto_settings() });
    f.type_text("xinchao");
    crate::suggest::test_auto(&f.hook.run, Some(sure("xin chào")));
    f.type_text(" ");
    assert_eq!(f.text(), "xinchao ");
    crate::suggest::test_auto_clear();
}

#[test]
fn backspace_right_after_gives_the_keys_back_and_teaches_the_model() {
    let mut f = Field::new(auto_settings());
    let _ = crate::suggest::take_test_feedbacks();
    f.type_text("thanh");
    crate::suggest::test_auto(&f.hook.run, Some(sure("thành")));
    f.type_text(" ");
    assert_eq!(f.text(), "thành ");
    f.type_text("\u{8}");
    assert_eq!(f.text(), "thanh");
    let feedback = crate::suggest::take_test_feedbacks();
    assert!(
        feedback.iter().any(|k| matches!(k, crate::suggest::FeedbackKind::Retract { candidate, .. } if candidate == "thành")),
        "{feedback:?}"
    );
    // The same chunk is not changed again on the next Space.
    crate::suggest::test_auto(&f.hook.run, Some(sure("thành")));
    f.type_text(" ");
    assert_eq!(f.text(), "thanh ");
    crate::suggest::test_auto_clear();
}

#[test]
fn a_later_key_keeps_the_choice_and_backspace_then_deletes_normally() {
    let mut f = Field::new(auto_settings());
    f.type_text("xinchao");
    crate::suggest::test_auto(&f.hook.run, Some(sure("xin chào")));
    f.type_text(" b\u{8}\u{8}");
    assert_eq!(f.text(), "xin chào");
    crate::suggest::test_auto_clear();
}

#[test]
fn an_answer_after_the_space_is_applied_if_nothing_was_typed_since() {
    let mut f = Field::new(auto_settings());
    f.type_text("xinchao");
    let key = f.hook.run.request_key();
    crate::suggest::test_auto_pending();
    f.type_text(" ");
    assert_eq!(f.text(), "xinchao ");
    crate::suggest::test_auto_arrives(&key, Some(sure("xin chào")));
    f.outside_key(|h| h.auto_answer_arrived());
    assert_eq!(f.text(), "xin chào ");
    // Backspace still gives the keys back.
    f.type_text("\u{8}");
    assert_eq!(f.text(), "xinchao");
    crate::suggest::test_auto_clear();
    drop(f); // one field at a time: it holds the settings lock

    // Typing went on before the answer: nothing changes.
    let mut f = Field::new(auto_settings());
    f.type_text("xinchao");
    let key = f.hook.run.request_key();
    crate::suggest::test_auto_pending();
    f.type_text(" b");
    crate::suggest::test_auto_arrives(&key, Some(sure("xin chào")));
    f.outside_key(|h| h.auto_answer_arrived());
    assert_eq!(f.text(), "xinchao b");
    crate::suggest::test_auto_clear();
}

fn unsure(text: &str) -> crate::suggest::AutoTop {
    crate::suggest::AutoTop { margin: 0.5, ..sure(text) }
}

#[test]
fn a_syllable_left_as_typed_is_read_again_with_the_next_one() {
    let mut f = Field::new(auto_settings());
    f.type_text("ket");
    crate::suggest::test_auto(&f.hook.run, Some(unsure("kết")));
    f.type_text(" ");
    assert_eq!(f.text(), "ket ");
    f.type_text("noi");
    crate::suggest::test_auto(&f.hook.run, Some(unsure("nói")));
    crate::suggest::test_auto_arrives(&crate::suggest::merge_key("", "ketnoi"), Some(sure("kết nối")));
    f.type_text(" ");
    assert_eq!(f.text(), "kết nối ");
    // Backspace gives both back as typed.
    f.type_text("\u{8}");
    assert_eq!(f.text(), "ket noi");
    crate::suggest::test_auto_clear();
}

#[test]
fn looking_back_needs_more_certainty_and_stops_at_punctuation() {
    // Sure enough for one chunk at level 5 (3.0) but not for rewriting the one before (4.0).
    let mut f = Field::new(auto_settings());
    f.type_text("ket");
    crate::suggest::test_auto(&f.hook.run, Some(unsure("kết")));
    f.type_text(" noi");
    crate::suggest::test_auto(&f.hook.run, Some(unsure("nói")));
    crate::suggest::test_auto_arrives(
        &crate::suggest::merge_key("", "ketnoi"),
        Some(crate::suggest::AutoTop { margin: 3.5, ..sure("kết nối") }),
    );
    f.type_text(" ");
    assert_eq!(f.text(), "ket noi ");
    crate::suggest::test_auto_clear();
    drop(f);

    // A comma in between: the two are not one word.
    let mut f = Field::new(auto_settings());
    f.type_text("ket");
    crate::suggest::test_auto(&f.hook.run, Some(unsure("kết")));
    f.tap(0xBC); // ,
    f.type_text(" noi");
    crate::suggest::test_auto(&f.hook.run, Some(unsure("nói")));
    crate::suggest::test_auto_arrives(&crate::suggest::merge_key("", "ketnoi"), Some(sure("kết nối")));
    f.type_text(" ");
    assert!(!f.text().contains("kết"), "{}", f.text());
    crate::suggest::test_auto_clear();
}

#[test]
fn a_punctuation_mark_reads_the_whole_clause_again() {
    let mut f = Field::new(auto_settings());
    f.type_text("ket");
    crate::suggest::test_auto(&f.hook.run, Some(sure("kết")));
    f.type_text(" noi");
    crate::suggest::test_auto(&f.hook.run, Some(sure("nói")));
    f.type_text(" roi.");
    assert_eq!(f.text(), "kết nói roi.");
    crate::suggest::test_auto_arrives(&crate::suggest::merge_key("", "ketnoiroi."), Some(sure("kết nối rồi.")));
    f.type_text(" ");
    assert_eq!(f.text(), "kết nối rồi. ");
    // Backspace right after gives back the clause as it was.
    f.type_text("\u{8}");
    assert_eq!(f.text(), "kết nói roi.");
    crate::suggest::test_auto_clear();
}

#[test]
fn reading_the_clause_again_can_be_turned_off_and_needs_certainty() {
    for (settings, margin) in [
        (Settings { ai_reread_clause: false, ..auto_settings() }, 9.0),
        (auto_settings(), 3.5), // enough for one chunk at level 5, not for the clause (4.0)
    ] {
        let mut f = Field::new(settings);
        f.type_text("ket");
        crate::suggest::test_auto(&f.hook.run, Some(sure("kết")));
        f.type_text(" noi");
        crate::suggest::test_auto(&f.hook.run, Some(sure("nói")));
        f.type_text(" roi.");
        crate::suggest::test_auto_arrives(
            &crate::suggest::merge_key("", "ketnoiroi."),
            Some(crate::suggest::AutoTop { margin, ..sure("kết nối rồi.") }),
        );
        f.type_text(" ");
        assert_eq!(f.text(), "kết nói roi. ");
        crate::suggest::test_auto_clear();
        drop(f);
    }
}

#[test]
fn every_word_of_the_clause_is_read_again_typed_marks_and_edits_included() {
    // "kết" typed with its marks by hand, "nói" changed by hand midway: all read again.
    let mut f = Field::new(auto_settings());
    f.type_text("keets");
    f.type_text(" noii\u{8}");
    crate::suggest::test_auto(&f.hook.run, Some(sure("nói")));
    f.type_text(" roi.");
    assert_eq!(f.text(), "kết nói roi.");
    crate::suggest::test_auto_arrives(&crate::suggest::merge_key("", "ketnoiroi."), Some(sure("kết nối rồi.")));
    f.type_text(" ");
    assert_eq!(f.text(), "kết nối rồi. ");
    crate::suggest::test_auto_clear();
}

#[test]
fn a_long_clause_is_read_again_sixteen_words_at_a_time() {
    let typed = ["ba", "bon", "nam", "sau", "bay", "tam", "chin", "muoi", "mot", "hai", "ba", "bon", "nam", "sau", "bay", "tam"];
    let marked = "ba bốn năm sáu bảy tám chín mười một hai ba bốn năm sáu bảy tám";
    let mut f = Field::new(auto_settings());
    // A mark before: the clause starts after it.
    f.type_text("xong. ");
    for (i, w) in typed.iter().enumerate() {
        f.type_text(w);
        if i + 1 < typed.len() {
            f.type_text(" ");
        }
    }
    assert_eq!(f.text(), format!("xong. {}", typed.join(" ")));
    // At the sixteenth word: read again without waiting for a mark.
    crate::suggest::test_auto_arrives(&crate::suggest::merge_key("xong. ", &typed.concat()), Some(sure(marked)));
    f.type_text(" ");
    assert_eq!(f.text(), format!("xong. {marked} "));
    // The seventeenth: the last sixteen words, from "bốn" on.
    f.type_text("chin");
    let rest = marked.split(' ').skip(1).collect::<Vec<_>>().join(" ");
    let raw = vimek_core::convert::strip_marks(&format!("{rest}chin").replace(' ', ""));
    crate::suggest::test_auto_arrives(&crate::suggest::merge_key("xong. ba ", &raw), Some(sure(&format!("{rest} chín"))));
    f.type_text(" ");
    assert_eq!(f.text(), format!("xong. {marked} chín "));
    crate::suggest::test_auto_clear();
}
