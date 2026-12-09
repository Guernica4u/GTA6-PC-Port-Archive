//! The title's life cycle. A console title is never told it is closing:
//! quitting it or launching a new game first constrains it (its
//! constrained-change routines run), then suspends it (its suspend routines
//! run, and it has a second to save) and then ends the process. Closing the
//! title's window does the same here; a new launch then starts `victory`
//! again, which waits for this process to be gone.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_F12, VK_MENU, VK_RETURN, VK_SHIFT, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{self as wm, HMENU};
use windows_sys::core::{PCSTR, PCWSTR, w};

use crate::{HleModule, hle_export};

/// A suspend routine (`quiesced`) or a constrained-change routine
/// (`constrained`): both take a flag and the title's context.
type Routine = extern "system" fn(flag: u8, context: *mut c_void);

/// Registration id, routine and context.
type Registration = (usize, Routine, usize);

/// Each suspend routine.
static ROUTINES: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

/// Each constrained-change routine.
static CONSTRAINED: Mutex<Vec<Registration>> = Mutex::new(Vec::new());

fn routines() -> MutexGuard<'static, Vec<Registration>> {
    ROUTINES.lock().unwrap_or_else(|e| e.into_inner())
}

fn constrained() -> MutexGuard<'static, Vec<Registration>> {
    CONSTRAINED.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long the console lets suspend routines run before it ends the title.
const SUSPEND_DEADLINE: Duration = Duration::from_secs(1);

const ERROR_INVALID_PARAMETER: u32 = 87;

/// Adds `routine` to `list` and writes its registration id.
fn register(
    mut list: MutexGuard<'static, Vec<Registration>>,
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    let Some(routine) = routine else {
        return ERROR_INVALID_PARAMETER;
    };
    if registration.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    list.push((id, routine, context as usize));
    // SAFETY: checked non-null; the title passes room for its registration.
    unsafe { registration.write(id) };
    0
}

pub extern "system" fn RegisterAppStateChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    register(routines(), routine, context, registration)
}

pub extern "system" fn UnregisterAppStateChangeNotification(registration: usize) {
    routines().retain(|&(id, ..)| id != registration);
}

/// The host's own version never calls the routine (a desktop app is never
/// constrained), so a title waiting for it would never suspend.
pub extern "system" fn RegisterAppConstrainedChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    register(constrained(), routine, context, registration)
}

pub extern "system" fn UnregisterAppConstrainedChangeNotification(registration: usize) {
    constrained().retain(|&(id, ..)| id != registration);
}

/// The window procedure a title window had before ours.
const TITLE_PROC: PCWSTR = w!("victory.wndproc");

/// Set on a window the title made for its pictures (a top-level one of at
/// least 1280x720): only those get the runtime borderless toggle.
const PICTURE: PCWSTR = w!("victory.picture");

pub extern "system" fn CreateWindowExW(
    ex_style: u32,
    class: PCWSTR,
    name: PCWSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let picture = is_picture_window(parent, width, height);
    // A window made borderless at launch starts fullscreen: the first toggle
    // goes back to the windowed style and place it would have had.
    let windowed = windowed_start(
        borderless_window(parent, width, height),
        style,
        ex_style,
        || fit_windowed(parent, x, y, width, height),
    );
    let (ex_style, style) = borderless_style(parent, ex_style, style, width, height);
    let title = if picture { w!("Revictory") } else { name };
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExW(
            ex_style, class, title, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd, picture);
    if picture {
        super::theme::apply(hwnd);
        remember_start(windowed);
    }
    if parent.is_null() {
        apply_app_icon(hwnd);
    }
    hwnd
}

/// See [`CreateWindowExW`].
pub extern "system" fn CreateWindowExA(
    ex_style: u32,
    class: PCSTR,
    name: PCSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let picture = is_picture_window(parent, width, height);
    // A window made borderless at launch starts fullscreen: the first toggle
    // goes back to the windowed style and place it would have had.
    let windowed = windowed_start(
        borderless_window(parent, width, height),
        style,
        ex_style,
        || fit_windowed(parent, x, y, width, height),
    );
    let (ex_style, style) = borderless_style(parent, ex_style, style, width, height);
    let title = if picture {
        c"Revictory".as_ptr().cast()
    } else {
        name
    };
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style, class, title, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd, picture);
    if picture {
        super::theme::apply(hwnd);
        remember_start(windowed);
    }
    if parent.is_null() {
        apply_app_icon(hwnd);
    }
    hwnd
}

/// Applies the embedded application icon (resource ID 1 in `victory.exe`) to
/// a top-level game window. No-op in test binaries that do not link the icon.
fn apply_app_icon(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: loads the process's embedded icon resource (if present) and assigns it to `hwnd`.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        if module.is_null() {
            return;
        }
        let big = wm::LoadImageW(
            module,
            1 as PCWSTR,
            wm::IMAGE_ICON,
            wm::GetSystemMetrics(wm::SM_CXICON),
            wm::GetSystemMetrics(wm::SM_CYICON),
            wm::LR_DEFAULTCOLOR,
        );
        if !big.is_null() {
            wm::SendMessageW(hwnd, wm::WM_SETICON, wm::ICON_BIG as WPARAM, big as LPARAM);
        }
        let small = wm::LoadImageW(
            module,
            1 as PCWSTR,
            wm::IMAGE_ICON,
            wm::GetSystemMetrics(wm::SM_CXSMICON),
            wm::GetSystemMetrics(wm::SM_CYSMICON),
            wm::LR_DEFAULTCOLOR,
        );
        if !small.is_null() {
            wm::SendMessageW(hwnd, wm::WM_SETICON, wm::ICON_SMALL as WPARAM, small as LPARAM);
        }
    }
}

/// A console title sizes its window to its render target (
/// the title: 3840x2160 on a Series X), which can exceed the host's screen.
/// A top-level window larger than the work area is shrunk to fit, keeping
/// its proportions, and centred; what it shows is scaled to it (the swap
/// chain stretches). `VICTORY_WINDOW_MAX=WIDTHxHEIGHT` applies a smaller
/// limit without changing the title's render targets.
///
/// Borderless ([`borderless_window`]): the whole primary screen instead.
fn fit(parent: HWND, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    if borderless_window(parent, width, height)
        && let Some((width, height)) = primary_screen()
    {
        tracing::info!(width, height, "title window borderless over the primary screen (VICTORY_BORDERLESS)");
        return (0, 0, width, height);
    }
    fit_windowed(parent, x, y, width, height)
}

/// The primary screen's size, which a borderless window covers from (0, 0)
/// (the launch path in [`fit`] and the runtime toggle both use it).
fn primary_screen() -> Option<(i32, i32)> {
    // SAFETY: plain queries. The primary screen's top left is (0, 0).
    let screen = unsafe { (wm::GetSystemMetrics(wm::SM_CXSCREEN), wm::GetSystemMetrics(wm::SM_CYSCREEN)) };
    (screen.0 > 0 && screen.1 > 0).then_some(screen)
}

