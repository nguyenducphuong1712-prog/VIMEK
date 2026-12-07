//! Shared VIMEK Control Panel UI (`egui` / `eframe`) for Windows and macOS.
//!
//! One consistent six-page design (`Chung`, `Gõ phím`, `Gõ tắt`, `Chuyển mã`, `Ứng dụng`,
//! `Thông tin`) following the system light/dark appearance. Platform-specific operations
//! (IPC, fonts, clipboard, OS IME registration, auto-update, login startup) are provided
//! through [`UiPlatform`].

use crate::glyph::{self, DARK};
use crate::settings::{CaseMode, Hotkey, ModifierLabels, Settings, TelexVariant, Typing};
use egui::{
    vec2, Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, RichText, ScrollArea, Sense,
    Stroke, TextEdit, Ui,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use vimek_core::convert::{
    convert, convert_bytes, decode_file_bytes, encode_file_bytes, ConvertOptions,
};
use vimek_core::{Charset, MacroTable};

pub const TITLE: &str = "VIMEK — Bảng điều khiển";
pub const WEBSITE: &str = "https://dinhgia2106.github.io/VIMEK/";
pub const REPOSITORY: &str = "https://github.com/dinhgia2106/VIMEK";
pub const TYPING_CHARSETS: [Charset; 5] = [
    Charset::Unicode,
    Charset::UnicodeCombining,
    Charset::Cp1258,
    Charset::Tcvn3,
    Charset::VniWindows,
];
pub const MAX_CONVERT_FILE_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_LOAD_TEXT_BYTES: u64 = 1024 * 1024;
pub const SEMIBOLD: &str = "semibold";

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name(SEMIBOLD.into()))
}

/// Native ONNX AI suggestion runtime availability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeStatus {
    Ready,
    NotIncluded,
    Missing(Vec<String>),
    Failed(String),
}

/// Platform OS IME (Windows TSF / macOS InputMethodKit) installation status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeUiStatus {
    MissingFiles(Vec<String>),
    NotInstalled,
    PathMismatch {
        registered: String,
        expected: String,
    },
    Outdated,
    Installed {
        detail_note: String,
        active_profile: bool,
        signed: bool,
    },
}

/// Release metadata returned by the platform update checker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub zip_name: String,
    pub zip_url: String,
    pub zip_size: u64,
    pub sums_url: String,
    pub page_url: String,
}

/// Platform-specific Vietnamese UI copy for the OS IME card (TSF vs InputMethodKit).
#[derive(Clone, Copy, Debug)]
pub struct ImeCopy {
    pub section_title: &'static str,
    pub card_description: &'static str,
    pub missing_note_prefix: &'static str,
    pub not_installed_note: &'static str,
    pub outdated_note: &'static str,
    pub unsigned_warning: Option<&'static str>,
    pub busy_note: &'static str,
    pub enable_title: &'static str,
    pub enable_desc: &'static str,
    pub underline_title: &'static str,
    pub underline_desc: &'static str,
    pub fallback_title: &'static str,
    pub fallback_desc: &'static str,
    pub activate_button: &'static str,
    pub installed_flash: &'static str,
    pub uninstalled_flash: &'static str,
    pub activated_flash: &'static str,
    pub summary_missing: &'static str,
    pub summary_outdated: &'static str,
}

/// Light/dark colour palette shared by every control panel view.
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Color32,
    pub sidebar: Color32,
    pub surface: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub line: Color32,
    pub accent: Color32,
    pub accent_ink: Color32,
    pub selected: Color32,
}

impl Palette {
    pub fn new(dark: bool) -> Palette {
        if dark {
            Palette {
                background: Color32::from_rgb(19, 21, 25),
                sidebar: Color32::from_rgb(24, 27, 32),
                surface: Color32::from_rgb(28, 32, 39),
                ink: Color32::from_rgb(243, 244, 247),
                muted: Color32::from_rgb(153, 162, 177),
                line: Color32::from_rgb(58, 64, 77),
                accent: Color32::from_rgb(110, 168, 254),
                accent_ink: Color32::from_rgb(12, 18, 28),
                selected: Color32::from_rgb(38, 44, 54),
            }
        } else {
            Palette {
                background: Color32::from_rgb(248, 249, 251),
                sidebar: Color32::from_rgb(241, 243, 246),
                surface: Color32::WHITE,
                ink: Color32::from_rgb(28, 32, 39),
                muted: Color32::from_rgb(98, 105, 117),
                line: Color32::from_rgb(222, 226, 233),
                accent: Color32::from_rgb(37, 99, 235),
                accent_ink: Color32::WHITE,
                selected: Color32::from_rgb(228, 233, 241),
            }
        }
    }
}

/// Context passed to [`UiPlatform::render_system_card`] so platform cards reuse identical widgets.
pub struct SystemCardCtx<'a> {
    pub settings: &'a mut Settings,
    pub palette: &'a Palette,
    pub ime_summary: &'a str,
    pub committed: bool,
    pub flash: Option<String>,
    pub open_ime_page: bool,
}

impl<'a> SystemCardCtx<'a> {
    pub fn row(
        &self,
        ui: &mut Ui,
        title: &str,
        description: &str,
        control: impl FnOnce(&mut Ui),
    ) {
        draw_row(ui, self.palette, title, description, control);
    }

    pub fn separator(&self, ui: &mut Ui) {
        draw_separator(ui, self.palette);
    }

    pub fn toggle_row(
        &mut self,
        ui: &mut Ui,
        title: &str,
        description: &str,
        get: fn(&mut Settings) -> &mut bool,
    ) -> bool {
        let mut value = *get(self.settings);
        let mut changed = false;
        draw_row(ui, self.palette, title, description, |ui| {
            changed = toggle(ui, &mut value, self.palette).changed();
        });
        if changed {
            *get(self.settings) = value;
            self.committed = true;
        }
        changed
    }

    pub fn flash(&mut self, msg: impl Into<String>) {
        self.flash = Some(msg.into());
    }
}

/// Platform adapter backing the shared VIMEK Control Panel.
pub trait UiPlatform: Send + Sync + 'static {
    fn modifier_labels(&self) -> ModifierLabels;
    fn hotkey_presets(&self) -> (&'static str, &'static str);
    fn language_hint(&self, hotkey: Hotkey) -> String;
    fn about_subtitle(&self) -> &'static str;
    fn is_dark(&self) -> bool;
    fn install_fonts(&self, ctx: &egui::Context);
    fn open_url(&self, url: &str);

    fn commit_settings(&self, settings: &Settings);
    fn set_language(&self, settings: &Settings, vietnamese: bool);
    fn forget_apps(&self, settings: &Settings);
    fn quit_resident(&self);

    fn clipboard_text(&self) -> Option<String>;
    fn set_clipboard_text(&self, text: &str) -> bool;

    fn native_status(&self) -> NativeStatus;
    fn server_answers(&self, port: u16) -> bool;
    fn native_missing_note(&self, shown: &str, more: &str) -> String;
    fn native_failed_note(&self, error: &str) -> String;
    fn native_not_included_note(&self, port: u16) -> String;

    fn render_system_card(&self, ui: &mut Ui, ctx: &mut SystemCardCtx<'_>);

    fn ime_copy(&self) -> ImeCopy;
    fn ime_status(&self) -> ImeUiStatus;
    fn ime_install(&self) -> Result<(), String>;
    fn ime_uninstall(&self) -> Result<(), String>;
    fn ime_activate(&self) -> Result<(), String>;

    fn browser_fix_description(&self) -> &'static str;
    fn only_english_layout_description(&self) -> &'static str;
    fn known_games(&self) -> &'static [&'static str];
    fn known_games_summary(&self) -> String;
    fn game_mode_description(&self) -> &'static str;
    fn app_input_hint(&self, games: bool) -> &'static str;
    fn normalize_app_entry(&self, raw: &str) -> String;
    fn can_pick_app(&self) -> bool {
        false
    }
    /// Tells the person the Control Panel window could not start (no renderer worked).
    fn report_startup_error(&self, _details: &str) {}
    fn pick_app_entry(&self) -> Option<String> {
        None
    }

    fn insights_now(&self) -> u64;
    fn insights_privacy_url(&self) -> &'static str;
    fn insights_flush(&self);
    fn insights_preview(&self) -> Option<String>;
    fn insights_forget(&self) -> Result<(), String>;

    fn update_current_version(&self) -> &'static str;
    fn update_check(&self) -> Result<Option<ReleaseInfo>, String>;
    fn update_download_and_install(
        &self,
        release: &ReleaseInfo,
        progress: &Arc<AtomicU64>,
    ) -> Result<PathBuf, String>;
    fn update_start(&self, target: &Path) -> Result<(), String>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Typing,
    Macros,
    Convert,
    Apps,
    About,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::General,
        Page::Typing,
        Page::Macros,
        Page::Convert,
        Page::Apps,
        Page::About,
    ];

    fn title(self) -> &'static str {
        match self {
            Page::General => "Chung",
            Page::Typing => "Gõ phím",
            Page::Macros => "Gõ tắt",
            Page::Convert => "Chuyển mã",
            Page::Apps => "Ứng dụng",
            Page::About => "Thông tin",
        }
    }

    pub fn from_arg(s: &str) -> Page {
        match s {
            "typing" => Page::Typing,
            "macros" => Page::Macros,
            "convert" => Page::Convert,
            "apps" => Page::Apps,
            "about" | "update" => Page::About,
            _ => Page::General,
        }
    }
}

fn apply_style(ctx: &egui::Context, p: &Palette, dark: bool) {
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = p.background;
    v.window_fill = p.surface;
    v.extreme_bg_color = p.surface;
    v.override_text_color = Some(p.ink);
    v.selection.bg_fill = p.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(8);
    }
    v.widgets.inactive.bg_fill = p.surface;
    v.widgets.inactive.weak_bg_fill = p.surface;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.muted.gamma_multiply(0.55));
    v.widgets.hovered.weak_bg_fill = p.selected;
    v.widgets.hovered.bg_fill = p.selected;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.muted);
    v.widgets.active.weak_bg_fill = p.selected;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(10.0, 10.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.spacing.interact_size.y = 32.0;
        s.text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(14.5));
        s.text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(14.5));
        s.text_styles
            .insert(egui::TextStyle::Small, FontId::proportional(12.5));
        s.text_styles
            .insert(egui::TextStyle::Heading, semibold(22.0));
    });
}

