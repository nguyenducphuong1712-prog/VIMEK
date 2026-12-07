//! Model suggestions next to Telex and VNI on Windows (experimental).
//!
//! A local virestore server proposes marked forms of the chunk being typed. VIMEK starts the
//! bundled one (`suggest\vimek-suggest.exe` next to VIMEK) while suggestions are on, unless a
//! server already answers on the port. A small window near the caret lists them: 1-5 (F1-F5 in VNI) take one,
//! Esc keeps what was typed, and Space is an ordinary space. Requests run on a worker thread; the
//! keyboard hook never waits on the network.

use crate::state;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use vimek_core::suggest::{
    commit_json, elastic_chunk_json, feedback_override_json, feedback_retract_json,
    parse_candidates, selection_choice_json, ProbeSignal, SuggestRun,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, FrameRect,
    GetDC, GetDeviceCaps, GetMonitorInfoW, GetTextExtentPoint32W, InvalidateRect, MonitorFromRect, ReleaseDC,
    SelectObject, SetBkMode, SetTextColor, TextOutW, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, FW_NORMAL, FW_SEMIBOLD, HDC, HFONT, LOGPIXELSY, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData};
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentThreadId, ResumeThread, TerminateProcess, WaitForSingleObject,
    CREATE_NO_WINDOW, CREATE_SUSPENDED, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationTextPattern2, IUIAutomationTextRange,
    TextPatternRangeEndpoint_Start, TextUnit_Character, UIA_TextPattern2Id, UIA_TextPatternId,
};
use windows::Win32::UI::HiDpi::{
    GetAwarenessFromDpiAwarenessContext, GetDpiForSystem, GetWindowDpiAwarenessContext, LogicalToPhysicalPointForPerMonitorDPI,
    DPI_AWARENESS_UNAWARE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId,
    IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassExW, SetWindowPos, ShowWindow, ShowWindowAsync,
    GUITHREADINFO, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_APP,
    WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_PAINT, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

const WM_SUGGEST_REPLY: u32 = WM_APP + 0x51;
const WM_SUGGEST_MOVE: u32 = WM_APP + 0x52;
const WM_SUGGEST_PAGE: u32 = WM_APP + 0x53;
const SHOWN: usize = 5;
const REQUEST_K: usize = 32;

#[derive(Clone, Default)]
struct Job {
    key: String,
    context: String,
    screen: String,
    raw: String,
    /// The control with the keyboard focus when the chunk was typed.
    focus: isize,
    /// Typed in a game's chat: UI Automation cannot see inside a game and answers slowly there,
    /// so it is not asked; a game's chat is not a password field.
    game: bool,
    ime_caret: Option<RECT>,
    from_ime: bool,
    /// Foreground executable name (lowercase) when the chunk was typed.
    exe: String,
    /// Automatic mode: longer readings to answer first (the syllable left as typed before the
    /// chunk read with it; the whole clause at a punctuation mark).
    #[cfg_attr(not(feature = "native-onnx"), allow(dead_code))]
    extras: Vec<MergedJob>,
}

/// Text asked about as one chunk besides the chunk on screen: one syllable left as typed plus the
/// chunk after it (`ket` + `noi`), or a whole clause at its punctuation mark.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct MergedJob {
    pub key: String,
    /// Text before the syllable.
    pub context: String,
    /// Both, without the space (`ketnoi`).
    pub raw: String,
}

/// Request key of a merged chunk, distinct from any chunk's own key.
pub fn merge_key(context: &str, raw: &str) -> String {
    format!("merge\u{1f}{context}\u{1f}{raw}")
}

#[derive(Clone, Default)]
struct Reply {
    key: String,
    windows: Vec<String>,
    caret: RECT,
}

/// How sure the model was of its first candidate for one request, for applying it on Space
/// without a choice (`Settings::ai_auto_level`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AutoTop {
    pub text: String,
    /// Ranking score over the best candidate that reads differently (99: no other candidate).
    pub margin: f64,
    /// Chosen by the person for this input before, and not taken back since.
    pub pinned: bool,
    /// Personal-history bonus: negative once the person took this candidate back.
    pub history: f64,
}

/// What the model said about the chunk on screen, for Space in automatic mode.
#[derive(Clone, Debug, PartialEq)]
pub enum AutoReply {
    /// The answer for this chunk: its first candidate, if there is one the backend can rate.
    Ready(Option<AutoTop>),
    /// Still being worked out.
    Pending,
}

/// The margin the first candidate needs at each level, 1 (bold) to 10 (nearly certain). Measured
/// on unspaced chunks of 1-4 words from news text (UD Vietnamese-VTB): margin 0.5 applies 94% of
/// chunks with 79% right, 3 applies 73% with 90% right, 8 applies 43% with 99% right.
const AUTO_MARGINS: [f64; 10] = [0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
/// A candidate the person chose before for this input needs this much less.
const PINNED_RELIEF: f64 = 3.0;

/// Changing the syllable before the chunk as well needs this much more margin: it rewrites text
/// the person has moved past (typed one syllable at a time over 2,251 syllables at level 5: right
/// 66.5% → 80.9%, wrong 5.6% → 7.2%; with no extra margin, wrong rose to 8.0%).
pub const LOOK_BACK_EXTRA: f64 = 1.0;

/// Reading a whole clause again at its punctuation mark needs this much more margin. Typed one
/// syllable at a time (2,251 syllables, level 5, with the one-syllable look-back): right 80.7% →
/// 84.6%, wrong 7.2% → 6.3%, left unaccented 12.2% → 9.1%; 55 of the clauses changed. With 3
/// more instead: 83.5% / 6.6%.
pub const REREAD_EXTRA: f64 = 1.0;

/// Whether to apply `top` by itself at `level` (0: never).
pub fn auto_applies(level: u8, top: &AutoTop) -> bool {
    auto_applies_with(level, top, 0.0)
}

/// `auto_applies`, needing `extra` more margin.
pub fn auto_applies_with(level: u8, top: &AutoTop, extra: f64) -> bool {
    if level == 0 || top.text.trim().is_empty() || top.history < -0.25 {
        return false; // off, nothing to apply, or taken back before
    }
    let need = AUTO_MARGINS[(level.min(10) - 1) as usize] + extra - if top.pinned { PINNED_RELIEF } else { 0.0 };
    top.margin >= need
}

fn remember_auto(s: &mut Shared, key: String, top: Option<AutoTop>) {
    s.auto.retain(|(k, _)| *k != key);
    if s.auto.len() >= 8 {
        s.auto.pop_front();
    }
    s.auto.push_back((key, top));
}

fn recalled_auto(s: &Shared, key: &str) -> Option<Option<AutoTop>> {
    s.auto.iter().rev().find(|(k, _)| k == key).map(|(_, t)| t.clone())
}

#[derive(Default)]
struct Shared {
    stopping: bool,
    queued: Option<Job>,
    wanted: String,
    wanted_window: String,
    displayed_key: String,
    displayed: Vec<String>,
    requested_page: usize,
    displayed_page: usize,
    latest: Option<Reply>,
    /// `(request_key, is_empty)` for the latest worker reply, used only to detect `ProbeSignal::Empty`.
    last_probe: Option<(String, bool)>,
    ime_live_caret: Option<RECT>,
    worker: bool,
    selections: VecDeque<Selection>,
    feedbacks: VecDeque<FeedbackJob>,
    commits: VecDeque<CommitJob>,
    /// Recent replies' request keys and how sure the model was of each first candidate.
    auto: VecDeque<(String, Option<AutoTop>)>,
    /// A request kept alive after its chunk ended with Space, so its answer can still be applied.
    hold: String,
}

struct Selection {
    context: String,
    raw: String,
    candidate: String,
    rejected: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FeedbackKind {
    Retract {
        context: String,
        raw: String,
        candidate: String,
    },
    Override {
        context: String,
        raw: String,
        committed: String,
        rejected: Option<String>,
        reason: String,
    },
}

struct FeedbackJob {
    kind: FeedbackKind,
    focus: isize,
    game: bool,
    from_ime: bool,
    exe: String,
}

struct CommitJob {
    text: String,
    focus: isize,
    game: bool,
    from_ime: bool,
    exe: String,
}

// Native builds defer starting Python until the worker chooses its backend.
// 0: not initialized, 1: native owns history, 2: HTTP owns history.
static BACKEND_MODE: AtomicU8 = AtomicU8::new(if cfg!(feature = "native-onnx") { 0 } else { 2 });

/// Whether this VIMEK can run suggestions itself, for the control panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeStatus {
    /// Built with the model runtime, and every file it needs is next to VIMEK.
    Ready,
    /// A build without the model runtime (x86): only a local server could answer.
    NotIncluded,
    /// These files are missing next to VIMEK.
    Missing(Vec<String>),
    /// The files are there but the model does not load (often a missing or too old Visual C++
    /// runtime, which ONNX Runtime needs).
    Failed(String),
}

/// Files the built-in suggestions need, relative to the folder of VIMEK.
pub const NATIVE_FILES: &[&str] = &[
    "onnxruntime.dll",
    "suggest/models/boundary/config.json",
    "suggest/models/boundary/lexicon.json",
    "suggest/models/boundary/boundary.int8.onnx",
    "suggest/models/tagger/config.json",
    "suggest/models/tagger/tagger.int8.onnx",
    "suggest/models/lm/config.json",
    "suggest/models/lm/syllables.json",
    "suggest/models/lm/lm.int8.onnx",
];

/// Checks the files, then whether ONNX Runtime loads in this process (once per process), then
/// the error the resident VIMEK met when it last loaded the model.
pub fn native_status() -> NativeStatus {
    if !cfg!(feature = "native-onnx") {
        return NativeStatus::NotIncluded;
    }
    let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) else {
        return NativeStatus::Missing(NATIVE_FILES.iter().map(|f| f.to_string()).collect());
    };
    let status = native_status_in(&dir);
    if status != NativeStatus::Ready {
        return status;
    }
    static PROBE: OnceLock<Option<String>> = OnceLock::new();
    if let Some(error) = PROBE.get_or_init(|| runtime_load_error(&dir.join("onnxruntime.dll"))) {
        return NativeStatus::Failed(error.clone());
    }
    match load_error_path().and_then(|p| std::fs::read_to_string(p).ok()) {
        Some(error) if !error.trim().is_empty() => NativeStatus::Failed(error.trim().to_string()),
        _ => NativeStatus::Ready,
    }
}

