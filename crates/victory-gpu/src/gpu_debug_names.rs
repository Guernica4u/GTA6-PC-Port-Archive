//! Names for the host's GPU objects and threads, so PIX, Nsight Graphics,
//! Nsight Systems, RenderDoc and debuggers show something other than
//! `ID3D12Resource` and `Thread 1234`.
//!
//! Names are on unless `VICTORY_DEBUG_NAMES=0`. Setting a name is one call on
//! an object at the moment it is made, and a thread description is one call on
//! the thread at its start: neither is on a per-draw path. The text is capped
//! below D3D12's 64-WCHAR limit ([`MAX_WCHARS`]).
//!
//! D3D12 objects take `ID3D12Object::SetName` (which is
//! `SetPrivateData(WKPDID_D3DDebugObjectNameW, …)`); DXGI objects, the swap
//! chain among them, take `IDXGIObject::SetPrivateData` with the ANSI
//! `WKPDID_D3DDebugObjectName`. An object with neither interface is left
//! unnamed and noted once.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Graphics::Direct3D::WKPDID_D3DDebugObjectName;
use windows::Win32::Graphics::Direct3D12::ID3D12Object;
use windows::Win32::Graphics::Dxgi::IDXGIObject;
use windows::core::{HSTRING, Interface};

/// The most WCHARs a D3D12 object name may hold, its terminating null
/// included. The runtime does not enforce it; tools format the text into
/// fixed buffers, so names are kept under it.
pub(crate) const MAX_WCHARS: usize = 64;

/// Whether objects and threads are named in this run: on by default,
/// `VICTORY_DEBUG_NAMES=0` turns it off (`VICTORY_AB` builds can flip it
/// while the title runs).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        #[cfg(feature = "diagnostics")]
        let on = crate::ab::pick("VICTORY_DEBUG_NAMES")
            .unwrap_or_else(|| enabled(std::env::var_os("VICTORY_DEBUG_NAMES").as_deref()));
        #[cfg(not(feature = "diagnostics"))]
        let on = enabled(std::env::var_os("VICTORY_DEBUG_NAMES").as_deref());
        if on {
            tracing::info!(
                "GPU objects and threads are named for profilers (VICTORY_DEBUG_NAMES=0: not)"
            );
        }
        on
    })
}

/// [`on`]'s decision for one value of the switch (pure, for its test).
fn enabled(value: Option<&OsStr>) -> bool {
    value.is_none_or(|value| value != "0")
}

/// A name of the layer's: `victory:{kind}` or `victory:{kind} {detail}`.
pub(crate) fn label(kind: &str, detail: &str) -> String {
    if detail.is_empty() {
        format!("victory:{kind}")
    } else {
        format!("victory:{kind} {detail}")
    }
}

/// `text` cut to fit [`MAX_WCHARS`], at a character boundary (a surrogate pair
/// is never split).
pub(crate) fn capped(text: &str) -> Cow<'_, str> {
    if text.encode_utf16().count() < MAX_WCHARS {
        return Cow::Borrowed(text);
    }
    let mut used = 0;
    let mut end = 0;
    for (at, ch) in text.char_indices() {
        let next = used + ch.len_utf16();
        if next > MAX_WCHARS - 1 {
            break;
        }
        used = next;
        end = at + ch.len_utf8();
    }
    Cow::Owned(text[..end].to_owned())
}

/// What an object can be named through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// A D3D12 object: `SetName`.
    D3d12,
    /// A DXGI object (the swap chain): `SetPrivateData` with the ANSI name GUID.
    Dxgi,
    /// Neither interface: nothing to name.
    Missing,
}

/// [`name`]'s decision from the interfaces an object has (pure, for its test).
fn route(d3d12: bool, dxgi: bool) -> Route {
    if d3d12 {
        Route::D3d12
    } else if dxgi {
        Route::Dxgi
    } else {
        Route::Missing
    }
}