struct App {
    platform: Arc<dyn UiPlatform>,
    settings: Settings,
    loaded: Option<SystemTime>,
    last_poll: Instant,
    page: Page,
    dark: bool,
    palette: Palette,
    // Macros page
    filter: String,
    new_abbr: String,
    new_text: String,
    editing: Option<usize>,
    // Convert page
    convert_input: String,
    convert_file_in: Option<PathBuf>,
    convert_file_out: Option<PathBuf>,
    convert_file_out_custom: bool,
    // Apps page
    new_app: String,
    new_game: String,
    status: Option<(String, Instant)>,
    suggest_status: Option<bool>,
    native: NativeStatus,
    native_checked: Option<Instant>,
    ime_status: ImeUiStatus,
    ime_checked: Option<Instant>,
    ime_status_rx: Option<std::sync::mpsc::Receiver<ImeUiStatus>>,
    ime_op: Option<std::sync::mpsc::Receiver<(&'static str, Result<(), String>)>>,
    consent_open: bool,
    preview: Option<String>,
    forget: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    update: UpdateUi,
    mark: Option<((bool, bool), egui::TextureHandle)>,
}

impl App {
    fn new(
        platform: Arc<dyn UiPlatform>,
        page: Page,
        ask_consent: bool,
        check_update: bool,
    ) -> App {
        let dark = platform.is_dark();
        let settings = Settings::load();
        let consent_open = (ask_consent || settings.ai_suggest)
            && settings.sharing.should_prompt(platform.insights_now());
        let update = if check_update {
            UpdateUi::check(&platform)
        } else {
            UpdateUi::Idle
        };
        App {
            platform,
            settings,
            loaded: Settings::modified(),
            last_poll: Instant::now(),
            page,
            dark,
            palette: Palette::new(dark),
            filter: String::new(),
            new_abbr: String::new(),
            new_text: String::new(),
            editing: None,
            convert_input: String::new(),
            convert_file_in: None,
            convert_file_out: None,
            convert_file_out_custom: false,
            new_app: String::new(),
            new_game: String::new(),
            status: None,
            suggest_status: None,
            native: NativeStatus::NotIncluded,
            native_checked: None,
            ime_status: ImeUiStatus::NotInstalled,
            ime_checked: None,
            ime_status_rx: None,
            ime_op: None,
            consent_open,
            preview: None,
            forget: None,
            update,
            mark: None,
        }
    }

    fn commit(&mut self) {
        self.platform.commit_settings(&self.settings);
        self.loaded = Settings::modified();
    }

    fn set_language(&mut self, on: bool) {
        self.settings.vietnamese = on;
        self.platform.set_language(&self.settings, on);
    }

    fn flash(&mut self, text: impl Into<String>) {
        self.status = Some((text.into(), Instant::now()));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if self.last_poll.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_poll = Instant::now();
        let modified = Settings::modified();
        if modified != self.loaded && self.editing.is_none() {
            self.settings = Settings::load();
            self.loaded = modified;
        }
        let dark = self.platform.is_dark();
        if dark != self.dark {
            self.dark = dark;
            self.palette = Palette::new(dark);
            apply_style(ctx, &self.palette, dark);
        }
        if let Some(rx) = &self.ime_status_rx {
            match rx.try_recv() {
                Ok(status) => {
                    self.ime_status = status;
                    self.ime_checked = Some(Instant::now());
                    self.ime_status_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.ime_status_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
            }
        }
        if let Some(rx) = &self.ime_op {
            match rx.try_recv() {
                Ok((op, result)) => {
                    self.ime_op = None;
                    self.spawn_ime_status_refresh();
                    let copy = self.platform.ime_copy();
                    match (op, result) {
                        ("install", Ok(())) => {
                            self.settings.ime_enabled = true;
                            self.commit();
                            self.flash(copy.installed_flash);
                        }
                        ("uninstall", Ok(())) => {
                            self.settings.ime_enabled = false;
                            self.commit();
                            self.flash(copy.uninstalled_flash);
                        }
                        ("activate", Ok(())) => {
                            self.flash(copy.activated_flash);
                        }
                        (_, Err(e)) => self.flash(e),
                        _ => {}
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.ime_op = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                }
            }
        }
        if matches!(self.page, Page::General | Page::Typing)
            && self.ime_status_rx.is_none()
            && self
                .ime_checked
                .is_none_or(|t| t.elapsed() > Duration::from_secs(5))
        {
            self.spawn_ime_status_refresh();
        }
    }

    fn spawn_ime_status_refresh(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.ime_status_rx = Some(rx);
        self.ime_checked = Some(Instant::now());
        let platform = Arc::clone(&self.platform);
        std::thread::spawn(move || {
            let _ = tx.send(platform.ime_status());
        });
    }

    // ------------------------------------------------------------ building blocks

    fn heading(&self, ui: &mut Ui, title: &str, subtitle: &str) {
        ui.label(
            RichText::new(title)
                .font(semibold(22.0))
                .color(self.palette.ink),
        );
        if !subtitle.is_empty() {
            ui.label(RichText::new(subtitle).color(self.palette.muted));
        }
        ui.add_space(6.0);
    }

    fn card<R>(
        &mut self,
        ui: &mut Ui,
        title: &str,
        add: impl FnOnce(&mut Self, &mut Ui) -> R,
    ) -> R {
        let p = self.palette;
        if !title.is_empty() {
            ui.label(
                RichText::new(title.to_uppercase())
                    .font(semibold(12.0))
                    .color(p.muted),
            );
        }
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(self, ui)
            })
            .inner
    }

    fn row(&self, ui: &mut Ui, title: &str, description: &str, control: impl FnOnce(&mut Ui)) {
        draw_row(ui, &self.palette, title, description, control);
    }

    fn separator(&self, ui: &mut Ui) {
        draw_separator(ui, &self.palette);
    }

    fn toggle_row(
        &mut self,
        ui: &mut Ui,
        title: &str,
        description: &str,
        get: fn(&mut Settings) -> &mut bool,
    ) -> bool {
        let p = self.palette;
        let mut value = *get(&mut self.settings);
        let mut changed = false;
        self.row(ui, title, description, |ui| {
            changed = toggle(ui, &mut value, &p).changed();
        });
        if changed {
            *get(&mut self.settings) = value;
            self.commit();
        }
        changed
    }

