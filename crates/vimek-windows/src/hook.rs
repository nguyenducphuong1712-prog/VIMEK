//! The keyboard and mouse hooks. They run on their own thread, which owns the engine, so no
//! window, tray or file work ever delays a keystroke.

use crate::keymap::{classify, modifier, KeyKind};
use crate::settings::Settings;
use crate::{browser, insights, state, suggest, system};
use std::cell::RefCell;
use vimek_core::shortcut::{ModifierChord, ALT, CONTROL, SHIFT, WIN};
use vimek_core::suggest::SuggestRun;
use vimek_core::{Engine, InputMethod, Key, Output};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    EVENT_OBJECT_FOCUS, EVENT_SYSTEM_FOREGROUND, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, MSG, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_SYSKEYDOWN,
    WM_LBUTTONUP, WM_XBUTTONDOWN,
};

/// Applications that keep the current mode when they get the focus (the taskbar, VIMEK itself).
const NEUTRAL_APPS: &[&str] = &["explorer.exe", "vimek.exe", "vimek64.exe", "vimek32.exe", "shellexperiencehost.exe", "searchhost.exe"];

struct HookState {
    engine: Engine,
    settings: Settings,
    version: u64,
    /// Modifier bits held, left and right.
    held: [u8; 2],
    chord: ModifierChord,
    exe: String,
    foreground_hwnd: isize,
    english_app: bool,
    /// The foreground application is in `game_apps`.
    game_app: bool,
    /// Game mode: the game's chat is taken to be open. Enter opens and sends it, Esc closes it;
    /// a left click or a held key means the game is being played. Suggestions run only here,
    /// so their number keys never take a key meant for the game.
    game_chat: bool,
    /// Keys pressed and not yet released, one bit per virtual key: pressed again, a key repeats
    /// (held down).
    down_keys: [u64; 4],
    /// Keys whose last key-down reached Windows (passed on, or sent to a game by VIMEK), so that
    /// Windows' own key state tells whether they are still held.
    reached_keys: [u64; 4],
    /// The key being handled was sent on to the game.
    sent_to_game: bool,
    run: SuggestRun,
    /// A space VIMEK typed after a chosen suggestion; a punctuation mark typed next replaces it.
    auto_space: bool,
    /// What automatic mode just put on screen, so Backspace right after can give the keys back.
    auto_applied: Option<AutoApplied>,
    /// A chunk ended with Space before the model answered; applied when the answer comes, if
    /// nothing was typed since.
    pending_auto: Option<PendingAuto>,
    /// The chunk the person gave back with Backspace: not applied again on the next Space.
    auto_declined: String,
    /// A one-syllable chunk automatic mode left as typed: read again together with the next one.
    left: Option<LeftChunk>,
    /// The chunks of the clause typed since the last punctuation mark, for reading it again there.
    clause: Clause,
    /// The control the suggestion run was typed in: a new one starts a new run.
    focus: isize,
    /// `--test-input`: handle only keys carrying the test tag, let physical keys through.
    test_input: bool,
    /// Schedule a one-shot UIA probe on the next typed character after browser focus changes.
    browser_probe_on_next_char: bool,
    /// Data sharing: the foreground application's category, whether it is left out, and the
    /// control the last counted key went to.
    insight_category: vimek_insights::Category,
    insight_excluded: bool,
    insight_focus: isize,
}

thread_local! {
    static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

pub const TEST_INPUT_TAG: usize = 0x5649_4D54;

/// How long Space waits for the model's answer before letting the space through; the answer can
/// still be applied when it comes. Short enough for the keyboard hook.
const AUTO_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

#[derive(Clone, Debug)]
struct AutoApplied {
    /// The chunk as typed.
    typed: String,
    /// Characters VIMEK put on screen for it, the space included.
    shown_len: usize,
    /// Length of the run's screen right after, to tell whether anything was typed since.
    screen_len: usize,
}

/// Longest chunk read again with the next one: about one syllable (`nghieng`).
const LOOK_BACK_MAX: usize = 7;

#[derive(Clone, Debug)]
struct LeftChunk {
    /// The chunk as typed.
    text: String,
    /// The run's context before it.
    context: String,
}

/// Longest clause read again: longer ones take the model longer and are rarely all unmarked.
const REREAD_MAX_WORDS: usize = 16;

/// The marks that end a clause.
fn ends_clause(window: &str) -> bool {
    window.ends_with(['.', ',', ';', ':', '!', '?'])
}

/// One chunk of the clause: what is on screen for it and the keys typed.
#[derive(Clone, Debug)]
struct Segment {
    shown: String,
    raw: String,
}

#[derive(Clone, Debug, Default)]
struct Clause {
    /// The run's context before the clause.
    context: String,
    segments: Vec<Segment>,
    /// A chunk the person typed with marks or gave back: the clause is left alone.
    off: bool,
}

impl Clause {
    fn clear(&mut self) {
        *self = Clause::default();
    }

    fn push(&mut self, context: String, shown: String, raw: String) {
        if self.segments.is_empty() {
            self.context = context;
        }
        self.segments.push(Segment { shown, raw });
    }

    fn shown(&self) -> String {
        self.segments.iter().map(|s| s.shown.as_str()).collect::<Vec<_>>().join(" ")
    }

    fn raw(&self) -> String {
        self.segments.iter().map(|s| s.raw.as_str()).collect()
    }
}

#[derive(Clone, Debug)]
struct RereadInfo {
    job: suggest::MergedJob,
    /// The clause as on screen, the chunk being typed included.
    shown: String,
    /// Number of words the clause has.
    words: usize,
}

#[derive(Clone, Debug)]
struct MergeInfo {
    job: suggest::MergedJob,
    /// The syllable before the chunk, as typed.
    prev: String,
}

#[derive(Clone, Debug)]
struct PendingAuto {
    key: String,
    window: String,
    context: String,
    /// Length of the run's screen with the space.
    screen_len: usize,
}

/// The suggestion worker answered (on the hook thread): apply a held automatic choice.
pub fn suggest_reply_arrived() {
    STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(state) = guard.as_mut() {
                state.auto_answer_arrived();
            }
        }
    });
}