/// Why `dll` and the DLLs it imports do not load, or `None` when they do. Dependencies are looked
/// up as when the model loads: the folder of VIMEK first, then the system.
fn runtime_load_error(dll: &std::path::Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    let path: Vec<u16> = dll.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    match unsafe { LoadLibraryW(PCWSTR(path.as_ptr())) } {
        Ok(module) => {
            unsafe {
                let _ = FreeLibrary(module);
            }
            None
        }
        Err(e) => Some(format!("onnxruntime.dll: {}", e.message().trim())),
    }
}

/// Where the resident VIMEK leaves the error of its last model load, for the settings window.
fn load_error_path() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|p| std::path::PathBuf::from(p).join("VIMEK").join("suggest-load-error.txt"))
}

/// Records (`Some`) or clears (`None`) the error of the model load.
fn record_load_error(error: Option<&str>) {
    let Some(path) = load_error_path() else { return };
    match error {
        Some(error) => {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, error);
        }
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
}

pub fn native_status_in(dir: &std::path::Path) -> NativeStatus {
    let missing: Vec<String> = NATIVE_FILES.iter().filter(|f| !dir.join(f).is_file()).map(|f| f.to_string()).collect();
    if missing.is_empty() {
        NativeStatus::Ready
    } else {
        NativeStatus::Missing(missing)
    }
}

#[cfg(feature = "native-onnx")]
fn load_native() -> Option<vimek_onnx::Backend> {
    let directory = std::env::current_exe().ok()?.parent()?.join("suggest").join("models");
    if directory.join("fuzzy.enabled").is_file() {
        return None;
    }
    let personalize = state::settings().ai_personalize || directory.join("personalization.enabled").is_file();
    let history = if personalize {
        std::env::var_os("LOCALAPPDATA").map(|p| std::path::PathBuf::from(p).join("VIMEK").join("suggest-history.json"))
    } else { None };
    let weights = directory.join("weights.json");
    let loaded = vimek_onnx::Backend::load(vimek_onnx::Paths {
        boundary: directory.join("boundary"), tagger: directory.join("tagger"), lm: directory.join("lm"),
        // One thread: the inputs are a few characters, and splitting them over threads costs more
        // than it saves (300 chunks on 2 cores: 51 ms median with 1 thread, 84 with 2, 217 with 4;
        // same candidates).
        history, weights: weights.is_file().then_some(weights), threads: 1,
    });
    match loaded {
        Ok(backend) => Some(backend),
        Err(e) => {
            record_load_error(Some(&format!("{e:#}")));
            None
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn client() -> &'static (Mutex<Shared>, Condvar) {
    static CLIENT: OnceLock<(Mutex<Shared>, Condvar)> = OnceLock::new();
    CLIENT.get_or_init(Default::default)
}

static POPUP: AtomicIsize = AtomicIsize::new(0);

struct Popup {
    shown: Vec<String>,
    shown_key: String,
    page: usize,
    total_pages: usize,
    caret: RECT,
    text_font: HFONT,
    number_font: HFONT,
    dpi: i32,
}

thread_local! {
    static POPUP_STATE: RefCell<Option<Popup>> = const { RefCell::new(None) };
}

fn popup() -> HWND {
    HWND(POPUP.load(Ordering::Acquire) as *mut _)
}

fn px(value: i32, dpi: i32) -> i32 {
    value * dpi / 96
}

// ---------------------------------------------------------------- HTTP to the local server

fn http(port: u16, method: &str, path: &str, body: &str, timeout: Duration) -> Option<(u16, String)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: VIMEK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).ok()?;
    let split = response.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&response[..split]);
    let body = &response[split + 4..];
    let status = head.split_whitespace().nth(1)?.parse().ok()?;
    let chunked = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    let body = if chunked { dechunk(body) } else { body.to_vec() };
    Some((status, String::from_utf8_lossy(&body).into_owned()))
}

/// Joins the chunks of a chunked body. Works on bytes: a chunk may end inside a character.
fn dechunk(mut body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = body.windows(2).position(|w| w == b"\r\n") {
        let size = String::from_utf8_lossy(&body[..eol]);
        let Ok(n) = usize::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16) else { break };
        let rest = &body[eol + 2..];
        if n == 0 || rest.len() < n {
            break;
        }
        out.extend_from_slice(&rest[..n]);
        body = rest[n..].strip_prefix(b"\r\n").unwrap_or(&rest[n..]);
    }
    out
}

pub fn server_answers(port: u16) -> bool {
    matches!(http(port, "GET", "/health", "", Duration::from_millis(400)), Some((200, _)))
}

// ---------------------------------------------------------------- caret

/// Last rectangle of a text range, in screen pixels.
unsafe fn range_rect(range: &IUIAutomationTextRange) -> Option<RECT> {
    let rects = range.GetBoundingRectangles().ok()?;
    if rects.is_null() {
        return None;
    }
    let mut result = None;
    if let (Ok(lo), Ok(hi)) = (SafeArrayGetLBound(rects, 1), SafeArrayGetUBound(rects, 1)) {
        let n = hi - lo + 1;
        let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
        if n >= 4 && SafeArrayAccessData(rects, &mut data).is_ok() {
            let d = std::slice::from_raw_parts(data as *const f64, n as usize);
            let q = &d[((n / 4 - 1) * 4) as usize..];
            if q[3] > 0.0 {
                result = Some(RECT { left: q[0] as i32, top: q[1] as i32, right: (q[0] + q[2]) as i32, bottom: (q[1] + q[3]) as i32 });
            }
            let _ = SafeArrayUnaccessData(rects);
        }
    }
    let _ = SafeArrayDestroy(rects);
    result
}

unsafe fn uia_caret(uia: &IUIAutomation) -> Option<RECT> {
    let element = uia.GetFocusedElement().ok()?;
    let mut range: Option<IUIAutomationTextRange> = None;
    if let Ok(text2) = element.GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id) {
        let mut active = Default::default();
        range = text2.GetCaretRange(&mut active).ok();
    }
    if range.is_none() {
        if let Ok(text) = element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) {
            if let Ok(selection) = text.GetSelection() {
                let length = selection.Length().unwrap_or(0);
                if length > 0 {
                    range = selection.GetElement(length - 1).ok();
                }
            }
        }
    }
    let range = range?;
    let mut rect = range_rect(&range);
    if rect.is_none() {
        // An empty range often has no rectangle: measure the character before the caret.
        if let Ok(before) = range.Clone() {
            if before.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1).unwrap_or(0) != 0 {
                rect = range_rect(&before).map(|r| RECT { left: r.right, ..r });
            }
        }
    }
    rect.map(|r| RECT { right: r.left + 1, ..r })
}

/// Checks whether `job` was typed in a password field or an unverified/password-prompting
/// terminal. Never holds `mu` across UI Automation calls.
unsafe fn job_is_password(
    uia: Option<&IUIAutomation>,
    job: &Job,
    mu: &Mutex<Shared>,
    cv: &Condvar,
) -> bool {
    let foreground = GetForegroundWindow();
    let exe = if job.exe.is_empty() {
        crate::system::exe_of(foreground).unwrap_or_default()
    } else {
        job.exe.clone()
    };
    let (_, focus_class) = focused_control();
    let foreground_class = crate::terminal::window_class(foreground);
    let Some(u) = uia else {
        return crate::terminal::is_terminal(&crate::terminal::FocusInfo {
            exe: &exe,
            focus_class: &focus_class,
            foreground_class: &foreground_class,
            uia_class: "",
            uia_name: "",
            uia_control_type: "",
        });
    };
    let Ok(element) = u.GetFocusedElement() else {
        return true;
    };
    let Ok(is_pw) = element.CurrentIsPassword() else {
        return true;
    };
    if is_pw.as_bool() {
        return true;
    }
    if !crate::terminal::is_terminal_element(&exe, &focus_class, &foreground_class, &element) {
        return false;
    }

    let before = crate::terminal::text_before_caret(&element);
    match crate::terminal::classify_terminal_text(before.as_deref(), &job.screen, &job.raw) {
        crate::terminal::TerminalCheck::Echoed => return false,
        crate::terminal::TerminalCheck::Password => return true,
        crate::terminal::TerminalCheck::Unverified => {}
    }

    {
        let s = lock(mu);
        let (s, _) = cv
            .wait_timeout_while(s, Duration::from_millis(30), |s| {
                !s.stopping && s.wanted == job.key
            })
            .unwrap_or_else(|e| e.into_inner());
        if s.stopping || s.wanted != job.key {
            return true;
        }
    }

    if !(job.from_ime && job.focus == 0) && focused_control().0 != job.focus {
        return true;
    }
    let Ok(element) = u.GetFocusedElement() else {
        return true;
    };
    let Ok(is_pw) = element.CurrentIsPassword() else {
        return true;
    };
    if is_pw.as_bool() {
        return true;
    }
    let before = crate::terminal::text_before_caret(&element);
    crate::terminal::classify_terminal_text(before.as_deref(), &job.screen, &job.raw)
        != crate::terminal::TerminalCheck::Echoed
}