    fn link(&self, ui: &mut Ui, label: &str, url: &str) {
        let p = self.palette;
        let response = ui
            .add(
                egui::Label::new(RichText::new(label).color(p.accent).underline())
                    .sense(Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(url);
        if response.clicked() {
            self.platform.open_url(url);
        }
    }

    // ------------------------------------------------------------ pages

    fn general(&mut self, ui: &mut Ui) {
        let p = self.palette;
        let labels = self.platform.modifier_labels();
        let presets = self.platform.hotkey_presets();
        self.heading(ui, "Chung", "Ngôn ngữ, kiểu gõ và cách VIMEK khởi động.");
        self.card(ui, "Ngôn ngữ", |app, ui| {
            let mut on = app.settings.vietnamese;
            if segmented(ui, &mut on, &[(true, "Tiếng Việt"), (false, "English")], &p, 0.0) {
                app.set_language(on);
            }
            let hint = app.platform.language_hint(app.settings.switch_hotkey);
            ui.label(RichText::new(hint).small().color(p.muted));
        });
        ui.add_space(8.0);
        self.card(ui, "Kiểu gõ", |app, ui| {
            let mut typing = app.settings.typing();
            let items: Vec<(Typing, &str)> = Typing::ALL.iter().map(|t| (*t, t.name())).collect();
            if segmented(ui, &mut typing, &items, &p, 0.0) {
                let had_ai = app.settings.ai_suggest;
                app.settings.set_typing(typing);
                if typing.has_ai()
                    && !had_ai
                    && app
                        .settings
                        .sharing
                        .should_prompt(app.platform.insights_now())
                {
                    app.consent_open = true;
                }
                app.commit();
            }
            if typing.is_telex() {
                ui.add_space(4.0);
                ui.label(RichText::new("Kiểu Telex").small().color(p.muted));
                let mut variant = app.settings.telex_variant();
                let variants: Vec<(TelexVariant, &str)> =
                    TelexVariant::ALL.iter().map(|v| (*v, v.name())).collect();
                if segmented(ui, &mut variant, &variants, &p, 0.0) {
                    app.settings.set_telex_variant(variant);
                    app.commit();
                }
            }
            let sample = match (typing, app.settings.telex_variant()) {
                (Typing::Ai, _) => {
                    "Gõ không dấu, AI gợi ý dấu: xinchao → 1. xin chào (phím 1-5 chọn)"
                }
                (Typing::TelexAi, TelexVariant::Standard) => {
                    "Ví dụ: tieengs Vieetj → tiếng Việt; w → ư, [ → ơ, ] → ư; gõ liền không dấu xinchao để AI gợi ý"
                }
                (Typing::TelexAi, TelexVariant::Simple1) => {
                    "Bỏ dấu tự do, không biến w → ư và [ ] thành ơ ư; gõ liền không dấu xinchao để AI gợi ý"
                }
                (Typing::TelexAi, TelexVariant::Simple2) => {
                    "Chỉ bỏ dấu ngay sau chữ cái (aa, aw, dd…), không biến w → ư và [ ]; gõ liền để AI gợi ý"
                }
                (Typing::VniAi, _) => {
                    "Ví dụ: tie6ng1 Vie6t5 → tiếng Việt; gõ liền không dấu để AI gợi ý (F1-F5 chọn)"
                }
                (Typing::Telex, TelexVariant::Standard) => {
                    "Ví dụ: tieengs Vieetj → tiếng Việt; w → ư, [ → ơ, ] → ư (gõ hai lần để lấy ký tự gốc)"
                }
                (Typing::Telex, TelexVariant::Simple1) => {
                    "Telex đơn giản 1: bỏ dấu tự do, không biến w → ư hay [ ] { } thành ơ ư"
                }
                (Typing::Telex, TelexVariant::Simple2) => {
                    "Telex đơn giản 2: chỉ bỏ dấu ngay sau chữ cái (aa, aw, dd…), giữ nguyên w và [ ] { }"
                }
                (Typing::Vni, _) => "Ví dụ: tie6ng1 Vie6t5 → tiếng Việt",
            };
            ui.label(RichText::new(sample).small().color(p.muted));
            if typing.has_ai() && app.settings.charset != Charset::Unicode {
                let warn = if typing == Typing::Ai {
                    "Gợi ý AI chỉ chạy với bảng mã Unicode: với bảng mã này kiểu AI gõ ra chữ không dấu."
                } else {
                    "Gợi ý AI chỉ chạy với bảng mã Unicode."
                };
                ui.label(
                    RichText::new(warn)
                        .small()
                        .color(Color32::from_rgb(217, 119, 6)),
                );
            }
            app.separator(ui);
            let mut charset = app.settings.charset;
            app.row(
                ui,
                "Bảng mã",
                "Unicode cho hầu hết ứng dụng; bảng mã cũ cho phông VNI, TCVN3.",
                |ui| {
                    egui::ComboBox::from_id_salt("charset")
                        .width(200.0)
                        .selected_text(charset.name())
                        .show_ui(ui, |ui| {
                            for c in TYPING_CHARSETS {
                                ui.selectable_value(&mut charset, c, c.name());
                            }
                        });
                },
            );
            if charset != app.settings.charset {
                app.settings.charset = charset;
                app.commit();
            }
        });
        ui.add_space(8.0);
        self.card(ui, "Phím chuyển Việt / Anh", |app, ui| {
            if let Some(h) = hotkey_editor(
                ui,
                "switch",
                app.settings.switch_hotkey,
                true,
                labels,
                presets,
                &p,
            ) {
                app.settings.switch_hotkey = h;
                app.commit();
            }
            app.separator(ui);
            app.toggle_row(
                ui,
                "Âm thanh khi chuyển",
                "Tiếng báo của hệ thống khi bạn tự chuyển chế độ.",
                |s| &mut s.sound,
            );
        });
        ui.add_space(8.0);
        self.card(ui, "Gợi ý dấu bằng AI (thử nghiệm)", |app, ui| {
            let about = if app.settings.ai_suggest && app.settings.ai_auto_level > 0 {
                "Gõ liền không dấu, không cách rồi bấm Dấu cách: AI tự thêm dấu, ví dụ xinchao → xin chào. Sai thì bấm Backspace ngay: chữ trở lại như bạn gõ và AI ghi nhớ để lần sau không chọn vậy nữa; gõ lại chữ đúng để AI học theo. Chỉ với bảng mã Unicode. Model chạy ngay trên máy; chữ bạn gõ không được gửi đi."
            } else if app.settings.ai_suggest {
                "Gõ liền không dấu, không cách, ví dụ xinchao → xin chào. Phím 1-5 chọn gợi ý (VNI + AI: F1-F5, phím số vẫn gõ dấu), PgDn/PgUp lật trang khi có nhiều gợi ý, Esc giữ chữ đã gõ. Chỉ với bảng mã Unicode. Model chạy ngay trên máy; chữ bạn gõ không được gửi đi."
            } else {
                "Đang tắt. Chọn AI, Telex + AI hoặc VNI + AI ở mục Kiểu gõ để bật."
            };
            ui.label(RichText::new(about).small().color(p.muted));
            if app.settings.ai_suggest {
                app.separator(ui);
                if app
                    .native_checked
                    .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
                {
                    app.native = app.platform.native_status();
                    app.native_checked = Some(Instant::now());
                }
                match app.native.clone() {
                    NativeStatus::Ready => {
                        app.row(
                            ui,
                            "Trạng thái",
                            "Model chạy ngay trong VIMEK qua ONNX Runtime.",
                            |ui| {
                                ui.label(RichText::new("Sẵn sàng").color(p.accent));
                            },
                        );
                    }
                    NativeStatus::Missing(files) => {
                        let shown = files.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                        let more = if files.len() > 3 {
                            format!(" và {} tệp khác", files.len() - 3)
                        } else {
                            String::new()
                        };
                        let note = app.platform.native_missing_note(&shown, &more);
                        app.row(ui, "Trạng thái", &note, |ui| {
                            ui.label(
                                RichText::new("Thiếu tệp").color(Color32::from_rgb(217, 119, 6)),
                            );
                        });
                    }
                    NativeStatus::Failed(error) => {
                        let note = app.platform.native_failed_note(&error);
                        app.row(ui, "Trạng thái", &note, |ui| {
                            ui.label(RichText::new("Lỗi").color(Color32::from_rgb(217, 119, 6)));
                        });
                    }
                    NativeStatus::NotIncluded => {
                        let status = app.suggest_status;
                        let port = app.settings.ai_suggest_port;
                        let mut check = false;
                        let note = app.platform.native_not_included_note(port);
                        app.row(ui, "Trạng thái", &note, |ui| {
                            check = ui.button("Kiểm tra").clicked();
                            match status {
                                Some(true) => ui.label(RichText::new("Đang chạy").color(p.accent)),
                                Some(false) => ui.label(RichText::new("Không có").color(p.muted)),
                                None => ui.label(""),
                            };
                        });
                        if check {
                            app.suggest_status = Some(app.platform.server_answers(port));
                        }
                    }
                }
                app.separator(ui);
                let mut level = app.settings.ai_auto_level.min(10);
                let mut level_changed = false;
                let level_note = match level {
                    0 => "0: tắt, hiện danh sách để chọn bằng phím số như trước.".to_string(),
                    1..=3 => format!("{level}: AI tự đổi gần như mọi cụm, nhanh nhưng dễ sai hơn. Thấy đổi lung tung thì tăng lên."),
                    4..=6 => format!("{level}: cân bằng; AI chỉ đổi khi khá chắc, còn lại để nguyên chữ không dấu."),
                    _ => format!("{level}: thận trọng; AI chỉ đổi khi gần như chắc chắn hoặc bạn đã từng chọn cụm đó."),
                };
                app.row(ui, "Mức thận trọng khi AI tự đổi", &level_note, |ui| {
                    level_changed = ui.add(egui::Slider::new(&mut level, 0..=10)).changed();
                });
                if level_changed {
                    app.settings.ai_auto_level = level;
                    app.commit();
                }
                if app.settings.ai_auto_level > 0 {
                    app.separator(ui);
                    app.toggle_row(
                        ui,
                        "Đọc lại cả vế khi gõ dấu câu",
                        "Khi gõ dấu chấm, phẩy, chấm hỏi…, AI đọc lại cả vế từ dấu câu trước và sửa nếu chắc hơn; chữ phía trước có thể đổi. Bấm Backspace ngay để trả lại.",
                        |s| &mut s.ai_reread_clause,
                    );
                }
                app.separator(ui);
                app.toggle_row(
                    ui,
                    "Học thói quen gõ trên máy",
                    "Tự ưu tiên từ vựng và cụm từ có dấu bạn thường chọn hoặc gõ xong (chỉ lưu trên máy, không học ở ô mật khẩu hay terminal).",
                    |s| &mut s.ai_personalize,
                );
            }
        });
        ui.add_space(8.0);
        self.sharing_card(ui);
        ui.add_space(8.0);
        let copy = self.platform.ime_copy();
        let ime_summary = match &self.ime_status {
            ImeUiStatus::MissingFiles(_) => copy.summary_missing,
            ImeUiStatus::NotInstalled => "Chưa cài đặt",
            ImeUiStatus::PathMismatch { .. } => "Cần cập nhật đường dẫn",
            ImeUiStatus::Outdated => copy.summary_outdated,
            ImeUiStatus::Installed { active_profile, .. } => {
                if *active_profile && self.settings.ime_enabled {
                    "Đang hoạt động"
                } else {
                    "Đã cài đặt"
                }
            }
        };
        let mut committed = false;
        let mut flashed = None;
        let mut open_ime = false;
        self.card(ui, "Hệ thống", |app, ui| {
            let platform = Arc::clone(&app.platform);
            let palette = app.palette;
            let mut ctx = SystemCardCtx {
                settings: &mut app.settings,
                palette: &palette,
                ime_summary,
                committed: false,
                flash: None,
                open_ime_page: false,
            };
            platform.render_system_card(ui, &mut ctx);
            committed = ctx.committed;
            flashed = ctx.flash;
            open_ime = ctx.open_ime_page;
        });
        if committed {
            self.commit();
        }
        if let Some(msg) = flashed {
            self.flash(msg);
        }
        if open_ime {
            self.page = Page::Typing;
        }
    }

    fn typing(&mut self, ui: &mut Ui) {
        self.heading(
            ui,
            "Gõ phím",
            "Chính tả, cách đặt dấu và các phím tắt khi gõ.",
        );
        self.card(ui, "Chính tả", |app, ui| {
            app.toggle_row(
                ui,
                "Kiểm tra chính tả",
                "Chỉ thêm dấu khi chữ vẫn là một âm tiết tiếng Việt hợp lệ.",
                |s| &mut s.spell_check,
            );
            app.separator(ui);
            app.toggle_row(
                ui,
                "Khôi phục phím khi sai chính tả",
                "Gõ tiếng Anh không cần chuyển chế độ: windows, what… giữ nguyên.",
                |s| &mut s.restore_invalid,
            );
            app.separator(ui);
            app.toggle_row(
                ui,
                "Tự sửa lỗi gõ nhầm phím",
                "Đảo, thừa hoặc thiếu một phím khi gõ xong một từ: haongf → hoàng, ddid → đi. Cần gói AI (x64).",
                |s| &mut s.typo_repair,
            );
            app.separator(ui);
            app.toggle_row(
                ui,
                "Cho phép phụ âm f, j, w, z",
                "Coi các phụ âm của từ mượn là hợp lệ.",
                |s| &mut s.allow_foreign_consonants,
            );
        });
        ui.add_space(8.0);
        self.card(ui, "Đặt dấu", |app, ui| {
            app.toggle_row(
                ui,
                "Đặt dấu kiểu mới",
                "hoà, hoè, thuỷ thay cho hòa, hòe, thủy.",
                |s| &mut s.modern_tone,
            );
            app.separator(ui);
            app.toggle_row(
                ui,
                "Tự viết hoa đầu câu",
                "Sau dấu . ! ? và khi xuống dòng.",
                |s| &mut s.auto_capitalize,
            );
            app.separator(ui);
            app.toggle_row(
                ui,
                "Esc khôi phục chữ vừa gõ",
                "Bấm Esc để trả lại đúng các phím đã gõ cho từ đang gõ.",
                |s| &mut s.escape_restores,
            );
        });
        ui.add_space(8.0);
        self.card(ui, "Gõ nhanh", |app, ui| {
            app.toggle_row(
                ui,
                "Quick Telex",
                "cc → ch, gg → gi, kk → kh, nn → ng, pp → ph, qq → qu, tt → th",
                |s| &mut s.quick_telex,
            );
            app.separator(ui);
            app.toggle_row(
                ui,
                "Phụ âm đầu nhanh",
                "f → ph, j → gi, w → qu ở đầu từ.",
                |s| &mut s.quick_initial,
            );
            app.separator(ui);
            app.toggle_row(
                ui,
                "Phụ âm cuối nhanh",
                "g → ng, h → nh, k → ch ngay sau nguyên âm.",
                |s| &mut s.quick_final,
            );
        });
        ui.add_space(8.0);
        self.ime_card(ui);
        ui.add_space(8.0);
        let browser_desc = self.platform.browser_fix_description();
        let layout_desc = self.platform.only_english_layout_description();
        self.card(ui, "Tương thích", |app, ui| {
            app.toggle_row(
                ui,
                "Sửa lỗi gợi ý trên trình duyệt",
                browser_desc,
                |s| &mut s.fix_browser,
            );
            app.separator(ui);
            app.toggle_row(
                ui,
                "Chỉ gõ khi bàn phím là tiếng Anh",
                layout_desc,
                |s| &mut s.only_english_layout,
            );
        });
    }

    fn start_ime_op(
        &mut self,
        op: &'static str,
        work: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        if self.ime_op.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.ime_op = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send((op, work()));
        });
    }