impl HookState {
    fn new(test_input: bool) -> HookState {
        let (settings, version) = state::snapshot();
        let mut engine = Engine::new(settings.options());
        engine.set_macros(settings.macro_table());
        engine.set_vietnamese(settings.vietnamese && !settings.ai_only);
        let mut run = SuggestRun::new();
        run.set_method(settings.method);
        HookState {
            engine,
            settings,
            version,
            held: [0; 2],
            chord: ModifierChord::default(),
            exe: String::new(),
            foreground_hwnd: 0,
            english_app: false,
            game_app: false,
            game_chat: false,
            down_keys: [0; 4],
            reached_keys: [0; 4],
            sent_to_game: false,
            run,
            auto_space: false,
            auto_applied: None,
            pending_auto: None,
            auto_declined: String::new(),
            left: None,
            clause: Clause::default(),
            focus: 0,
            test_input,
            browser_probe_on_next_char: false,
            insight_category: vimek_insights::Category::Other,
            insight_excluded: true,
            insight_focus: 0,
        }
    }

    fn vietnamese(&self) -> bool {
        self.settings.vietnamese && !self.english_app
    }

    /// Whether the engine adds marks: Vietnamese, unless typing "AI", where keys reach the screen
    /// as typed and only the suggestions add them.
    fn composing(&self) -> bool {
        self.vietnamese() && !self.settings.ai_only
    }

    /// Whether browser address-bar autocomplete handling is active for the current app and mode.
    fn browser_fix_active(&self) -> bool {
        self.settings.fix_browser
            && self.composing()
            && !self.game_app
            && browser::is_browser_exe(&self.exe)
    }

    /// Picks up settings changed by another thread.
    fn sync(&mut self) {
        let v = state::version();
        if v == self.version {
            return;
        }
        let was_browser = self.browser_fix_active();
        let (settings, version) = state::snapshot();
        if settings.options() != *self.engine.options()
            || settings.vietnamese != self.settings.vietnamese
            || settings.ai_suggest != self.settings.ai_suggest
            || settings.ai_only != self.settings.ai_only
        {
            // The run must start with the engine's word, or a later Backspace would not match.
            self.engine.reset();
            self.reset_suggest();
        }
        if settings.options() != *self.engine.options() {
            self.engine.set_options(settings.options());
        }
        if settings.macros != self.settings.macros {
            self.engine.set_macros(settings.macro_table());
        }
        self.settings = settings;
        self.run.set_method(self.settings.method);
        self.version = version;
        self.insight_excluded = insights::excluded(&self.settings, &self.exe);
        self.english_app = listed(&self.settings.english_apps, &self.exe);
        self.game_app = self.is_game(&self.exe);
        let vn = self.composing();
        if vn != self.engine.is_vietnamese() {
            self.engine.set_vietnamese(vn);
            self.reset_suggest();
        }
        let now_browser = self.browser_fix_active();
        if now_browser != was_browser {
            let active = now_browser && !self.ime_claims_foreground();
            self.browser_probe_on_next_char = active;
            browser_set_foreground_impl(active);
        }
    }

    fn modifiers(&self) -> u8 {
        self.held[0] | self.held[1]
    }

    fn toggle(&mut self) {
        let on = !self.settings.vietnamese;
        let exe = self.exe.clone();
        let per_app = self.settings.per_app && !exe.is_empty() && !NEUTRAL_APPS.contains(&exe.as_str());
        state::update(|s| {
            s.vietnamese = on;
            if per_app {
                s.app_modes.insert(exe, on);
            }
        });
        // Take the whole snapshot: another thread may have changed something else meanwhile.
        self.sync();
        self.reset_suggest();
        state::post_main(state::WM_VIMEK_STATE, 1);
    }

    fn foreground_changed(&mut self, window: HWND) {
        self.foreground_hwnd = window.0 as isize;
        let exe = system::exe_of(window).unwrap_or_default();
        self.engine.reset();
        #[cfg(not(test))]
        if self.settings.ime_enabled {
            crate::ime::register::schedule_profile_refresh();
        }
        let ime_claimed = self.ime_claims_foreground();
        if ime_claimed {
            self.run.reset();
            self.auto_space = false;
        } else {
            self.reset_suggest();
        }
        insights::discard();
        insights::focus_moved();
        self.sync();
        self.insight_category = insights::category(&exe);
        self.insight_excluded = insights::excluded(&self.settings, &exe);
        // A key released in another application, or on the secure desktop, was not seen here.
        self.down_keys = [0; 4];
        self.reached_keys = [0; 4];
        if exe != self.exe {
            self.exe = exe.clone();
            self.english_app = listed(&self.settings.english_apps, &exe);
            self.game_app = self.is_game(&exe);
            if self.settings.per_app && !NEUTRAL_APPS.contains(&exe.as_str()) {
                if let Some(&on) = self.settings.app_modes.get(&exe) {
                    if on != self.settings.vietnamese {
                        state::update(|s| s.vietnamese = on);
                        self.sync();
                        state::post_main(state::WM_VIMEK_STATE, 0);
                    }
                }
            }
            if self.engine.is_vietnamese() != self.composing() {
                self.engine.set_vietnamese(self.composing());
            }
        }
        let active = self.browser_fix_active() && !ime_claimed;
        self.browser_probe_on_next_char = active;
        browser_set_foreground_impl(active);
    }

    /// Whether game mode applies to `exe`: added by hand, or a known game.
    fn is_game(&self, exe: &str) -> bool {
        listed(&self.settings.game_apps, exe) || (self.settings.known_games && crate::games::is_known(exe))
    }

    fn suggest_active(&self) -> bool {
        self.settings.ai_suggest
            && (!self.game_app || self.game_chat)
            && self.vietnamese()
            && self.settings.charset == vimek_core::Charset::Unicode
    }

    /// Whether keys typed now may be counted for data sharing. A key that reaches another control
    /// than the previous one is not counted: the field it is in has not been checked yet.
    fn collecting(&mut self) -> bool {
        if !(self.settings.sharing.effective() && self.vietnamese() && !self.insight_excluded && insights::active()) {
            return false;
        }
        let (focus, password) = focus_state();
        if focus != self.insight_focus {
            self.insight_focus = focus;
            insights::discard();
            insights::focus_moved();
            return false;
        }
        !password && insights::focus_safe()
    }

    /// A mouse button went down: the word ends. In a game a left click leaves the chat (League of
    /// Legends unfocuses it, most games close it); a right click moves the champion in a MOBA
    /// while the chat stays open, so it does not.
    fn mouse_down(&mut self, left: bool) {
        if left {
            self.game_chat = false;
        }
        if self.ime_claims_foreground() {
            self.browser_probe_on_next_char = false;
            self.engine.reset();
            self.run.reset();
            self.auto_space = false;
            return;
        }
        if left && self.browser_fix_active() {
            self.browser_probe_on_next_char = true;
            browser_schedule_probe_impl(20);
        }
        self.engine.reset();
        self.reset_suggest();
        insights::boundary();
        insights::focus_moved();
    }