/// Where a windowed window goes: the title's, fitted to the work area and
/// centred ([`fit`] without the borderless screen).
fn fit_windowed(parent: HWND, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let mut area = RECT::default();
    // SAFETY: `area` receives the primary monitor's work area.
    let known =
        unsafe { wm::SystemParametersInfoW(wm::SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    let limit = window_limit();
    let fitted = fit_with_limit(&area, width, height, limit);
    if !parent.is_null() || known == 0 || fitted == (width, height) {
        return (x, y, width, height);
    }
    tracing::info!(width, height, to = ?fitted, ?limit, "title window fitted to the screen");
    let (w, h) = fitted;
    let left = area.left + (area.right - area.left - w) / 2;
    let top = area.top + (area.bottom - area.top - h) / 2;
    (left, top, w, h)
}

/// Whether a window the title makes becomes borderless over the primary
/// screen (`VICTORY_BORDERLESS=1`, [`victory_gpu::borderless`]): a top-level
/// one of at least 1280x720, the size of its pictures (3840x2160).
fn borderless_window(parent: HWND, width: i32, height: i32) -> bool {
    victory_gpu::borderless() && is_picture_window(parent, width, height)
}

fn is_picture_window(parent: HWND, width: i32, height: i32) -> bool {
    parent.is_null() && width >= 1280 && height >= 720
}

/// The title's styles, or for a borderless window ([`borderless_window`])
/// a popup without a frame (that can still be minimized and closed from the
/// taskbar).
fn borderless_style(parent: HWND, ex_style: u32, style: u32, width: i32, height: i32) -> (u32, u32) {
    if !borderless_window(parent, width, height) {
        return (ex_style, style);
    }
    popup_styles(ex_style, style)
}

/// The extended styles of a frame's edges, which a borderless popup drops and
/// a window gets back.
const EDGE_BITS: u32 =
    wm::WS_EX_DLGMODALFRAME | wm::WS_EX_WINDOWEDGE | wm::WS_EX_CLIENTEDGE | wm::WS_EX_STATICEDGE;

fn popup_styles(ex_style: u32, style: u32) -> (u32, u32) {
    let kept = style & (wm::WS_VISIBLE | wm::WS_CLIPCHILDREN | wm::WS_CLIPSIBLINGS);
    (
        popup_ex_style(ex_style),
        wm::WS_POPUP | wm::WS_SYSMENU | wm::WS_MINIMIZEBOX | kept,
    )
}

/// `ex_style` without the frame's edges: what a borderless popup keeps.
fn popup_ex_style(ex_style: u32) -> u32 {
    ex_style & !EDGE_BITS
}

fn parse_window_limit(value: &str) -> Option<(i32, i32)> {
    let (width, height) = value.trim().split_once(['x', 'X'])?;
    let (width, height) = (width.trim().parse().ok()?, height.trim().parse().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn window_limit() -> Option<(i32, i32)> {
    static LIMIT: std::sync::OnceLock<Option<(i32, i32)>> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        let value = std::env::var_os("VICTORY_WINDOW_MAX")?;
        let parsed = value.to_str().and_then(parse_window_limit);
        if parsed.is_none() {
            tracing::warn!(
                ?value,
                "ignoring invalid VICTORY_WINDOW_MAX; expected positive WIDTHxHEIGHT"
            );
        }
        parsed
    })
}

fn fit_with_limit(
    area: &RECT,
    width: i32,
    height: i32,
    limit: Option<(i32, i32)>,
) -> (i32, i32) {
    let Some((max_width, max_height)) = limit else {
        return fit_into(area, width, height);
    };
    let bounded = RECT {
        left: 0,
        top: 0,
        right: (area.right - area.left).min(max_width),
        bottom: (area.bottom - area.top).min(max_height),
    };
    fit_into(&bounded, width, height)
}

/// `width` x `height` scaled down to fit `area`, or unchanged if it fits
/// (or is `CW_USEDEFAULT`).
fn fit_into(area: &RECT, width: i32, height: i32) -> (i32, i32) {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 || aw <= 0 || ah <= 0 || (width <= aw && height <= ah) {
        return (width, height);
    }
    let scale = f64::min(
        f64::from(aw) / f64::from(width),
        f64::from(ah) / f64::from(height),
    );
    (
        (f64::from(width) * scale) as i32,
        (f64::from(height) * scale) as i32,
    )
}

/// The properties [`hook`] puts on a window, removed as the window goes.
const HOOK_PROPS: [PCWSTR; 2] = [TITLE_PROC, PICTURE];

/// Removes [`hook`]'s properties from `hwnd` as it is destroyed, so no stale
/// marker of ours is left on a window handle.
fn unhook(hwnd: HWND) {
    // SAFETY: properties this process set on a window of its own thread.
    unsafe {
        for prop in HOOK_PROPS {
            wm::RemovePropW(hwnd, prop);
        }
    }
}

/// Puts our procedure in front of the title's. `picture`: the window shows
/// the title's pictures and gets the runtime borderless toggle.
fn hook(hwnd: HWND, picture: bool) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: a window this thread just created. The title's procedure is
    // stored before ours can run.
    unsafe {
        let title = wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC);
        wm::SetPropW(hwnd, TITLE_PROC, title as *mut c_void);
        if picture {
            // A non-null marker; the value is never dereferenced.
            wm::SetPropW(hwnd, PICTURE, std::ptr::dangling_mut::<c_void>());
        }
        wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, window_proc as *const () as isize);
    }
    detach_ime(hwnd);
}

/// Detaches the Windows IME from `hwnd` so CJK input methods (Microsoft
/// Pinyin, Sogou, …) never pop up candidate boxes over the game or take the
/// keyboard from it. Opt out with `VICTORY_IME_DETACH=0`.
///
/// Ported from gamingwithhomie/larp #263 (GPL-3.0-or-later).
fn detach_ime(hwnd: HWND) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let enabled = *ENABLED.get_or_init(|| {
        ime_detach_wanted(std::env::var("VICTORY_IME_DETACH").ok().as_deref())
    });
    if !enabled || hwnd.is_null() {
        return;
    }
    #[link(name = "imm32")]
    unsafe extern "system" {
        fn ImmAssociateContextEx(hwnd: HWND, himc: *mut c_void, flags: u32) -> i32;
    }
    // SAFETY: `hwnd` is a valid window handle on this thread; a null HIMC
    // with flags 0 detaches the IME from this window only.
    unsafe {
        let _ = ImmAssociateContextEx(hwnd, std::ptr::null_mut(), 0);
    }
}

/// Whether the switch asks for the IME detach: on unless `VICTORY_IME_DETACH`
/// is `0`.
fn ime_detach_wanted(value: Option<&str>) -> bool {
    value.map(str::trim) != Some("0")
}

/// The runtime borderless toggle's key. F11 is the diagnostics builds'
/// single-frame recorder and unmodified F12 is the screenshot's
/// (`victory_gpu::screenshot`), so the toggle moved to Shift+F12; `F12` still
/// names the toggle in `VICTORY_BORDERLESS_KEY` if that is set explicitly.
const DEFAULT_BORDERLESS_KEY: Hotkey = Hotkey {
    vk: VK_F12,
    alt: false,
    ctrl: false,
    shift: true,
};

/// A virtual key and the modifiers that must be down with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hotkey {
    vk: u16,
    alt: bool,
    ctrl: bool,
    shift: bool,
}

impl std::fmt::Display for Hotkey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (down, name) in [(self.alt, "Alt"), (self.ctrl, "Ctrl"), (self.shift, "Shift")] {
            if down {
                f.write_str(name)?;
                f.write_str("+")?;
            }
        }
        f.write_str(&key_name(self.vk))
    }
}

/// A key's name for the log (`F12`, `Enter`, `Space`, else its number).
fn key_name(vk: u16) -> String {
    match vk {
        VK_RETURN => "Enter".to_owned(),
        VK_SPACE => "Space".to_owned(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        _ => format!("0x{vk:02X}"),
    }
}

/// Whether a key message is the screenshot's: an unmodified F12 a fresh press
/// (`repeat`: held down). The borderless toggle's default is Shift+F12, so
/// the two never fire on one press.
fn screenshot_key(vk: u16, repeat: bool, alt: bool, ctrl: bool, shift: bool) -> bool {
    vk == VK_F12 && !repeat && !alt && !ctrl && !shift
}

/// What `VICTORY_BORDERLESS_KEY` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeySpec {
    /// The toggle is disabled.
    Off,
    Key(Hotkey),
    /// Not a key specification at all.
    Invalid,
}

/// The runtime borderless toggle's key: `VICTORY_BORDERLESS_KEY`, read once,
/// else [`DEFAULT_BORDERLESS_KEY`]; `off` disables it; a bad value warns and
/// keeps the default.
fn borderless_key() -> Option<Hotkey> {
    static CONFIGURED: std::sync::OnceLock<Option<Hotkey>> = std::sync::OnceLock::new();
    *CONFIGURED.get_or_init(|| {
        let Some(value) = std::env::var_os("VICTORY_BORDERLESS_KEY") else {
            return Some(DEFAULT_BORDERLESS_KEY);
        };
        let value = value.to_str().unwrap_or_default().trim().to_owned();
        if value.is_empty() {
            return Some(DEFAULT_BORDERLESS_KEY);
        }
        match parse_hotkey(&value) {
            KeySpec::Key(key) => Some(key),
            KeySpec::Off => None,
            KeySpec::Invalid => {
                tracing::warn!(
                    value,
                    "ignoring VICTORY_BORDERLESS_KEY; expected a key (f1..f24, enter, space) with optional \
                     alt/ctrl/shift, or off"
                );
                Some(DEFAULT_BORDERLESS_KEY)
            }
        }
    })
}

