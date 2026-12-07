//! The resident process: tray icon and menu, settings persistence, and commands from the
//! settings window. Keys are handled on the hook thread (`hook.rs`).

use crate::settings::{Settings, TelexVariant, Typing};
use crate::state::{self, WM_VIMEK_CONVERT, WM_VIMEK_STATE, WM_VIMEK_TRAY, WM_VIMEK_UPDATE};
use crate::{hook, icons, ime, insights, ipc, suggest, system, theme, update};
use vimek_core::convert::{convert, ConvertOptions};
use vimek_core::Charset;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use windows::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilterEx, MSGFLT_ALLOW};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, KillTimer, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, TrackPopupMenuEx, TranslateMessage, HICON,
    HMENU, MB_OK, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, SM_CXSMICON, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    TPM_RETURNCMD, WM_COMMAND, WM_CONTEXTMENU, WM_COPYDATA, WM_DESTROY, WM_DPICHANGED, WM_ENDSESSION,
    WM_NULL, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

const SAVE_TIMER: usize = 1;
const MENU_VIETNAMESE: u32 = 100;
const MENU_ENGLISH: u32 = 101;
const MENU_METHOD: u32 = 110;
const MENU_TELEX_VARIANT: u32 = 170;
const MENU_CHARSET: u32 = 120;
const MENU_SPELL: u32 = 130;
const MENU_MACROS: u32 = 131;
const MENU_SETTINGS: u32 = 140;
const MENU_MACRO_PAGE: u32 = 141;
const MENU_CONVERT: u32 = 142;
const MENU_QUIT: u32 = 150;
const MENU_UPDATE: u32 = 160;

/// Typing charsets offered in the menu (VIQR is for conversion).
const TYPING_CHARSETS: [Charset; 5] = [Charset::Unicode, Charset::UnicodeCombining, Charset::Cp1258, Charset::Tcvn3, Charset::VniWindows];

/// Set before the window exists: the window procedure runs during `CreateWindowExW` already.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static TRAY_ICON: AtomicIsize = AtomicIsize::new(0);
/// `--test-input`: no tray icon at all.
static NO_TRAY: AtomicBool = AtomicBool::new(false);

fn tip() -> String {
    let s = state::settings();
    if s.vietnamese {
        let label = if s.ime_enabled && ime::server::connected_count() > 0 {
            "VIMEK (IME)"
        } else {
            "VIMEK"
        };
        format!("{label}: Tiếng Việt ({}, {})", s.typing_label(), s.charset.name())
    } else {
        "VIMEK: English".into()
    }
}

fn notify_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

fn update_tray(add: bool) {
    let window = state::main_window();
    if window.is_invalid() || NO_TRAY.load(Ordering::Relaxed) {
        return;
    }
    let vietnamese = state::settings().vietnamese;
    let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }.max(16) as u32;
    // A tile that stands out on the taskbar: light on a dark taskbar, dark on a light one.
    let tile = crate::glyph::tile_for(theme::taskbar_is_dark());
    let new_icon = icons::render(vietnamese, size, tile).and_then(|p| icons::to_hicon(&p));
    let mut data = notify_data(window);
    data.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP;
    data.uCallbackMessage = WM_VIMEK_TRAY;
    if let Some(icon) = new_icon {
        data.hIcon = icon;
    }
    // NOTIFYICONDATAW is packed on 32-bit Windows: fill the tip by value, never by reference.
    let mut tip_buf = [0u16; 128];
    for (slot, unit) in tip_buf.iter_mut().zip(tip().encode_utf16().take(127)) {
        *slot = unit;
    }
    data.szTip = tip_buf;
    unsafe {
        // Explorer may have lost the icon: add it again.
        if add || !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
            let _ = Shell_NotifyIconW(NIM_ADD, &data);
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
        let new_raw = new_icon.map_or(0, |i| i.0 as isize);
        let old = TRAY_ICON.swap(new_raw, Ordering::AcqRel);
        if old != 0 && old != new_raw {
            let _ = DestroyIcon(HICON(old as *mut _));
        }
    }
}