    fn mouse_up_left(&mut self) {
        if self.browser_fix_active() && !self.ime_claims_foreground() {
            self.browser_probe_on_next_char = true;
            browser_schedule_probe_impl(20);
        }
    }

    fn ime_claims_foreground(&self) -> bool {
        if !self.settings.ime_enabled {
            return false;
        }
        ime_claims_foreground_impl()
    }

    fn layout_allowed_for_hook(&self) -> bool {
        if !self.settings.only_english_layout || foreground_layout_is_english_impl() {
            return true;
        }
        self.settings.ime_enabled && self.settings.ime_fallback_hook && foreground_profile_is_vimek_impl()
    }

    fn reset_suggest(&mut self) {
        self.run.reset();
        self.auto_space = false;
        self.auto_applied = None;
        self.left = None;
        self.clause.clear();
        if self.pending_auto.take().is_some() {
            suggest::hold("");
        }
        suggest::hide();
    }

    /// The chunk on screen differs from `top` only in ways worth changing (marks, spacing).
    fn auto_changes_text(&self, top: &suggest::AutoTop) -> bool {
        top.text.to_lowercase() != self.run.window().to_lowercase()
    }

    /// Puts the model's first candidate in place of the chunk, then a space. `space_on_screen`:
    /// the Space already went through and must be replaced too.
    fn apply_auto(&mut self, top: &suggest::AutoTop, space_on_screen: bool) {
        let typed_chunk = self.run.window();
        let shown = vimek_core::suggest::proper_case(&top.text);
        let (r, prior) = self.run.accept_choice_at(&top.text, &shown, hook_now_ms());
        if let Some(ov) = prior {
            self.emit_override(ov);
        }
        insights::discard();
        self.engine.reset();
        suggest::hide();
        self.send_change(r.backspaces + usize::from(space_on_screen), &format!("{} ", r.insert), None);
        self.auto_applied = Some(AutoApplied {
            typed: typed_chunk,
            shown_len: shown.chars().count() + 1,
            screen_len: self.run.screen().chars().count(),
        });
    }

    /// The syllable left as typed just before the chunk on screen, still untouched, with the
    /// request that reads both together; `None` when there is nothing to look back at.
    fn merge_info(&self) -> Option<MergeInfo> {
        if self.settings.ai_auto_level == 0 {
            return None;
        }
        let left = self.left.as_ref()?;
        let window = self.run.window();
        if window.is_empty() || !window.chars().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        if !self.run.screen().ends_with(&format!("{}{} {}", left.context, left.text, window)) {
            return None;
        }
        let raw = format!("{}{}", left.text, window);
        Some(MergeInfo {
            job: suggest::MergedJob { key: suggest::merge_key(&left.context, &raw), context: left.context.clone(), raw },
            prev: left.text.clone(),
        })
    }

    /// The clause typed since the last punctuation mark, now ending with one, with the request
    /// that reads it whole; `None` when there is nothing to read again.
    fn reread_info(&self) -> Option<RereadInfo> {
        if self.settings.ai_auto_level == 0 || !self.settings.ai_reread_clause || self.clause.off {
            return None;
        }
        let window = self.run.window();
        if self.clause.segments.is_empty() || !ends_clause(&window) || !window.is_ascii() {
            return None;
        }
        let shown = format!("{} {}", self.clause.shown(), window);
        if !self.run.screen().ends_with(&format!("{}{}", self.clause.context, shown)) {
            return None;
        }
        let raw = format!("{}{}", self.clause.raw(), window);
        let words = shown.split_whitespace().count();
        if words > REREAD_MAX_WORDS {
            return None;
        }
        Some(RereadInfo {
            job: suggest::MergedJob { key: suggest::merge_key(&self.clause.context, &raw), context: self.clause.context.clone(), raw },
            shown,
            words,
        })
    }

    /// Puts the model's reading of the whole clause in place of it, then a space.
    fn apply_reread(&mut self, r: &RereadInfo, top: &suggest::AutoTop) {
        let shown = vimek_core::suggest::proper_case(&top.text);
        // The run reads the clause as one chunk, so its record of the choice holds all its keys.
        self.run.erase(r.shown.chars().count());
        self.run.append_str(&r.job.raw);
        let (_, prior) = self.run.accept_choice_at(&top.text, &shown, hook_now_ms());
        if let Some(ov) = prior {
            self.emit_override(ov);
        }
        insights::discard();
        self.engine.reset();
        suggest::hide();
        self.send_change(r.shown.chars().count(), &format!("{shown} "), None);
        self.left = None;
        self.clause.clear();
        self.auto_applied = Some(AutoApplied {
            typed: r.shown.clone(),
            shown_len: shown.chars().count() + 1,
            screen_len: self.run.screen().chars().count(),
        });
    }

    /// Puts the model's reading of the syllable before and the chunk in place of both, then a
    /// space (`ket noi` → `kết nối `).
    fn apply_merged(&mut self, m: &MergeInfo, top: &suggest::AutoTop) {
        let window = self.run.window();
        let typed = format!("{} {}", m.prev, window);
        let shown = vimek_core::suggest::proper_case(&top.text);
        // The run reads both as one chunk, so its record of the choice holds both keys.
        self.run.erase(typed.chars().count());
        self.run.append_str(&m.job.raw);
        let (_, prior) = self.run.accept_choice_at(&top.text, &shown, hook_now_ms());
        if let Some(ov) = prior {
            self.emit_override(ov);
        }
        insights::discard();
        self.engine.reset();
        suggest::hide();
        self.send_change(typed.chars().count(), &format!("{shown} "), None);
        self.left = None;
        self.auto_applied = Some(AutoApplied {
            typed,
            shown_len: shown.chars().count() + 1,
            screen_len: self.run.screen().chars().count(),
        });
    }

