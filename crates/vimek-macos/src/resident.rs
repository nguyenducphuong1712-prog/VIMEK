//! Resident macOS menu bar process (`VIMEK.app`): `NSStatusItem` V/E icon, menu bar actions,
//! IPC listener, CGEventTap hook thread, optional InputMethodKit Unix socket server, AI
//! suggestion worker, daily update checks, and anonymous insights.

use crate::state::{self, ActiveApp, ResidentEvent};
use crate::{browser, ffi, hook, ime, insights, ipc, suggest, system, update};
use vimek_core::convert::{convert, ConvertOptions};
use vimek_desktop::glyph;
use vimek_desktop::settings::{Settings, TelexVariant, Typing};
use vimek_desktop::ui::TYPING_CHARSETS;

pub const MENU_VIETNAMESE: i32 = 100;
pub const MENU_ENGLISH: i32 = 101;
pub const MENU_TOGGLE: i32 = 102;
pub const MENU_TYPING: i32 = 110; // arg = index in Typing::ALL
pub const MENU_TELEX_VARIANT: i32 = 170; // arg = index in TelexVariant::ALL
pub const MENU_CHARSET: i32 = 120; // arg = index in TYPING_CHARSETS
pub const MENU_SPELL: i32 = 130;
pub const MENU_MACROS: i32 = 131;
pub const MENU_SETTINGS: i32 = 140;
pub const MENU_MACRO_PAGE: i32 = 141;
pub const MENU_CONVERT: i32 = 142;
pub const MENU_UPDATE: i32 = 160;
pub const MENU_ACCESSIBILITY: i32 = 180;
pub const MENU_QUIT: i32 = 150;

pub struct Options {
    pub show_settings: bool,
    pub replace: bool,
}

fn tooltip() -> String {
    let s = state::settings();
    if s.vietnamese {
        let label = if s.ime_enabled && ime::server::connected_count() > 0 {
            "VIMEK (IMK)"
        } else {
            "VIMEK"
        };
        format!(
            "{label}: Tiếng Việt ({}, {})",
            s.typing_label(),
            s.charset.name()
        )
    } else {
        "VIMEK: English".into()
    }
}

/// Builds the JSON menu state consumed by `native/app_tray.m` to render `NSMenu`.
pub fn build_menu_json(
    settings: &Settings,
    accessibility_trusted: bool,
    update_version: Option<&str>,
) -> String {
    let typing = settings.typing();
    let typing_items: Vec<serde_json::Value> = Typing::ALL
        .iter()
        .enumerate()
        .map(|(i, t)| {
            serde_json::json!({
                "index": i,
                "label": t.name(),
                "checked": *t == typing,
            })
        })
        .collect();
    let variant = settings.telex_variant();
    let telex_items: Vec<serde_json::Value> = TelexVariant::ALL
        .iter()
        .enumerate()
        .map(|(i, v)| {
            serde_json::json!({
                "index": i,
                "label": v.name(),
                "checked": *v == variant,
            })
        })
        .collect();
    let charset_items: Vec<serde_json::Value> = TYPING_CHARSETS
        .iter()
        .enumerate()
        .map(|(i, c)| {
            serde_json::json!({
                "index": i,
                "label": c.name(),
                "checked": *c == settings.charset,
            })
        })
        .collect();

    serde_json::json!({
        "vietnamese": settings.vietnamese,
        "typing_label": settings.typing_label(),
        "is_telex": typing.is_telex(),
        "typing": typing_items,
        "telex_variants": telex_items,
        "charsets": charset_items,
        "spell_check": settings.spell_check,
        "macros_enabled": settings.macros_enabled,
        "accessibility_trusted": accessibility_trusted,
        "update_version": update_version,
    })
    .to_string()
}

pub fn update_tray() {
    let settings = state::settings().clone();
    let trusted = state::is_accessibility_trusted();
    let upd = update::available().map(|r| r.version);
    let menu_json = build_menu_json(&settings, trusted, upd.as_deref());
    let tip = tooltip();
    let tile = glyph::tile_for(state::menu_bar_is_dark());
    // Render 36x36 pixels for crisp 18pt @2x Retina menu bar mark.
    if let Some(pixmap) = glyph::render(settings.vietnamese, 36, tile) {
        let rgba = glyph::straight_rgba(&pixmap);
        ffi::tray_update(settings.vietnamese, &rgba, 36, 36, &tip, &menu_json);
    }
}

