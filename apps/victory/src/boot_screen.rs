//! Detects GTA VI's initial `boot_flow` starting screen (`ACCOUNT PICKER (Y) /
//! PLAYER (A)`) by polling `fwuiAppManager` (`DAT_149e24e10`) and publishes
//! the active flag to [`victory_gpu::overlay::feed::set_boot_screen_active`] so
//! the overlay draws the centered `"WELCOME TO / ReVIctory"` emblem over the
//! blank `#20202C` backdrop without covering the bottom-right native prompts.

use std::ffi::c_void;
use std::time::Duration;

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_GUARD,
    PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
};

/// Verified build SHA-256 of `game_scarlett_master.exe` (Series 1.0.2.1).
const SUPPORTED_BUILD: &str =
    "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

// Verified RVAs (base 0x140000000):
/// `DAT_147453f10`: non-null while `xg:/xbs_splash.png` loading bar is drawn;
/// cleared to 0 by `FUN_142258d70` once the boot splash ends.
const RVA_SPLASH_TEX: usize = 0x745_3f10;
/// `DAT_149e24e10`: global `*mut fwuiAppManager`.
const RVA_GLOBAL_UI_APP_MGR: usize = 0x9e2_4e10;
/// `FUN_14006e5d0(entries, count, app_hash) -> u8` (`fwuiAppManager::IsAppActive`).
const RVA_IS_UI_APP_ACTIVE: usize = 0x006_e5d0;
/// `FUN_1406affb0(entries, count, out_state, app_hash)` (`fwuiAppManager::GetAppState`).
const RVA_GET_UI_APP_STATE: usize = 0x06a_ffb0;