    /// Automatic mode on Space: apply the model's first candidate when it is sure enough, for the
    /// syllable before together with the chunk if that one was left as typed, else for the chunk.
    /// Returns true when it was applied (the Space is swallowed; VIMEK typed one).
    fn auto_on_space(&mut self) -> bool {
        let level = self.settings.ai_auto_level;
        let merge = self.merge_info();
        // Looked back at once at most: whatever happens now, the next chunk starts afresh.
        self.left = None;
        if level == 0 || !self.suggest_active() || !self.run.ends_in_word() {
            return false;
        }
        let (focus, password) = focus_state();
        if password || focus != self.focus {
            return false;
        }
        let key = self.run.request_key();
        if key == self.auto_declined {
            return false;
        }
        let window = self.run.window();
        let reread = self.reread_info();
        let mut extras: Vec<&str> = Vec::new();
        if let Some(r) = &reread {
            extras.push(&r.job.key);
        }
        if let Some(m) = &merge {
            extras.push(&m.job.key);
        }
        let (single, replies) = suggest::auto_wait(&self.run, &extras, AUTO_WAIT);
        let mut replies = replies.into_iter();
        let reread_reply = reread.as_ref().and_then(|_| replies.next());
        let merged = merge.as_ref().and_then(|_| replies.next());
        let context = self.run.context();
        // A punctuation mark ends the clause: read it whole first.
        if ends_clause(&window) {
            self.clause.clear();
            if let (Some(r), Some(suggest::AutoReply::Ready(Some(top)))) = (&reread, &reread_reply) {
                if top.text.split_whitespace().count() == r.words
                    && suggest::auto_applies_with(level, top, suggest::REREAD_EXTRA)
                    && top.text.to_lowercase() != r.shown.to_lowercase()
                {
                    self.apply_reread(r, top);
                    return true;
                }
            }
        }
        if let (Some(m), Some(suggest::AutoReply::Ready(Some(top)))) = (&merge, &merged) {
            let both = format!("{} {}", m.prev, window);
            if top.text.split_whitespace().count() == 2
                && suggest::auto_applies_with(level, top, suggest::LOOK_BACK_EXTRA)
                && top.text.to_lowercase() != both.to_lowercase()
            {
                // The syllable before was one chunk of the clause; both are one now.
                if !ends_clause(&window) {
                    let prev = self.clause.segments.pop();
                    let ctx = if self.clause.segments.is_empty() { self.clause.context.clone() } else { String::new() };
                    let shown = vimek_core::suggest::proper_case(&top.text);
                    match prev {
                        Some(_) => self.clause.push(ctx, shown, m.job.raw.clone()),
                        None => self.clause.off = true,
                    }
                }
                self.apply_merged(m, top);
                return true;
            }
        }
        // The chunk ends the clause or joins it as decided below.
        let joins = !ends_clause(&window);
        if joins && !window.is_ascii() {
            self.clause.off = true; // typed with marks by the person
        }
        // Left as typed: one syllable of plain letters is read again with the next chunk.
        let keep = |w: &str| {
            !w.is_empty() && w.chars().count() <= LOOK_BACK_MAX && w.chars().all(|c| c.is_ascii_alphabetic())
        };
        match single {
            suggest::AutoReply::Ready(Some(top)) => {
                if suggest::auto_applies(level, &top) && self.auto_changes_text(&top) {
                    if joins {
                        let shown = vimek_core::suggest::proper_case(&top.text);
                        self.clause.push(context, shown, window.clone());
                    }
                    self.apply_auto(&top, false);
                    return true;
                }
                if joins {
                    self.clause.push(context.clone(), window.clone(), window.clone());
                }
                if keep(&window) {
                    self.left = Some(LeftChunk { text: window, context: self.run.context() });
                }
            }
            suggest::AutoReply::Ready(None) => {
                if joins {
                    self.clause.push(context.clone(), window.clone(), window.clone());
                }
                if keep(&window) {
                    self.left = Some(LeftChunk { text: window, context: self.run.context() });
                }
            }
            suggest::AutoReply::Pending => {
                if joins {
                    // Changed later if the answer is applied; then the clause no longer matches.
                    self.clause.push(context.clone(), window.clone(), window.clone());
                }
                if keep(&window) {
                    self.left = Some(LeftChunk { text: window.clone(), context: self.run.context() });
                }
                suggest::hold(&key);
                self.pending_auto = Some(PendingAuto {
                    key,
                    window: self.run.window(),
                    context: self.run.context(),
                    screen_len: self.run.screen().chars().count() + 1,
                });
            }
        }
        false
    }

    /// The answer for a chunk that ended with Space before it came.
    fn auto_answer_arrived(&mut self) {
        let Some(p) = self.pending_auto.clone() else { return };
        let Some(top) = suggest::auto_ready(&p.key) else { return }; // not this one yet
        self.pending_auto = None;
        suggest::hold("");
        let Some(top) = top else { return };
        let level = self.settings.ai_auto_level;
        // Only when nothing was typed after the space.
        if self.run.screen().chars().count() != p.screen_len || !self.run.screen().ends_with(' ') {
            return;
        }
        let (focus, password) = focus_state();
        if password || focus != self.focus {
            return;
        }
        self.run.erase(1);
        if self.run.window() != p.window || self.run.context() != p.context {
            self.run.append(' ');
            return;
        }
        if !suggest::auto_applies(level, &top) || !self.auto_changes_text(&top) {
            self.run.append(' ');
            return;
        }
        if let Some(last) = self.clause.segments.last_mut() {
            if last.raw == p.window && last.shown == p.window {
                last.shown = vimek_core::suggest::proper_case(&top.text);
            }
        }
        self.apply_auto(&top, true);
    }

    /// Backspace right after automatic mode applied a candidate: give back the keys as typed and
    /// tell the model it was wrong. Returns true when handled.
    fn auto_take_back(&mut self) -> bool {
        let Some(a) = self.auto_applied.take() else { return false };
        if self.run.screen().chars().count() != a.screen_len {
            return false;
        }
        self.run.erase(a.shown_len);
        if let Some(ret) = self.run.check_retract_at(hook_now_ms()) {
            suggest::retracted(&ret.context, &ret.raw, &ret.candidate, self.game_app, &self.exe, false);
        }
        self.run.append_str(&a.typed);
        self.auto_declined = self.run.request_key();
        self.left = None;
        self.clause.clear();
        self.engine.reset();
        suggest::hide();
        self.send_change(a.shown_len, &a.typed, None);
        true
    }

    /// Returns true to swallow the key.
    fn key(&mut self, vk: u16, scan: u16, extended: bool, down: bool) -> bool {
        self.sent_to_game = false;
        let swallowed = self.handle_key(vk, scan, extended, down);
        let bit = (usize::from(vk & 0xFF) / 64, 1u64 << (vk & 0x3F));
        if down && (!swallowed || self.sent_to_game) {
            self.reached_keys[bit.0] |= bit.1;
        } else {
            self.reached_keys[bit.0] &= !bit.1;
        }
        swallowed
    }