/// Names `object` `text` for the profilers, capped to [`MAX_WCHARS`].
pub(crate) fn name(object: &impl Interface, text: &str) {
    if !on() {
        return;
    }
    let text = capped(text);
    let d3d12 = object.cast::<ID3D12Object>();
    let dxgi = object.cast::<IDXGIObject>();
    match route(d3d12.is_ok(), dxgi.is_ok()) {
        Route::D3d12 => {
            if let Ok(object) = d3d12 {
                // SAFETY: a plain call on a live object; the runtime copies the text.
                let _ = unsafe { object.SetName(&HSTRING::from(text.as_ref())) };
            }
        }
        Route::Dxgi => {
            if let Ok(object) = dxgi {
                let bytes = text.as_bytes();
                // SAFETY: a plain call on a live object; the runtime copies
                // `bytes`, which outlive the call. The debug-name GUID takes
                // an ANSI string (all of ours are ASCII).
                let _ = unsafe {
                    object.SetPrivateData(
                        &WKPDID_D3DDebugObjectName,
                        bytes.len() as u32,
                        bytes.as_ptr().cast(),
                    )
                };
            }
        }
        Route::Missing => note_missing(),
    }
}

/// Notes, once, that an object handed to [`name`] has no interface a name can
/// be set through: it is left unnamed, and this is not an error.
fn note_missing() {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::Relaxed) {
        tracing::debug!(
            "a GPU object has no ID3D12Object or IDXGIObject interface: it is left unnamed"
        );
    }
}

/// Names the calling thread in its Windows description, which Nsight Systems,
/// PIX's timing captures and debuggers show. Threads of ours call this first;
/// [`on`]'s switch turns it off with the object names.
pub fn set_thread_name(name: &str) {
    if !on() {
        return;
    }
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the current thread's pseudo-handle and a null-terminated string,
    // which the call copies.
    unsafe {
        let _ = windows_sys::Win32::System::Threading::SetThreadDescription(
            windows_sys::Win32::System::Threading::GetCurrentThread(),
            wide.as_ptr(),
        );
    }
}

/// Starts a thread named `name` for the debugger and for the profilers (see
/// [`set_thread_name`]).
pub(crate) fn spawn<T: Send + 'static>(
    name: impl Into<String>,
    job: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<std::thread::JoinHandle<T>> {
    let name = name.into();
    let described = name.clone();
    std::thread::Builder::new().name(name).spawn(move || {
        set_thread_name(&described);
        job()
    })
}

#[cfg(test)]
mod tests {
    use super::{MAX_WCHARS, Route, capped, enabled, label, route};
    use std::ffi::OsStr;

    #[test]
    fn names_are_on_unless_the_switch_is_zero() {
        assert!(enabled(None));
        assert!(!enabled(Some(OsStr::new("0"))));
        for value in ["1", "", "off", "false"] {
            assert!(enabled(Some(OsStr::new(value))), "{value:?}");
        }
    }

    #[test]
    fn label_names_the_kind_and_detail() {
        assert_eq!(label("shadow-window", ""), "victory:shadow-window");
        assert_eq!(label("texture", "host"), "victory:texture host");
        assert_eq!(label("thin", "7"), "victory:thin 7");
    }

    #[test]
    fn capped_names_fit_the_d3d12_limit() {
        let short = "victory:shadow-window";
        assert_eq!(capped(short), short);
        let limit = "x".repeat(MAX_WCHARS - 1);
        assert_eq!(capped(&limit), limit);
        let over = "x".repeat(MAX_WCHARS);
        assert_eq!(capped(&over), "x".repeat(MAX_WCHARS - 1));
        assert_eq!(capped(&over).encode_utf16().count(), MAX_WCHARS - 1);
        assert_eq!(capped(""), "");
    }

    #[test]
    fn capped_names_do_not_split_a_surrogate_pair() {
        // 62 ASCII WCHARs then a non-BMP character: its two UTF-16 units would
        // not fit under the limit, so it is cut whole.
        let text = format!("{}😀", "y".repeat(MAX_WCHARS - 2));
        let cut = capped(&text);
        assert!(cut.ends_with('y'));
        assert_eq!(cut.encode_utf16().count(), MAX_WCHARS - 2);
        assert_eq!(
            String::from_utf16(&cut.encode_utf16().collect::<Vec<_>>()).unwrap(),
            cut
        );
    }

    #[test]
    fn an_object_without_a_nameable_interface_is_a_no_op() {
        assert_eq!(route(false, false), Route::Missing);
        assert_eq!(route(true, false), Route::D3d12);
        assert_eq!(route(false, true), Route::Dxgi);
        // D3D12 wins where an object has both: `SetName` is its native call.
        assert_eq!(route(true, true), Route::D3d12);
    }
}