/// Parses `f12`, `alt+enter`, `ctrl+shift+f9`, `off`, ...
fn parse_hotkey(spec: &str) -> KeySpec {
    let spec = spec.trim().to_ascii_lowercase();
    if matches!(spec.as_str(), "off" | "none" | "0" | "false" | "disabled") {
        return KeySpec::Off;
    }
    let parts: Vec<&str> = spec.split('+').map(str::trim).collect();
    let Some((key, modifiers)) = parts.split_last().filter(|(key, _)| !key.is_empty()) else {
        return KeySpec::Invalid;
    };
    let mut hotkey = Hotkey {
        vk: 0,
        alt: false,
        ctrl: false,
        shift: false,
    };
    for modifier in modifiers {
        match *modifier {
            "alt" => hotkey.alt = true,
            "ctrl" | "control" => hotkey.ctrl = true,
            "shift" => hotkey.shift = true,
            _ => return KeySpec::Invalid,
        }
    }
    hotkey.vk = if *key == "enter" || *key == "return" {
        VK_RETURN
    } else if *key == "space" {
        VK_SPACE
    } else {
        let Some(number) = key.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) else {
            return KeySpec::Invalid;
        };
        if !(1..=24).contains(&number) {
            return KeySpec::Invalid;
        }
        0x70 + (number - 1)
    };
    KeySpec::Key(hotkey)
}

/// Whether `hotkey` is exactly the key pressed (the modifiers that are down
/// must be the ones it asks for, and no others).
fn hotkey_matches(hotkey: Hotkey, vk: u16, alt: bool, ctrl: bool, shift: bool) -> bool {
    hotkey.vk == vk && hotkey.alt == alt && hotkey.ctrl == ctrl && hotkey.shift == shift
}

/// Whether `vk` is down now.
fn key_down(vk: u16) -> bool {
    // SAFETY: a plain key-state query.
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(i32::from(vk)) < 0 }
}

/// Whether `hwnd` is a window the runtime borderless toggle applies to.
fn is_toggleable_window(hwnd: HWND) -> bool {
    // SAFETY: a plain property query on a window this thread owns.
    unsafe { !wm::GetPropW(hwnd, PICTURE).is_null() }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // The overlay's keys (F1 menu, F3 HUD) and, while its menu is open, the
    // keyboard and the mouse: the title sees none of them then.
    #[cfg(windows)]
    if let Some(answer) = victory_gpu::overlay::input::message(hwnd as isize, message, wparam, lparam) {
        return answer;
    }
    // In-world phone YouTube app: F7 quick-toggle when phone is up, and full
    // keyboard/mouse forwarding while YouTube is open.
    #[cfg(windows)]
    if let Some(answer) = phone_youtube_message(hwnd, message, wparam, lparam) {
        return answer;
    }
    // F12 saves a screenshot of the next presented frame (the full-size one,
    // as the player sees it) to `screenshots\` beside the executable
    // (`VICTORY_SCREENSHOT=0` turns the key off, `VICTORY_SCREENSHOT_DIR`
    // moves the folder); HDR10 is refused with a note. Taken before the
    // borderless toggle, whose default is Shift+F12.
    #[cfg(windows)]
    if message == wm::WM_KEYDOWN
        && is_toggleable_window(hwnd)
        && screenshot_key(
            wparam as u16,
            lparam & (1 << 30) != 0,
            key_down(VK_MENU),
            key_down(VK_CONTROL),
            key_down(VK_SHIFT),
        )
        && victory_gpu::screenshot::request()
    {
        return 0;
    }
    // Numpad 1-9 tags the current moment with a problem category for the
    // report: the player points at what is wrong while it is visible.
    #[cfg(windows)]
    if message == wm::WM_KEYDOWN
        && is_toggleable_window(hwnd)
        && lparam & (1 << 30) == 0
        && !key_down(VK_MENU)
        && !key_down(VK_CONTROL)
        && victory_gpu::problem::numpad(wparam as u16)
    {
        return 0;
    }
    // The KB+M layer's Raw Input sink (`VICTORY_KBM_GTA=1`): bank device
    // counts for the mouse-look poll. No-op until the sink registered, and
    // the message still goes to the title's procedure below.
    #[cfg(windows)]
    if message == wm::WM_INPUT {
        super::gameinput::raw_mouse_input(lparam);
    }
    // The world map's mouse (`VICTORY_MAP_MOUSE=1`): the map's cursor follows
    // the pointer, clicks drop or pick a waypoint, drags pan and the wheel
    // zooms. The title still gets every message.
    #[cfg(windows)]
    if matches!(
        message,
        wm::WM_MOUSEMOVE
            | wm::WM_LBUTTONDOWN
            | wm::WM_LBUTTONUP
            | wm::WM_RBUTTONDOWN
            | wm::WM_RBUTTONUP
            | wm::WM_MBUTTONDOWN
            | wm::WM_MBUTTONUP
            | wm::WM_XBUTTONDOWN
            | wm::WM_XBUTTONUP
            | wm::WM_MOUSEWHEEL
    ) {
        crate::mapmouse::on_message(hwnd, message, wparam, lparam);
    }
    // No button-up messages are coming once the window loses the focus.
    #[cfg(windows)]
    if message == wm::WM_KILLFOCUS || (message == wm::WM_ACTIVATE && (wparam & 0xffff) == 0) {
        crate::mapmouse::on_focus_lost();
    }
    // The mouse wheel: one notch is one press of the `WheelUp` / `WheelDown`
    // key a binding can name (`gameinput::wheel_moved`, #689). The title still
    // gets the message.
    #[cfg(windows)]
    if message == wm::WM_MOUSEWHEEL {
        super::gameinput::wheel_moved(((wparam >> 16) as u16) as i16);
    }
    // A CJK input method may re-attach itself whenever the window is focused;
    // detach it again (a no-op unless `VICTORY_IME_DETACH=0`).
    if message == wm::WM_SETFOCUS {
        detach_ime(hwnd);
    }
    // The runtime borderless toggle (F12 by default, `VICTORY_BORDERLESS_KEY`):
    // handled here so the title never sees the key, and only on the window
    // that shows the pictures. Repeats are ignored; the key-up goes with it.
    if let Some(binding) = borderless_key() {
        let down = matches!(message, wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN);
        let up = matches!(message, wm::WM_KEYUP | wm::WM_SYSKEYUP);
        // Keyboard messages carry the virtual key in `wparam`.
        let vk = wparam as u16;
        if (down || up) && is_toggleable_window(hwnd) && vk == binding.vk {
            static CONSUMED: AtomicBool = AtomicBool::new(false);
            if down {
                let alt = message == wm::WM_SYSKEYDOWN || key_down(VK_MENU);
                if hotkey_matches(binding, vk, alt, key_down(VK_CONTROL), key_down(VK_SHIFT)) {
                    CONSUMED.store(true, Ordering::Relaxed);
                    if lparam & (1 << 30) == 0 {
                        toggle_borderless(hwnd);
                    }
                    return 0;
                }
            } else if CONSUMED.swap(false, Ordering::Relaxed) {
                return 0;
            }
        }
    }
    // A user close (close button, Alt+F4, window or taskbar menu); a
    // console title never sees one, nor a WM_CLOSE from it.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_CLOSE as usize {
        end_title("window closed", Box::new(|| {}));
        return 0;
    }
    // Alt or F10 puts a window into menu mode: the system runs a modal menu
    // loop on the thread that owns the window, which is the title's. The
    // title then stops (no frames, no input) until a key ends the loop, and
    // nothing shows it, since the window has no menu bar;
    // the title aborts itself about half a minute later. A console has no window
    // menu. The mouse still opens it from the title bar.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_KEYMENU as usize {
        return 0;
    }
    // Moving the mouse (>= 4 px from the last position, so synthetic focus
    // WM_MOUSEMOVE messages are ignored) or clicking restores the cursor after
    // controller input auto-hid it.
    if matches!(
        message,
        wm::WM_MOUSEMOVE
            | wm::WM_LBUTTONDOWN
            | wm::WM_RBUTTONDOWN
            | wm::WM_MBUTTONDOWN
            | wm::WM_XBUTTONDOWN
            | wm::WM_MOUSEWHEEL
    ) {
        let moved = if message == wm::WM_MOUSEMOVE {
            use std::sync::atomic::AtomicI32;
            static LAST_X: AtomicI32 = AtomicI32::new(i32::MIN);
            static LAST_Y: AtomicI32 = AtomicI32::new(i32::MIN);
            let x = (lparam as i16) as i32;
            let y = ((lparam >> 16) as i16) as i32;
            let px = LAST_X.load(Ordering::Relaxed);
            let py = LAST_Y.load(Ordering::Relaxed);
            if px == i32::MIN {
                LAST_X.store(x, Ordering::Relaxed);
                LAST_Y.store(y, Ordering::Relaxed);
                false
            } else if (x - px).abs() >= 4 || (y - py).abs() >= 4 {
                LAST_X.store(x, Ordering::Relaxed);
                LAST_Y.store(y, Ordering::Relaxed);
                true
            } else {
                false
            }
        } else {
            true
        };
        if moved && super::gameinput::note_mouse_activity() {
            let set_lparam = (wm::HTCLIENT as isize) | ((wm::WM_MOUSEMOVE as isize) << 16);
            // SAFETY: asynchronous post to our own window on its UI thread.
            unsafe {
                let _ = wm::PostMessageW(hwnd, wm::WM_SETCURSOR, hwnd as usize, set_lparam);
            }
        }
    }
    // Auto-hide the Windows cursor inside the game window's client area while
    // GTA mouse-look lock (`~` / `F2`), Free-Cam mouse aim, physical
    // controller usage or the menu's "Hide cursor" is active, and restore it
    // immediately when released.
    if message == wm::WM_SETCURSOR && (lparam as u32 & 0xFFFF) == wm::HTCLIENT {
        static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);
        if (super::gameinput::cursor_locked() || victory_gpu::overlay::hide_cursor())
            && !victory_gpu::phone_screen::is_capturing_input()
        {
            CURSOR_HIDDEN.store(true, Ordering::Relaxed);
            // SAFETY: hides the cursor only inside our client area on the UI thread.
            unsafe { wm::SetCursor(std::ptr::null_mut()) };
            return 1;
        }
        if CURSOR_HIDDEN.swap(false, Ordering::Relaxed) {
            // SAFETY: let the title's procedure restore its cursor first; if it
            // leaves none set, fall back to the standard arrow.
            let res = unsafe {
                let title = wm::GetPropW(hwnd, TITLE_PROC);
                let title = std::mem::transmute::<*mut c_void, wm::WNDPROC>(title);
                wm::CallWindowProcW(title, hwnd, message, wparam, lparam)
            };
            // SAFETY: runs on this window's UI thread; restores the standard
            // arrow cursor if the title's window procedure left none set.
            unsafe {
                if wm::GetCursor().is_null() {
                    let arrow = wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW);
                    wm::SetCursor(arrow);
                }
            }
            return res;
        }
    }
    // SAFETY: the procedure `hook` stored, called the way the system would.
    unsafe {
        let title = wm::GetPropW(hwnd, TITLE_PROC);
        if message == wm::WM_NCDESTROY {
            unhook(hwnd);
        }
        let title = std::mem::transmute::<*mut c_void, wm::WNDPROC>(title);
        wm::CallWindowProcW(title, hwnd, message, wparam, lparam)
    }
}