    fn handle_key(&mut self, vk: u16, scan: u16, extended: bool, down: bool) -> bool {
        self.sync();
        if down {
            let fg = foreground_window_impl();
            if !fg.is_invalid() && fg.0 as isize != self.foreground_hwnd {
                self.foreground_changed(fg);
            }
        }
        // AltGr sends a made-up left Ctrl before the right Alt: it is not Ctrl+Alt.
        if vk == 0xA2 && scan == 0x21D {
            return false;
        }
        let switch = self.settings.switch_hotkey;
        if let Some((bit, side)) = modifier(vk) {
            let before = self.modifiers();
            if down {
                self.held[side] |= bit;
            } else {
                self.held[side] &= !bit;
            }
            let now = self.modifiers();
            if now != before {
                let required = if switch.key == 0 { switch.modifiers } else { 0 };
                if self.chord.update(now, required, false, false) {
                    self.toggle();
                }
            }
            return false;
        }
        let bit = (usize::from(vk & 0xFF) / 64, 1u64 << (vk & 0x3F));
        if !down {
            self.down_keys[bit.0] &= !bit.1;
            return false;
        }
        // A key-up the hook missed would leave the key "held" until the next window switch, and in
        // a game every later press of it would pass through untyped (`w` instead of `ư`). When the
        // key's last press reached Windows, Windows knows whether it is really still down; a key
        // VIMEK swallowed (Esc closing the popup, a digit choosing a suggestion) it never saw.
        let reached = self.reached_keys[bit.0] & bit.1 != 0;
        let repeat = self.down_keys[bit.0] & bit.1 != 0 && (!self.game_app || !reached || key_down(vk));
        self.down_keys[bit.0] |= bit.1;
        // A modifier released where the hook could not see it (the lock screen, UAC, an elevated
        // window) would otherwise stay "held" and turn every key into a shortcut.
        self.held = forget_released(self.held);
        let mods = self.modifiers();
        let required = if switch.key == 0 { switch.modifiers } else { 0 };
        self.chord.update(mods, required, true, false);

        if switch.modifiers != 0 && switch.key != 0 && vk == switch.key && mods == switch.modifiers {
            self.toggle();
            return true;
        }
        let convert = self.settings.convert.hotkey;
        if convert.modifiers != 0 && convert.key != 0 && vk == convert.key && mods == convert.modifiers {
            self.auto_space = false;
            state::post_main(state::WM_VIMEK_CONVERT, 0);
            return true;
        }
        if self.ime_claims_foreground() {
            self.browser_probe_on_next_char = false;
            self.engine.reset();
            self.run.reset();
            self.auto_space = false;
            return false;
        }
        if mods & (CONTROL | ALT | WIN) != 0 {
            if self.browser_fix_active() {
                if (mods == ALT && vk == 0x44) || (mods == CONTROL && vk == 0x54) {
                    self.browser_probe_on_next_char = true;
                    browser_assume_address_bar_at_end_impl();
                } else if mods == CONTROL && matches!(vk, 0x4C | 0x4B | 0x45 | 0x41) {
                    // Only promote MidText -> AtEnd synchronously so web-editor shortcuts like
                    // Ctrl+L/Ctrl+E/Ctrl+K in Google Docs never flip NotAddressBar to AtEnd.
                    self.browser_probe_on_next_char = true;
                    browser_mark_at_end_impl();
                    browser_schedule_probe_impl(20);
                } else if mods == CONTROL && matches!(vk, 0x25 | 0x24) {
                    browser_mark_mid_text_impl();
                } else if mods == CONTROL && vk == 0x23 {
                    browser_mark_at_end_impl();
                } else {
                    self.browser_probe_on_next_char = true;
                    browser_schedule_probe_impl(25);
                }
            }
            self.engine.key(Key::Break);
            self.reset_suggest();
            // A shortcut may delete, undo, paste or move the focus: what is on screen is unknown.
            insights::discard();
            insights::focus_moved();
            return false;
        }
        if !self.layout_allowed_for_hook() {
            self.engine.reset();
            self.reset_suggest();
            insights::discard();
            return false;
        }
        let caps = caps_lock();
        let kind = classify(vk, mods & SHIFT != 0, caps);
        if self.browser_fix_active() {
            if mods == 0 && vk == 0x75 {
                self.browser_probe_on_next_char = true;
                browser_assume_address_bar_at_end_impl();
            } else {
                match kind {
                    KeyKind::Break => match vk {
                        0x25 | 0x24 => browser_mark_mid_text_impl(),
                        0x23 => browser_mark_at_end_impl(),
                        _ => browser_schedule_probe_impl(15),
                    },
                    KeyKind::Char('\n' | '\t') => {
                        self.browser_probe_on_next_char = true;
                        browser_schedule_probe_impl(25);
                    }
                    KeyKind::Char(_) if self.browser_probe_on_next_char => {
                        // Fires asynchronously for subsequent transformation keys (first key normally passes through).
                        self.browser_probe_on_next_char = false;
                        browser_schedule_probe_impl(0);
                    }
                    _ => {}
                }
            }
        }
        // Game mode: Enter (Shift+Enter for all chat) opens or sends the chat; `/` opens it in
        // games such as Roblox and Minecraft. A key held down and Esc (menus) go through as they
        // are and end the word, Esc only when it is not set to restore the word; Esc, or a letter
        // or digit held to move, means the chat is closed. Backspace or an arrow held still edits.
        if self.game_app && !repeat && kind == KeyKind::Char('\n') {
            self.game_chat = !self.game_chat;
            self.reset_suggest();
        }
        if self.game_app && !repeat && !self.game_chat && kind == KeyKind::Char('/') {
            self.game_chat = true;
            self.reset_suggest();
        }
        let escape_passes = kind == KeyKind::Escape && !self.settings.escape_restores;
        if self.game_app && (repeat || escape_passes) {
            if escape_passes || matches!(kind, KeyKind::Char(c) if c.is_alphanumeric()) {
                self.game_chat = false;
            }
            self.engine.reset();
            self.reset_suggest();
            insights::discard();
            return false;
        }

        // After a chosen suggestion VIMEK typed a space. A punctuation mark goes where that space
        // is; a Space typed out of habit is not doubled.
        if std::mem::take(&mut self.auto_space) {
            match kind {
                KeyKind::Char(' ') => return true,
                KeyKind::Char(c @ ('.' | ',' | ';' | ':' | '!' | '?' | ')')) => {
                    insights::boundary();
                    self.run.reset();
                    self.engine.key(Key::Char(c));
                    self.send_change(1, "", Some((vk, scan, extended)));
                    return true;
                }
                _ => {}
            }
        }

        // Automatic mode: Space applies the model's choice, Backspace right after gives it back.
        if self.settings.ai_auto_level > 0 {
            if kind == KeyKind::Backspace && mods == 0 {
                if self.auto_take_back() {
                    return true;
                }
            } else {
                self.auto_applied = None;
            }
            // Only letters and Space keep the syllable left as typed next to the chunk.
            if !matches!(kind, KeyKind::Char(c) if c.is_ascii_alphabetic() || c == ' ') {
                self.left = None;
            }
            // The clause is followed only through letters, Space and the mark that ends it.
            if !matches!(kind, KeyKind::Char(c) if c.is_alphanumeric() || c == ' ' || ends_clause(&c.to_string())) {
                self.clause.clear();
            }
            if kind == KeyKind::Char(' ') && mods == 0 && self.auto_on_space() {
                return true;
            }
        }

        // VNI keeps its digit mark keys; F1-F5 choose instead. Esc keeps what was typed.
        if suggest::visible() {
            let (focus, password) = focus_state();
            if !self.suggest_active() || password || focus != self.focus {
                self.reset_suggest();
            } else {
                let index = match (self.settings.method, kind) {
                    (InputMethod::Vni, _) if mods == 0 && (0x70..=0x74).contains(&vk) => Some((vk - 0x70) as usize),
                    (InputMethod::Vni, _) => None,
                    (_, KeyKind::Char(c @ '1'..='5')) => Some((c as u8 - b'1') as usize),
                    _ => None,
                };
                if let Some(index) = index {
                    if let Some(choice) = suggest::shown_for(&self.run).get(index).cloned() {
                        let rejected = suggest::top_for(&self.run);
                        suggest::selected_choice(&self.run, &choice, rejected.clone());
                        // The chosen text replaces the run's window: count it only when that window
                        // is exactly the token being counted.
                        if self.collecting() && insights::current_is(&self.run.window()) {
                            insights::suggestion_accepted_with_top(
                                &choice,
                                (index + 1) as u8,
                                rejected.as_deref(),
                            );
                        } else {
                            insights::discard();
                        }
                        // Typed with its proper nouns capitalised, then a space to go on typing.
                        let typed = vimek_core::suggest::proper_case(&choice);
                        let (r, prior_ov) =
                            self.run.accept_choice_at(&choice, &typed, hook_now_ms());
                        if let Some(ov) = prior_ov {
                            self.emit_override(ov);
                        }
                        self.engine.reset();
                        suggest::hide();
                        self.send_change(r.backspaces, &format!("{} ", r.insert), None);
                        self.auto_space = true;
                        return true;
                    }
                    if self.settings.method == InputMethod::Vni {
                        // While the popup is visible these are selection keys, even if its
                        // reply is stale or has fewer items. Do not trigger the app's Help,
                        // reload, etc. while the user is trying to choose a suggestion.
                        return true;
                    }
                } else if mods == 0 && matches!(vk, 0x21 | 0x22) && suggest::turn_page(&self.run, vk == 0x22) {
                    return true;
                } else if kind == KeyKind::Escape {
                    let top1 = suggest::top_for(&self.run);
                    if self.collecting() {
                        insights::suggestion_dismissed();
                    }
                    self.run.note_dismissed(top1);
                    self.run.lock_all();
                    suggest::hide();
                    return true;
                }
            }
        }

        let key = match kind {
            KeyKind::Char(c) => Key::Char(c),
            KeyKind::Backspace => Key::Backspace,
            KeyKind::Escape => Key::Escape,
            KeyKind::Break => Key::Break,
            KeyKind::Ignore => return false,
        };
        let out = self.engine.key(key);
        self.track_suggest(key, &out);
        self.track_insights(kind, &out);
        if out.is_pass() {
            if kind == KeyKind::Escape {
                // Esc reached the game: its chat is closed.
                self.game_chat = false;
            }
            return false;
        }
        match kind {
            // Game mode: the game gets the key itself (by scan code, as games read it), then the
            // character it typed is replaced by what VIMEK made. One SendInput keeps that order.
            // Enter and Tab would send the chat or move away first, so they are left out.
            KeyKind::Char(c) if self.game_app && !matches!(c, '\n' | '\r' | '\t') => {
                let mut text = out.text.clone();
                if out.pass_key {
                    text.push(c);
                }
                let mut inputs = Vec::new();
                system::game_key(vk, scan, extended, &mut inputs);
                self.sent_to_game = true;
                inputs.extend(self.change_inputs(out.backspaces + 1, &text));
                emit(&inputs);
                true
            }
            _ => {
                self.send_change(out.backspaces, &out.text, out.pass_key.then_some((vk, scan, extended)));
                true
            }
        }
    }

