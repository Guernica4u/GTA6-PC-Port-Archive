//! A native modal window showing the launch preview: a read-only, scrollable
//! text block. It runs its own message loop over the launcher, like the save
//! profile prompt (`profile_dialog`).

use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::wide;

const ID_CLOSE: i32 = 301;

const BG_RGB: u32 = 0x0b0c0f;
const FIELD_RGB: u32 = 0x12151d;
const INK_RGB: u32 = 0xeef1f6;

/// EDIT control styles (not exported by every windows-sys version).
const ES_MULTILINE: u32 = 0x0004;
const ES_AUTOVSCROLL: u32 = 0x0040;
const ES_READONLY: u32 = 0x0800;

static DONE: Mutex<bool> = Mutex::new(false);

fn colour(rgb: u32) -> COLORREF {
    (rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16
}

fn finish(hwnd: HWND) {
    if let Ok(mut done) = DONE.lock() {
        *done = true;
    }
    // SAFETY: our modal window.
    unsafe { DestroyWindow(hwnd) };
}

unsafe extern "system" fn dlg_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_CTLCOLORDLG | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            static BG_BRUSH: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            // SAFETY: GDI DC provided by Windows for painting our dialog controls.
            unsafe {
                SetTextColor(w as HDC, colour(INK_RGB));
                SetBkColor(w as HDC, colour(BG_RGB));
                *BG_BRUSH.get_or_init(|| CreateSolidBrush(colour(BG_RGB)) as usize) as LRESULT
            }
        }
        WM_CTLCOLOREDIT => {
            static EDIT_BRUSH: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            // SAFETY: GDI DC provided by Windows for painting the EDIT control.
            unsafe {
                SetTextColor(w as HDC, colour(INK_RGB));
                SetBkColor(w as HDC, colour(FIELD_RGB));
                *EDIT_BRUSH.get_or_init(|| CreateSolidBrush(colour(FIELD_RGB)) as usize) as LRESULT
            }
        }
        WM_COMMAND => {
            let id = (w & 0xffff) as i32;
            let code = ((w >> 16) & 0xffff) as u32;
            if id == ID_CLOSE && code == BN_CLICKED {
                finish(hwnd);
                return 0;
            }
            0
        }
        WM_CLOSE => {
            finish(hwnd);
            0
        }
        _ => {
            // SAFETY: standard default window procedure.
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
    }
}

/// Shows `text` in a modal, read-only preview window over `parent`.
pub(super) fn show(parent: HWND, title: &str, text: &str) {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    let class = wide("ReVIctoryLaunchPreview");
    // SAFETY: standard Win32 class registration and a modal message loop.
    unsafe {
        let instance = GetModuleHandleW(null());
        REGISTERED.call_once(|| {
            let icon_big = LoadImageW(
                instance,
                std::ptr::without_provenance(1),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXICON),
                GetSystemMetrics(SM_CYICON),
                LR_DEFAULTCOLOR,
            );
            let icon_small = LoadImageW(
                instance,
                std::ptr::without_provenance(1),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            );
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(dlg_proc),
                hInstance: instance,
                hIcon: icon_big,
                hIconSm: icon_small,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: CreateSolidBrush(colour(BG_RGB)),
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        });

        if let Ok(mut done) = DONE.lock() {
            *done = false;
        }

        let (w, h) = (900, 680);
        let mut pr = RECT::default();
        GetWindowRect(parent, &mut pr);
        let x = pr.left + ((pr.right - pr.left) - w) / 2;
        let y = pr.top + ((pr.bottom - pr.top) - h) / 2;

        EnableWindow(parent, 0);
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class.as_ptr(),
            wide(title).as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            w,
            h,
            parent,
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            EnableWindow(parent, 1);
            return;
        }

        let font = CreateFontW(
            -15,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide("Consolas").as_ptr(),
        );
        let edit = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            wide("EDIT").as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | ES_MULTILINE
                | ES_READONLY
                | ES_AUTOVSCROLL,
            16,
            16,
            w - 32,
            h - 92,
            hwnd,
            null_mut(),
            instance,
            null(),
        );
        SendMessageW(edit, WM_SETFONT, font as usize, 1);

        let close = CreateWindowExW(
            0,
            wide("BUTTON").as_ptr(),
            wide("Close").as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            w - 140,
            h - 60,
            116,
            32,
            hwnd,
            ID_CLOSE as usize as _,
            instance,
            null(),
        );
        SendMessageW(close, WM_SETFONT, font as usize, 1);
        SetFocus(edit);

        let mut msg = MSG::default();
        while DONE.lock().is_ok_and(|done| !*done) {
            let got = GetMessageW(&mut msg, null_mut(), 0, 0);
            if got <= 0 {
                break;
            }
            if msg.message == WM_KEYDOWN && msg.wParam == usize::from(VK_ESCAPE) {
                finish(hwnd);
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        DeleteObject(font);
        EnableWindow(parent, 1);
        SetForegroundWindow(parent);
    }
}