/// Returns `(left, top, width, height)` of the monitor nearest to `hwnd`
/// (falling back to the primary screen so multi-monitor windows stay on their
/// own display when toggled to borderless fullscreen).
fn monitor_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONEAREST, MonitorFromWindow,
    };
    // SAFETY: plain read-only monitor query on a live HWND.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if !monitor.is_null() {
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) != 0 {
                let r = info.rcMonitor;
                let w = r.right - r.left;
                let h = r.bottom - r.top;
                if w > 0 && h > 0 {
                    return Some((r.left, r.top, w, h));
                }
            }
        }
    }
    primary_screen().map(|(w, h)| (0, 0, w, h))
}

/// Borderless fullscreen over the window's current monitor, or back to the
/// windowed style and placement, frame edges included.
fn toggle_borderless(hwnd: HWND) {
    let mut state = BORDERLESS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((left, top, width, height)) = monitor_rect(hwnd) else {
        return;
    };
    // SAFETY: `hwnd` is the title's picture window, on the thread that owns
    // it; the structures are sized as the calls require.
    unsafe {
        let style = wm::GetWindowLongW(hwnd, wm::GWL_STYLE) as u32;
        let ex_style = wm::GetWindowLongW(hwnd, wm::GWL_EXSTYLE) as u32;
        let mut placement: wm::WINDOWPLACEMENT = std::mem::zeroed();
        placement.length = std::mem::size_of::<wm::WINDOWPLACEMENT>() as u32;
        if wm::GetWindowPlacement(hwnd, &mut placement) == 0 {
            return;
        }
        let Some(toggle) = state.press(Saved {
            style,
            ex_style,
            placement,
        }) else {
            return;
        };
        match toggle {
            Toggle::Fullscreen => {
                let (full_ex_style, full_style) = popup_styles(ex_style, style);
                wm::SetWindowLongW(hwnd, wm::GWL_STYLE, full_style as i32);
                wm::SetWindowLongW(hwnd, wm::GWL_EXSTYLE, full_ex_style as i32);
                wm::SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    left,
                    top,
                    width,
                    height,
                    wm::SWP_NOOWNERZORDER | wm::SWP_FRAMECHANGED,
                );
                victory_gpu::set_borderless(true);
                tracing::info!(
                    left,
                    top,
                    width,
                    height,
                    "borderless: fullscreen ({} toggles it back)",
                    borderless_key().map_or("VICTORY_BORDERLESS_KEY=off".to_owned(), |key| key.to_string())
                );
            }
            Toggle::Windowed(saved) => {
                // Preserve current visibility if the window was created hidden and shown later.
                let restored_style = saved.style | (style & wm::WS_VISIBLE);
                wm::SetWindowLongW(hwnd, wm::GWL_STYLE, restored_style as i32);
                wm::SetWindowLongW(hwnd, wm::GWL_EXSTYLE, saved.ex_style as i32);
                wm::SetWindowPlacement(hwnd, &saved.placement);
                wm::SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    wm::SWP_NOMOVE
                        | wm::SWP_NOSIZE
                        | wm::SWP_NOZORDER
                        | wm::SWP_NOOWNERZORDER
                        | wm::SWP_FRAMECHANGED,
                );
                super::theme::apply(hwnd);
                victory_gpu::set_borderless(false);
                tracing::info!("borderless: windowed");
            }
        }
    }
}

/// The window's style and placement before borderless fullscreen.
struct Saved {
    style: u32,
    ex_style: u32,
    placement: wm::WINDOWPLACEMENT,
}

impl Saved {
    /// The windowed style and place a window made borderless at launch would
    /// have had: the title's own style (not the popup one) at the place
    /// [`fit_windowed`] gives it.
    fn windowed(style: u32, ex_style: u32, (x, y, width, height): (i32, i32, i32, i32)) -> Saved {
        let w = width.max(640);
        let h = height.max(360);
        let (x, y) = if x == wm::CW_USEDEFAULT || y == wm::CW_USEDEFAULT {
            primary_screen()
                .map(|(sw, sh)| (((sw - w) / 2).max(0), ((sh - h) / 2).max(0)))
                .unwrap_or((64, 64))
        } else {
            (x, y)
        };
        Saved {
            style,
            ex_style,
            placement: wm::WINDOWPLACEMENT {
                length: std::mem::size_of::<wm::WINDOWPLACEMENT>() as u32,
                flags: 0,
                showCmd: wm::SW_SHOWNORMAL as u32,
                ptMinPosition: POINT { x: 0, y: 0 },
                ptMaxPosition: POINT { x: 0, y: 0 },
                rcNormalPosition: RECT {
                    left: x,
                    top: y,
                    right: x.saturating_add(w),
                    bottom: y.saturating_add(h),
                },
            },
        }
    }
}