/// Never learn committed clauses or explicit overrides from password prompts, any terminal window,
/// or when UIA cannot verify.
unsafe fn sensitive_target(
    uia: Option<&IUIAutomation>,
    focus: isize,
    from_ime: bool,
    exe_hint: &str,
) -> bool {
    if !(from_ime && focus == 0) && focused_control().0 != focus {
        return true;
    }
    let Some(u) = uia else {
        return true;
    };
    let foreground = GetForegroundWindow();
    let exe = if exe_hint.is_empty() {
        crate::system::exe_of(foreground).unwrap_or_default()
    } else {
        exe_hint.to_string()
    };
    let (_, focus_class) = focused_control();
    let foreground_class = crate::terminal::window_class(foreground);
    let Ok(element) = u.GetFocusedElement() else {
        return true;
    };
    if element.CurrentIsPassword().map_or(true, |b| b.as_bool()) {
        return true;
    }
    crate::terminal::is_terminal_element(&exe, &focus_class, &foreground_class, &element)
}

unsafe fn commit_is_sensitive(uia: Option<&IUIAutomation>, c: &CommitJob) -> bool {
    sensitive_target(uia, c.focus, c.from_ime, &c.exe)
}

///The window with the keyboard focus in the foreground application, and its class name.
/// Neither call sends a message, so this never waits on a busy application.
pub fn focused_control() -> (isize, String) {
    unsafe {
        let foreground = GetForegroundWindow();
        let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if GetGUIThreadInfo(GetWindowThreadProcessId(foreground, None), &mut info).is_err() || info.hwndFocus.is_invalid() {
            return (0, String::new());
        }
        let mut class = [0u16; 256];
        let n = windows::Win32::UI::WindowsAndMessaging::GetClassNameW(info.hwndFocus, &mut class) as usize;
        (info.hwndFocus.0 as isize, String::from_utf16_lossy(&class[..n]))
    }
}

/// Window classes that are edit controls, where style bit 0x20 is `ES_PASSWORD`.
pub fn is_edit_class(class: &str) -> bool {
    let c = class.to_ascii_lowercase();
    c == "edit" || c.starts_with("richedit") || (c.starts_with("windowsforms") && c.contains(".edit.")) || c.ends_with("edit")
}

/// Screen rectangle of the caret in the foreground window; the mouse position if unknown.
unsafe fn caret_rect(uia: Option<&IUIAutomation>, dpi: i32) -> RECT {
    if let Some(r) = uia.and_then(|u| uia_caret(u)) {
        return r;
    }
    let foreground = GetForegroundWindow();
    let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let thread = GetWindowThreadProcessId(foreground, None);
    if GetGUIThreadInfo(thread, &mut info).is_ok() && !info.hwndCaret.is_invalid() {
        let c = info.rcCaret;
        if c.right > c.left || c.bottom > c.top {
            // VIMEK is per-monitor DPI aware: screen coordinates are physical pixels. A window that
            // is not DPI aware reports its caret in logical units, which Windows scales up.
            let hwnd = info.hwndCaret;
            let unaware = GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd)) == DPI_AWARENESS_UNAWARE;
            let corner = |x: i32, y: i32| {
                let mut p = POINT { x, y };
                let _ = ClientToScreen(hwnd, &mut p);
                if unaware {
                    let _ = LogicalToPhysicalPointForPerMonitorDPI(Some(hwnd), &mut p);
                }
                p
            };
            let (a, b) = (corner(c.left, c.top), corner(c.right, c.bottom));
            return RECT { left: a.x, top: a.y, right: b.x, bottom: b.y };
        }
    }
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    RECT { left: p.x, top: p.y, right: p.x + 1, bottom: p.y + px(20, dpi) }
}

// ---------------------------------------------------------------- worker

fn worker_loop() {
    #[cfg(feature = "native-onnx")]
    let mut native = load_native();
    #[cfg(feature = "native-onnx")]
    BACKEND_MODE.store(if native.is_some() { 1 } else { 2 }, Ordering::Release);
    server_changed();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: Option<IUIAutomation> = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
        let (mu, cv) = client();
        loop {
            let (job, selection, feedback, commit) = {
                let mut s = lock(mu);
                while !s.stopping
                    && s.queued.is_none()
                    && s.selections.is_empty()
                    && s.feedbacks.is_empty()
                    && s.commits.is_empty()
                {
                    s = cv.wait(s).unwrap_or_else(|e| e.into_inner());
                }
                if s.stopping {
                    break;
                }
                if let Some(selection) = s.selections.pop_front() {
                    (None, Some(selection), None, None)
                } else if let Some(feedback) = s.feedbacks.pop_front() {
                    (None, None, Some(feedback), None)
                } else if let Some(commit) = s.commits.pop_front() {
                    (None, None, None, Some(commit))
                } else {
                    (s.queued.take(), None, None, None)
                }
            };
            let (port, personalize, st_snap) = {
                let st = state::settings();
                let port = st.ai_suggest_port;
                let personalize = st.ai_personalize;
                (port, personalize, st)
            };
            if let Some(selection) = selection {
                let fg_exe = crate::system::exe_of(GetForegroundWindow()).unwrap_or_default();
                if !personalize || crate::insights::excluded(&st_snap, &fg_exe) {
                    continue;
                }
                #[cfg(feature = "native-onnx")]
                if let Some(backend) = native.as_mut() {
                    let _ = backend.select_choice(
                        &selection.context,
                        &selection.raw,
                        &selection.candidate,
                        selection.rejected.as_deref(),
                    );
                    continue;
                }
                let body = selection_choice_json(
                    &selection.context,
                    &selection.raw,
                    &selection.candidate,
                    selection.rejected.as_deref(),
                );
                let _ = http(port, "POST", "/select", &body, Duration::from_millis(1000));
                continue;
            }
            if let Some(fb) = feedback {
                let eff_exe = if fb.exe.is_empty() {
                    crate::system::exe_of(GetForegroundWindow()).unwrap_or_default()
                } else {
                    fb.exe.clone()
                };
                if !personalize
                    || crate::insights::excluded(&st_snap, &eff_exe)
                    || (!fb.game && sensitive_target(uia.as_ref(), fb.focus, fb.from_ime, &eff_exe))
                {
                    continue;
                }
                match fb.kind {
                    FeedbackKind::Retract {
                        context,
                        raw,
                        candidate,
                    } => {
                        #[cfg(feature = "native-onnx")]
                        if let Some(backend) = native.as_mut() {
                            let _ = backend.retract_choice(&context, &raw, &candidate);
                            continue;
                        }
                        let body = feedback_retract_json(&context, &raw, &candidate);
                        let _ = http(
                            port,
                            "POST",
                            "/feedback",
                            &body,
                            Duration::from_millis(1000),
                        );
                    }
                    FeedbackKind::Override {
                        context,
                        raw,
                        committed,
                        rejected,
                        reason,
                    } => {
                        #[cfg(feature = "native-onnx")]
                        if let Some(backend) = native.as_mut() {
                            let _ = backend.record_override(
                                &context,
                                &raw,
                                &committed,
                                rejected.as_deref(),
                            );
                            continue;
                        }
                        let body = feedback_override_json(
                            &context,
                            &raw,
                            &committed,
                            rejected.as_deref(),
                            &reason,
                        );
                        let _ = http(
                            port,
                            "POST",
                            "/feedback",
                            &body,
                            Duration::from_millis(1000),
                        );
                    }
                }
                continue;
            }
            if let Some(commit) = commit {
                let eff_exe = if commit.exe.is_empty() {
                    crate::system::exe_of(GetForegroundWindow()).unwrap_or_default()
                } else {
                    commit.exe.clone()
                };
                if !personalize
                    || crate::insights::excluded(&st_snap, &eff_exe)
                    || (!commit.game && commit_is_sensitive(uia.as_ref(), &commit))
                {
                    continue;
                }
                #[cfg(feature = "native-onnx")]
                if let Some(backend) = native.as_mut() {
                    let _ = backend.commit(&commit.text);
                    continue;
                }
                let body = commit_json(&commit.text);
                let _ = http(port, "POST", "/commit", &body, Duration::from_millis(1000));
                continue;
            }
            let Some(job) = job else { continue };
            // Send only the newest request, typed in the control that still has the focus, and
            // never from a password field or an unverified/password-prompting terminal (browsers and
            // modern apps report it through UI Automation; when UI Automation cannot tell, nothing
            // is sent, except from a game's chat, which UI Automation never sees into).
            // A game answers UI Automation late or never, and has no password field in its chat:
            // asking it would hold every suggestion back.
            let uia_here = if job.game { None } else { uia.as_ref() };
            let current = {
                let s = lock(mu);
                s.wanted == job.key || (!s.hold.is_empty() && s.hold == job.key)
            } && ((job.from_ime && job.focus == 0) || focused_control().0 == job.focus);
            let password = !current || (!job.game && job_is_password(uia_here, &job, mu, cv));
            if password {
                {
                    let mut s = lock(mu);
                    remember_auto(&mut s, job.key.clone(), None);
                    s.latest = Some(Reply { key: job.key, windows: Vec::new(), caret: RECT::default() });
                }
                cv.notify_all();
                let window = popup();
                if !window.is_invalid() {
                    let _ = PostMessageW(Some(window), WM_SUGGEST_REPLY, WPARAM(0), LPARAM(0));
                }
                continue;
            }
            // Automatic mode: the syllable left as typed before the chunk, read together with it,
            // answered first so Space finds both.
            #[cfg(feature = "native-onnx")]
            if let Some(b) = native.as_mut() {
                for m in &job.extras {
                    let top = b
                        .suggest_elastic(&m.context, &m.raw, &m.raw, REQUEST_K)
                        .ok()
                        .and_then(|c| b.last_top().filter(|t| c.first() == Some(&t.text)))
                        .map(|t| AutoTop { text: t.text, margin: t.margin, pinned: t.pinned, history: t.history });
                    remember_auto(&mut lock(mu), m.key.clone(), top);
                }
            }
            let body = elastic_chunk_json(&job.context, &job.screen, &job.raw, REQUEST_K);
            #[cfg(feature = "native-onnx")]
            let native_result = native.as_mut().map(|b| b.suggest_elastic(&job.context, &job.screen, &job.raw, REQUEST_K));
            #[cfg(feature = "native-onnx")]
            let native_candidates = match native_result {
                Some(Ok(candidates)) => Some(candidates),
                Some(Err(e)) => {
                    record_load_error(Some(&format!("{e:#}")));
                    // Close the owning writer before the fallback server reads its history.
                    native = None;
                    BACKEND_MODE.store(2, Ordering::Release);
                    server_changed();
                    None
                }
                None => None,
            };
            #[cfg(feature = "native-onnx")]
            let top = native.as_ref().and_then(|b| b.last_top()).map(|t| AutoTop {
                text: t.text,
                margin: t.margin,
                pinned: t.pinned,
                history: t.history,
            });
            #[cfg(not(feature = "native-onnx"))]
            let native_candidates: Option<Vec<String>> = None;
            // The local server reports no scores: nothing is applied by itself through it.
            #[cfg(not(feature = "native-onnx"))]
            let top: Option<AutoTop> = None;
            // A local server answers in tens of milliseconds; never let a dead one pile up requests.
            let candidates = native_candidates.unwrap_or_else(|| http(port, "POST", "/chunk", &body, Duration::from_millis(1000))
                .filter(|(status, _)| *status == 200)
                .and_then(|(_, body)| parse_candidates(&body))
                .unwrap_or_default());
            // Keep the model's strings (history matches them); drop those that would look the same.
            let mut seen: Vec<String> = Vec::new();
            let windows: Vec<String> = SuggestRun::distinct(&candidates, candidates.len())
                .into_iter()
                .filter(|c| {
                    let shown = vimek_core::suggest::proper_case(c);
                    let new = !seen.contains(&shown);
                    seen.push(shown);
                    new
                })
                .take(REQUEST_K)
                .collect();
            let dpi = GetDpiForSystem() as i32;
            let caret = if windows.is_empty() {
                RECT::default()
            } else if job.from_ime {
                job.ime_caret
                    .or_else(crate::ime::server::latest_caret)
                    .unwrap_or_else(|| caret_rect(uia_here, dpi))
            } else {
                caret_rect(uia_here, dpi)
            };
            {
                let mut s = lock(mu);
                s.last_probe = Some((job.key.clone(), windows.is_empty()));
                // Only a rating of the candidate that would be shown first.
                let top = top.filter(|t| windows.first() == Some(&t.text));
                remember_auto(&mut s, job.key.clone(), top);
                s.latest = Some(Reply { key: job.key, windows, caret });
            }
            cv.notify_all();
            let window = popup();
            if !window.is_invalid() {
                let _ = PostMessageW(Some(window), WM_SUGGEST_REPLY, WPARAM(0), LPARAM(0));
            }
        }
    }
}