    fn ime_card(&mut self, ui: &mut Ui) {
        let p = self.palette;
        let busy = self.ime_op.is_some();
        let status = self.ime_status.clone();
        let copy = self.platform.ime_copy();
        let mut pending_op: Option<&'static str> = None;

        self.card(ui, copy.section_title, |app, ui| {
            ui.label(RichText::new(copy.card_description).small().color(p.muted));
            app.separator(ui);
            let amber = Color32::from_rgb(217, 119, 6);
            match &status {
                ImeUiStatus::MissingFiles(files) => {
                    let note = format!("{} {}", copy.missing_note_prefix, files.join(", "));
                    app.row(ui, "Trạng thái", &note, |ui| {
                        ui.label(RichText::new("Thiếu tệp").color(amber));
                    });
                }
                ImeUiStatus::NotInstalled => {
                    app.row(ui, "Trạng thái", copy.not_installed_note, |ui| {
                        if ui
                            .add_enabled(!busy, primary_button("Cài đặt IME", &p))
                            .clicked()
                        {
                            pending_op = Some("install");
                        }
                        ui.label(RichText::new("Chưa cài đặt").color(p.muted));
                    });
                }
                ImeUiStatus::PathMismatch {
                    registered,
                    expected,
                } => {
                    let note = format!(
                        "Đường dẫn cũ ({registered}) khác vị trí bảo vệ ({expected})."
                    );
                    app.row(ui, "Trạng thái", &note, |ui| {
                        if ui.add_enabled(!busy, egui::Button::new("Gỡ cài đặt")).clicked() {
                            pending_op = Some("uninstall");
                        }
                        if ui
                            .add_enabled(!busy, primary_button("Cập nhật đăng ký", &p))
                            .clicked()
                        {
                            pending_op = Some("install");
                        }
                        ui.label(RichText::new("Cần cập nhật").color(amber));
                    });
                }
                ImeUiStatus::Outdated => {
                    app.row(ui, "Trạng thái", copy.outdated_note, |ui| {
                        if ui.add_enabled(!busy, egui::Button::new("Gỡ cài đặt")).clicked() {
                            pending_op = Some("uninstall");
                        }
                        if ui
                            .add_enabled(!busy, primary_button("Cập nhật IME", &p))
                            .clicked()
                        {
                            pending_op = Some("install");
                        }
                        ui.label(RichText::new("Cần cập nhật").color(amber));
                    });
                }
                ImeUiStatus::Installed {
                    detail_note,
                    active_profile,
                    signed,
                } => {
                    let (badge, color) = if *active_profile && app.settings.ime_enabled {
                        ("Đang hoạt động", p.accent)
                    } else {
                        ("Đã cài đặt", p.ink)
                    };
                    app.row(ui, "Trạng thái", detail_note, |ui| {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Gỡ cài đặt IME"))
                            .clicked()
                        {
                            pending_op = Some("uninstall");
                        }
                        if !*active_profile
                            && ui
                                .add_enabled(!busy, primary_button(copy.activate_button, &p))
                                .clicked()
                        {
                            pending_op = Some("activate");
                        }
                        ui.label(RichText::new(badge).color(color));
                    });
                    if !*signed {
                        if let Some(warning) = copy.unsigned_warning {
                            ui.add_space(4.0);
                            ui.label(RichText::new(warning).small().color(amber));
                        }
                    }
                }
            }
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(copy.busy_note).small().color(p.muted));
                });
            }
            app.separator(ui);
            app.toggle_row(ui, copy.enable_title, copy.enable_desc, |s| {
                &mut s.ime_enabled
            });
            app.separator(ui);
            app.toggle_row(ui, copy.underline_title, copy.underline_desc, |s| {
                &mut s.ime_underline
            });
            app.separator(ui);
            app.toggle_row(ui, copy.fallback_title, copy.fallback_desc, |s| {
                &mut s.ime_fallback_hook
            });
        });

        let platform = Arc::clone(&self.platform);
        match pending_op {
            Some("install") => self.start_ime_op("install", move || platform.ime_install()),
            Some("uninstall") => self.start_ime_op("uninstall", move || platform.ime_uninstall()),
            Some("activate") => self.start_ime_op("activate", move || platform.ime_activate()),
            _ => {}
        }
    }

    fn macros(&mut self, ui: &mut Ui) {
        let p = self.palette;
        self.heading(
            ui,
            "Gõ tắt",
            "Gõ chữ viết tắt rồi một dấu cách hoặc dấu câu để thay bằng nội dung đầy đủ (hỗ trợ cả ký tự đặc biệt và số như /wb, /in41, /-). Có thể nhập tệp gõ tắt từ VIMEK, EVKey, UniKey, OpenKey, GoTiengViet.",
        );
        self.card(ui, "", |app, ui| {
            app.toggle_row(ui, "Bật gõ tắt", "", |s| &mut s.macros_enabled);
            app.separator(ui);
            app.toggle_row(ui, "Gõ tắt cả khi gõ tiếng Anh", "", |s| {
                &mut s.macro_in_english
            });
            app.separator(ui);
            app.toggle_row(
                ui,
                "Viết hoa theo chữ tắt",
                "vn → Việt Nam, Vn → Việt Nam, VN → VIỆT NAM",
                |s| &mut s.macro_auto_caps,
            );
        });
        ui.add_space(8.0);
        self.card(ui, "Thêm hoặc sửa", |app, ui| {
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut app.new_abbr)
                        .hint_text("Chữ tắt")
                        .desired_width(140.0),
                );
                ui.add(
                    TextEdit::singleline(&mut app.new_text)
                        .hint_text("Nội dung")
                        .desired_width(ui.available_width() - 110.0),
                );
                let label = if app.editing.is_some() { "Lưu" } else { "Thêm" };
                let ok = !app.new_abbr.trim().is_empty() && !app.new_text.is_empty();
                if ui.add_enabled(ok, primary_button(label, &p)).clicked() {
                    let abbr = app.new_abbr.trim().to_string();
                    if let Some(i) = app.editing.take() {
                        if i < app.settings.macros.len() {
                            app.settings.macros.remove(i);
                        }
                    }
                    app.settings.macros.retain(|(k, _)| *k != abbr);
                    app.settings.macros.push((abbr, app.new_text.clone()));
                    app.settings
                        .macros
                        .sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
                    app.new_abbr.clear();
                    app.new_text.clear();
                    app.commit();
                }
            });
        });
        ui.add_space(8.0);
        let count = self.settings.macros.len();
        self.card(ui, &format!("Danh sách ({count})"), |app, ui| {
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut app.filter)
                        .hint_text("Tìm…")
                        .desired_width(220.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Xuất…").clicked() {
                        app.export_macros();
                    }
                    if ui.button("Nhập…").clicked() {
                        app.import_macros();
                    }
                });
            });
            let filter = app.filter.to_lowercase();
            let mut remove = None;
            let mut edit = None;
            for (i, (k, v)) in app.settings.macros.iter().enumerate() {
                if !filter.is_empty()
                    && !k.to_lowercase().contains(&filter)
                    && !v.to_lowercase().contains(&filter)
                {
                    continue;
                }
                app.separator(ui);
                ui.horizontal(|ui| {
                    let left = Layout::left_to_right(Align::Center);
                    ui.allocate_ui_with_layout(vec2(140.0, 22.0), left, |ui| {
                        ui.set_min_width(140.0);
                        ui.add(
                            egui::Label::new(RichText::new(k).font(semibold(14.5))).truncate(),
                        );
                    });
                    let preview = v.replace('\n', " ¶ ");
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width() - 130.0, 22.0),
                        left,
                        |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(preview).color(p.muted)).truncate(),
                            );
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Xoá").clicked() {
                            remove = Some(i);
                        }
                        if ui.small_button("Sửa").clicked() {
                            edit = Some(i);
                        }
                    });
                });
            }
            if count == 0 {
                ui.label(RichText::new("Chưa có chữ tắt nào.").color(p.muted));
            }
            if let Some(i) = edit {
                let (k, v) = app.settings.macros[i].clone();
                app.new_abbr = k;
                app.new_text = v;
                app.editing = Some(i);
            }
            if let Some(i) = remove {
                app.settings.macros.remove(i);
                app.editing = None;
                app.commit();
            }
        });
    }

    fn import_macros(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Tệp gõ tắt", &["txt", "dat", "ini", "cfg"])
            .add_filter("Tất cả tệp", &["*"])
            .pick_file()
        else {
            return;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            self.flash("Không đọc được tệp.");
            return;
        };
        let Ok(imported) = MacroTable::import_bytes(&bytes) else {
            self.flash("Không nhận dạng được bảng mã chữ trong tệp.");
            return;
        };
        let n = imported.table.len();
        if n == 0 {
            self.flash("Không tìm thấy chữ tắt nào trong tệp.");
            return;
        }
        for (k, v) in imported.table.iter() {
            self.settings.macros.retain(|(a, _)| a != k);
            self.settings.macros.push((k.to_string(), v.to_string()));
        }
        self.settings
            .macros
            .sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        self.editing = None;
        self.commit();
        self.flash(format!("Đã nhập {n} chữ tắt ({}).", imported.format.name()));
    }

    fn export_macros(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Gõ tắt", &["txt"])
            .set_file_name("vimek-go-tat.txt")
            .save_file()
        else {
            return;
        };
        let text = self.settings.macro_table().to_text();
        match std::fs::write(&path, text) {
            Ok(()) => self.flash("Đã xuất danh sách gõ tắt."),
            Err(_) => self.flash("Không ghi được tệp."),
        }
    }

    fn set_convert_input_file(&mut self, path: PathBuf) {
        self.convert_file_out = Some(suggested_output_path(&path, self.settings.convert.to));
        self.convert_file_in = Some(path);
        self.convert_file_out_custom = false;
    }

    fn convert(&mut self, ui: &mut Ui) {
        let p = self.palette;
        let labels = self.platform.modifier_labels();
        let presets = self.platform.hotkey_presets();
        if let Some(dropped) = ui
            .ctx()
            .input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()))
        {
            self.set_convert_input_file(dropped);
        }
        self.heading(
            ui,
            "Chuyển mã",
            "Đổi văn bản hoặc tệp giữa các bảng mã tiếng Việt, đổi chữ hoa thường, bỏ dấu.",
        );
        self.card(ui, "Cách chuyển", |app, ui| {
            let mut c = app.settings.convert.clone();
            ui.horizontal(|ui| {
                charset_combo(ui, "from", &mut c.from);
                ui.label(RichText::new("→").color(p.muted));
                charset_combo(ui, "to", &mut c.to);
                if ui.button("↔").on_hover_text("Đảo chiều").clicked() {
                    std::mem::swap(&mut c.from, &mut c.to);
                }
            });
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("case")
                    .width(160.0)
                    .selected_text(c.case.name())
                    .show_ui(ui, |ui| {
                        for m in CaseMode::ALL {
                            ui.selectable_value(&mut c.case, m, m.name());
                        }
                    });
                ui.checkbox(&mut c.strip_marks, "Bỏ dấu");
            });
            app.separator(ui);
            ui.label(RichText::new("Phím tắt chuyển mã clipboard").color(p.ink));
            if let Some(h) = hotkey_editor(ui, "convert", c.hotkey, false, labels, presets, &p) {
                c.hotkey = h;
            }
            if c != app.settings.convert {
                let to_changed = c.to != app.settings.convert.to;
                app.settings.convert = c;
                if to_changed && !app.convert_file_out_custom {
                    app.convert_file_out = app
                        .convert_file_in
                        .as_deref()
                        .map(|path| suggested_output_path(path, app.settings.convert.to));
                }
                app.commit();
            }
        });
        ui.add_space(8.0);
        self.card(ui, "Chuyển mã tệp", |app, ui| {
            let mut pick_in = false;
            let mut pick_out = false;
            let mut run_convert = false;
            let mut load_text = false;

            let in_label = app
                .convert_file_in
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| {
                    "Chưa chọn tệp (hỗ trợ .txt, .rtf, .csv, .srt, .md, .html…; có thể kéo thả vào cửa sổ)"
                        .into()
                });
            app.row(ui, "Tệp nguồn", &in_label, |ui| {
                pick_in = ui.button("Chọn tệp…").clicked();
            });
            app.separator(ui);
            let out_label = app
                .convert_file_out
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Chọn tệp nguồn trước".into());
            app.row(ui, "Tệp đích", &out_label, |ui| {
                pick_out = ui
                    .add_enabled(
                        app.convert_file_in.is_some(),
                        egui::Button::new("Lưu thành…"),
                    )
                    .clicked();
            });
            app.separator(ui);
            let can_convert = app.convert_file_in.is_some() && app.convert_file_out.is_some();
            let can_load_text = app.convert_file_in.as_ref().is_some_and(|path| {
                !path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("rtf"))
            });
            ui.horizontal(|ui| {
                run_convert = ui
                    .add_enabled(can_convert, primary_button("Chuyển mã tệp", &p))
                    .clicked();
                load_text = ui
                    .add_enabled(can_load_text, egui::Button::new("Nạp vào ô văn bản"))
                    .clicked();
            });

            if pick_in {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter(
                        "Tệp văn bản & RTF",
                        &[
                            "txt", "rtf", "csv", "srt", "sub", "md", "html", "htm", "xml", "json",
                        ],
                    )
                    .add_filter("Tất cả tệp", &["*"])
                    .pick_file()
                {
                    app.set_convert_input_file(path);
                }
            }
            if pick_out {
                let mut dialog = rfd::FileDialog::new();
                if let Some(out) = &app.convert_file_out {
                    if let Some(dir) = out.parent() {
                        dialog = dialog.set_directory(dir);
                    }
                    if let Some(name) = out.file_name().and_then(|n| n.to_str()) {
                        dialog = dialog.set_file_name(name);
                    }
                }
                if let Some(path) = dialog.save_file() {
                    app.convert_file_out = Some(path);
                    app.convert_file_out_custom = true;
                }
            }
            if run_convert {
                if let (Some(input), Some(output)) =
                    (app.convert_file_in.clone(), app.convert_file_out.clone())
                {
                    let c = &app.settings.convert;
                    let opts = ConvertOptions {
                        case: c.case.core(),
                        strip_marks: c.strip_marks,
                    };
                    match convert_file_on_disk(&input, &output, c.from, c.to, &opts) {
                        Ok(()) => app.flash("Đã chuyển mã tệp."),
                        Err(err) => app.flash(err),
                    }
                }
            }
            if load_text {
                if let Some(input) = app.convert_file_in.clone() {
                    match std::fs::metadata(&input) {
                        Ok(meta) if meta.len() > MAX_LOAD_TEXT_BYTES => {
                            app.flash("Tệp quá lớn để nạp vào ô văn bản (tối đa 1 MB).");
                        }
                        Ok(_) => match std::fs::read(&input) {
                            Ok(bytes) => match decode_file_bytes(&bytes, app.settings.convert.from)
                            {
                                Ok(text) => {
                                    app.convert_input = text;
                                    app.flash("Đã nạp nội dung tệp.");
                                }
                                Err(_) => {
                                    app.flash("Không nhận dạng được bảng mã chữ trong tệp.");
                                }
                            },
                            Err(_) => app.flash("Không đọc được tệp nguồn."),
                        },
                        Err(_) => app.flash("Không đọc được tệp nguồn."),
                    }
                }
            }
        });
        ui.add_space(8.0);
        self.card(ui, "Văn bản", |app, ui| {
            ui.horizontal(|ui| {
                if ui.add(primary_button("Chuyển clipboard", &p)).clicked() {
                    app.convert_clipboard();
                }
                if ui.button("Dán từ clipboard").clicked() {
                    app.convert_input = app.platform.clipboard_text().unwrap_or_default();
                }
            });
            ui.add(
                TextEdit::multiline(&mut app.convert_input)
                    .hint_text("Dán văn bản vào đây…")
                    .desired_rows(5)
                    .desired_width(f32::INFINITY),
            );
            let c = &app.settings.convert;
            let to = c.to;
            let mut output = convert(
                &app.convert_input,
                c.from,
                c.to,
                &ConvertOptions {
                    case: c.case.core(),
                    strip_marks: c.strip_marks,
                },
            );
            ui.label(RichText::new("Kết quả").small().color(p.muted));
            ui.add(
                TextEdit::multiline(&mut output)
                    .desired_rows(5)
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                if ui.button("Sao chép kết quả").clicked()
                    && app.platform.set_clipboard_text(&output)
                {
                    app.flash("Đã sao chép.");
                }
                if ui.button("Lưu kết quả…").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Tệp văn bản", &["txt"])
                        .add_filter("Tất cả tệp", &["*"])
                        .set_file_name("ket-qua.txt")
                        .save_file()
                    {
                        let bytes = encode_file_bytes(&output, to);
                        match std::fs::write(&path, bytes) {
                            Ok(()) => app.flash("Đã lưu kết quả."),
                            Err(_) => app.flash("Không ghi được tệp."),
                        }
                    }
                }
            });
        });
    }

    fn convert_clipboard(&mut self) {
        let c = &self.settings.convert;
        match self.platform.clipboard_text() {
            Some(text) => {
                let out = convert(
                    &text,
                    c.from,
                    c.to,
                    &ConvertOptions {
                        case: c.case.core(),
                        strip_marks: c.strip_marks,
                    },
                );
                if self.platform.set_clipboard_text(&out) {
                    self.flash("Đã chuyển nội dung clipboard.");
                }
            }
            None => self.flash("Clipboard không có văn bản."),
        }
    }

    fn apps(&mut self, ui: &mut Ui) {
        self.heading(ui, "Ứng dụng", "Chế độ Việt/Anh theo từng ứng dụng.");
        self.card(ui, "", |app, ui| {
            app.toggle_row(
                ui,
                "Nhớ chế độ theo ứng dụng",
                "Mỗi ứng dụng giữ chế độ Việt/Anh bạn dùng lần trước. Tắt: một chế độ chung.",
                |s| &mut s.per_app,
            );
            let remembered = app.settings.app_modes.len();
            if app.settings.per_app && remembered > 0 {
                app.separator(ui);
                let mut clear = false;
                app.row(ui, &format!("Đang nhớ {remembered} ứng dụng"), "", |ui| {
                    clear = ui.button("Quên hết").clicked();
                });
                if clear {
                    app.settings.app_modes.clear();
                    app.platform.forget_apps(&app.settings);
                }
            }
        });
        ui.add_space(8.0);
        self.app_list(ui, "Luôn gõ tiếng Anh trong", "", false);
        ui.add_space(8.0);
        let game_desc = self.platform.game_mode_description();
        self.app_list(ui, "Chế độ game", game_desc, true);
    }

    fn app_list(&mut self, ui: &mut Ui, title: &str, description: &str, games: bool) {
        let p = self.palette;
        let known_summary = self.platform.known_games_summary();
        let known_list = self.platform.known_games();
        let hint = self.platform.app_input_hint(games);
        let can_pick = self.platform.can_pick_app();
        self.card(ui, title, |app, ui| {
            if !description.is_empty() {
                ui.label(RichText::new(description).color(p.muted));
                ui.add_space(4.0);
            }
            if games {
                app.toggle_row(
                    ui,
                    "Tự nhận các game phổ biến",
                    &known_summary,
                    |s| &mut s.known_games,
                );
                if app.settings.known_games && !known_list.is_empty() {
                    egui::CollapsingHeader::new("Xem danh sách")
                        .id_salt("known-games")
                        .show(ui, |ui| {
                            ui.label(RichText::new(known_list.join(", ")).color(p.muted));
                        });
                }
                app.separator(ui);
                ui.label(RichText::new("Thêm game khác:").color(p.muted));
            }
            let mut add_entry: Option<String> = None;
            ui.horizontal(|ui| {
                let buffer = if games {
                    &mut app.new_game
                } else {
                    &mut app.new_app
                };
                ui.add(
                    TextEdit::singleline(buffer)
                        .hint_text(hint)
                        .desired_width(260.0),
                );
                let raw = buffer.trim().to_string();
                if ui
                    .add_enabled(!raw.is_empty(), primary_button("Thêm", &p))
                    .clicked()
                {
                    let normalized = app.platform.normalize_app_entry(&raw);
                    if !normalized.is_empty() {
                        add_entry = Some(normalized);
                    }
                    if games {
                        app.new_game.clear();
                    } else {
                        app.new_app.clear();
                    }
                }
                if can_pick && ui.button("Chọn ứng dụng…").clicked() {
                    if let Some(picked) = app.platform.pick_app_entry() {
                        let normalized = app.platform.normalize_app_entry(&picked);
                        if !normalized.is_empty() {
                            add_entry = Some(normalized);
                        }
                    }
                }
            });
            if let Some(name) = add_entry {
                let list = if games {
                    &mut app.settings.game_apps
                } else {
                    &mut app.settings.english_apps
                };
                if !list.contains(&name) {
                    list.push(name);
                    list.sort();
                    app.commit();
                }
            }
            let list = if games {
                app.settings.game_apps.clone()
            } else {
                app.settings.english_apps.clone()
            };
            let mut remove = None;
            for (i, name) in list.iter().enumerate() {
                app.separator(ui);
                app.row(ui, name, "", |ui| {
                    if ui.small_button("Bỏ").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if list.is_empty() {
                ui.label(RichText::new("Chưa có ứng dụng nào.").color(p.muted));
            }
            if let Some(i) = remove {
                let list = if games {
                    &mut app.settings.game_apps
                } else {
                    &mut app.settings.english_apps
                };
                list.remove(i);
                app.commit();
            }
        });
    }

    fn about(&mut self, ui: &mut Ui) {
        let p = self.palette;
        let version = self.platform.update_current_version();
        let subtitle = self.platform.about_subtitle();
        self.heading(ui, "Thông tin", "");
        self.card(ui, "", |app, ui| {
            ui.label(RichText::new(format!("VIMEK {version}")).font(semibold(18.0)));
            ui.label(RichText::new(subtitle).color(p.muted));
            app.separator(ui);
            app.row(ui, "Tác giả", "", |ui| {
                ui.label("GrazT");
            });
            app.separator(ui);
            app.row(
                ui,
                "Giấy phép",
                "Công khai mã nguồn; dùng, sửa và chia sẻ cho mục đích phi thương mại.",
                |ui| {
                    ui.label("PolyForm Noncommercial 1.0.0");
                },
            );
            app.separator(ui);
            ui.horizontal(|ui| {
                app.link(ui, "Trang chủ", WEBSITE);
                app.link(ui, "Mã nguồn", REPOSITORY);
            });
        });
        ui.add_space(8.0);
        self.card(ui, "Cập nhật", |app, ui| app.update_card(ui));
        ui.add_space(8.0);
        self.card(ui, "", |app, ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Tắt VIMEK cho đến lần mở sau.").color(p.muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Thoát VIMEK").clicked() {
                        app.platform.quit_resident();
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
            });
        });
    }

    fn update_card(&mut self, ui: &mut Ui) {
        let p = self.palette;
        let current = self.platform.update_current_version();
        let mut action = None;
        match &self.update {
            UpdateUi::Idle | UpdateUi::UpToDate | UpdateUi::Failed(_) => {
                let text = match &self.update {
                    UpdateUi::UpToDate => "Bạn đang dùng bản mới nhất.".to_string(),
                    UpdateUi::Failed(e) => format!("Chưa cập nhật được: {e}"),
                    _ => "Bản mới được tải từ GitHub.".to_string(),
                };
                self.row(ui, &format!("VIMEK {current}"), &text, |ui| {
                    if ui.button("Kiểm tra bản mới").clicked() {
                        action = Some(UpdateAction::Check);
                    }
                });
            }
            UpdateUi::Checking(_) => {
                self.row(ui, &format!("VIMEK {current}"), "Đang kiểm tra…", |ui| {
                    ui.spinner();
                });
            }
            UpdateUi::Available(release) => {
                let release = release.clone();
                let page_url = release.page_url.clone();
                let platform = Arc::clone(&self.platform);
                self.row(
                    ui,
                    &format!("Có VIMEK {}", release.version),
                    &format!(
                        "Bạn đang dùng {current}. VIMEK sẽ tải bản mới, kiểm tra rồi tự khởi động lại."
                    ),
                    |ui| {
                        if ui.add(primary_button("Cập nhật ngay", &p)).clicked() {
                            action = Some(UpdateAction::Install(release.clone()));
                        }
                        if !page_url.is_empty() {
                            let resp = ui
                                .add(
                                    egui::Label::new(
                                        RichText::new("Xem thay đổi").color(p.accent).underline(),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.clicked() {
                                platform.open_url(&page_url);
                            }
                        }
                    },
                );
            }
            UpdateUi::Downloading {
                done,
                total,
                version,
                ..
            } => {
                let done = done.load(Ordering::Relaxed);
                let mb = |b: u64| b as f64 / 1_048_576.0;
                if *total > 0 && done >= *total {
                    ui.label(
                        RichText::new(format!("Đang cài VIMEK {version}… VIMEK sẽ tự mở lại."))
                            .color(p.ink),
                    );
                    ui.spinner();
                } else {
                    let fraction = if *total > 0 {
                        (done as f32 / *total as f32).min(1.0)
                    } else {
                        0.0
                    };
                    ui.label(
                        RichText::new(format!(
                            "Đang tải VIMEK {version}… {:.1} / {:.1} MB",
                            mb(done),
                            mb(*total)
                        ))
                        .color(p.ink),
                    );
                    ui.add(egui::ProgressBar::new(fraction));
                }
            }
        }
        match action {
            Some(UpdateAction::Check) => self.update = UpdateUi::check(&self.platform),
            Some(UpdateAction::Install(release)) => {
                self.update = UpdateUi::install(&self.platform, release)
            }
            None => {}
        }
        if matches!(self.update, UpdateUi::Downloading { .. }) {
            return;
        }
        self.separator(ui);
        self.toggle_row(
            ui,
            "Tự kiểm tra bản mới mỗi ngày",
            "VIMEK hỏi GitHub có bản mới không và báo ở khay/thanh menu. Không gửi gì khác.",
            |s| &mut s.check_updates,
        );
    }

    fn sharing_card(&mut self, ui: &mut Ui) {
        let p = self.palette;
        let privacy_url = self.platform.insights_privacy_url();
        self.card(ui, "Chia sẻ dữ liệu ẩn danh", |app, ui| {
            let mut on = app.settings.sharing.effective();
            let mut changed = false;
            app.row(
                ui,
                "Giúp cải thiện gợi ý AI",
                "Gửi số liệu thống kê ẩn danh về cách gõ tiếng Việt (từ và cụm từ phổ biến, lỗi hay sửa, thói quen gõ), mỗi ngày một lần. Không gửi đoạn văn bạn gõ, mật khẩu hay tên ứng dụng.",
                |ui| changed = toggle(ui, &mut on, &p).changed(),
            );
            if changed {
                app.settings.sharing.set(on);
                app.commit();
                app.flash(if on {
                    "Đã bật chia sẻ dữ liệu ẩn danh."
                } else {
                    "Đã tắt chia sẻ; dữ liệu chưa gửi đã bị xoá."
                });
            }
            app.separator(ui);
            let busy = app.forget.is_some();
            let mut show = false;
            let mut delete = false;
            ui.horizontal(|ui| {
                show = ui.button("Xem dữ liệu sẽ gửi").clicked();
                delete = ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(if busy {
                            "Đang xoá…"
                        } else {
                            "Xoá dữ liệu đã gửi"
                        }),
                    )
                    .clicked();
                app.link(ui, "Chính sách quyền riêng tư", privacy_url);
            });
            if show {
                app.platform.insights_flush();
                app.preview = Some(
                    app.platform
                        .insights_preview()
                        .unwrap_or_else(|| "Chưa có dữ liệu nào.".into()),
                );
            }
            if delete {
                let (tx, rx) = std::sync::mpsc::channel();
                app.forget = Some(rx);
                let platform = Arc::clone(&app.platform);
                std::thread::spawn(move || {
                    let _ = tx.send(platform.insights_forget());
                });
            }
        });
    }

    fn sharing_dialogs(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        if let Some(rx) = &self.forget {
            if let Ok(result) = rx.try_recv() {
                self.forget = None;
                match result {
                    Ok(()) => self.flash("Đã xoá dữ liệu đã gửi và dữ liệu trên máy."),
                    Err(e) => self.flash(format!("Chưa xoá được: {e}. Thử lại sau.")),
                }
            }
        }
        if self.consent_open {
            let mut answer = None;
            let privacy_url = self.platform.insights_privacy_url();
            let modal = egui::Modal::new(egui::Id::unique("vimek-consent")).show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(
                    RichText::new("Giúp VIMEK gợi ý tốt hơn?")
                        .font(semibold(18.0))
                        .color(p.ink),
                );
                ui.add_space(6.0);
                ui.label("VIMEK muốn gửi số liệu thống kê ẩn danh về cách bạn gõ tiếng Việt để cải thiện model gợi ý:");
                ui.label("• từ và cụm từ hay dùng (chỉ những cụm gặp nhiều lần), lỗi gõ hay sửa, gợi ý bạn chọn;");
                ui.label("• thói quen gõ: kiểu gõ, số phím, tốc độ, loại ứng dụng (chat, trình duyệt, văn phòng…).");
                ui.add_space(4.0);
                ui.label(RichText::new("Không bao giờ gửi: đoạn văn bạn gõ, mật khẩu, số, email, địa chỉ web, tên ứng dụng hay tiêu đề cửa sổ.").color(p.muted));
                ui.label(RichText::new("Gửi mỗi ngày một lần. Bạn tắt hoặc xoá dữ liệu đã gửi bất cứ lúc nào trong Cài đặt > Chung. Gợi ý AI hoạt động như nhau dù bạn chọn gì.").color(p.muted));
                self.link(ui, "Chính sách quyền riêng tư", privacy_url);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Đồng ý chia sẻ", &p)).clicked() {
                        answer = Some(true);
                    }
                    if ui.button("Không, cảm ơn").clicked() {
                        answer = Some(false);
                    }
                });
            });
            if answer.is_none() && modal.should_close() {
                answer = Some(false);
            }
            if let Some(agree) = answer {
                self.consent_open = false;
                self.settings
                    .sharing
                    .answer(agree, self.platform.insights_now());
                self.commit();
                self.flash(if agree {
                    "Cảm ơn bạn! Đã bật chia sẻ dữ liệu ẩn danh."
                } else {
                    "Đã ghi nhận. Bạn bật lại được trong Cài đặt > Chung."
                });
            }
        }
        if let Some(text) = &self.preview {
            let mut close = false;
            let modal = egui::Modal::new(egui::Id::unique("vimek-preview")).show(ctx, |ui| {
                ui.set_width(620.0);
                ui.label(
                    RichText::new("Dữ liệu sẽ gửi")
                        .font(semibold(18.0))
                        .color(p.ink),
                );
                ui.label(
                    RichText::new("Đúng nội dung gói tiếp theo, ở dạng gửi đi. Chỉ những mục đếm được từ 3 lần trở lên mới có trong gói.")
                        .small()
                        .color(p.muted),
                );
                ui.add_space(6.0);
                ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                    ui.label(RichText::new(text.as_str()).monospace().small());
                });
                ui.add_space(8.0);
                close = ui.button("Đóng").clicked();
            });
            if close || modal.should_close() {
                self.preview = None;
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let p = self.palette;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("V I M E K").font(semibold(17.0)).color(p.ink));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let key = (self.settings.vietnamese, self.dark);
                if self.mark.as_ref().map(|(k, _)| *k) != Some(key) {
                    self.mark = mark_texture(ui.ctx(), key.0, key.1).map(|t| (key, t));
                }
                let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                if let Some((_, texture)) = &self.mark {
                    let uv =
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
                }
            });
        });
        ui.add_space(18.0);
        for page in Page::ALL {
            let selected = self.page == page;
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
            let fill = if selected {
                p.selected
            } else if response.hovered() {
                p.selected.gamma_multiply(0.6)
            } else {
                Color32::TRANSPARENT
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), fill);
            if selected {
                let bar = egui::Rect::from_min_size(
                    rect.left_top() + vec2(0.0, 9.0),
                    vec2(3.0, 18.0),
                );
                ui.painter()
                    .rect_filled(bar, CornerRadius::same(2), p.accent);
            }
            let font = if selected {
                semibold(14.5)
            } else {
                FontId::proportional(14.5)
            };
            let color = if selected { p.ink } else { p.muted };
            ui.painter().text(
                rect.left_center() + vec2(14.0, 0.0),
                egui::Align2::LEFT_CENTER,
                page.title(),
                font,
                color,
            );
            if response.clicked() {
                self.page = page;
                self.editing = None;
            }
        }
        let version = self.platform.update_current_version();
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.label(
                RichText::new(format!("Phiên bản {version}"))
                    .small()
                    .color(p.muted),
            );
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        ctx.request_repaint_after(Duration::from_millis(600));
        let p = self.palette;
        egui::Panel::left("nav")
            .exact_size(200.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.sidebar).inner_margin(Margin::symmetric(14, 16)))
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::no_frame()
            .frame(Frame::new().fill(p.background))
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin {
                                left: 28,
                                right: 28,
                                top: 22,
                                bottom: 28,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width().min(760.0));
                                match self.page {
                                    Page::General => self.general(ui),
                                    Page::Typing => self.typing(ui),
                                    Page::Macros => self.macros(ui),
                                    Page::Convert => self.convert(ui),
                                    Page::Apps => self.apps(ui),
                                    Page::About => self.about(ui),
                                }
                            });
                    });
            });
        self.sharing_dialogs(&ctx);
        self.update.poll(&ctx, &self.platform);
        if matches!(self.update, UpdateUi::Downloading { .. })
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.flash("Đang cập nhật VIMEK, chờ một chút.");
        }
        if let Some((text, at)) = &self.status {
            if at.elapsed() > Duration::from_secs(3) {
                self.status = None;
            } else {
                let text = text.clone();
                egui::Area::new(egui::Id::unique("vimek-status"))
                    .anchor(egui::Align2::CENTER_BOTTOM, vec2(100.0, -18.0))
                    .show(&ctx, |ui| {
                        Frame::new()
                            .fill(p.ink)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(14, 8))
                            .show(ui, |ui| ui.label(RichText::new(text).color(p.background)));
                    });
            }
        }
    }
}

