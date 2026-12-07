//! Pads plugged in after the start, under Wine in a network namespace of
//! its own (`unshare -n`, a sandbox without network).
//!
//! Every pad reaches us through Wine's `winebus.sys`, which learns of new pads
//! from SDL or udev via udev's netlink socket. In a private network namespace
//! those netlink events never arrive unless `SDL_JOYSTICK_DISABLE_UDEV=1` is
//! set in Wine's environment so SDL watches `/dev/input` instead.

#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

const DISABLE_UDEV: &str = "SDL_JOYSTICK_DISABLE_UDEV";
#[cfg(windows)]
const NET_DEV: &str = r"Z:\proc\net\dev";

/// Warns once at start if Wine is running in an isolated network namespace
/// without `SDL_JOYSTICK_DISABLE_UDEV=1`.
#[cfg(windows)]
pub(super) fn check() {
    if !on_wine() {
        return;
    }
    let disabled = std::env::var_os(DISABLE_UDEV).is_some();
    let net_dev = std::fs::read_to_string(NET_DEV).ok();
    if blind(net_dev.as_deref(), disabled) {
        tracing::warn!(
            "host pads: Wine runs in a network namespace of its own, where udev's word of a new pad \
             does not reach it: a pad plugged in or woken after the start is not seen. Start Wine \
             with {DISABLE_UDEV}=1 in its environment"
        );
    }
}

#[cfg(windows)]
fn on_wine() -> bool {
    // SAFETY: plain lookups in ntdll, always loaded.
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
    }
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn blind(net_dev: Option<&str>, disable_udev: bool) -> bool {
    !disable_udev && net_dev.is_some_and(isolated)
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn isolated(net_dev: &str) -> bool {
    let devices: Vec<&str> = net_dev
        .lines()
        .skip(2)
        .filter_map(|line| Some(line.split_once(':')?.0.trim()))
        .collect();
    !devices.is_empty() && devices.iter().all(|&name| name == "lo")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "Inter-|   Receive                                                |  Transmit\n \
         face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n";

    fn net_dev(devices: &[&str]) -> String {
        let mut text = HEADER.to_owned();
        for name in devices {
            text += &format!(
                "{name:>6}:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n"
            );
        }
        text
    }

    #[test]
    fn a_namespace_with_only_loopback_is_isolated() {
        assert!(isolated(&net_dev(&["lo"])));
        assert!(!isolated(&net_dev(&["lo", "enp5s0"])));
        assert!(!isolated(HEADER));
        assert!(blind(Some(&net_dev(&["lo"])), false));
        assert!(!blind(Some(&net_dev(&["lo"])), true));
        assert!(!blind(Some(&net_dev(&["lo", "eth0"])), false));
        assert!(!blind(None, false));
    }
}