/// Tells the person, once per version, that a newer release is ready (a tray notification; a
/// click on it opens the settings window on the update).
fn announce_update() {
    static ANNOUNCED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let Some(release) = update::available() else { return };
    let mut last = ANNOUNCED.lock().unwrap_or_else(|e| e.into_inner());
    if *last == release.version || NO_TRAY.load(Ordering::Relaxed) {
        return;
    }
    *last = release.version.clone();
    let mut data = notify_data(state::main_window());
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO;
    // Whole arrays assigned by value: the structure is packed on 32-bit Windows.
    fn buffer<const N: usize>(text: &str) -> [u16; N] {
        let mut out = [0u16; N];
        for (d, s) in out.iter_mut().zip(text.encode_utf16().take(N - 1)) {
            *d = s;
        }
        out
    }
    data.szInfoTitle = buffer(&format!("VIMEK {} đã có", release.version));
    data.szInfo = buffer("Bấm vào đây hoặc mở menu VIMEK để cập nhật.");
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn schedule_save() {
    unsafe {
        SetTimer(Some(state::main_window()), SAVE_TIMER, 400, None);
    }
}

fn save_now() {
    let s = state::settings().clone();
    let _ = s.save();
}

fn beep() {
    if state::settings().sound {
        unsafe {
            let _ = MessageBeep(MB_OK);
        }
    }
}

fn set_vietnamese(on: bool, sound: bool) {
    state::update(|s| s.vietnamese = on);
    update_tray(false);
    if sound {
        beep();
    }
    schedule_save();
}

/// Opens the settings window (a separate process, so the resident one stays small).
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
        let out = convert(&text, c.from, c.to, &ConvertOptions { case: c.case.core(), strip_marks: c.strip_marks });
        if system::set_clipboard_text(&out) {
            beep();
        }
    }
}

/// Settings sent by the settings window. The resident process owns the language and the
/// per-application memory; everything else is taken as sent.
fn apply_settings(mut new: Settings) {
    let old = state::settings().clone();
    new.vietnamese = old.vietnamese;
    new.app_modes = old.app_modes.clone();
    if new.run_as_admin && !old.run_as_admin && !system::is_elevated() {
        let mut saved = new.clone();
        saved.run_as_admin = true;
        let _ = saved.save();
        if system::relaunch_elevated("--replace --startup") {
            // Our final save on the way out must write these settings, not the old ones.
            state::update(|s| *s = saved);
            unsafe { PostQuitMessage(0) };
            return;
        }
        // The person declined UAC: stay as we are.
        new.run_as_admin = false;
    }
    if new.start_with_windows != old.start_with_windows || new.run_as_admin != old.run_as_admin {
        system::set_startup(new.start_with_windows, new.run_as_admin);
    }
    let suggest_changed = new.ai_suggest != old.ai_suggest || new.ai_suggest_port != old.ai_suggest_port;
    state::update(|s| *s = new);
    if suggest_changed {
        suggest::server_changed();
    }
    ime::server::sync_settings();
    if state::settings().ime_enabled {
        ime::register::schedule_profile_refresh();
    }
    insights::settings_changed();
    update_tray(false);
    save_now();
}

fn toggle(f: impl FnOnce(&mut Settings)) {
    let was_on = state::settings().ai_suggest;
    state::update(f);
    let s = state::settings().clone();
    if s.ai_suggest || was_on {
        suggest::server_changed();
    }
    update_tray(false);
    // AI suggestions turned on from the tray: ask about data sharing in the settings window,
    // which reads the file, so it is written first.
    if s.ai_suggest && !was_on && s.sharing.should_prompt(insights::now()) {
        save_now();
        open_settings("consent");
    } else {
        schedule_save();
    }
}