// ------------------------------------------------------------ updates

enum UpdateAction {
    Check,
    Install(ReleaseInfo),
}

enum UpdateUi {
    Idle,
    Checking(std::sync::mpsc::Receiver<Result<Option<ReleaseInfo>, String>>),
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        rx: std::sync::mpsc::Receiver<Result<PathBuf, String>>,
        done: Arc<AtomicU64>,
        total: u64,
        version: String,
    },
    Failed(String),
}

impl UpdateUi {
    fn check(platform: &Arc<dyn UiPlatform>) -> UpdateUi {
        let (tx, rx) = std::sync::mpsc::channel();
        let platform = Arc::clone(platform);
        std::thread::spawn(move || {
            let _ = tx.send(platform.update_check());
        });
        UpdateUi::Checking(rx)
    }

    fn install(platform: &Arc<dyn UiPlatform>, release: ReleaseInfo) -> UpdateUi {
        let (tx, rx) = std::sync::mpsc::channel();
        let done = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&done);
        let (total, version) = (release.zip_size, release.version.clone());
        let platform = Arc::clone(platform);
        std::thread::spawn(move || {
            let result = platform.update_download_and_install(&release, &counter);
            let _ = tx.send(result);
        });
        UpdateUi::Downloading {
            rx,
            done,
            total,
            version,
        }
    }

    fn poll(&mut self, ctx: &egui::Context, platform: &Arc<dyn UiPlatform>) {
        let next = match self {
            UpdateUi::Checking(rx) => match rx.try_recv() {
                Ok(Ok(Some(release))) => Some(UpdateUi::Available(release)),
                Ok(Ok(None)) => Some(UpdateUi::UpToDate),
                Ok(Err(e)) => Some(UpdateUi::Failed(e)),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(UpdateUi::Failed("lỗi không rõ".into()))
                }
                Err(_) => {
                    ctx.request_repaint_after(Duration::from_millis(200));
                    None
                }
            },
            UpdateUi::Downloading { rx, .. } => match rx.try_recv() {
                Ok(Ok(target)) => match platform.update_start(&target) {
                    Ok(()) => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        Some(UpdateUi::Idle)
                    }
                    Err(e) => Some(UpdateUi::Failed(format!(
                        "đã cài nhưng không mở được VIMEK: {e}"
                    ))),
                },
                Ok(Err(e)) => Some(UpdateUi::Failed(e)),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(UpdateUi::Failed("lỗi không rõ".into()))
                }
                Err(_) => {
                    ctx.request_repaint_after(Duration::from_millis(200));
                    None
                }
            },
            _ => None,
        };
        if let Some(n) = next {
            *self = n;
        }
    }
}