const fn joaat_lower(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let mut b = bytes[i];
        if b >= b'A' && b <= b'Z' {
            b += 32;
        }
        h = h.wrapping_add(b as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
        i += 1;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h = h.wrapping_add(h << 15);
    h
}

const HASH_BOOT_FLOW: u32 = joaat_lower(b"boot_flow"); // 0xbaab6434
const HASH_SETTINGS_MENU: u32 = joaat_lower(b"settings_menu"); // 0x72417e17
/// Verified `boot_flow` sub-screen state hash while sitting on the blank
/// `#20202C` Initial Interaction Screen (`ACCOUNT PICKER (Y) / PLAYER (A)`).
/// During early boot init and during the `.bik` intro movie after pressing A,
/// `GetAppState(boot_flow)` returns `0xbaab6434` (`boot_flow` root), and on
/// calibration/setup screens it returns their respective screen hashes — so an
/// exact allowlist match guarantees the welcome logo ONLY appears on the IIS
/// prompt screen and vanishes the instant A is pressed.
const STATE_INITIAL_INTERACTION: u32 = 0x4511_6851;

type IsUiAppActiveFn = unsafe extern "system" fn(*const c_void, u16, u32) -> u8;
type GetUiAppStateFn = unsafe extern "system" fn(*const c_void, u16, *mut u32, u32);

fn enabled() -> bool {
    std::env::var_os("VICTORY_BOOT_LOGO").is_none_or(|v| {
        !matches!(
            v.to_string_lossy().trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false"
        )
    })
}

fn is_readable_ptr(addr: usize, len: usize) -> bool {
    if addr < 0x1_0000 || len == 0 {
        return false;
    }
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let ret = unsafe {
        VirtualQuery(
            addr as *const c_void,
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if ret == 0 || mbi.State != MEM_COMMIT {
        return false;
    }
    let prot = mbi.Protect;
    if (prot & (PAGE_NOACCESS | PAGE_GUARD)) != 0 {
        return false;
    }
    let readable = (prot
        & (PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE))
        != 0;
    if !readable {
        return false;
    }
    let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    addr.saturating_add(len) <= region_end
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Snapshot {
    splash_open: bool,
    boot_active: bool,
    settings_active: bool,
    boot_state: u32,
}

impl Snapshot {
    fn show_welcome(self) -> bool {
        !self.splash_open
            && self.boot_active
            && !self.settings_active
            && self.boot_state == STATE_INITIAL_INTERACTION
    }
}

fn read_usize_safe(addr: usize) -> Option<usize> {
    let mut buf = [0u8; std::mem::size_of::<usize>()];
    match victory_gpu::safe_read_bytes(addr, &mut buf) {
        Some(true) => Some(usize::from_ne_bytes(buf)),
        Some(false) => None,
        None => is_readable_ptr(addr, buf.len()).then(|| unsafe { *(addr as *const usize) }),
    }
}

fn read_u16_safe(addr: usize) -> Option<u16> {
    let mut buf = [0u8; 2];
    match victory_gpu::safe_read_bytes(addr, &mut buf) {
        Some(true) => Some(u16::from_ne_bytes(buf)),
        Some(false) => None,
        None => is_readable_ptr(addr, 2).then(|| unsafe { *(addr as *const u16) }),
    }
}

/// Samples the title's live `boot_flow` UI state safely without locking the
/// Windows kernel VAD via `VirtualQuery` (which can stall `GetWriteWatch` on
/// `victory-submit` for >15 ms during gameplay).
///
/// # Safety
/// `base` must be the mapped image base of `game_scarlett_master.exe` matching
/// [`SUPPORTED_BUILD`].
unsafe fn sample(base: usize) -> Snapshot {
    let splash_open = read_usize_safe(base + RVA_SPLASH_TEX).is_some_and(|v| v != 0);

    let Some(mgr) = read_usize_safe(base + RVA_GLOBAL_UI_APP_MGR) else {
        return Snapshot {
            splash_open,
            boot_active: false,
            settings_active: false,
            boot_state: 0,
        };
    };
    let (Some(entries_ptr), Some(count)) = (read_usize_safe(mgr.wrapping_add(0x20)), read_u16_safe(mgr.wrapping_add(0x28))) else {
        return Snapshot {
            splash_open,
            boot_active: false,
            settings_active: false,
            boot_state: 0,
        };
    };
    let entries_len = (count as usize) * 16;
    if count == 0 || count > 256 {
        return Snapshot {
            splash_open,
            boot_active: false,
            settings_active: false,
            boot_state: 0,
        };
    }
    // Validate the entry array via VEH-guarded copy (zero `VirtualQuery` syscalls
    // when `VICTORY_SAFE_COPY` is on); fall back to `is_readable_ptr` only if off.
    let mut probe = [0u8; 256 * 16];
    let entries_ok = match victory_gpu::safe_read_bytes(entries_ptr, &mut probe[..entries_len]) {
        Some(ok) => ok,
        None => is_readable_ptr(entries_ptr, entries_len),
    };
    if !entries_ok {
        return Snapshot {
            splash_open,
            boot_active: false,
            settings_active: false,
            boot_state: 0,
        };
    }

    // SAFETY: `base` matches `SUPPORTED_BUILD` and `entries_ptr..+count*16` is committed & readable.
    let is_active: IsUiAppActiveFn = unsafe { std::mem::transmute(base + RVA_IS_UI_APP_ACTIVE) };
    let get_state: GetUiAppStateFn = unsafe { std::mem::transmute(base + RVA_GET_UI_APP_STATE) };

    let boot_active = unsafe { is_active(entries_ptr as *const c_void, count, HASH_BOOT_FLOW) } != 0;
    let settings_active =
        unsafe { is_active(entries_ptr as *const c_void, count, HASH_SETTINGS_MENU) } != 0;

    let mut boot_state: u32 = 0;
    if boot_active {
        unsafe {
            get_state(entries_ptr as *const c_void, count, &mut boot_state, HASH_BOOT_FLOW);
        }
    }

    Snapshot {
        splash_open,
        boot_active,
        settings_active,
        boot_state,
    }
}

/// Spawns the lightweight background watcher that toggles the centered
/// `"WELCOME TO / ReVIctory"` overlay logo while the title is on its initial
/// `boot_flow` starting screen (`ACCOUNT PICKER (Y) / PLAYER (A)`).
///
/// # Safety
/// `base` must be the mapped image base of the title executable.
pub(crate) unsafe fn start(base: usize, build_hash: &str) {
    if !enabled() {
        return;
    }
    if build_hash != SUPPORTED_BUILD {
        tracing::debug!(build = build_hash, "boot_screen: build hash not matched; welcome logo disabled");
        return;
    }
    tracing::info!("boot_screen: welcome logo watcher started (VICTORY_BOOT_LOGO=0 disables)");
    let _ = std::thread::Builder::new()
        .name("victory-boot-screen".to_owned())
        .spawn(move || {
            let mut last_snap: Option<Snapshot> = None;
            let mut last_shown = false;
            let mut saw_boot_flow = false;
            let mut left_boot_flow = false;

            loop {
                // SAFETY: `base` stays mapped for the lifetime of the title process.
                let snap = unsafe { sample(base) };
                if snap.boot_active {
                    saw_boot_flow = true;
                    left_boot_flow = false;
                } else if saw_boot_flow {
                    left_boot_flow = true;
                }

                let shown = snap.show_welcome();
                if last_snap != Some(snap) {
                    tracing::info!(
                        splash_open = snap.splash_open,
                        boot_active = snap.boot_active,
                        settings_active = snap.settings_active,
                        boot_state = format_args!("{:#010x}", snap.boot_state),
                        shown,
                        "boot_screen: state changed"
                    );
                    last_snap = Some(snap);
                }
                if shown != last_shown {
                    victory_gpu::overlay::feed::set_boot_screen_active(shown);
                    last_shown = shown;
                }

                let delay = if left_boot_flow {
                    Duration::from_millis(500)
                } else {
                    Duration::from_millis(16)
                };
                std::thread::sleep(delay);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_verified_game_constants() {
        assert_eq!(HASH_BOOT_FLOW, 0xbaab_6434);
        assert_eq!(HASH_SETTINGS_MENU, 0x7241_7e17);
        assert_eq!(STATE_INITIAL_INTERACTION, 0x4511_6851);
    }

    #[test]
    fn welcome_gate_only_matches_initial_interaction_screen() {
        let iis = Snapshot {
            splash_open: false,
            boot_active: true,
            settings_active: false,
            boot_state: STATE_INITIAL_INTERACTION,
        };
        assert!(iis.show_welcome());
        assert!(!Snapshot { splash_open: true, ..iis }.show_welcome());
        assert!(!Snapshot { boot_active: false, ..iis }.show_welcome());
        assert!(!Snapshot { settings_active: true, ..iis }.show_welcome());
        assert!(!Snapshot { boot_state: 0, ..iis }.show_welcome());
        // `boot_flow` root state (pre-IIS init & .bik intro movie after pressing A).
        assert!(!Snapshot { boot_state: HASH_BOOT_FLOW, ..iis }.show_welcome());
        // Calibration / other boot_flow screens.
        assert!(!Snapshot { boot_state: 0x20e5_8783, ..iis }.show_welcome());
    }
}