fn show_menu(window: HWND) {
    let s = state::settings().clone();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let item = |menu: HMENU, id: u32, text: &str, checked: bool| {
            let t: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let flags = MF_STRING | if checked { MF_CHECKED } else { Default::default() };
            let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(t.as_ptr()));
        };
        let sep = |menu: HMENU| {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        };
        item(menu, MENU_VIETNAMESE, "Tiếng Việt", s.vietnamese);
        item(menu, MENU_ENGLISH, "English", !s.vietnamese);
        sep(menu);
        if let Ok(methods) = CreatePopupMenu() {
            for (i, t) in Typing::ALL.iter().enumerate() {
                item(methods, MENU_METHOD + i as u32, t.name(), *t == s.typing());
            }
            let t: Vec<u16> = format!("Kiểu gõ: {}", s.typing().name()).encode_utf16().chain([0]).collect();
            let _ = AppendMenuW(menu, MF_POPUP, methods.0 as usize, PCWSTR(t.as_ptr()));
        }
        if s.typing().is_telex() {
            if let Ok(variants) = CreatePopupMenu() {
                for (i, v) in TelexVariant::ALL.iter().enumerate() {
                    item(variants, MENU_TELEX_VARIANT + i as u32, v.name(), *v == s.telex_variant());
                }
                let t: Vec<u16> = format!("Kiểu Telex: {}", s.telex_variant().name()).encode_utf16().chain([0]).collect();
                let _ = AppendMenuW(menu, MF_POPUP, variants.0 as usize, PCWSTR(t.as_ptr()));
            }
        }
        if let Ok(charsets) = CreatePopupMenu() {
            for (i, c) in TYPING_CHARSETS.iter().enumerate() {
                item(charsets, MENU_CHARSET + i as u32, c.name(), *c == s.charset);
            }
            let t: Vec<u16> = format!("Bảng mã: {}", s.charset.name()).encode_utf16().chain([0]).collect();
            let _ = AppendMenuW(menu, MF_POPUP, charsets.0 as usize, PCWSTR(t.as_ptr()));
        }
        sep(menu);
        item(menu, MENU_SPELL, "Kiểm tra chính tả", s.spell_check);
        item(menu, MENU_MACROS, "Gõ tắt", s.macros_enabled);
        sep(menu);
        if let Some(release) = update::available() {
            item(menu, MENU_UPDATE, &format!("Cập nhật lên VIMEK {}…", release.version), false);
        }
        item(menu, MENU_SETTINGS, "Bảng điều khiển…", false);
        item(menu, MENU_MACRO_PAGE, "Bảng gõ tắt…", false);
        item(menu, MENU_CONVERT, "Chuyển mã clipboard", false);
        sep(menu);
        item(menu, MENU_QUIT, "Thoát VIMEK", false);

        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(window);
        let id = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN).0, p.x, p.y, window, None);
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        if id.0 != 0 {
            command(id.0 as u32);
        }
    }
}