// ------------------------------------------------------------ widgets

fn draw_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    description: &str,
    control: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width((ui.available_width() - 220.0).max(240.0));
            ui.label(RichText::new(title).color(p.ink));
            if !description.is_empty() {
                ui.label(RichText::new(description).small().color(p.muted));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

fn draw_separator(ui: &mut Ui, p: &Palette) {
    let rect = ui.available_rect_before_wrap();
    let y = rect.top() + 2.0;
    ui.painter()
        .hline(rect.x_range(), y, Stroke::new(1.0, p.line));
    ui.add_space(5.0);
}

pub fn toggle(ui: &mut Ui, on: &mut bool, p: &Palette) -> egui::Response {
    let size = vec2(42.0, 24.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let track = if *on { p.accent } else { p.line };
    let radius = rect.height() / 2.0;
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius as u8), track);
    let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
    let knob = if *on { p.accent_ink } else { p.muted };
    ui.painter()
        .circle_filled(egui::pos2(x, rect.center().y), radius - 3.0, knob);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(radius as u8 + 2),
            Stroke::new(1.0, p.muted),
            egui::StrokeKind::Outside,
        );
    }
    response
}

fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    value: &mut T,
    items: &[(T, &str)],
    p: &Palette,
    width: f32,
) -> bool {
    let mut changed = false;
    let total = if width > 0.0 {
        width
    } else {
        ui.available_width()
    };
    let gap = 8.0;
    let each = ((total - gap * (items.len() as f32 - 1.0)) / items.len() as f32).max(80.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (item, label) in items {
            let selected = *value == *item;
            let (rect, response) = ui.allocate_exact_size(vec2(each, 38.0), Sense::click());
            let (fill, stroke, ink) = if selected {
                (p.selected, Stroke::new(1.5, p.accent), p.ink)
            } else if response.hovered() {
                (
                    p.selected.gamma_multiply(0.6),
                    Stroke::new(1.0, p.line),
                    p.ink,
                )
            } else {
                (p.surface, Stroke::new(1.0, p.line), p.muted)
            };
            ui.painter().rect(
                rect,
                CornerRadius::same(10),
                fill,
                stroke,
                egui::StrokeKind::Inside,
            );
            let font = if selected {
                semibold(14.5)
            } else {
                FontId::proportional(14.5)
            };
            ui.painter()
                .text(rect.center(), egui::Align2::CENTER_CENTER, *label, font, ink);
            if response.clicked() && !selected {
                *value = *item;
                changed = true;
            }
        }
    });
    changed
}