// ---------------------------------------------------------------- popup

struct Colors {
    background: u32,
    text: u32,
    number: u32,
    border: u32,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

fn colors() -> Colors {
    if crate::theme::is_dark() {
        Colors { background: rgb(32, 32, 36), text: rgb(236, 236, 240), number: rgb(110, 168, 254), border: rgb(80, 80, 88) }
    } else {
        Colors { background: rgb(255, 255, 255), text: rgb(24, 24, 28), number: rgb(37, 99, 235), border: rgb(196, 196, 204) }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Lays the items out left to right; returns the size needed. Draws when `draw`.
unsafe fn layout(dc: HDC, p: &Popup, draw: bool) -> (i32, i32) {
    let (pad, gap_number, gap_item) = (px(8, p.dpi), px(4, p.dpi), px(14, p.dpi));
    let c = colors();
    let (mut x, mut height) = (pad, 0);
    let vni = state::settings().method == vimek_core::InputMethod::Vni;
    for (i, item) in p.shown.iter().enumerate() {
        for (text, font, color, gap) in [
            (wide(&format!("{}{n}", if vni { "F" } else { "" }, n = i + 1)), p.number_font, c.number, gap_number),
            (wide(&vimek_core::suggest::proper_case(item)), p.text_font, c.text, if i + 1 < p.shown.len() || p.total_pages > 1 { gap_item } else { 0 }),
        ] {
            SelectObject(dc, font.into());
            let mut size = Default::default();
            let _ = GetTextExtentPoint32W(dc, &text, &mut size);
            if draw {
                SetTextColor(dc, windows::Win32::Foundation::COLORREF(color));
                let _ = TextOutW(dc, x, pad, &text);
            }
            x += size.cx + gap;
            height = height.max(size.cy);
        }
    }
    if p.total_pages > 1 {
        let badge = wide(&format!("{}/{} PgDn", p.page + 1, p.total_pages));
        SelectObject(dc, p.number_font.into());
        let mut size = Default::default();
        let _ = GetTextExtentPoint32W(dc, &badge, &mut size);
        if draw {
            SetTextColor(dc, windows::Win32::Foundation::COLORREF(c.number));
            let _ = TextOutW(dc, x, pad, &badge);
        }
        x += size.cx;
        height = height.max(size.cy);
    }
    (x + pad, height + 2 * pad)
}

unsafe extern "system" fn popup_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_SUGGEST_REPLY => {
            refresh();
            crate::hook::suggest_reply_arrived();
            LRESULT(0)
        }
        WM_SUGGEST_PAGE => {
            refresh_page();
            LRESULT(0)
        }
        WM_SUGGEST_MOVE => {
            if visible() {
                let caret = lock(&client().0).ime_live_caret;
                if let Some(caret) = caret {
                    show_near_caret(caret);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut ps);
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(window, &mut rc);
            let c = colors();
            let bg = CreateSolidBrush(windows::Win32::Foundation::COLORREF(c.background));
            FillRect(dc, &rc, bg);
            let _ = DeleteObject(bg.into());
            let border = CreateSolidBrush(windows::Win32::Foundation::COLORREF(c.border));
            FrameRect(dc, &rc, border);
            let _ = DeleteObject(border.into());
            SetBkMode(dc, TRANSPARENT);
            POPUP_STATE.with(|cell| {
                if let Ok(state) = cell.try_borrow() {
                    if let Some(p) = state.as_ref() {
                        layout(dc, p, true);
                    }
                }
            });
            let _ = EndPaint(window, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

unsafe fn show_near_caret(mut caret: RECT) {
    let window = popup();
    let size = POPUP_STATE.with(|cell| {
        let state = cell.borrow();
        let p = state.as_ref()?;
        let dc = GetDC(Some(window));
        let size = layout(dc, p, false);
        ReleaseDC(Some(window), dc);
        Some((size, p.dpi))
    });
    let Some(((w, h), dpi)) = size else { return };
    // Some toolkits report a caret only a few pixels tall: assume a line.
    if caret.bottom - caret.top < px(16, dpi) {
        caret.bottom = caret.top + px(24, dpi);
    }
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(MonitorFromRect(&caret, MONITOR_DEFAULTTONEAREST), &mut mi);
    let work = mi.rcWork;
    let mut x = caret.left;
    let mut y = caret.bottom + px(4, dpi);
    if y + h > work.bottom {
        y = caret.top - h - px(4, dpi);
    }
    if x + w > work.right {
        x = work.right - w;
    }
    x = x.max(work.left);
    let _ = SetWindowPos(window, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    let _ = InvalidateRect(Some(window), None, true);
}

fn page_slice(all: &[String], page: usize) -> (Vec<String>, usize, usize) {
    if all.is_empty() {
        return (Vec::new(), 0, 0);
    }
    let total = all.len().div_ceil(SHOWN);
    let p = page.min(total - 1);
    let start = p * SHOWN;
    let end = (start + SHOWN).min(all.len());
    (all[start..end].to_vec(), p, total)
}

fn refresh() {
    // In automatic mode the model's choice is applied on Space; there is no list to pick from.
    if state::settings().ai_auto_level > 0 {
        return;
    }
    let (reply, slice, page, total) = {
        let mut s = lock(&client().0);
        let Some(reply) = s.latest.clone() else { return };
        if reply.key != s.wanted || s.wanted.is_empty() {
            return; // a newer request is on its way or hidden
        }
        if !reply.windows.iter().any(|w| *w != s.wanted_window) {
            drop(s);
            hide();
            return;
        }
        if s.displayed_key != reply.key {
            crate::insights::suggestion_shown();
            s.requested_page = 0;
            s.displayed_page = 0;
        }
        s.displayed_key = reply.key.clone();
        s.displayed = reply.windows.clone();
        let (slice, p, total) = page_slice(&s.displayed, s.requested_page);
        s.requested_page = p;
        s.displayed_page = p;
        (reply, slice, p, total)
    };
    POPUP_STATE.with(|cell| {
        if let Some(p) = cell.borrow_mut().as_mut() {
            p.shown = slice;
            p.shown_key = reply.key;
            p.page = page;
            p.total_pages = total;
            p.caret = reply.caret;
        }
    });
    unsafe { show_near_caret(reply.caret) };
}

fn refresh_page() {
    let update = {
        let s = lock(&client().0);
        if s.wanted.is_empty() || s.displayed_key != s.wanted || s.displayed.is_empty() {
            None
        } else {
            let (slice, p, total) = page_slice(&s.displayed, s.requested_page);
            Some((s.displayed_key.clone(), slice, p, total))
        }
    };
    let Some((key, slice, page, total)) = update else { return };
    let caret = POPUP_STATE.with(|cell| {
        if let Some(p) = cell.borrow_mut().as_mut() {
            p.shown = slice;
            p.shown_key = key.clone();
            p.page = page;
            p.total_pages = total;
            return Some(p.caret);
        }
        None
    });
    let still_active = {
        let mut s = lock(&client().0);
        if s.displayed_key == key && s.wanted == key {
            s.displayed_page = page;
            true
        } else {
            false
        }
    };
    if !still_active {
        POPUP_STATE.with(|cell| {
            if let Some(p) = cell.borrow_mut().as_mut() {
                p.shown.clear();
                p.shown_key.clear();
                p.page = 0;
                p.total_pages = 0;
            }
        });
        return;
    }
    if let Some(caret) = caret {
        unsafe { show_near_caret(caret) };
    }
}

/// Creates the popup on the calling thread (the hook thread, which pumps messages).
pub fn init_popup() {
    // A new resident has not loaded the model yet: an error from an earlier run is stale.
    record_load_error(None);
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let screen = GetDC(None);
        let dpi = GetDeviceCaps(Some(screen), LOGPIXELSY);
        ReleaseDC(None, screen);
        let font = |size: i32, weight: u32| {
            CreateFontW(
                -(size * dpi / 72),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0 as u32,
                w!("Segoe UI"),
            )
        };
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("VimekSuggestPopup"),
            ..Default::default()
        };
        RegisterClassExW(&class);
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("VimekSuggestPopup"),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap_or_default();
        POPUP.store(window.0 as isize, Ordering::Release);
        POPUP_STATE.with(|cell| {
            *cell.borrow_mut() = Some(Popup {
                shown: Vec::new(),
                shown_key: String::new(),
                page: 0,
                total_pages: 0,
                caret: RECT::default(),
                text_font: font(11, FW_NORMAL.0),
                number_font: font(10, FW_SEMIBOLD.0),
                dpi,
            })
        });
    }
}

pub fn visible() -> bool {
    #[cfg(test)]
    if TEST_SHOWN.with(|s| s.borrow().is_some()) { return true; }
    let window = popup();
    !window.is_invalid()
        && unsafe { IsWindowVisible(window).as_bool() }
        && !lock(&client().0).displayed.is_empty()
}

fn candidates_for(wanted: &str, key: &str, displayed_key: &str, displayed: &[String]) -> Vec<String> {
    if key == wanted && key == displayed_key { displayed.to_vec() } else { Vec::new() }
}

/// Only allow a digit to choose a reply on the current page for the exact run on screen.
pub fn shown_for(run: &SuggestRun) -> Vec<String> {
    let key = run.request_key();
    #[cfg(test)]
    if let Some(shown) = TEST_SHOWN.with(|s| {
        let wanted = lock(&client().0).wanted.clone();
        s.borrow().as_ref().map(|(displayed_key, displayed, page)| {
            let all = candidates_for(&wanted, &key, displayed_key, displayed);
            page_slice(&all, *page).0
        })
    }) {
        return shown;
    }
    let s = lock(&client().0);
    let all = candidates_for(&s.wanted, &key, &s.displayed_key, &s.displayed);
    page_slice(&all, s.displayed_page).0
}

/// Overall top-1 candidate for the active run, used for fast margin adaptation when another item is chosen.
pub fn top_for(run: &SuggestRun) -> Option<String> {
    let key = run.request_key();
    #[cfg(test)]
    if let Some(top) = TEST_SHOWN.with(|s| {
        let wanted = lock(&client().0).wanted.clone();
        s.borrow().as_ref().map(|(displayed_key, displayed, _)| {
            candidates_for(&wanted, &key, displayed_key, displayed).into_iter().next()
        })
    }) {
        return top;
    }
    let s = lock(&client().0);
    candidates_for(&s.wanted, &key, &s.displayed_key, &s.displayed)
        .into_iter()
        .next()
}

/// True when the active run currently has more than one page of candidates (`> SHOWN`).
pub fn has_pages(run: &SuggestRun) -> bool {
    let key = run.request_key();
    #[cfg(test)]
    if let Some(multi) = TEST_SHOWN.with(|s| {
        let wanted = lock(&client().0).wanted.clone();
        s.borrow().as_ref().map(|(displayed_key, displayed, _)| {
            candidates_for(&wanted, &key, displayed_key, displayed).len() > SHOWN
        })
    }) {
        return multi;
    }
    let s = lock(&client().0);
    candidates_for(&s.wanted, &key, &s.displayed_key, &s.displayed).len() > SHOWN
}

/// Flip to the next (`forward = true`) or previous (`forward = false`) candidate page.
/// Returns `true` only when the active run has multiple pages (`> SHOWN`).
pub fn turn_page(run: &SuggestRun, forward: bool) -> bool {
    let key = run.request_key();
    #[cfg(test)]
    if let Some(turned) = TEST_SHOWN.with(|s| {
        let wanted = lock(&client().0).wanted.clone();
        let mut guard = s.borrow_mut();
        let Some((displayed_key, displayed, page)) = guard.as_mut() else {
            return None;
        };
        if key != wanted || key != *displayed_key || displayed.len() <= SHOWN {
            return Some(false);
        }
        let total = displayed.len().div_ceil(SHOWN);
        *page = if forward {
            (*page + 1) % total
        } else {
            (*page + total - 1) % total
        };
        Some(true)
    }) {
        return turned;
    }
    let window = popup();
    let inline = window.is_invalid()
        || unsafe { GetWindowThreadProcessId(window, None) == GetCurrentThreadId() };
    let turned = {
        let mut s = lock(&client().0);
        if key != s.wanted || key != s.displayed_key || s.displayed.len() <= SHOWN {
            false
        } else {
            let total = s.displayed.len().div_ceil(SHOWN);
            let next = if forward {
                (s.requested_page + 1) % total
            } else {
                (s.requested_page + total - 1) % total
            };
            s.requested_page = next;
            if window.is_invalid() {
                s.displayed_page = next;
            }
            true
        }
    };
    if turned && !window.is_invalid() {
        if inline {
            refresh_page();
        } else {
            unsafe {
                let _ = PostMessageW(Some(window), WM_SUGGEST_PAGE, WPARAM(0), LPARAM(0));
            }
        }
    }
    turned
}

pub fn hide() {
    #[cfg(test)]
    TEST_SHOWN.with(|s| *s.borrow_mut() = None);
    #[cfg(test)]
    TEST_EMPTY.with(|s| *s.borrow_mut() = None);
    {
        let mut s = lock(&client().0);
        s.wanted.clear();
        s.displayed_key.clear();
        s.displayed.clear();
        s.last_probe = None;
        s.requested_page = 0;
        s.displayed_page = 0;
        // A request held for automatic mode still runs after its chunk ended with Space.
        if !s.queued.as_ref().is_some_and(|q| !s.hold.is_empty() && q.key == s.hold) {
            s.queued = None;
        }
    }
    let window = popup();
    if !window.is_invalid() && unsafe { IsWindowVisible(window).as_bool() } {
        unsafe {
            let owner_tid = GetWindowThreadProcessId(window, None);
            if owner_tid == GetCurrentThreadId() {
                let _ = ShowWindow(window, SW_HIDE);
            } else {
                let _ = ShowWindowAsync(window, SW_HIDE);
            }
        }
    }
    POPUP_STATE.with(|cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            if let Some(p) = state.as_mut() {
                p.shown.clear();
                p.shown_key.clear();
                p.page = 0;
                p.total_pages = 0;
            }
        }
    });
}

#[cfg(test)]
thread_local! {
    static TEST_SHOWN: RefCell<Option<(String, Vec<String>, usize)>> = const { RefCell::new(None) };
    static TEST_EMPTY: RefCell<Option<String>> = const { RefCell::new(None) };
    static TEST_FEEDBACKS: RefCell<Vec<FeedbackKind>> = const { RefCell::new(Vec::new()) };
}

/// A displayed model reply without a native window or model, for hook contract tests.
#[cfg(test)]
pub(crate) fn test_show(run: &SuggestRun, candidates: &[&str]) {
    let key = run.request_key();
    lock(&client().0).wanted = key.clone();
    TEST_EMPTY.with(|s| *s.borrow_mut() = None);
    TEST_SHOWN.with(|s| *s.borrow_mut() = Some((key, candidates.iter().map(|s| (*s).to_string()).collect(), 0)));
}

#[cfg(test)]
pub(crate) fn test_empty(run: &SuggestRun) {
    let key = run.request_key();
    lock(&client().0).wanted = key.clone();
    TEST_SHOWN.with(|s| *s.borrow_mut() = None);
    TEST_EMPTY.with(|s| *s.borrow_mut() = Some(key));
}

#[cfg(test)]
thread_local! {
    /// Replies by request key, and whether the ones not listed are still pending.
    static TEST_AUTO: RefCell<(Vec<(String, Option<AutoTop>)>, bool)> = const { RefCell::new((Vec::new(), false)) };
}

/// The model's rating of `run`'s chunk as automatic mode sees it.
#[cfg(test)]
pub(crate) fn test_auto(run: &SuggestRun, top: Option<AutoTop>) {
    test_auto_arrives(&run.request_key(), top);
}

/// Ratings not given yet are still being worked out.
#[cfg(test)]
pub(crate) fn test_auto_pending() {
    TEST_AUTO.with(|a| a.borrow_mut().1 = true);
}

/// The rating for request `key` arrives.
#[cfg(test)]
pub(crate) fn test_auto_arrives(key: &str, top: Option<AutoTop>) {
    TEST_AUTO.with(|a| {
        let mut a = a.borrow_mut();
        a.0.retain(|(k, _)| k != key);
        a.0.push((key.to_string(), top));
    });
}

#[cfg(test)]
pub(crate) fn test_auto_clear() {
    TEST_AUTO.with(|a| *a.borrow_mut() = (Vec::new(), false));
}

#[cfg(test)]
pub(crate) fn take_test_feedbacks() -> Vec<FeedbackKind> {
    TEST_FEEDBACKS.with(|f| std::mem::take(&mut *f.borrow_mut()))
}

/// Latest popup or empty-miss signal for the active chunk, without blocking on the worker.
pub fn probe_for(run: &SuggestRun) -> Option<ProbeSignal> {
    let key = run.request_key();
    if visible() {
        if let Some(top) = top_for(run) {
            return Some(ProbeSignal::Shown(top));
        }
    }
    #[cfg(test)]
    if TEST_EMPTY.with(|s| s.borrow().as_deref() == Some(key.as_str())) {
        return Some(ProbeSignal::Empty);
    }
    let s = lock(&client().0);
    if s.wanted == key {
        if let Some((pkey, is_empty)) = &s.last_probe {
            if pkey == &key && *is_empty {
                return Some(ProbeSignal::Empty);
            }
        }
    }
    None
}

/// The run changed: ask for suggestions for its chunk, or hide.
pub fn changed(run: &SuggestRun, game: bool, exe: &str) {
    changed_inner(run, game, exe, None, false);
}

/// Suggestion request coming from the in-process TSF IME with optional screen caret rect.
pub fn changed_from_ime(run: &SuggestRun, game: bool, caret: Option<RECT>) {
    changed_inner(run, game, "", caret, true);
}

/// Repositions a visible suggestion popup immediately when the TSF IME reports a fresh caret rect.
pub fn update_caret(caret: RECT) {
    {
        let mut s = lock(&client().0);
        s.ime_live_caret = Some(caret);
    }
    let window = popup();
    if !window.is_invalid() && visible() {
        unsafe {
            let _ = PostMessageW(Some(window), WM_SUGGEST_MOVE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Like `changed`, also asking about `extras` (automatic mode's longer readings).
pub fn changed_merged(run: &SuggestRun, game: bool, exe: &str, extras: Vec<MergedJob>) {
    changed_inner_merged(run, game, exe, None, false, extras);
}

fn changed_inner(
    run: &SuggestRun,
    game: bool,
    exe: &str,
    ime_caret: Option<RECT>,
    from_ime: bool,
) {
    changed_inner_merged(run, game, exe, ime_caret, from_ime, Vec::new());
}

fn changed_inner_merged(
    run: &SuggestRun,
    game: bool,
    exe: &str,
    ime_caret: Option<RECT>,
    from_ime: bool,
    extras: Vec<MergedJob>,
) {
    if !run.ends_in_word() {
        hide();
        return;
    }
    let job = Job {
        key: run.request_key(),
        context: run.context(),
        screen: run.window(),
        raw: run.model_raw(),
        focus: focused_control().0,
        game,
        ime_caret,
        from_ime,
        exe: exe.to_string(),
        extras,
    };
    let (mu, cv) = client();
    let mut s = lock(mu);
    if job.key == s.wanted {
        return;
    }
    s.wanted = job.key.clone();
    s.wanted_window = job.screen.clone();
    s.queued = Some(job);
    if !s.worker {
        s.worker = true;
        std::thread::Builder::new().name("vimek-suggest".into()).spawn(worker_loop).ok();
    }
    cv.notify_all();
}

/// The model's answers for the chunk on screen and for `extras` (longer readings, answered
/// first), waiting at most `wait` for the chunk's. `Ready(None)` when no request for the chunk is
/// under way (nothing to wait for) or the model had no rating.
#[cfg(not(test))]
pub fn auto_wait(run: &SuggestRun, extras: &[&str], wait: Duration) -> (AutoReply, Vec<AutoReply>) {
    let key = run.request_key();
    let (mu, cv) = client();
    let deadline = Instant::now() + wait;
    let mut s = lock(mu);
    loop {
        let replies = |s: &Shared, settled: bool| -> Vec<AutoReply> {
            extras
                .iter()
                .map(|k| match recalled_auto(s, k) {
                    Some(top) => AutoReply::Ready(top),
                    None if settled => AutoReply::Ready(None),
                    None => AutoReply::Pending,
                })
                .collect()
        };
        if let Some(top) = recalled_auto(&s, &key) {
            return (AutoReply::Ready(top), replies(&s, true));
        }
        if s.wanted != key && s.hold != key {
            return (AutoReply::Ready(None), replies(&s, true));
        }
        let now = Instant::now();
        if now >= deadline {
            return (AutoReply::Pending, replies(&s, false));
        }
        s = cv.wait_timeout(s, deadline - now).unwrap_or_else(|e| e.into_inner()).0;
    }
}

#[cfg(test)]
pub fn auto_wait(run: &SuggestRun, extras: &[&str], _wait: Duration) -> (AutoReply, Vec<AutoReply>) {
    let lookup = |key: &str| {
        TEST_AUTO.with(|a| {
            let a = a.borrow();
            match a.0.iter().rev().find(|(k, _)| k == key) {
                Some((_, top)) => AutoReply::Ready(top.clone()),
                None if a.1 => AutoReply::Pending,
                None => AutoReply::Ready(None),
            }
        })
    };
    (lookup(&run.request_key()), extras.iter().map(|k| lookup(k)).collect())
}

/// The model's answer for the chunk on screen (`auto_wait` without extras).
pub fn auto_top(run: &SuggestRun, wait: Duration) -> AutoReply {
    auto_wait(run, &[], wait).0
}

/// The answer for a held request `key`, without waiting: `None` while it is still pending.
#[cfg(not(test))]
pub fn auto_ready(key: &str) -> Option<Option<AutoTop>> {
    recalled_auto(&lock(&client().0), key)
}

#[cfg(test)]
pub fn auto_ready(key: &str) -> Option<Option<AutoTop>> {
    TEST_AUTO.with(|a| a.borrow().0.iter().rev().find(|(k, _)| k == key).map(|(_, t)| t.clone()))
}

/// Keeps the request `key` running after its chunk ended with Space ("" releases it).
pub fn hold(key: &str) {
    lock(&client().0).hold = key.to_string();
}

/// Snapshot an explicit digit choice before the run is replaced. No network on the hook thread.
pub fn selected(run: &SuggestRun, candidate: &str) {
    selected_choice(run, candidate, None);
}

/// Snapshot an explicit digit choice together with the skipped top-1 candidate if different.
pub fn selected_choice(run: &SuggestRun, candidate: &str, rejected: Option<String>) {
    if candidate.is_empty() || run.model_raw().is_empty() {
        return;
    }
    let (mu, cv) = client();
    let mut s = lock(mu);
    if s.selections.len() >= 64 {
        s.selections.pop_front();
    }
    s.selections.push_back(Selection {
        context: run.context(),
        raw: run.model_raw(),
        candidate: candidate.into(),
        rejected: rejected.filter(|r| !r.is_empty() && r != candidate),
    });
    cv.notify_all();
}

/// Enqueue a retraction when Backspace reaches into a just-accepted suggestion within 10s.
pub fn retracted(
    context: &str,
    raw: &str,
    candidate: &str,
    game: bool,
    exe: &str,
    from_ime: bool,
) {
    if raw.is_empty() || candidate.is_empty() || !state::settings().ai_personalize {
        return;
    }
    let kind = FeedbackKind::Retract {
        context: context.to_string(),
        raw: raw.to_string(),
        candidate: candidate.to_string(),
    };
    #[cfg(test)]
    TEST_FEEDBACKS.with(|f| f.borrow_mut().push(kind.clone()));
    enqueue_feedback(kind, game, exe, from_ime);
}

/// Enqueue a manual Telex/VNI override, dismissed/empty miss, or undo-repair.
#[allow(clippy::too_many_arguments)]
pub fn overridden(
    context: &str,
    raw: &str,
    committed: &str,
    rejected: Option<&str>,
    reason: &str,
    game: bool,
    exe: &str,
    from_ime: bool,
) {
    if raw.is_empty() || committed.is_empty() || !state::settings().ai_personalize {
        return;
    }
    let kind = FeedbackKind::Override {
        context: context.to_string(),
        raw: raw.to_string(),
        committed: committed.to_string(),
        rejected: rejected
            .filter(|r| !r.is_empty() && *r != committed)
            .map(str::to_string),
        reason: reason.to_string(),
    };
    #[cfg(test)]
    TEST_FEEDBACKS.with(|f| f.borrow_mut().push(kind.clone()));
    enqueue_feedback(kind, game, exe, from_ime);
}

fn enqueue_feedback(kind: FeedbackKind, game: bool, exe: &str, from_ime: bool) {
    let focus = focused_control().0;
    let (mu, cv) = client();
    let mut s = lock(mu);
    if s.feedbacks.len() >= 64 {
        s.feedbacks.pop_front();
    }
    s.feedbacks.push_back(FeedbackJob {
        kind,
        focus,
        game,
        from_ime,
        exe: exe.to_string(),
    });
    if !s.worker {
        s.worker = true;
        std::thread::Builder::new()
            .name("vimek-suggest".into())
            .spawn(worker_loop)
            .ok();
    }
    cv.notify_all();
}

/// Enqueue a finished clause for lightweight local n-gram learning.
pub fn committed(text: &str, game: bool, exe: &str, from_ime: bool) {
    if text.trim().is_empty() || text.is_ascii() || !state::settings().ai_personalize {
        return;
    }
    let focus = focused_control().0;
    let (mu, cv) = client();
    let mut s = lock(mu);
    if s.commits.len() >= 32 {
        s.commits.pop_front();
    }
    s.commits.push_back(CommitJob {
        text: text.to_string(),
        focus,
        game,
        from_ime,
        exe: exe.to_string(),
    });
    if !s.worker {
        s.worker = true;
        std::thread::Builder::new()
            .name("vimek-suggest".into())
            .spawn(worker_loop)
            .ok();
    }
    cv.notify_all();
}

// ---------------------------------------------------------------- bundled server

/// The bundled server lives in a job that closes with VIMEK, so it never outlives it, even when
/// VIMEK is killed. One thread starts and stops it; settings changes only wake that thread.
mod server {
    use super::*;

    const RESTART: Duration = Duration::from_secs(30);

    #[derive(Default)]
    pub struct Server {
        pub stopping: bool,
        pub wake: bool,
        pub started: bool,
    }

    pub fn shared() -> &'static (Mutex<Server>, Condvar) {
        static SERVER: OnceLock<(Mutex<Server>, Condvar)> = OnceLock::new();
        SERVER.get_or_init(Default::default)
    }

    struct Child {
        job: HANDLE,
        process: Option<HANDLE>,
        last_start: Option<Instant>,
        port: u16,
    }

    fn exe_path() -> Option<std::path::PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let path = exe.parent()?.join("suggest").join("vimek-suggest.exe");
        path.exists().then_some(path)
    }

    fn running(child: &Child) -> bool {
        child.process.is_some_and(|p| unsafe { WaitForSingleObject(p, 0).0 == 0x102 }) // WAIT_TIMEOUT
    }

    fn stop(child: &mut Child) {
        if let Some(p) = child.process.take() {
            unsafe {
                let _ = TerminateProcess(p, 0);
                WaitForSingleObject(p, 2000);
                let _ = CloseHandle(p);
            }
        }
    }

    fn start(child: &mut Child, port: u16) {
        let Some(exe) = exe_path() else { return };
        unsafe {
            if child.job.is_invalid() {
                if let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) {
                    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                    let _ = SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        &limits as *const _ as *const _,
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    );
                    child.job = job;
                }
            }
            let exe_w: Vec<u16> = exe.as_os_str().encode_wide_z();
            let dir_w: Vec<u16> = exe.parent().unwrap().as_os_str().encode_wide_z();
            let mut cmd: Vec<u16> = format!("\"{}\" --port {port}", exe.display()).encode_utf16().chain([0]).collect();
            let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
            let mut pi = PROCESS_INFORMATION::default();
            child.last_start = Some(Instant::now());
            child.port = port;
            // Suspended until it is in the job, so not even its first instant runs outside it.
            if CreateProcessW(
                PCWSTR(exe_w.as_ptr()),
                Some(windows::core::PWSTR(cmd.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW | CREATE_SUSPENDED,
                None,
                PCWSTR(dir_w.as_ptr()),
                &si,
                &mut pi,
            )
            .is_err()
            {
                return;
            }
            if !child.job.is_invalid() {
                let _ = AssignProcessToJobObject(child.job, pi.hProcess);
            }
            ResumeThread(pi.hThread);
            let _ = CloseHandle(pi.hThread);
            child.process = Some(pi.hProcess);
        }
    }

    trait EncodeWideZ {
        fn encode_wide_z(&self) -> Vec<u16>;
    }
    impl EncodeWideZ for std::ffi::OsStr {
        fn encode_wide_z(&self) -> Vec<u16> {
            use std::os::windows::ffi::OsStrExt;
            self.encode_wide().chain([0]).collect()
        }
    }

    pub fn run() {
        let mut child = Child { job: HANDLE::default(), process: None, last_start: None, port: 0 };
        let (mu, cv) = shared();
        loop {
            {
                let s = lock(mu);
                let (mut s, _) = cv.wait_timeout_while(s, RESTART, |s| !s.stopping && !s.wake).unwrap_or_else(|e| e.into_inner());
                if s.stopping {
                    break;
                }
                s.wake = false;
            }
            let (enabled, port) = {
                let s = state::settings();
                (s.ai_suggest, s.ai_suggest_port)
            };
            if !enabled || BACKEND_MODE.load(Ordering::Acquire) != 2 {
                stop(&mut child);
                continue;
            }
            if running(&child) {
                if child.port == port {
                    continue;
                }
                stop(&mut child); // the port changed: start again on the new one
                child.last_start = None;
            }
            if let Some(p) = child.process.take() {
                // It exited: maybe the port was taken, maybe it crashed.
                unsafe {
                    let _ = CloseHandle(p);
                }
                if child.last_start.is_some_and(|t| t.elapsed() < RESTART) {
                    continue;
                }
            }
            if !server_answers(port) {
                start(&mut child, port);
            }
        }
        stop(&mut child);
        if !child.job.is_invalid() {
            unsafe {
                let _ = CloseHandle(child.job);
            }
        }
    }
}

/// Starts or stops the bundled server to match the settings. Never blocks.
pub fn server_changed() {
    let (mu, cv) = server::shared();
    let mut s = lock(mu);
    if !s.started {
        s.started = true;
        std::thread::Builder::new().name("vimek-suggest-server".into()).spawn(server::run).ok();
    }
    s.wake = true;
    cv.notify_all();
}

/// Stops the worker and the bundled server.
pub fn shutdown() {
    {
        let (mu, cv) = client();
        lock(mu).stopping = true;
        cv.notify_all();
    }
    let (mu, cv) = server::shared();
    let mut s = lock(mu);
    s.stopping = true;
    cv.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_levels_trade_reach_for_certainty() {
        let top = |margin: f64| AutoTop { text: "xin chào".into(), margin, pinned: false, history: 0.0 };
        assert!(!auto_applies(0, &top(50.0)));
        assert!(auto_applies(1, &top(0.6)));
        assert!(!auto_applies(5, &top(2.9)));
        assert!(auto_applies(5, &top(3.0)));
        assert!(!auto_applies(10, &top(7.9)));
        // Chosen before: needs less. Taken back before: never.
        assert!(auto_applies(5, &AutoTop { pinned: true, ..top(0.5) }));
        assert!(!auto_applies(1, &AutoTop { history: -1.0, ..top(50.0) }));
        assert!(!auto_applies(5, &AutoTop { text: " ".into(), ..top(50.0) }));
        // Rewriting the syllable before needs LOOK_BACK_EXTRA more.
        assert!(auto_applies(5, &top(3.5)));
        assert!(!auto_applies_with(5, &top(3.5), LOOK_BACK_EXTRA));
        assert!(auto_applies_with(5, &top(4.0), LOOK_BACK_EXTRA));
        assert!(!auto_applies_with(5, &top(3.5), REREAD_EXTRA));
    }

    fn native_test_dir(name: &str) -> std::path::PathBuf {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("vimek-{name}-{}-{nonce}", std::process::id()))
    }

    #[test]
    fn a_digit_cannot_choose_a_stale_reply() {
        let displayed = vec!["old candidate".into()];
        assert!(candidates_for("new-run", "new-run", "old-run", &displayed).is_empty());
        assert!(candidates_for("new-run", "old-run", "old-run", &displayed).is_empty());
        // A worker may have posted a new reply before its paint message is handled.
        // Selection stays tied to the popup the user actually saw.
        let current = vec!["tôi đi học".into()];
        assert_eq!(candidates_for("current", "current", "current", &current), current);
    }

    #[test]
    fn native_files_are_checked() {
        let dir = std::env::temp_dir().join(format!("vimek-native-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for f in NATIVE_FILES {
            let path = dir.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
        }
        assert_eq!(native_status_in(&dir), NativeStatus::Ready);
        std::fs::remove_file(dir.join("suggest/models/lm/lm.int8.onnx")).unwrap();
        assert_eq!(native_status_in(&dir), NativeStatus::Missing(vec!["suggest/models/lm/lm.int8.onnx".into()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_load_error_for_missing_dll() {
        let dll = native_test_dir("missing").join("onnxruntime.dll");
        assert!(!dll.exists());
        let error = runtime_load_error(&dll).expect("missing DLL must fail to load");
        assert!(error.starts_with("onnxruntime.dll: "), "{error}");
        assert!(!error.trim_start_matches("onnxruntime.dll: ").trim().is_empty());
    }

    #[test]
    fn runtime_load_error_for_plain_text_dll() {
        let dir = native_test_dir("invalid-dll");
        std::fs::create_dir_all(&dir).unwrap();
        let dll = dir.join("onnxruntime.dll");
        std::fs::write(&dll, b"This is plain text, not a DLL.").unwrap();
        let error = runtime_load_error(&dll);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(error.is_some(), "plain text must fail to load");
    }

    #[test]
    fn runtime_load_error_for_system_dll() {
        let root = std::env::var_os("SystemRoot").expect("Windows system root");
        let dll = std::path::PathBuf::from(root).join("System32").join("kernel32.dll");
        assert_eq!(runtime_load_error(&dll), None);
    }

    #[test]
    fn load_error_record_round_trip() {
        struct RestoreLocalAppData {
            previous: Option<std::ffi::OsString>,
            dir: std::path::PathBuf,
        }
        impl Drop for RestoreLocalAppData {
            fn drop(&mut self) {
                match &self.previous {
                    Some(value) => unsafe { std::env::set_var("LOCALAPPDATA", value) },
                    None => unsafe { std::env::remove_var("LOCALAPPDATA") },
                }
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }
        let restore = RestoreLocalAppData {
            previous: std::env::var_os("LOCALAPPDATA"),
            dir: native_test_dir("load-error"),
        };
        unsafe { std::env::set_var("LOCALAPPDATA", &restore.dir) };
        let path = restore.dir.join("VIMEK").join("suggest-load-error.txt");
        assert_eq!(load_error_path(), Some(path.clone()));
        record_load_error(Some("x"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x");
        record_load_error(None);
        assert!(!path.exists());
        record_load_error(None);
        assert!(!path.exists());
    }

    #[test]
    fn edit_classes() {
        for class in ["Edit", "RichEdit20W", "RICHEDIT50W", "WindowsForms10.EDIT.app.0.141b42a_r6_ad1", "TEdit"] {
            assert!(is_edit_class(class), "{class}");
        }
        for class in ["Button", "Static", "ListBox", "Scintilla", "EditorWindow"] {
            assert!(!is_edit_class(class), "{class}");
        }
    }

    #[test]
    fn chunked_bodies() {
        assert_eq!(dechunk(b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"), b"hello world");
        // A chunk boundary inside "ô" (C3 B4) must not break the character or panic.
        let body = b"2\r\nh\xC3\r\n2\r\n\xB4m\r\n0\r\n\r\n";
        assert_eq!(String::from_utf8(dechunk(body)).unwrap(), "hôm");
    }

    #[test]
    fn talks_to_a_local_server() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = "{\"candidates\":[\"hôm nay\"]}";
            write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            request
        });
        let (status, body) = http(port, "POST", "/chunk", "{}", Duration::from_secs(2)).unwrap();
        assert_eq!(status, 200);
        assert_eq!(parse_candidates(&body), Some(vec!["hôm nay".to_string()]));
        assert!(server.join().unwrap().starts_with("POST /chunk HTTP/1.1"));
    }

    #[test]
    fn cross_thread_shown_for_reads_shared_candidates_and_clears_on_hide() {
        let _serial = serial_client();
        struct RestoreShared;
        impl Drop for RestoreShared {
            fn drop(&mut self) {
                hide();
            }
        }
        let _guard = RestoreShared;
        let mut run = SuggestRun::new();
        run.append_str("xin");
        let key = run.request_key();
        {
            let mut s = lock(&client().0);
            s.wanted = key.clone();
            s.displayed_key = key;
            s.displayed = vec!["xin chào".into(), "xin lỗi".into()];
        }
        let cloned_key = run.request_key();
        let shown = std::thread::spawn(move || {
            let mut r = SuggestRun::new();
            r.append_str("xin");
            assert_eq!(r.request_key(), cloned_key);
            shown_for(&r)
        })
        .join()
        .unwrap();
        assert_eq!(shown, vec!["xin chào".to_string(), "xin lỗi".to_string()]);

        std::thread::spawn(hide).join().unwrap();
        assert!(shown_for(&run).is_empty());
    }

    // -----------------------------------------------------------------------
    // Independent multi-page candidate contract tests.
    // -----------------------------------------------------------------------

    /// The suggestion client (`wanted`) is process-wide: serialize tests that set it.
    fn serial_client() -> std::sync::MutexGuard<'static, ()> {
        crate::state::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn paging_run(keys: &str) -> SuggestRun {
        let mut run = SuggestRun::new();
        run.append_str(keys);
        run
    }

    fn numbered(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("ứng viên {i}")).collect()
    }

    fn show_numbered(run: &SuggestRun, n: usize) -> Vec<String> {
        let all = numbered(n);
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        test_show(run, &refs);
        all
    }

    #[test]
    fn page_slice_splits_into_pages_of_five() {
        let all = numbered(12);
        assert_eq!(page_slice(&[], 0), (Vec::new(), 0, 0));
        assert_eq!(page_slice(&all[..5], 0), (all[..5].to_vec(), 0, 1));
        assert_eq!(page_slice(&all, 0), (all[0..5].to_vec(), 0, 3));
        assert_eq!(page_slice(&all, 1), (all[5..10].to_vec(), 1, 3));
        assert_eq!(page_slice(&all, 2), (all[10..12].to_vec(), 2, 3));
        // A stale page index past the end clamps to the last page.
        assert_eq!(page_slice(&all, 9), (all[10..12].to_vec(), 2, 3));
        assert_eq!(page_slice(&all[..6], 1), (vec![all[5].clone()], 1, 2));
    }

    #[test]
    fn single_page_has_no_paging() {
        let _serial = serial_client();
        for n in [1usize, 3, 5] {
            let run = paging_run("pagingsingle");
            let all = show_numbered(&run, n);
            assert!(!has_pages(&run), "{n} candidates must fit one page");
            assert!(!turn_page(&run, true));
            assert!(!turn_page(&run, false));
            assert_eq!(shown_for(&run), all);
            assert_eq!(top_for(&run), Some(all[0].clone()));
            hide();
        }
    }

    #[test]
    fn multi_page_cycles_forward_and_backward_and_keeps_overall_top() {
        let _serial = serial_client();
        let run = paging_run("pagingmulti");
        let all = show_numbered(&run, 12);
        assert!(has_pages(&run));
        assert_eq!(shown_for(&run), all[0..5].to_vec());
        assert_eq!(top_for(&run), Some(all[0].clone()));

        assert!(turn_page(&run, true));
        assert_eq!(shown_for(&run), all[5..10].to_vec());
        assert_eq!(top_for(&run), Some(all[0].clone()), "top_for must stay the overall #1 on page 2");

        assert!(turn_page(&run, true));
        assert_eq!(shown_for(&run), all[10..12].to_vec());

        assert!(turn_page(&run, true), "forward on the last page wraps");
        assert_eq!(shown_for(&run), all[0..5].to_vec());

        assert!(turn_page(&run, false), "backward on the first page wraps");
        assert_eq!(shown_for(&run), all[10..12].to_vec());
        assert!(turn_page(&run, false));
        assert_eq!(shown_for(&run), all[5..10].to_vec());
        assert_eq!(top_for(&run), Some(all[0].clone()));
        assert!(has_pages(&run));
        hide();
    }

    #[test]
    fn six_candidates_make_exactly_two_pages() {
        let _serial = serial_client();
        let run = paging_run("pagingsix");
        let all = show_numbered(&run, 6);
        assert!(has_pages(&run));
        assert!(turn_page(&run, true));
        assert_eq!(shown_for(&run), vec![all[5].clone()]);
        assert!(turn_page(&run, true));
        assert_eq!(shown_for(&run), all[0..5].to_vec());
        hide();
    }

    #[test]
    fn paging_is_tied_to_the_displayed_run() {
        let _serial = serial_client();
        let shown_run = paging_run("pagingshown");
        let other_run = paging_run("pagingother");
        show_numbered(&shown_run, 12);
        assert!(!has_pages(&other_run));
        assert!(!turn_page(&other_run, true));
        assert!(!turn_page(&other_run, false));
        assert!(shown_for(&other_run).is_empty());
        assert_eq!(top_for(&other_run), None);
        hide();
    }

    #[test]
    fn hide_clears_pages() {
        let _serial = serial_client();
        let run = paging_run("paginghide");
        show_numbered(&run, 12);
        hide();
        assert!(!has_pages(&run));
        assert!(!turn_page(&run, true));
        assert!(shown_for(&run).is_empty());
        assert_eq!(top_for(&run), None);
    }
}