/// The windowed style and place to remember for a window that starts
/// borderless (`None`: it starts windowed, so the first toggle goes
/// fullscreen); `place` is asked only then.
fn windowed_start(
    borderless: bool,
    style: u32,
    ex_style: u32,
    place: impl FnOnce() -> (i32, i32, i32, i32),
) -> Option<Saved> {
    borderless.then(|| Saved::windowed(style, ex_style, place()))
}

/// Which way the title's picture window is shown, as the runtime toggle sees
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowMode {
    Windowed,
    Borderless,
}

impl WindowMode {
    /// The mode a toggle asks for.
    fn other(self) -> Self {
        match self {
            Self::Windowed => Self::Borderless,
            Self::Borderless => Self::Windowed,
        }
    }
}

/// What one press of the toggle key does.
enum Toggle {
    /// A windowed window goes borderless over the primary screen.
    Fullscreen,
    /// A borderless window goes back to this saved style and place.
    Windowed(Saved),
}

/// The runtime borderless state machine: the windowed style and place a
/// borderless window goes back to (`None` while the window is windowed).
#[derive(Default)]
struct ToggleState {
    saved: Option<Saved>,
}

impl ToggleState {
    /// The mode the window is in.
    fn mode(&self) -> WindowMode {
        match self.saved {
            Some(_) => WindowMode::Borderless,
            None => WindowMode::Windowed,
        }
    }

    /// One key press: the window switches to the other mode.
    fn press(&mut self, windowed: Saved) -> Option<Toggle> {
        let asked = self.mode().other();
        self.request(asked, windowed)
    }

    /// Asks for `asked`. `None` when the window is already in that mode: the
    /// press is ignored and the saved windowed state is left untouched.
    fn request(&mut self, asked: WindowMode, windowed: Saved) -> Option<Toggle> {
        if asked == self.mode() {
            return None;
        }
        match asked {
            WindowMode::Borderless => {
                self.saved = Some(windowed);
                Some(Toggle::Fullscreen)
            }
            WindowMode::Windowed => self.saved.take().map(Toggle::Windowed),
        }
    }
}

/// The window's style and place before borderless fullscreen: `None` while
/// the window is windowed (a toggle makes it fullscreen), `Some` while it is
/// fullscreen (a toggle goes back). A window made borderless at launch starts
/// with the windowed style and place it would have had.
static BORDERLESS: Mutex<ToggleState> = Mutex::new(ToggleState { saved: None });

/// Records where a picture window starts: windowed (`None`), or borderless
/// fullscreen with the windowed style and place the first toggle goes back
/// to (`Some`).
fn remember_start(saved: Option<Saved>) {
    *BORDERLESS.lock().unwrap_or_else(|e| e.into_inner()) = ToggleState { saved };
}

/// Handles F7 quick-toggle and forwards mouse/keyboard input to the embedded
/// WebView2 YouTube phone app while it is open.
#[cfg(windows)]
fn phone_youtube_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    use victory_gpu::phone_screen::{self, PhoneInput};
    const VK_F7: usize = 0x76;
    const VK_ESCAPE: usize = 0x1B;

    if message == wm::WM_KEYDOWN
        && wparam == VK_F7
        && (lparam & (1 << 30)) == 0
        && phone_screen::feature_enabled()
    {
        phone_screen::toggle_youtube_via_f7("wm_keydown");
        return Some(0);
    }
    if !phone_screen::is_capturing_input() {
        return None;
    }

    let norm_xy = |lp: LPARAM| -> (f32, f32) {
        let mut rect = windows_sys::Win32::Foundation::RECT::default();
        // SAFETY: plain client-rect query of our window.
        unsafe { wm::GetClientRect(hwnd, &mut rect) };
        let w = (rect.right - rect.left).max(1) as f32;
        let h = (rect.bottom - rect.top).max(1) as f32;
        let x = (lp as u16 as i16) as f32;
        let y = ((lp >> 16) as u16 as i16) as f32;
        ((x / w).clamp(0.0, 1.0), (y / h).clamp(0.0, 1.0))
    };

    match message {
        wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN => {
            if wparam == VK_ESCAPE {
                phone_screen::set_youtube_open(false);
                return Some(0);
            }
            phone_screen::push_input(PhoneInput::Key {
                vk: wparam as u16,
                down: true,
            });
            Some(0)
        }
        wm::WM_KEYUP | wm::WM_SYSKEYUP => {
            phone_screen::push_input(PhoneInput::Key {
                vk: wparam as u16,
                down: false,
            });
            Some(0)
        }
        wm::WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam as u32)
                && !ch.is_control()
            {
                phone_screen::push_input(PhoneInput::Char(ch));
            }
            Some(0)
        }
        wm::WM_MOUSEMOVE => {
            use std::sync::atomic::AtomicU32;
            static LAST_MOUSE_PX: AtomicU32 = AtomicU32::new(u32::MAX);
            let px = (lparam as u16 as i16) as i32;
            let py = ((lparam >> 16) as u16 as i16) as i32;
            let packed = ((px as u16 as u32) << 16) | (py as u16 as u32);
            let prev = LAST_MOUSE_PX.swap(packed, Ordering::Relaxed);
            if prev != u32::MAX {
                let prev_x = (prev >> 16) as u16 as i16 as i32;
                let prev_y = (prev & 0xffff) as u16 as i16 as i32;
                // Ignore synthetic or sub-2px WM_MOUSEMOVE so gamepad stick
                // cursor movement never snaps back to a stationary OS cursor.
                if (px - prev_x).abs() < 2 && (py - prev_y).abs() < 2 {
                    return Some(0);
                }
            }
            let (nx, ny) = norm_xy(lparam);
            phone_screen::set_cursor_norm(nx, ny, true);
            phone_screen::push_input(PhoneInput::MouseMove { nx, ny });
            Some(0)
        }
        wm::WM_LBUTTONDOWN => {
            let (nx, ny) = norm_xy(lparam);
            phone_screen::set_cursor_norm(nx, ny, true);
            phone_screen::push_input(PhoneInput::MouseButton {
                nx,
                ny,
                down: true,
                right: false,
            });
            Some(0)
        }
        wm::WM_LBUTTONUP => {
            let (nx, ny) = norm_xy(lparam);
            phone_screen::set_cursor_norm(nx, ny, true);
            phone_screen::push_input(PhoneInput::MouseButton {
                nx,
                ny,
                down: false,
                right: false,
            });
            Some(0)
        }
        wm::WM_RBUTTONDOWN => {
            let (nx, ny) = norm_xy(lparam);
            phone_screen::push_input(PhoneInput::MouseButton {
                nx,
                ny,
                down: true,
                right: true,
            });
            Some(0)
        }
        wm::WM_RBUTTONUP => {
            let (nx, ny) = norm_xy(lparam);
            phone_screen::push_input(PhoneInput::MouseButton {
                nx,
                ny,
                down: false,
                right: true,
            });
            Some(0)
        }
        wm::WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as u16 as i16) as i32;
            phone_screen::push_input(PhoneInput::MouseWheel { delta_y: delta });
            Some(0)
        }
        _ => None,
    }
}

/// Suspends the title as the console does when it ends it, runs `then`
/// (once), then ends the process. Returns at once; later calls do nothing.
pub(crate) fn end_title(why: &'static str, then: Box<dyn FnOnce() + Send>) {
    static ENDING: AtomicBool = AtomicBool::new(false);
    if ENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let constrain = constrained().clone();
    let suspend = routines().clone();
    tracing::info!(
        constrained = constrain.len(),
        routines = suspend.len(),
        "{why}: suspending the title"
    );
    // Whoever comes first (the routines or the deadline) runs `then`; the
    // other waits for it, so the process never ends halfway through.
    let then = std::sync::Arc::new(Mutex::new(Some(then)));
    let finish = move |how: &str| {
        let mut then = then.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!("{how}; ending the title");
        if let Some(then) = then.take() {
            then();
        }
        end();
    };
    let late = finish.clone();
    // Not on the calling thread: titles hand the suspend to their window
    // thread and wait for it inside the routine.
    std::thread::spawn(move || {
        constrain_then_suspend(&constrain, &suspend);
        finish("title suspended");
    });
    std::thread::spawn(move || {
        std::thread::sleep(SUSPEND_DEADLINE);
        late("title did not finish suspending in time");
    });
}