pub fn primary_button(label: &str, p: &Palette) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label.to_string()).color(p.accent_ink))
        .fill(p.accent)
        .stroke(Stroke::NONE)
}

fn charset_combo(ui: &mut Ui, id: &str, value: &mut Charset) {
    egui::ComboBox::from_id_salt(id)
        .width(180.0)
        .selected_text(value.name())
        .show_ui(ui, |ui| {
            for c in Charset::ALL {
                ui.selectable_value(value, c, c.name());
            }
        });
}

const KEYS: &[u16] = &[
    0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x4B, 0x4C, 0x4D, 0x4E, 0x4F, 0x50,
    0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35,
    0x36, 0x37, 0x38, 0x39, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x7B,
    0x20, 0xC0,
];

fn hotkey_editor(
    ui: &mut Ui,
    id: &str,
    current: Hotkey,
    modifier_only: bool,
    labels: ModifierLabels,
    presets: (&str, &str),
    p: &Palette,
) -> Option<Hotkey> {
    let mut result = None;
    if modifier_only {
        #[derive(Clone, Copy, PartialEq)]
        enum Choice {
            CtrlAlt,
            CtrlShift,
            Custom,
        }
        let mut choice = if current == Hotkey::CTRL_ALT {
            Choice::CtrlAlt
        } else if current == Hotkey::CTRL_SHIFT {
            Choice::CtrlShift
        } else {
            Choice::Custom
        };
        let before = choice;
        segmented(
            ui,
            &mut choice,
            &[
                (Choice::CtrlAlt, presets.0),
                (Choice::CtrlShift, presets.1),
                (Choice::Custom, "Tuỳ chỉnh"),
            ],
            p,
            0.0,
        );
        if choice != before {
            result = match choice {
                Choice::CtrlAlt => Some(Hotkey::CTRL_ALT),
                Choice::CtrlShift => Some(Hotkey::CTRL_SHIFT),
                Choice::Custom => Some(Hotkey {
                    modifiers: 1 | 2,
                    key: 0x5A,
                }),
            };
        }
        if choice != Choice::Custom {
            ui.label(
                RichText::new("Giữ một phím, bấm rồi thả phím còn lại để chuyển.")
                    .small()
                    .color(p.muted),
            );
            return result;
        }
    }
    let mut h = result.unwrap_or(current);
    ui.horizontal(|ui| {
        for (bit, name) in [
            (1u8, labels.ctrl),
            (2, labels.alt),
            (8, labels.shift),
            (4, labels.meta),
        ] {
            let mut on = h.modifiers & bit != 0;
            if ui.checkbox(&mut on, name).changed() {
                h.modifiers = if on {
                    h.modifiers | bit
                } else {
                    h.modifiers & !bit
                };
            }
        }
        let key_label = if h.key == 0 {
            "Không có".to_string()
        } else {
            crate::settings::key_name(h.key)
        };
        egui::ComboBox::from_id_salt(format!("{id}-key"))
            .width(110.0)
            .selected_text(key_label)
            .show_ui(ui, |ui| {
                if modifier_only {
                    ui.selectable_value(&mut h.key, 0, "Không có");
                } else {
                    ui.selectable_value(&mut h.key, 0, "Không đặt");
                }
                for &k in KEYS {
                    ui.selectable_value(&mut h.key, k, crate::settings::key_name(k));
                }
            });
    });
    if h.modifiers == 0 || (!modifier_only && h.key == 0) {
        h = Hotkey::NONE;
    }
    ui.label(
        RichText::new(format!("Đang dùng: {}", h.label_with(labels)))
            .small()
            .color(p.muted),
    );
    if h != current {
        result = Some(h);
    }
    result
}