fn schedule_save() {
    ffi::schedule_save_timer(400);
}

fn save_now() {
    let s = state::settings().clone();
    let _ = s.save();
}

fn beep() {
    if state::settings().sound {
        ffi::beep();
    }
}

fn set_vietnamese(on: bool, sound: bool) {
    state::update(|s| s.vietnamese = on);
    update_tray();
    if sound {
        beep();
    }
    schedule_save();
}

pub fn open_settings(page: &str) {
    let mut cmd = std::process::Command::new(system::exe_path());
    cmd.arg("--settings");
    if !page.is_empty() {
        cmd.args(["--page", page]);
    }
    let _ = cmd.spawn();
}

fn convert_clipboard() {
    let c = state::settings().convert.clone();
    if let Some(text) = system::clipboard_text() {
        let out = convert(
            &text,
            c.from,
            c.to,
            &ConvertOptions {
                case: c.case.core(),
                strip_marks: c.strip_marks,
            },
        );
        if system::set_clipboard_text(&out) {
            beep();
        }
    }
}

fn apply_settings(mut new: Settings) {
    let old = state::settings().clone();
    new.vietnamese = old.vietnamese;
    new.app_modes = old.app_modes.clone();
    if new.start_at_login != old.start_at_login {
        let _ = system::set_startup(new.start_at_login);
    }
    state::update(|s| *s = new.clone());
    insights::sync_settings(&new);
    ime::server::sync_settings();
    update_tray();
    save_now();
}

fn announce_update() {
    static ANNOUNCED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let Some(release) = update::available() else {
        return;
    };
    let mut last = ANNOUNCED.lock().unwrap_or_else(|e| e.into_inner());
    if *last == release.version {
        return;
    }
    *last = release.version.clone();
    update_tray();
    ffi::notify_update(
        &format!("VIMEK {} đã có", release.version),
        "Mở menu VIMEK trên thanh menu để cập nhật.",
    );
}

fn handle_ipc(cmd: ipc::Command, payload: String) {
    match cmd {
        ipc::Command::Settings => {
            if let Ok(new) = serde_json::from_str::<Settings>(&payload) {
                state::push_event(ResidentEvent::ApplySettings(Box::new(new)));
            }
        }
        ipc::Command::Language => {
            state::push_event(ResidentEvent::SetLanguage(payload == "1"));
        }
        ipc::Command::OpenSettings => {
            state::push_event(ResidentEvent::OpenSettings(payload));
        }
        ipc::Command::ConvertClipboard => {
            state::push_event(ResidentEvent::ConvertClipboard);
        }
        ipc::Command::ForgetApps => {
            state::push_event(ResidentEvent::ForgetApps);
        }
        ipc::Command::InsightsFlush => {
            insights::flush_now();
        }
        ipc::Command::InsightsForget => {
            state::push_event(ResidentEvent::InsightsForget(payload));
        }
        ipc::Command::Quit => {
            state::push_event(ResidentEvent::Quit);
        }
    }
}

pub fn on_active_app(pid: u32, bundle_id: String, name: String) {
    let app = ActiveApp {
        pid,
        bundle_id,
        name,
    };
    state::set_active_app(app.clone());
    hook::on_active_app_changed(app);
}

pub fn on_theme_changed() {
    update_tray();
}

pub fn on_save_timer() {
    save_now();
}