/// Runs the constrained-change routines (constrained), then the suspend
/// routines (quiesced), as the console does when it suspends a title.
/// Grand Theft Auto VI's suspend routine waits for a state that only its
/// constrained routine brings about; called alone it never returns.
fn constrain_then_suspend(constrain: &[Registration], suspend: &[Registration]) {
    for &(_, routine, context) in constrain.iter().chain(suspend) {
        routine(1, context as *mut c_void);
    }
}

/// Set in the environment of a relaunched `victory`: an inherited handle
/// of the process it replaces.
const RELAUNCHED_FROM: &str = "VICTORY_RELAUNCHED_FROM";

/// Starts `victory` again with `args` (after the title has suspended); the
/// new process waits until this one has ended.
pub(crate) fn relaunch(args: Vec<std::ffi::OsString>) {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    let mut me: HANDLE = std::ptr::null_mut();
    // SAFETY: an inheritable duplicate of our own process handle.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &mut me,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(&args);
        if duplicated {
            command.env(RELAUNCHED_FROM, (me as usize).to_string());
        }
        command.spawn()
    });
    match spawned {
        Ok(child) => tracing::info!(pid = child.id(), ?args, "relaunched"),
        Err(e) => tracing::warn!(%e, "relaunch failed; the title just ends"),
    }
}

/// In a relaunched `victory`: waits (30 s at most) for the process it
/// replaces to be gone, so the two never share the title's files.
pub fn wait_for_previous() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let Some(handle) = std::env::var(RELAUNCHED_FROM)
        .ok()
        .and_then(|h| h.parse::<usize>().ok())
    else {
        return;
    };
    // SAFETY: removing our own variable before any other thread reads it.
    unsafe { std::env::remove_var(RELAUNCHED_FROM) };
    let handle = handle as HANDLE;
    // SAFETY: the inherited process handle the previous process gave us.
    unsafe {
        WaitForSingleObject(handle, 30_000);
        CloseHandle(handle);
    }
}