    /// Deletes `backspaces` characters, types `text`, then the original key if given.
    fn send_change(&self, backspaces: usize, text: &str, original: Option<(u16, u16, bool)>) {
        let mut inputs = self.change_inputs(backspaces, text);
        if let Some((vk, scan, extended)) = original {
            system::original_key(vk, scan, extended, &mut inputs);
        }
        emit(&inputs);
    }

    /// The inputs that delete `backspaces` characters and type `text`.
    fn change_inputs(&self, backspaces: usize, text: &str) -> Vec<windows::Win32::UI::Input::KeyboardAndMouse::INPUT> {
        let mut inputs = Vec::new();
        if backspaces > 0
            && self.browser_fix_active()
            && browser_address_bar_state_impl() == browser::AddressBarState::AddressBarAtEnd
        {
            // Clear any inline autocomplete selection first without emitting Shift+Delete or
            // letting Backspace eat the highlighted tail instead of the typed character.
            system::delete_selection_inputs(
                self.held[0] & SHIFT != 0,
                self.held[1] & SHIFT != 0,
                &mut inputs,
            );
        }
        system::text_inputs(backspaces, text, &mut inputs);
        inputs
    }

    /// Counts the key for data sharing, when allowed; otherwise the token being typed is dropped.
    fn track_insights(&mut self, kind: KeyKind, out: &Output) {
        use vimek_insights::Input;
        let collecting = self.collecting();
        insights::set_collecting(collecting);
        if !collecting {
            insights::discard();
            return;
        }
        let passed = out.pass_key;
        let input = match kind {
            KeyKind::Char(c) => Input::Char { c, passed },
            KeyKind::Backspace => Input::Backspace { passed },
            KeyKind::Escape => Input::Escape,
            KeyKind::Break => {
                insights::boundary();
                return;
            }
            KeyKind::Ignore => return,
        };
        insights::key(self.insight_category, input, out.backspaces, &out.text);
        if matches!(kind, KeyKind::Char('\n' | '\t')) {
            // Enter and Tab end the chain and often move to another field.
            insights::boundary();
            insights::focus_moved();
        }
    }

