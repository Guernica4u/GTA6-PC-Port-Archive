//! Controller-gesture cursor hiding in Auto mode (`#3562`): a physical pad
//! gesture hides the stationary Windows pointer over the game's foreground
//! client, and real mouse movement (or a focus / menu change) hands the
//! pointer back to Windows.
//!
//! The window thread owns the cursor. The 8 ms input poll only knows a pad
//! gesture started; it posts a value-only [`REFRESH`] message to the window
//! thread, which checks everything else when it gets to it: the pointer is
//! still where the gesture was queued, the game window is in front, no overlay
//! or phone has the input, and the pointer is over the window's client area
//! (not the caption or a resize border). Hiding keeps the anchor it hid at:
//! every `WM_SETCURSOR` while the pointer sits there hides again (Windows
//! reappears the pointer whenever it sets a cursor), and the first real move
//! drops the anchor, so Windows owns the pointer again.
//!
//! Adapted from gamingwithhomie/larp#3562.

use std::cell::Cell;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{PtInRect, ScreenToClient};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

/// The posted gesture: `wparam` / `lparam` carry the cursor position it was
/// queued at (screen coordinates).
pub(super) const REFRESH: u32 = wm::WM_APP + 0x50;

/// `(the window the pointer was hidden for, the position it was hidden at)`.
type Anchor = (usize, i32, i32);

thread_local! {
    static HIDDEN_AT: Cell<Option<Anchor>> = const { Cell::new(None) };
}

fn position() -> Option<POINT> {
    let mut p = POINT::default();
    // SAFETY: valid output buffer.
    (unsafe { wm::GetCursorPos(&mut p) } != 0).then_some(p)
}

/// Queues the cursor update on the window thread. Called at the start of a
/// physical pad input burst (`gameinput::PAD_ACTIVITY`). Only a foreground
/// window of ours is asked, and only the position is carried: focus, the
/// overlay / phone and the client under the pointer are checked when the
/// window thread gets to it.
pub(super) fn queue(target: usize) {
    let hwnd = target as HWND;
    if hwnd.is_null() || unsafe { wm::GetForegroundWindow() } != hwnd {
        return;
    }
    if let Some(p) = position() {
        // SAFETY: asynchronous value-only notification to the foreground input window.
        unsafe { wm::PostMessageW(hwnd, REFRESH, p.x as usize, p.y as isize) };
    }
}

/// Whether the pointer is still where the gesture hid it. Anything else (a
/// move, a failed read, another window) drops the anchor: the pointer goes
/// back to Windows.
fn still_at(anchor: &Cell<Option<Anchor>>, current: Option<Anchor>) -> bool {
    if anchor.get().is_some() && anchor.get() == current {
        true
    } else {
        anchor.set(None);
        false
    }
}

/// Whether the game is in front with no menu that shows its own cursor.
fn quiet(hwnd: HWND) -> bool {
    // SAFETY: a plain query.
    let foreground = unsafe { wm::GetForegroundWindow() };
    foreground == hwnd
        && !victory_gpu::overlay::feed::menu_open()
        && !victory_gpu::phone_screen::is_capturing_input()
}

/// The window procedure's look at `message`: `true` when the pointer's state
/// was ours to decide (the caller answers a `WM_SETCURSOR` with TRUE, and
/// other messages with the default).
pub(crate) fn handle(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> bool {
    let target = hwnd as usize;
    if message == REFRESH {
        let Some(p) = position() else { return true };
        // Drop a queued gesture if the mouse moved, focus changed, a menu or
        // the phone opened, or the KB+M layer went away before this window's
        // thread got to it.
        if (p.x, p.y) != (wparam as i32, lparam as i32)
            || !quiet(hwnd)
            || !super::gta_kbm()
        {
            return true;
        }
        // The client under the pointer, without calling another window's
        // procedure. Caption and resize cursors are preserved.
        let under = unsafe { wm::WindowFromPoint(p) };
        if under.is_null() || (under != hwnd && unsafe { wm::IsChild(hwnd, under) } == 0) {
            return true;
        }
        let mut client = p;
        let mut bounds = RECT::default();
        // SAFETY: the queries take live window handles and writable stack values.
        if unsafe {
            wm::GetClientRect(under, &mut bounds) != 0
                && ScreenToClient(under, &mut client) != 0
                && PtInRect(&bounds, client) != 0
        } {
            HIDDEN_AT.set(Some((target, p.x, p.y)));
            // SAFETY: hides the cursor on this window's thread, inside its client.
            unsafe { wm::SetCursor(std::ptr::null_mut()) };
        }
        return true;
    }

    if HIDDEN_AT.get().is_none_or(|(owner, _, _)| owner != target) {
        return false;
    }
    match message {
        wm::WM_SETCURSOR | wm::WM_MOUSEMOVE => {
            let current = position().map(|p| (target, p.x, p.y));
            let stationary = HIDDEN_AT.with(|anchor| still_at(anchor, current));
            if stationary
                && message == wm::WM_SETCURSOR
                && lparam as u16 == wm::HTCLIENT as u16
                && quiet(hwnd)
            {
                // Windows set a cursor again (it does on every move); the
                // gesture's is still hidden.
                // SAFETY: on this window's thread, inside its client area.
                unsafe { wm::SetCursor(std::ptr::null_mut()) };
                return true;
            }
        }
        wm::WM_ACTIVATE if wparam & 0xffff == wm::WA_INACTIVE as usize => HIDDEN_AT.set(None),
        wm::WM_KILLFOCUS
        | wm::WM_DESTROY
        | wm::WM_NCDESTROY
        | wm::WM_LBUTTONDOWN
        | wm::WM_RBUTTONDOWN
        | wm::WM_MBUTTONDOWN
        | wm::WM_XBUTTONDOWN
        | wm::WM_MOUSEWHEEL
        | wm::WM_KEYDOWN
        | wm::WM_SYSKEYDOWN => HIDDEN_AT.set(None),
        _ => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stationary_refresh_keeps_the_cursor_hidden_until_the_mouse_moves() {
        let start = Some((1, -125, 56));
        let anchor = Cell::new(start);
        assert!(still_at(&anchor, start), "the gesture's own position");
        assert!(still_at(&anchor, start), "and again on the next refresh");
        assert!(
            !still_at(&anchor, Some((1, -124, 56))),
            "one pixel of movement hands the pointer back"
        );
        // The anchor was dropped: even the old position is not ours any more.
        assert!(!still_at(&anchor, start));
        anchor.set(start);
        assert!(!still_at(&anchor, None), "a failed position read drops it too");
    }

    #[test]
    fn only_this_windows_anchor_is_ours() {
        let anchor = Cell::new(Some((0x1234, 10, 20)));
        assert!(still_at(&anchor, Some((0x1234, 10, 20))));
        assert!(!still_at(&anchor, Some((0x5678, 10, 20))));
    }
}