fn end() {
    // The session's playtime before the process ends without the title's own
    // exit path (gamingwithhomie/larp#3649).
    victory_gpu::overlay::playtime::checkpoint();
    // Compiled host pipelines kept for the next run.
    #[cfg(windows)]
    victory_gpu::pipeline::save_pipeline_cache();
    // SAFETY: ends this process, as the console ends a suspended title. A run
    // asked to start again from the menu leaves [`victory_core::restart::AGAIN`],
    // which the launcher starts the game again on.
    unsafe { TerminateProcess(GetCurrentProcess(), victory_core::restart::exit_code(0) as u32) };
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "lifecycle",
        dlls: &[
            "api-ms-win-core-psm-appnotify-*",
            "ext-ms-win-rtcore-ntuser-window-*",
        ],
        exports: vec![
            hle_export!(RegisterAppStateChangeNotification),
            hle_export!(UnregisterAppStateChangeNotification),
            hle_export!(RegisterAppConstrainedChangeNotification),
            hle_export!(UnregisterAppConstrainedChangeNotification),
            hle_export!(CreateWindowExW),
            hle_export!(CreateWindowExA),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "system" fn noop(_: u8, _: *mut c_void) {}

    #[test]
    fn registrations_come_and_go() {
        let (mut a, mut b) = (0, 0);
        assert_eq!(
            RegisterAppStateChangeNotification(Some(noop), std::ptr::null_mut(), &mut a),
            0
        );
        assert_eq!(
            RegisterAppStateChangeNotification(Some(noop), std::ptr::null_mut(), &mut b),
            0
        );
        UnregisterAppStateChangeNotification(a);
        let left: Vec<_> = routines().iter().map(|r| r.0).collect();
        assert_eq!(left, [b]);
    }

    #[test]
    fn constrained_registrations_come_and_go() {
        let (mut a, mut b) = (0, 0);
        assert_eq!(
            RegisterAppConstrainedChangeNotification(Some(noop), std::ptr::null_mut(), &mut a),
            0
        );
        assert_eq!(
            RegisterAppConstrainedChangeNotification(Some(noop), std::ptr::null_mut(), &mut b),
            0
        );
        assert_eq!(
            RegisterAppConstrainedChangeNotification(None, std::ptr::null_mut(), &mut a),
            ERROR_INVALID_PARAMETER
        );
        UnregisterAppConstrainedChangeNotification(a);
        let left: Vec<_> = constrained().iter().map(|r| r.0).collect();
        assert_eq!(left, [b]);
    }

    /// What `recording_routine` saw: (context, flag) per call, in order.
    static CALLS: Mutex<Vec<(usize, u8)>> = Mutex::new(Vec::new());

    extern "system" fn recording_routine(flag: u8, context: *mut c_void) {
        CALLS.lock().unwrap().push((context as usize, flag));
    }

    #[test]
    fn constrained_routines_run_before_suspend_routines() {
        let r: Routine = recording_routine;
        constrain_then_suspend(&[(1, r, 10), (2, r, 11)], &[(3, r, 20), (4, r, 21)]);
        assert_eq!(*CALLS.lock().unwrap(), [(10, 1), (11, 1), (20, 1), (21, 1)]);
    }

    #[test]
    fn oversized_windows_shrink_to_the_screen() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(fit_into(&area, 3840, 2160), (1848, 1040));
        assert_eq!(fit_into(&area, 1280, 720), (1280, 720));
        assert_eq!(
            fit_into(&area, wm::CW_USEDEFAULT, 0),
            (wm::CW_USEDEFAULT, 0)
        );
    }

    /// The ultrawide case: the title's 3840x2160 on a 5120x2160 screen,
    /// work area 5120x2112 (taskbar), keeps 16:9 in a window, a little
    /// smaller than the picture.
    #[test]
    fn a_4k_window_on_an_ultrawide_screen_keeps_16_9() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 5120,
            bottom: 2112,
        };
        assert_eq!(fit_into(&area, 3840, 2160), (3754, 2112));
    }

    /// Borderless: the title's own window loses its frame (but can still be
    /// minimized and closed); small or child windows keep theirs.
    #[test]
    fn borderless_windows_are_popups_without_edges() {
        let null = std::ptr::null_mut();
        assert!(is_picture_window(null, 3840, 2160));
        assert!(is_picture_window(null, 1280, 720));
        assert!(!is_picture_window(null, 640, 480));
        assert!(!is_picture_window(0x10 as HWND, 3840, 2160));
        let overlapped = wm::WS_OVERLAPPEDWINDOW | wm::WS_VISIBLE | wm::WS_CLIPCHILDREN;
        let (ex, style) = popup_styles(wm::WS_EX_WINDOWEDGE | wm::WS_EX_APPWINDOW, overlapped);
        assert_eq!(ex, wm::WS_EX_APPWINDOW);
        assert_eq!(style, wm::WS_POPUP | wm::WS_SYSMENU | wm::WS_MINIMIZEBOX | wm::WS_VISIBLE | wm::WS_CLIPCHILDREN);
        assert_eq!(style & (wm::WS_CAPTION | wm::WS_THICKFRAME | wm::WS_MAXIMIZEBOX), 0);
    }

    #[test]
    fn configured_window_limit_fits_4k_into_1080p() {
        let area = RECT {
            left: 100,
            top: 50,
            right: 2660,
            bottom: 1490,
        };
        assert_eq!(fit_with_limit(&area, 3840, 2160, Some((1920, 1080))), (1920, 1080));
        assert_eq!(fit_with_limit(&area, 640, 480, Some((1920, 1080))), (640, 480));
        assert_eq!(fit_with_limit(&area, 3840, 2160, None), (2560, 1440));
    }

    #[test]
    fn configured_window_limit_still_respects_the_work_area() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(fit_with_limit(&area, 3840, 2160, Some((2560, 1440))), (1848, 1040));
        assert_eq!(
            fit_with_limit(&area, wm::CW_USEDEFAULT, 0, Some((1920, 1080))),
            (wm::CW_USEDEFAULT, 0)
        );
    }

    #[test]
    fn configured_window_limit_preserves_non_widescreen_proportions() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        assert_eq!(fit_with_limit(&area, 1600, 1200, Some((1920, 1080))), (1440, 1080));
    }

    #[test]
    fn window_limit_requires_two_positive_dimensions() {
        assert_eq!(parse_window_limit("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_window_limit(" 1920 X 1080 "), Some((1920, 1080)));
        for bad in [
            "",
            "1920",
            "0x1080",
            "1920x0",
            "-1x1080",
            "1920x-1",
            "1920x1080x2",
            "2147483648x1080",
        ] {
            assert_eq!(parse_window_limit(bad), None, "{bad}");
        }
    }

    #[test]
    fn hooked_windows_still_reach_the_title_procedure() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("before"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        let mut text = [0u16; 16];
        // SAFETY: our window; the buffer holds 16 characters.
        unsafe {
            wm::SetWindowTextW(hwnd, w!("after"));
            let n = wm::GetWindowTextW(hwnd, text.as_mut_ptr(), 16);
            assert_eq!(String::from_utf16_lossy(&text[..n as usize]), "after");
            assert!(!wm::GetPropW(hwnd, TITLE_PROC).is_null());
            wm::DestroyWindow(hwnd);
        }
    }

    #[test]
    fn picture_windows_are_titled_revictory() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("Original Title"),
            0,
            0,
            0,
            1280,
            720,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        let mut text = [0u16; 32];
        // SAFETY: our window; the buffer holds 32 characters.
        unsafe {
            let n = wm::GetWindowTextW(hwnd, text.as_mut_ptr(), 32);
            assert_eq!(String::from_utf16_lossy(&text[..n as usize]), "Revictory");
            wm::DestroyWindow(hwnd);
        }
    }

    /// The IME detach is on unless the switch says `0`.
    #[test]
    fn the_ime_detach_switch_is_on_unless_asked_off() {
        assert!(ime_detach_wanted(None));
        assert!(ime_detach_wanted(Some("1")));
        assert!(ime_detach_wanted(Some("yes")));
        assert!(!ime_detach_wanted(Some("0")));
        assert!(!ime_detach_wanted(Some(" 0 ")));
    }

    /// A hooked window takes focus with the IME detached and still reaches
    /// the title's procedure (and is destroyed) as before.
    #[test]
    fn a_focused_window_still_reaches_the_title_procedure() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("focus"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        // SAFETY: our window, owned by this thread, so the message is handled
        // before SendMessageW returns.
        unsafe {
            wm::SendMessageW(hwnd, wm::WM_SETFOCUS, 0, 0);
            assert!(!wm::GetPropW(hwnd, TITLE_PROC).is_null());
            wm::DestroyWindow(hwnd);
        }
    }

    thread_local! {
        /// The system commands `recording` received, low four bits cleared.
        static COMMANDS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Stands in for a title's procedure: notes system commands and acts
    /// on none of them (no menu loop, no minimising).
    extern "system" fn recording(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == wm::WM_SYSCOMMAND {
            COMMANDS.with(|c| c.borrow_mut().push(wparam & 0xFFF0));
            return 0;
        }
        // SAFETY: the system's default procedure, called as the system would.
        unsafe { wm::DefWindowProcW(hwnd, message, wparam, lparam) }
    }

    #[test]
    fn the_keyboard_menu_never_reaches_the_title() {
        let null = std::ptr::null_mut();
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("menu"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!hwnd.is_null());
        // SAFETY: our window, owned by this thread, so each message is
        // handled before SendMessageW returns. `recording` stands in for the
        // title's procedure and the original is put back before the window
        // is destroyed.
        unsafe {
            let title = wm::GetPropW(hwnd, TITLE_PROC);
            wm::SetPropW(hwnd, TITLE_PROC, recording as *const () as *mut c_void);
            let command = |c: u32, key: u8| {
                wm::SendMessageW(hwnd, wm::WM_SYSCOMMAND, c as usize, LPARAM::from(key))
            };
            command(wm::SC_KEYMENU, 0); // Alt or F10
            command(wm::SC_KEYMENU, b' '); // Alt+Space
            command(wm::SC_KEYMENU | 1, 0); // the low bits are the system's
            command(wm::SC_MINIMIZE, 0);
            wm::SetPropW(hwnd, TITLE_PROC, title);
            wm::DestroyWindow(hwnd);
        }
        let seen = COMMANDS.with(|c| c.borrow().clone());
        assert_eq!(seen, [wm::SC_MINIMIZE as usize]);
    }

    #[test]
    fn the_borderless_key_parses() {
        assert_eq!(
            parse_hotkey("f12"),
            KeySpec::Key(Hotkey {
                vk: VK_F12,
                alt: false,
                ctrl: false,
                shift: false
            })
        );
        assert_eq!(
            parse_hotkey(" F11 "),
            KeySpec::Key(Hotkey {
                vk: 0x7A,
                alt: false,
                ctrl: false,
                shift: false
            })
        );
        assert_eq!(
            parse_hotkey("Alt+Enter"),
            KeySpec::Key(Hotkey {
                vk: VK_RETURN,
                alt: true,
                ctrl: false,
                shift: false
            })
        );
        assert_eq!(
            parse_hotkey("ctrl + shift + f9"),
            KeySpec::Key(Hotkey {
                vk: 0x78,
                alt: false,
                ctrl: true,
                shift: true
            })
        );
        assert_eq!(
            parse_hotkey("space"),
            KeySpec::Key(Hotkey {
                vk: VK_SPACE,
                alt: false,
                ctrl: false,
                shift: false
            })
        );
        for off in ["off", "none", "0", "false", "disabled"] {
            assert_eq!(parse_hotkey(off), KeySpec::Off, "{off}");
        }
        for bad in ["", "f0", "f25", "alt+", "hyper+f1", "f1+alt", "enter+alt", "f+1"] {
            assert_eq!(parse_hotkey(bad), KeySpec::Invalid, "{bad}");
        }
    }

    #[test]
    fn the_borderless_key_needs_exactly_its_modifiers() {
        let f12 = Hotkey {
            vk: VK_F12,
            alt: false,
            ctrl: false,
            shift: false,
        };
        assert!(hotkey_matches(f12, VK_F12, false, false, false));
        assert!(!hotkey_matches(f12, VK_F12, true, false, false), "Alt+F12");
        assert!(!hotkey_matches(f12, VK_F12, false, true, false), "Ctrl+F12");
        assert!(!hotkey_matches(f12, VK_F12, false, false, true), "Shift+F12");
        assert!(!hotkey_matches(f12, 0x7A, false, false, false), "F11 is the recorder");
        let alt_enter = Hotkey {
            vk: VK_RETURN,
            alt: true,
            ctrl: false,
            shift: false,
        };
        assert!(hotkey_matches(alt_enter, VK_RETURN, true, false, false));
        assert!(!hotkey_matches(alt_enter, VK_RETURN, false, false, false), "plain Enter");
        // F11 is the diagnostics frame recorder: the default must not be it.
        // F12 alone is the screenshot's, so the toggle's default needs Shift.
        assert_eq!(DEFAULT_BORDERLESS_KEY.vk, VK_F12);
        assert_ne!(DEFAULT_BORDERLESS_KEY.vk, 0x7A);
        assert_eq!(
            DEFAULT_BORDERLESS_KEY,
            Hotkey {
                vk: VK_F12,
                alt: false,
                ctrl: false,
                shift: true
            }
        );
        assert!(
            !hotkey_matches(DEFAULT_BORDERLESS_KEY, VK_F12, false, false, false),
            "plain F12 is the screenshot's"
        );
        assert!(hotkey_matches(DEFAULT_BORDERLESS_KEY, VK_F12, false, false, true));
    }

    #[test]
    fn only_an_unmodified_fresh_f12_is_the_screenshot_key() {
        assert!(screenshot_key(VK_F12, false, false, false, false));
        assert!(!screenshot_key(VK_F12, true, false, false, false), "held down");
        assert!(!screenshot_key(VK_F12, false, true, false, false), "Alt+F12");
        assert!(!screenshot_key(VK_F12, false, false, true, false), "Ctrl+F12");
        assert!(!screenshot_key(VK_F12, false, false, false, true), "Shift+F12 is borderless");
        assert!(!screenshot_key(0x7A, false, false, false, false), "F11 is the recorder");
    }

    #[test]
    fn only_picture_windows_get_the_borderless_toggle() {
        let null = std::ptr::null_mut();
        let picture = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("picture"),
            0,
            0,
            0,
            1280,
            720,
            null,
            null,
            null,
            std::ptr::null(),
        );
        let small = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("small"),
            0,
            0,
            0,
            10,
            10,
            null,
            null,
            null,
            std::ptr::null(),
        );
        assert!(!picture.is_null());
        assert!(!small.is_null());
        // SAFETY: windows this test made, on this thread.
        unsafe {
            assert!(is_toggleable_window(picture));
            assert!(!is_toggleable_window(small));
            wm::DestroyWindow(picture);
            wm::DestroyWindow(small);
        }
    }

    #[test]
    fn a_borderless_launch_saves_the_windowed_style_and_place() {
        let style = wm::WS_OVERLAPPEDWINDOW | wm::WS_VISIBLE;
        let ex_style = wm::WS_EX_WINDOWEDGE | wm::WS_EX_ACCEPTFILES;
        let saved = windowed_start(true, style, ex_style, || (10, 20, 1280, 720))
            .expect("a borderless launch starts fullscreen");
        // What the first toggle goes back to is the title's windowed style
        // and place, not the popup style and screen rect it was made with.
        assert_eq!(saved.style, style);
        assert_eq!(saved.style & wm::WS_POPUP, 0);
        assert_eq!(saved.ex_style, ex_style, "with its frame edges");
        let place = saved.placement;
        assert_eq!(place.length, std::mem::size_of::<wm::WINDOWPLACEMENT>() as u32);
        assert_eq!(place.showCmd, wm::SW_SHOWNORMAL as u32);
        let rect = place.rcNormalPosition;
        assert_eq!(
            (rect.left, rect.top, rect.right, rect.bottom),
            (10, 20, 1290, 740)
        );
        // A windowed launch is windowed: its first toggle goes fullscreen.
        assert!(windowed_start(false, style, ex_style, || unreachable!("not asked")).is_none());
    }

    #[test]
    fn borderless_fullscreen_drops_and_gives_back_the_frame_edges() {
        let edged = wm::WS_EX_WINDOWEDGE
            | wm::WS_EX_CLIENTEDGE
            | wm::WS_EX_STATICEDGE
            | wm::WS_EX_DLGMODALFRAME
            | wm::WS_EX_ACCEPTFILES
            | wm::WS_EX_TOPMOST;
        let full = popup_ex_style(edged);
        assert_eq!(full & EDGE_BITS, 0, "no frame edge in borderless fullscreen");
        for kept in [wm::WS_EX_ACCEPTFILES, wm::WS_EX_TOPMOST] {
            assert_ne!(full & kept, 0, "{kept:#x} kept");
        }
        // Applying the mask again changes nothing.
        assert_eq!(popup_ex_style(full), full);
        // The windowed state saved before fullscreen holds the edges back.
        let saved = Saved::windowed(0, edged, (0, 0, 1, 1));
        assert_eq!(saved.ex_style & EDGE_BITS, EDGE_BITS);
    }

    #[test]
    fn the_borderless_key_is_named_in_the_log() {
        let f12 = Hotkey {
            vk: VK_F12,
            alt: false,
            ctrl: false,
            shift: false,
        };
        assert_eq!(f12.to_string(), "F12");
        let alt_enter = Hotkey {
            vk: VK_RETURN,
            alt: true,
            ctrl: false,
            shift: false,
        };
        assert_eq!(alt_enter.to_string(), "Alt+Enter");
        let chord = Hotkey {
            vk: 0x70,
            alt: true,
            ctrl: true,
            shift: true,
        };
        assert_eq!(chord.to_string(), "Alt+Ctrl+Shift+F1");
        assert_eq!(key_name(VK_SPACE), "Space");
        assert_eq!(key_name(0x41), "0x41");
    }

    #[test]
    fn the_hook_props_are_removed_as_the_window_goes() {
        let picture = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("props"),
            0,
            0,
            0,
            1280,
            720,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        assert!(!picture.is_null());
        // SAFETY: a window this test made, on this thread.
        unsafe {
            for prop in HOOK_PROPS {
                assert!(!wm::GetPropW(picture, prop).is_null(), "set by hook");
            }
            let title = wm::GetPropW(picture, TITLE_PROC);
            unhook(picture);
            for prop in HOOK_PROPS {
                assert!(wm::GetPropW(picture, prop).is_null(), "removed as it goes");
            }
            // Our procedure calls the title's; give it back before the window
            // goes (the window's own WM_NCDESTROY does the same cleanup).
            wm::SetPropW(picture, TITLE_PROC, title);
            wm::DestroyWindow(picture);
        }
    }

    /// A windowed window goes borderless, and the press that goes back
    /// restores the windowed style and place it had before, not the
    /// fullscreen ones it has now.
    #[test]
    fn the_borderless_toggle_switches_both_ways() {
        let windowed_style = wm::WS_OVERLAPPEDWINDOW | wm::WS_VISIBLE;
        let mut state = ToggleState::default();
        assert_eq!(state.mode(), WindowMode::Windowed);
        let Some(Toggle::Fullscreen) = state.press(Saved::windowed(
            windowed_style,
            wm::WS_EX_WINDOWEDGE,
            (10, 20, 1280, 720),
        )) else {
            panic!("a windowed window goes borderless");
        };
        assert_eq!(state.mode(), WindowMode::Borderless);
        let Some(Toggle::Windowed(saved)) = state.press(Saved::windowed(
            wm::WS_POPUP | wm::WS_VISIBLE,
            0,
            (0, 0, 1920, 1080),
        )) else {
            panic!("a borderless window goes back windowed");
        };
        assert_eq!(saved.style, windowed_style);
        assert_eq!(saved.ex_style, wm::WS_EX_WINDOWEDGE);
        let rect = saved.placement.rcNormalPosition;
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (10, 20, 1290, 740));
        assert_eq!(state.mode(), WindowMode::Windowed, "back where it started");
        // And a later press starts over from the windowed state.
        assert!(matches!(
            state.press(Saved::windowed(windowed_style, 0, (1, 2, 1280, 720))),
            Some(Toggle::Fullscreen)
        ));
    }

    /// A window made borderless at launch starts borderless: its first press
    /// goes back to the windowed style and place remembered at creation.
    #[test]
    fn a_borderless_launch_toggles_to_windowed_first() {
        let mut state = ToggleState {
            saved: Some(Saved::windowed(wm::WS_OVERLAPPEDWINDOW, wm::WS_EX_WINDOWEDGE, (10, 20, 1280, 720))),
        };
        assert_eq!(state.mode(), WindowMode::Borderless);
        let Some(Toggle::Windowed(saved)) = state.press(Saved::windowed(0, 0, (0, 0, 0, 0))) else {
            panic!("a borderless launch goes windowed first");
        };
        assert_eq!(saved.placement.rcNormalPosition.top, 20);
        assert_eq!(state.mode(), WindowMode::Windowed);
    }

    /// A press asking for the mode the window is already in is ignored, and
    /// leaves the saved windowed state alone (so it cannot be overwritten).
    #[test]
    fn a_toggle_to_the_current_mode_is_ignored() {
        let mut windowed = ToggleState::default();
        assert!(windowed
            .request(WindowMode::Windowed, Saved::windowed(0, 0, (0, 0, 1, 1)))
            .is_none());
        assert_eq!(windowed.mode(), WindowMode::Windowed);
        assert!(windowed.saved.is_none(), "the ignored press saved nothing");

        let mut borderless = ToggleState {
            saved: Some(Saved::windowed(wm::WS_OVERLAPPEDWINDOW, 0, (5, 6, 7, 8))),
        };
        assert!(borderless
            .request(WindowMode::Borderless, Saved::windowed(0, 0, (0, 0, 1, 1)))
            .is_none());
        assert_eq!(borderless.mode(), WindowMode::Borderless);
        let saved = borderless.saved.as_ref().expect("still the launch's state");
        assert_eq!(saved.placement.rcNormalPosition.left, 5);
    }
}