fn window_icon() -> Option<egui::IconData> {
    let pixmap = glyph::render(true, 64, DARK)?;
    Some(egui::IconData {
        rgba: glyph::straight_rgba(&pixmap),
        width: 64,
        height: 64,
    })
}

fn mark_texture(
    ctx: &egui::Context,
    vietnamese: bool,
    dark: bool,
) -> Option<egui::TextureHandle> {
    let size = 64;
    let pixmap = glyph::render(vietnamese, size, glyph::tile_for(dark))?;
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [size as usize, size as usize],
        &glyph::straight_rgba(&pixmap),
    );
    Some(ctx.load_texture(
        format!("mark-{vietnamese}-{dark}"),
        image,
        egui::TextureOptions::LINEAR,
    ))
}

/// Launches the shared Control Panel window with the given platform backend.
///
/// Tries wgpu first (DirectX 12 / Metal; on Windows it falls back to the WARP software renderer
/// when there is no usable GPU driver), then glow (OpenGL). OpenGL alone left the window black on
/// machines without a proper driver. If neither starts, the platform shows the error.
pub fn run(platform: Arc<dyn UiPlatform>, page_arg: String) -> i32 {
    let mut errors = Vec::new();
    for renderer in [eframe::Renderer::Wgpu, eframe::Renderer::Glow] {
        match run_with(Arc::clone(&platform), &page_arg, renderer) {
            Ok(()) => return 0,
            Err(error) => errors.push(format!("{renderer:?}: {error}")),
        }
    }
    platform.report_startup_error(&errors.join("
"));
    1
}

fn run_with(platform: Arc<dyn UiPlatform>, page_arg: &str, renderer: eframe::Renderer) -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size([900.0, 640.0])
        .with_min_inner_size([760.0, 520.0]);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        renderer,
        ..Default::default()
    };
    let ask_consent = page_arg == "consent";
    let check_update = page_arg == "update";
    let page = Page::from_arg(page_arg);
    eframe::run_native(
        TITLE,
        options,
        Box::new(move |cc| {
            platform.install_fonts(&cc.egui_ctx);
            let app = App::new(Arc::clone(&platform), page, ask_consent, check_update);
            apply_style(&cc.egui_ctx, &app.palette, app.dark);
            Ok(Box::new(app))
        }),
    )
}

pub fn suggested_output_path(input: &Path, to: Charset) -> PathBuf {
    let tag = match to {
        Charset::Unicode => "unicode",
        Charset::UnicodeCombining => "to-hop",
        Charset::Cp1258 => "cp1258",
        Charset::Tcvn3 => "tcvn3",
        Charset::VniWindows => "vni",
        Charset::Viqr => "viqr",
    };
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("ket-qua");
    let name = match input.extension().and_then(|e| e.to_str()) {
        Some(ext) if !ext.is_empty() => format!("{stem}-{tag}.{ext}"),
        _ => format!("{stem}-{tag}"),
    };
    input.with_file_name(name)
}

pub fn convert_file_on_disk(
    input: &Path,
    output: &Path,
    from: Charset,
    to: Charset,
    options: &ConvertOptions,
) -> Result<(), String> {
    let meta = std::fs::metadata(input).map_err(|_| "Không đọc được tệp nguồn.".to_string())?;
    if meta.len() > MAX_CONVERT_FILE_BYTES {
        return Err("Tệp quá lớn (tối đa 50 MB).".into());
    }
    let bytes = std::fs::read(input).map_err(|_| "Không đọc được tệp nguồn.".to_string())?;
    let converted = convert_bytes(&bytes, from, to, options)
        .map_err(|_| "Không nhận dạng được bảng mã chữ trong tệp.".to_string())?;
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|_| "Không tạo được thư mục đích.".to_string())?;
        }
    }
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = output
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output");
    let tmp = output.with_file_name(format!(
        ".{file_name}.vimek-tmp-{}-{seq}",
        std::process::id()
    ));
    std::fs::write(&tmp, converted).map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        "Không ghi được tệp đích.".to_string()
    })?;
    if std::fs::rename(&tmp, output).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return Err("Không ghi được tệp đích.".into());
    }
    Ok(())
}