fn command(id: u32) {
    match id {
        MENU_VIETNAMESE => set_vietnamese(true, true),
        MENU_ENGLISH => set_vietnamese(false, true),
        x if (MENU_METHOD..MENU_METHOD + Typing::ALL.len() as u32).contains(&x) => {
            toggle(|s| s.set_typing(Typing::ALL[(x - MENU_METHOD) as usize]))
        }
        x if (MENU_TELEX_VARIANT..MENU_TELEX_VARIANT + TelexVariant::ALL.len() as u32).contains(&x) => {
            toggle(|s| s.set_telex_variant(TelexVariant::ALL[(x - MENU_TELEX_VARIANT) as usize]))
        }
        x if (MENU_CHARSET..MENU_CHARSET + 5).contains(&x) => {
            toggle(|s| s.charset = TYPING_CHARSETS[(x - MENU_CHARSET) as usize])
        }
        MENU_SPELL => toggle(|s| s.spell_check = !s.spell_check),
        MENU_MACROS => toggle(|s| s.macros_enabled = !s.macros_enabled),
        MENU_SETTINGS => open_settings(""),
        MENU_UPDATE => open_settings("update"),
        MENU_MACRO_PAGE => open_settings("macros"),
        MENU_CONVERT => convert_clipboard(),
        MENU_QUIT => unsafe {
            let _ = DestroyWindow(state::main_window());
        },
        _ => {}
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_VIMEK_TRAY => {
            // NOTIFYICON_VERSION_4: the event is in the low word of lparam.
            match (lparam.0 & 0xFFFF) as u32 {
                // NIN_SELECT (a click) and NIN_KEYSELECT (Enter or Space on the icon).
                0x400 | 0x401 => {
                    let on = !state::settings().vietnamese;
                    set_vietnamese(on, true);
                }
                WM_CONTEXTMENU => show_menu(window),
                // NIN_BALLOONUSERCLICK: the update notification was clicked.
                0x405 => open_settings("update"),
                _ => {}
            }
            LRESULT(0)
        }
        WM_VIMEK_STATE => {
            update_tray(false);
            if wparam.0 == 1 {
                beep();
            }
            schedule_save();
            LRESULT(0)
        }
        WM_VIMEK_UPDATE => {
            announce_update();
            LRESULT(0)
        }
        WM_VIMEK_CONVERT => {
            convert_clipboard();
            LRESULT(0)
        }
        WM_COPYDATA => {
            let data = &*(lparam.0 as *const COPYDATASTRUCT);
            let bytes = std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize);
            let text = String::from_utf8_lossy(bytes).into_owned();
            match ipc::Command::from_raw(data.dwData) {
                Some(ipc::Command::Settings) => {
                    if let Ok(s) = serde_json::from_str::<Settings>(&text) {
                        apply_settings(s);
                    }
                }
                Some(ipc::Command::Language) => set_vietnamese(text == "1", true),
                Some(ipc::Command::OpenSettings) => open_settings(&text),
                Some(ipc::Command::ConvertClipboard) => convert_clipboard(),
                Some(ipc::Command::ForgetApps) => {
                    state::update(|s| s.app_modes.clear());
                    save_now();
                }
                Some(ipc::Command::InsightsFlush) => insights::flush(),
                Some(ipc::Command::InsightsForget) => insights::request_forget(&text),
                Some(ipc::Command::Quit) => {
                    let _ = DestroyWindow(window);
                }
                None => return LRESULT(0),
            }
            LRESULT(1)
        }
        WM_TIMER if wparam.0 == SAVE_TIMER => {
            let _ = KillTimer(Some(window), SAVE_TIMER);
            save_now();
            LRESULT(0)
        }
        WM_SETTINGCHANGE | WM_DPICHANGED => {
            update_tray(false);
            DefWindowProcW(window, message, wparam, lparam)
        }
        WM_ENDSESSION => {
            save_now();
            insights::flush();
            LRESULT(0)
        }
        WM_DESTROY => {
            let data = notify_data(window);
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            PostQuitMessage(0);
            LRESULT(0)
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            // Explorer restarted: the icon is gone.
            update_tray(true);
            LRESULT(0)
        }
        WM_COMMAND => {
            command((wparam.0 & 0xFFFF) as u32);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

pub struct Options {
    pub show_settings: bool,
    pub replace: bool,
    pub test_input: bool,
}

pub fn run(options: Options) -> i32 {
    unsafe {
        // One resident VIMEK per session. With --replace (a relaunch), wait for the old one.
        let mutex = CreateMutexW(None, true, ipc::RESIDENT_MUTEX).unwrap_or_default();
        // An elevated VIMEK's mutex cannot be opened from here: it is running all the same.
        let error = GetLastError();
        if error == ERROR_ALREADY_EXISTS || error == ERROR_ACCESS_DENIED {
            if options.replace {
                let r = WaitForSingleObject(mutex, 10_000);
                if r.0 != 0 && r.0 != 0x80 {
                    return 1;
                }
            } else {
                if options.show_settings {
                    ipc::send(ipc::Command::OpenSettings, "");
                }
                return 0;
            }
        }

        let settings = Settings::load();
        if settings.run_as_admin && !system::is_elevated() && !options.test_input {
            let _ = ReleaseMutex(mutex);
            let args = if options.show_settings { "--replace" } else { "--replace --startup" };
            if system::relaunch_elevated(args) {
                return 0;
            }
            let _ = WaitForSingleObject(mutex, 0);
        }
        state::init(settings.clone());
        // Typo repair reads syllable counts from the AI bundle beside VIMEK (x64 packages).
        vimek_desktop::typo_counts::install_in_background(
            std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("suggest").join("models"))),
        );
        theme::allow_dark_menus();

        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: ipc::RESIDENT_CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED.store(taskbar_created, Ordering::Relaxed);
        NO_TRAY.store(options.test_input, Ordering::Relaxed);
        let Ok(window) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            ipc::RESIDENT_CLASS,
            w!("VIMEK"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return 1;
        };
        state::set_main_window(window);
        // Running elevated, still hear Explorer restarting and the (unelevated) settings window.
        for message in [taskbar_created, WM_COPYDATA] {
            let _ = ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, None);
        }
        if !options.test_input {
            update_tray(true);
            system::set_startup(settings.start_with_windows, settings.run_as_admin);
        }
        hook::start(options.test_input);
        if !options.test_input {
            ime::server::sync_settings();
            if state::settings().ime_enabled {
                ime::register::schedule_profile_refresh();
            }
            insights::start();
            update::clean_up();
            update::start_checks();
        }
        if settings.ai_suggest && !options.test_input {
            suggest::server_changed();
        }
        if options.show_settings {
            open_settings("");
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        ime::server::shutdown();
        suggest::shutdown();
        insights::shutdown();
        save_now();
        let _ = ReleaseMutex(mutex);
        let _: HANDLE = mutex;
        0
    }
}