    fn emit_override(&mut self, ov: vimek_core::suggest::OverrideEvent) {
        suggest::overridden(
            &ov.context,
            &ov.raw,
            &ov.committed,
            ov.rejected.as_deref(),
            ov.reason,
            self.game_app,
            &self.exe,
            false,
        );
        if self.collecting() {
            insights::suggestion_overridden_with_ctx(
                &ov.context,
                &ov.raw,
                &ov.committed,
                ov.rejected.as_deref().unwrap_or(""),
                ov.reason,
            );
        }
    }

    /// Mirrors what reaches the screen into the suggestion run.
    fn track_suggest(&mut self, key: Key, out: &Output) {
        let password = self.suggest_active() && {
            let (focus, password) = focus_state();
            if focus != self.focus {
                // The application moved the focus itself (one box per digit of a code, ...).
                self.focus = focus;
                self.reset_suggest();
            }
            password
        };
        if !self.suggest_active() || password {
            if !self.run.is_empty() {
                self.reset_suggest();
            }
            return;
        }
        let t_ms = hook_now_ms();
        self.run.note_probe(suggest::probe_for(&self.run));
        match key {
            // Punctuation typed inside an unspaced chunk stays in it: the model reads
            // `xinchao,toilaGia` as `xin chào, tôi là Gia`.
            Key::Char(c) if c.is_alphanumeric() || c == ' ' || c.is_ascii_punctuation() => {
                if matches!(c, ' ' | '.' | ',' | ';' | ':' | '!' | '?')
                    && out.backspaces == 0
                    && out.text.is_empty()
                {
                    if let Some(ov) = self.run.finish_delimiter_at(c, t_ms) {
                        self.emit_override(ov);
                    }
                }
                self.run.key(c);
                self.run.erase(out.backspaces);
                self.run.append_str(&out.text);
                if out.pass_key {
                    self.run.append(c);
                }
            }
            Key::Backspace => {
                self.run.key('\u{8}');
                self.run.erase(out.backspaces + usize::from(out.pass_key));
                if let Some(ret) = self.run.check_retract_at(t_ms) {
                    suggest::retracted(
                        &ret.context,
                        &ret.raw,
                        &ret.candidate,
                        self.game_app,
                        &self.exe,
                        false,
                    );
                }
                self.run.append_str(&out.text);
            }
            _ => {
                if matches!(key, Key::Char('\n' | '\r' | '\t') | Key::Break)
                    && out.backspaces == 0
                    && out.text.is_empty()
                {
                    if let Some(ov) = self.run.finish_delimiter_at('\n', t_ms) {
                        self.emit_override(ov);
                    }
                }
                if matches!(key, Key::Char('\n' | '\r') | Key::Break) {
                    let clause = self.run.screen();
                    if !clause.is_ascii() {
                        suggest::committed(&clause, self.game_app, &self.exe, false);
                    }
                }
                self.reset_suggest();
                return;
            }
        }
        let mut extras: Vec<suggest::MergedJob> = Vec::new();
        if let Some(r) = self.reread_info() {
            extras.push(r.job);
        }
        if let Some(m) = self.merge_info() {
            extras.push(m.job);
        }
        suggest::changed_merged(&self.run, self.game_app, &self.exe, extras);
    }
}

#[cfg(not(test))]
fn hook_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_NOW_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(1_000) };
}

#[cfg(test)]
fn hook_now_ms() -> u64 {
    TEST_NOW_MS.with(|c| c.get())
}

#[cfg(not(test))]
fn ime_claims_foreground_impl() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(fg, Some(&mut pid));
        if crate::ime::server::is_foreground_claimed(pid, tid) {
            return true;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut info).is_ok() && !info.hwndFocus.is_invalid() {
            let mut fpid = 0u32;
            let ftid = GetWindowThreadProcessId(info.hwndFocus, Some(&mut fpid));
            if crate::ime::server::is_foreground_claimed(fpid, ftid) {
                return true;
            }
        }
        false
    }
}

#[cfg(not(test))]
fn foreground_layout_is_english_impl() -> bool {
    system::foreground_layout_is_english()
}

#[cfg(not(test))]
fn foreground_profile_is_vimek_impl() -> bool {
    crate::ime::register::foreground_profile_is_vimek()
}

#[cfg(not(test))]
fn foreground_window_impl() -> HWND {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }
}

#[cfg(not(test))]
fn browser_address_bar_state_impl() -> browser::AddressBarState {
    browser::state()
}

#[cfg(not(test))]
fn browser_set_foreground_impl(is_browser: bool) {
    browser::set_foreground_browser(is_browser);
}

#[cfg(not(test))]
fn browser_schedule_probe_impl(delay_ms: u64) {
    browser::schedule_probe(delay_ms);
}

#[cfg(not(test))]
fn browser_assume_address_bar_at_end_impl() {
    browser::assume_address_bar_at_end();
}

#[cfg(not(test))]
fn browser_mark_mid_text_impl() {
    browser::mark_mid_text();
}

#[cfg(not(test))]
fn browser_mark_at_end_impl() {
    browser::mark_at_end();
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_IME_CLAIMS_FOREGROUND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static TEST_ENGLISH_LAYOUT: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    pub(crate) static TEST_VIMEK_PROFILE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(crate) static TEST_BROWSER_ADDRESS_BAR: std::cell::Cell<browser::AddressBarState> =
        const { std::cell::Cell::new(browser::AddressBarState::NotAddressBar) };
}

#[cfg(test)]
fn ime_claims_foreground_impl() -> bool {
    TEST_IME_CLAIMS_FOREGROUND.with(|c| c.get())
}

#[cfg(test)]
fn foreground_layout_is_english_impl() -> bool {
    TEST_ENGLISH_LAYOUT.with(|c| c.get())
}

#[cfg(test)]
fn foreground_profile_is_vimek_impl() -> bool {
    TEST_VIMEK_PROFILE.with(|c| c.get())
}

#[cfg(test)]
fn foreground_window_impl() -> HWND {
    HWND::default()
}

#[cfg(test)]
fn browser_address_bar_state_impl() -> browser::AddressBarState {
    TEST_BROWSER_ADDRESS_BAR.with(|c| c.get())
}