pub fn on_menu_action(action_id: i32, arg: i32) {
    match action_id {
        MENU_VIETNAMESE => set_vietnamese(true, true),
        MENU_ENGLISH => set_vietnamese(false, true),
        MENU_TOGGLE => {
            let on = !state::settings().vietnamese;
            set_vietnamese(on, true);
        }
        MENU_TYPING => {
            if let Some(&typing) = Typing::ALL.get(arg as usize) {
                let mut ask_consent = false;
                state::update(|s| {
                    let had_ai = s.ai_suggest;
                    s.set_typing(typing);
                    if typing.has_ai() && !had_ai && s.sharing.should_prompt(insights::now()) {
                        ask_consent = true;
                    }
                });
                update_tray();
                save_now();
                if ask_consent {
                    open_settings("consent");
                }
            }
        }
        MENU_TELEX_VARIANT => {
            if let Some(&variant) = TelexVariant::ALL.get(arg as usize) {
                state::update(|s| s.set_telex_variant(variant));
                update_tray();
                save_now();
            }
        }
        MENU_CHARSET => {
            if let Some(&charset) = TYPING_CHARSETS.get(arg as usize) {
                state::update(|s| s.charset = charset);
                update_tray();
                save_now();
            }
        }
        MENU_SPELL => {
            state::update(|s| s.spell_check = !s.spell_check);
            update_tray();
            save_now();
        }
        MENU_MACROS => {
            state::update(|s| s.macros_enabled = !s.macros_enabled);
            update_tray();
            save_now();
        }
        MENU_SETTINGS => open_settings(""),
        MENU_MACRO_PAGE => open_settings("macros"),
        MENU_CONVERT => convert_clipboard(),
        MENU_UPDATE => open_settings("update"),
        MENU_ACCESSIBILITY => {
            let _ = system::accessibility_trusted(true);
            let _ = system::open_accessibility_settings();
        }
        MENU_QUIT => {
            shutdown_all();
            ffi::app_stop();
        }
        _ => {}
    }
}

pub fn drain_events() {
    while let Some(ev) = state::pop_event() {
        match ev {
            ResidentEvent::StateChanged { play_sound } => {
                update_tray();
                if play_sound {
                    beep();
                }
                schedule_save();
            }
            ResidentEvent::ConvertClipboard => convert_clipboard(),
            ResidentEvent::UpdateAvailable => announce_update(),
            ResidentEvent::OpenSettings(page) => open_settings(&page),
            ResidentEvent::ApplySettings(new) => apply_settings(*new),
            ResidentEvent::SetLanguage(on) => set_vietnamese(on, false),
            ResidentEvent::ForgetApps => {
                state::update(|s| s.app_modes.clear());
                save_now();
            }
            ResidentEvent::InsightsFlush => insights::flush_now(),
            ResidentEvent::InsightsForget(req_id) => {
                std::thread::spawn(move || insights::handle_forget_ipc(&req_id));
            }
            ResidentEvent::Quit => {
                shutdown_all();
                ffi::app_stop();
                break;
            }
        }
    }
}

fn shutdown_all() {
    save_now();
    hook::stop();
    browser::shutdown();
    suggest::shutdown();
    ime::server::shutdown();
    insights::shutdown();
    ipc::stop_server();
}

pub fn run(options: Options) -> i32 {
    if options.replace {
        ipc::send(ipc::Command::Quit, "");
        for _ in 0..30 {
            if ipc::InstanceLock::try_acquire(&ipc::resident_lock_path()).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    let Some(_lock) = ipc::InstanceLock::try_acquire(&ipc::resident_lock_path()) else {
        if options.show_settings {
            let _ = ipc::send(ipc::Command::OpenSettings, "");
        }
        return 0;
    };

    let settings = Settings::load();
    state::init(settings.clone());
    // Typo repair reads syllable counts from the AI bundle inside the app.
    vimek_desktop::typo_counts::install_in_background(crate::system::suggest_models_dir());
    state::set_theme(ffi::query_dark_mode(), ffi::query_menu_bar_dark());
    let _ = system::accessibility_trusted(false);

    ffi::app_init(true);
    ffi::refresh_active_app();
    ipc::start_server(handle_ipc);
    insights::sync_settings(&settings);
    ime::server::sync_settings();
    hook::start();
    update::start_checks();
    update_tray();

    if options.show_settings {
        open_settings("");
    }

    ffi::app_run();
    shutdown_all();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_json_reflects_typing_mode_telex_variant_and_accessibility() {
        let mut s = Settings::default();
        s.set_typing(Typing::TelexAi);
        s.set_telex_variant(TelexVariant::Simple1);
        s.charset = vimek_core::Charset::Unicode;
        let json: serde_json::Value =
            serde_json::from_str(&build_menu_json(&s, false, Some("1.11.0"))).unwrap();
        assert_eq!(json["vietnamese"], true);
        assert_eq!(json["is_telex"], true);
        assert_eq!(json["typing_label"], "Telex đơn giản 1 + AI");
        assert_eq!(json["accessibility_trusted"], false);
        assert_eq!(json["update_version"], "1.11.0");
    }
}