#[cfg(test)]
fn browser_set_foreground_impl(is_browser: bool) {
    if !is_browser {
        TEST_BROWSER_ADDRESS_BAR.with(|c| c.set(browser::AddressBarState::NotAddressBar));
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_BROWSER_PROBE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn browser_schedule_probe_impl(_delay_ms: u64) {
    TEST_BROWSER_PROBE_CALLS.with(|c| c.set(c.get() + 1));
}

#[cfg(test)]
fn browser_assume_address_bar_at_end_impl() {
    TEST_BROWSER_ADDRESS_BAR.with(|c| c.set(browser::AddressBarState::AddressBarAtEnd));
}

#[cfg(test)]
fn browser_mark_mid_text_impl() {
    TEST_BROWSER_ADDRESS_BAR.with(|c| {
        if c.get() == browser::AddressBarState::AddressBarAtEnd {
            c.set(browser::AddressBarState::AddressBarMidText);
        }
    });
}

#[cfg(test)]
fn browser_mark_at_end_impl() {
    TEST_BROWSER_ADDRESS_BAR.with(|c| {
        if c.get() == browser::AddressBarState::AddressBarMidText {
            c.set(browser::AddressBarState::AddressBarAtEnd);
        }
    });
}

#[cfg(not(test))]
fn emit(inputs: &[windows::Win32::UI::Input::KeyboardAndMouse::INPUT]) {
    system::send(inputs);
}

/// Whether `exe` is in a list of executables set by the user.
fn listed(list: &[String], exe: &str) -> bool {
    !exe.is_empty() && list.iter().any(|a| a.eq_ignore_ascii_case(exe))
}

#[cfg(not(test))]
fn caps_lock() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL};
    unsafe { GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0 }
}

/// Whether `vk` is down as far as Windows knows, before the key event being handled.
#[cfg(not(test))]
fn key_down(vk: u16) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
}

#[cfg(test)]
thread_local! {
    /// Tests pretend Windows saw a key released that the hook did not.
    pub(crate) static KEY_RELEASED_UNSEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn key_down(_vk: u16) -> bool {
    !KEY_RELEASED_UNSEEN.with(|k| k.get())
}

/// The focused control, and whether it is a classic password edit box (`ES_PASSWORD`). Browsers
/// and modern apps are checked through UI Automation by the suggestion worker instead.
#[cfg(not(test))]
fn focus_state() -> (isize, bool) {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongW, GWL_STYLE};
    const ES_PASSWORD: i32 = 0x20;
    let (focus, class) = suggest::focused_control();
    let password = focus != 0
        && suggest::is_edit_class(&class)
        && unsafe { GetWindowLongW(HWND(focus as *mut _), GWL_STYLE) } & ES_PASSWORD != 0;
    (focus, password)
}

#[cfg(test)]
thread_local! {
    /// Tests pretend the focus is in a password field.
    static PASSWORD_FOCUS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn focus_state() -> (isize, bool) {
    (0, PASSWORD_FOCUS.with(|p| p.get()))
}

/// Clears modifier bits whose keys are not physically down any more.
#[cfg(not(test))]
fn forget_released(held: [u8; 2]) -> [u8; 2] {
    use vimek_core::shortcut::{ALT, CONTROL, SHIFT, WIN};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    let mut out = held;
    for (vk, bit, side) in [
        (0xA2, CONTROL, 0),
        (0xA3, CONTROL, 1),
        (0xA4, ALT, 0),
        (0xA5, ALT, 1),
        (0x5B, WIN, 0),
        (0x5C, WIN, 1),
        (0xA0, SHIFT, 0),
        (0xA1, SHIFT, 1),
    ] {
        if out[side] & bit != 0 && unsafe { GetAsyncKeyState(vk) } >= 0 {
            out[side] &= !bit;
        }
    }
    out
}

#[cfg(test)]
thread_local! {
    /// The physical modifier state tests pretend; None: as the hook saw it.
    static PHYSICAL: RefCell<Option<[u8; 2]>> = const { RefCell::new(None) };
}

#[cfg(test)]
fn forget_released(held: [u8; 2]) -> [u8; 2] {
    PHYSICAL.with(|p| p.borrow().map_or(held, |p| [held[0] & p[0], held[1] & p[1]]))
}

#[cfg(test)]
thread_local! {
    static SENT: RefCell<Vec<windows::Win32::UI::Input::KeyboardAndMouse::INPUT>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn emit(inputs: &[windows::Win32::UI::Input::KeyboardAndMouse::INPUT]) {
    SENT.with(|s| s.borrow_mut().extend_from_slice(inputs));
}

#[cfg(test)]
fn caps_lock() -> bool {
    false
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let message = wparam.0 as u32;
        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let injected = kb.flags.0 & LLKHF_INJECTED.0 != 0;
        let handled = STATE.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else { return false };
            let Some(state) = guard.as_mut() else { return false };
            // Keys sent by software (VIMEK included) pass; under --test-input only the test's do not.
            let wanted = if state.test_input { injected && kb.dwExtraInfo == TEST_INPUT_TAG } else { !injected };
            if !wanted {
                return false;
            }
            state.key(kb.vkCode as u16, kb.scanCode as u16, kb.flags.0 & LLKHF_EXTENDED.0 != 0, down)
        });
        if handled {
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = wparam.0 as u32;
        if matches!(m, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN) {
            STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
                        state.mouse_down(m == WM_LBUTTONDOWN);
                    }
                }
            });
        } else if m == WM_LBUTTONUP {
            STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
                        state.mouse_up_left();
                    }
                }
            });
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn foreground_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    window: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(state) = guard.as_mut() {
                if window.0 as isize != state.foreground_hwnd {
                    state.foreground_changed(window);
                }
            }
        }
    });
}

unsafe extern "system" fn focus_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _window: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    // Whatever was typed before the event may have gone to the new field: never count it.
    insights::discard();
    insights::focus_moved();
    if browser::should_probe() {
        browser::schedule_probe(0);
    }
}

/// Runs the hooks on a new thread until the process ends.
pub fn start(test_input: bool) {
    std::thread::Builder::new()
        .name("vimek-hook".into())
        .spawn(move || unsafe {
            STATE.with(|cell| *cell.borrow_mut() = Some(HookState::new(test_input)));
            suggest::init_popup();
            let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0);
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0);
            let foreground = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(foreground_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            // Data sharing: after the focus has really moved, its new field must be checked.
            let focus = SetWinEventHook(EVENT_OBJECT_FOCUS, EVENT_OBJECT_FOCUS, None, Some(focus_proc), 0, 0, WINEVENT_OUTOFCONTEXT);
            STATE.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.foreground_changed(windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow());
                }
            });
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if let Ok(h) = keyboard {
                let _ = UnhookWindowsHookEx(h);
            }
            if let Ok(h) = mouse {
                let _ = UnhookWindowsHookEx(h);
            }
            let _ = UnhookWinEvent(foreground);
            let _ = UnhookWinEvent(focus);
        })
        .expect("hook thread");
}

#[cfg(test)]
#[path = "hook_tests.rs"]
mod tests;
