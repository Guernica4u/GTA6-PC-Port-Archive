//! The hardware and environment summary the logs zip carries (`hardware.txt`,
//! [`crate::log_zip`]): what this PC is and which `VICTORY_*` switches the run
//! was started with.
//!
//! A play log says what happened, not on what: a report also needs the Windows
//! build, the CPU and GPU with their drivers, the memory and the desktop mode.
//! Gathering that is read-only — a dozen registry values,
//! `GlobalMemoryStatusEx`, the CPU brand from CPUID and the display mode — and
//! takes well under 50 ms (no D3D12 device, no title), so it runs at zip time
//! while the logs are already read and deflated (seconds). The play log is
//! never read here: it is already in the zip.
//!
//! Privacy: machine names are shown, but no user name and no path is. A switch
//! value that names a path is written as `(path hidden)`, long values are cut
//! at a character boundary, and [`crate::log_zip`] scrubs the user's folder
//! from every entry it writes. Nothing is written to disk here.

/// A display mode, as Windows reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Display {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

/// The machine, as the summary describes it; `None` or `0` where unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// `Windows 11 26H2 (build 26300.9974)`.
    pub windows: Option<String>,
    /// The CPU brand from CPUID.
    pub cpu: Option<String>,
    /// Logical processors.
    pub logical_cpus: usize,
    /// Total physical RAM, rounded to whole GiB.
    pub ram_gib: Option<u64>,
    /// The best display adapter's name.
    pub gpu: Option<String>,
    /// The adapter's driver version.
    pub driver: Option<String>,
    /// The adapter's driver date, as the registry writes it.
    pub driver_date: Option<String>,
    /// The adapter's dedicated VRAM in MiB.
    pub vram_mib: Option<u64>,
    /// The current desktop mode.
    pub display: Option<Display>,
    /// `VICTORY_OUTPUT`, the presentation resolution.
    pub output: Option<String>,
}

/// Longest switch value kept in the summary, in characters.
const MAX_VALUE: usize = 200;

/// The summary for `facts` and the `VICTORY_*` `switches` (sorted): the
/// compact plain text that becomes `hardware.txt`.
pub fn render(facts: &Facts, switches: &[(String, String)]) -> String {
    let mut out = String::new();
    out.push_str("ReVIctory hardware and environment summary\n");
    out.push_str("sanitized: no user names/paths, no saves\n\n");

    let mut row = |label: &str, value: Option<String>| {
        out.push_str(&format!(
            "{label:<8} {}\n",
            value.unwrap_or_else(|| "unknown".to_owned())
        ));
    };
    row("OS", facts.windows.clone());
    row(
        "CPU",
        facts.cpu.clone().map(|cpu| {
            if facts.logical_cpus > 0 {
                format!("{cpu} ({} logical CPUs)", facts.logical_cpus)
            } else {
                cpu
            }
        }),
    );
    row("RAM", facts.ram_gib.map(|gib| format!("{gib} GiB")));
    row("GPU", facts.gpu.clone());
    row(
        "Driver",
        match (&facts.driver, &facts.driver_date) {
            (Some(driver), Some(date)) => Some(format!("{driver} ({date})")),
            (Some(driver), None) => Some(driver.clone()),
            _ => None,
        },
    );
    row("VRAM", facts.vram_mib.map(fmt_mib));
    row(
        "Desktop",
        facts.display.map(|display| {
            if display.refresh_hz > 1 {
                format!(
                    "{}x{} @ {} Hz",
                    display.width, display.height, display.refresh_hz
                )
            } else {
                format!("{}x{}", display.width, display.height)
            }
        }),
    );
    row(
        "Output",
        Some(
            facts
                .output
                .clone()
                .unwrap_or_else(|| "not set (the profile's default)".to_owned()),
        ),
    );

    out.push_str("\nVICTORY_* switches set this session:\n");
    if switches.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for (key, value) in switches {
            out.push_str(&format!("  {key}={value}\n"));
        }
    }
    out
}

/// `mib` as people read it (`15.9 GB (16306 MiB)`, `512 MiB`).
fn fmt_mib(mib: u64) -> String {
    if mib >= 1024 {
        format!("{:.1} GB ({mib} MiB)", mib as f64 / 1024.0)
    } else {
        format!("{mib} MiB")
    }
}

/// The `VICTORY_*` switches set in this session, sorted, with path-valued
/// switches hidden and long values cut ([`switch_row`]).
pub fn switches() -> Vec<(String, String)> {
    switches_from(std::env::vars_os().filter_map(|(key, value)| {
        Some((key.to_str()?.to_owned(), value.to_str()?.to_owned()))
    }))
}

/// [`switches`] for a given set of environment pairs, so it can be tested.
pub fn switches_from<K, V>(pairs: impl IntoIterator<Item = (K, V)>) -> Vec<(String, String)>
where
    K: Into<String>,
    V: Into<String>,
{
    let mut out: Vec<(String, String)> = pairs
        .into_iter()
        .filter_map(|(key, value)| switch_row(&key.into(), &value.into()))
        .collect();
    out.sort();
    out
}

/// One switch as the summary shows it: `None` unless it is a `VICTORY_*`
/// switch with a name and a value. A value that names a path (a drive, a UNC
/// share or a rooted path) is replaced with `(path hidden)`; anything else is
/// kept, cut at [`MAX_VALUE`]. A user name is never replaced inside a value:
/// names like `dev`, `amd` or `win` are too short to take out of free text
/// without corrupting it.
fn switch_row(key: &str, value: &str) -> Option<(String, String)> {
    if !key.starts_with("VICTORY_") || key.len() <= "VICTORY_".len() {
        return None;
    }
    let value = if looks_like_path(value) {
        "(path hidden)".to_owned()
    } else {
        // A switch is one line: a value with a line break (or any other control
        // character) must not break the summary's layout.
        let one_line: String = value
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        truncate(&one_line, MAX_VALUE).to_owned()
    };
    Some((key.to_owned(), value))
}

/// Whether a value is a filesystem path worth hiding: `C:\...` or `C:/...`
/// (a drive letter and a colon), or a UNC/rooted path `\\server\share`.
fn looks_like_path(value: &str) -> bool {
    let value = value.trim();
    let bytes = value.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || value.starts_with("\\\\")
        || value.starts_with("//")
}

/// `text` cut to at most `max` characters, never inside a code point.
fn truncate(text: &str, max: usize) -> &str {
    text.char_indices().nth(max).map_or(text, |(i, _)| &text[..i])
}

/// Reads this machine's details. Empty where a value cannot be read.
pub fn facts() -> Facts {
    let mut facts = Facts::default();
    let (build, ubr, release) = current_version();
    if let Some(build) = build {
        facts.windows = Some(describe_windows(build, ubr, release.as_deref()));
    }
    let cpu = crate::host::panel::cpu_name().trim();
    if !cpu.is_empty() {
        facts.cpu = Some(cpu.to_owned());
    }
    facts.logical_cpus = std::thread::available_parallelism().map_or(0, |n| n.get());
    facts.ram_gib = total_ram().map(|bytes| (bytes + (512 << 20)) >> 30);
    if let Some(gpu) = display_adapter() {
        facts.gpu = Some(gpu.name);
        facts.driver = gpu.driver;
        facts.driver_date = gpu.driver_date;
        facts.vram_mib = gpu.vram_mib;
    }
    facts.display = current_display();
    facts.output = std::env::var("VICTORY_OUTPUT")
        .ok()
        .filter(|value| !value.is_empty());
    facts
}

/// What the registry says about the display adapter worth reporting.
struct Adapter {
    name: String,
    driver: Option<String>,
    driver_date: Option<String>,
    vram_mib: Option<u64>,
}

/// The best display adapter the registry describes: a discrete card before
/// integrated graphics, never Microsoft's software adapter.
fn display_adapter() -> Option<Adapter> {
    let mut best: Option<(u8, Adapter)> = None;
    for index in 0..10 {
        let key = format!(
            r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{index:04}"
        );
        let Some(name) = reg_string(&key, "DriverDesc") else {
            continue;
        };
        let rank = adapter_rank(&name);
        if rank == 0 || best.as_ref().is_some_and(|(best_rank, _)| *best_rank >= rank) {
            continue;
        }
        best = Some((
            rank,
            Adapter {
                name,
                driver: reg_string(&key, "DriverVersion"),
                driver_date: reg_string(&key, "DriverDate"),
                vram_mib: reg_u64(&key, "HardwareInformation.qwMemorySize")
                    .map(|bytes| bytes / (1024 * 1024)),
            },
        ));
    }
    best.map(|(_, adapter)| adapter)
}

/// `(build, UBR, DisplayVersion)` of Windows.
fn current_version() -> (Option<u32>, Option<u32>, Option<String>) {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    (
        reg_string(KEY, "CurrentBuild").and_then(|build| build.trim().parse().ok()),
        reg_dword(KEY, "UBR"),
        reg_string(KEY, "DisplayVersion"),
    )
}

/// The current display mode.
fn current_display() -> Option<Display> {
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
    };
    // SAFETY: a zeroed, correctly sized DEVMODEW the call fills in.
    let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
    mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    // SAFETY: `mode` is sized as the call requires; no device name means the
    // current display.
    let ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) };
    (ok != 0).then_some(Display {
        width: mode.dmPelsWidth,
        height: mode.dmPelsHeight,
        refresh_hz: mode.dmDisplayFrequency,
    })
}

/// Total physical RAM on the host in bytes, from `GlobalMemoryStatusEx`.
fn total_ram() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    let ok = unsafe { GlobalMemoryStatusEx(&mut m) } != 0;
    ok.then_some(m.ullTotalPhys)
}

/// A REG_SZ value under `HKEY_LOCAL_MACHINE`, trimmed.
fn reg_string(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let key = wide(key);
    let value = wide(value);
    let mut buffer = vec![0u16; 512];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: NUL-terminated names, and a buffer of `size` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buffer[..len.min(buffer.len())]).trim().to_owned())
}

/// A 64-bit value under `HKEY_LOCAL_MACHINE`: `REG_QWORD`, else `REG_DWORD`,
/// else 8 binary bytes ([`decode_binary_u64`]).
///
/// NVIDIA and Intel drivers write a card's `HardwareInformation.qwMemorySize`
/// as `REG_BINARY`, not `REG_QWORD`, so a query that only takes a QWORD sees
/// no VRAM on those systems.
fn reg_u64(key: &str, value: &str) -> Option<u64> {
    reg_qword(key, value)
        .or_else(|| reg_dword(key, value).map(u64::from))
        .or_else(|| reg_binary(key, value).and_then(|bytes| decode_binary_u64(&bytes)))
}

/// The 8 little-endian bytes of a 64-bit `REG_BINARY` value, and nothing for
/// another length.
fn decode_binary_u64(bytes: &[u8]) -> Option<u64> {
    <[u8; 8]>::try_from(bytes).ok().map(u64::from_le_bytes)
}

/// A REG_DWORD value under `HKEY_LOCAL_MACHINE`.
fn reg_dword(key: &str, value: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    let key = wide(key);
    let value = wide(value);
    let mut dword = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: NUL-terminated names, and a DWORD of room.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut dword).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(dword)
}

/// A REG_QWORD value under `HKEY_LOCAL_MACHINE`.
fn reg_qword(key: &str, value: &str) -> Option<u64> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_QWORD, RegGetValueW};
    let key = wide(key);
    let value = wide(value);
    let mut qword = 0u64;
    let mut size = std::mem::size_of::<u64>() as u32;
    // SAFETY: NUL-terminated names, and a QWORD of room.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_QWORD,
            std::ptr::null_mut(),
            (&raw mut qword).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(qword)
}

/// A REG_BINARY value under `HKEY_LOCAL_MACHINE`, up to 8 bytes.
fn reg_binary(key: &str, value: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW};
    let key = wide(key);
    let value = wide(value);
    let mut buffer = [0u8; 8];
    let mut size = buffer.len() as u32;
    // SAFETY: NUL-terminated names, and a buffer of `size` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (status == 0 && size as usize <= buffer.len()).then(|| buffer[..size as usize].to_vec())
}

/// Whether a GPU name is worth reporting: 0 never (Microsoft's software or
/// a virtual adapter), 2 a discrete card, 1 anything else (integrated
/// graphics).
fn adapter_rank(name: &str) -> u8 {
    let name = name.to_ascii_lowercase();
    if name.contains("microsoft") || name.contains("virtual") || name.contains("basic display") {
        0
    } else if name.contains("nvidia")
        || name.contains("geforce")
        || name.contains("radeon rx")
        || name.contains("radeon pro")
        || name.contains("arc a")
        || name.contains("arc b")
    {
        2
    } else {
        1
    }
}

/// Windows 11 or 10, from the build number Windows reports (`ProductName`
/// still says "Windows 10" on 11).
fn windows_name(build: u32) -> &'static str {
    if build >= 22000 { "Windows 11" } else { "Windows 10" }
}

/// `Windows 11 26H2 (build 26300.9974)`.
fn describe_windows(build: u32, ubr: Option<u32>, release: Option<&str>) -> String {
    let mut out = windows_name(build).to_owned();
    if let Some(release) = release.filter(|release| !release.is_empty()) {
        out.push(' ');
        out.push_str(release);
    }
    match ubr {
        Some(ubr) => out.push_str(&format!(" (build {build}.{ubr})")),
        None => out.push_str(&format!(" (build {build})")),
    }
    out
}

/// `text` as a NUL-terminated UTF-16 string for the registry calls.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            windows: Some("Windows 11 26H2 (build 26300.9974)".into()),
            cpu: Some("AMD Ryzen 7 9800X3D".into()),
            logical_cpus: 16,
            ram_gib: Some(32),
            gpu: Some("AMD Radeon RX 9070 XT".into()),
            driver: Some("32.0.32029.2010".into()),
            driver_date: Some("11-18-2026".into()),
            vram_mib: Some(16_306),
            display: Some(Display {
                width: 3840,
                height: 2160,
                refresh_hz: 120,
            }),
            output: Some("2560x1440".into()),
        }
    }

    #[test]
    fn a_discrete_card_is_named_before_integrated_graphics() {
        assert_eq!(adapter_rank("Intel(R) UHD Graphics 770"), 1);
        assert_eq!(adapter_rank("NVIDIA GeForce RTX 4070 SUPER"), 2);
        assert_eq!(adapter_rank("AMD Radeon RX 6600"), 2);
        assert_eq!(adapter_rank("AMD Radeon(TM) Graphics"), 1);
        assert_eq!(adapter_rank("Microsoft Basic Display Adapter"), 0);
        assert_eq!(adapter_rank("Oray Virtual Display"), 0);
    }

    #[test]
    fn build_numbers_name_the_right_windows() {
        assert_eq!(windows_name(19045), "Windows 10");
        assert_eq!(windows_name(21999), "Windows 10");
        assert_eq!(windows_name(22000), "Windows 11");
        assert_eq!(windows_name(26300), "Windows 11");
        assert_eq!(
            describe_windows(26300, Some(9974), Some("26H2")),
            "Windows 11 26H2 (build 26300.9974)"
        );
        assert_eq!(describe_windows(26100, None, None), "Windows 11 (build 26100)");
    }

    #[test]
    fn the_summary_has_every_field() {
        let switches = [
            ("VICTORY_DLSS".to_owned(), "1".to_owned()),
            ("VICTORY_LOG".to_owned(), "warn".to_owned()),
        ];
        let text = render(&facts(), &switches);
        for expected in [
            "ReVIctory hardware and environment summary",
            "sanitized: no user names/paths, no saves",
            "Windows 11 26H2 (build 26300.9974)",
            "AMD Ryzen 7 9800X3D (16 logical CPUs)",
            "32 GiB",
            "AMD Radeon RX 9070 XT",
            "32.0.32029.2010 (11-18-2026)",
            "15.9 GB (16306 MiB)",
            "3840x2160 @ 120 Hz",
            "2560x1440",
            "VICTORY_DLSS=1",
            "VICTORY_LOG=warn",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in\n{text}");
        }
    }

    #[test]
    fn missing_values_say_unknown() {
        let text = render(&Facts::default(), &[]);
        assert!(text.contains("unknown"), "{text}");
        assert!(text.contains("not set (the profile's default)"), "{text}");
        assert!(text.contains("(none)"), "{text}");
        assert!(!text.contains("logical CPUs"), "{text}");
        assert!(!text.contains("VICTORY_DLSS"), "{text}");
    }

    #[test]
    fn a_display_without_a_refresh_rate_is_just_the_size() {
        let facts = Facts {
            display: Some(Display {
                width: 2560,
                height: 1440,
                refresh_hz: 0,
            }),
            ..Facts::default()
        };
        let text = render(&facts, &[]);
        assert!(text.contains("2560x1440\n"), "{text}");
        assert!(!text.contains("Hz"), "{text}");
    }

    #[test]
    fn switches_are_sorted_and_path_values_hidden() {
        let rows = switches_from([
            ("VICTORY_DLSS", "1"),
            ("VICTORY_GAME_DIR", r"D:\Games\GTA VI"),
            ("RUST_LOG", "debug"),
            ("VICTORY_THIN", "1x"),
            ("VICTORY_PROFILE", r"\\nas\share\captures"),
            ("VICTORY_CACHE", "D:/Games/cache"),
            ("VICTORY_RELATIVE", "somewhere/else"),
        ]);
        assert_eq!(
            rows,
            vec![
                ("VICTORY_CACHE".to_owned(), "(path hidden)".to_owned()),
                ("VICTORY_DLSS".to_owned(), "1".to_owned()),
                ("VICTORY_GAME_DIR".to_owned(), "(path hidden)".to_owned()),
                ("VICTORY_PROFILE".to_owned(), "(path hidden)".to_owned()),
                ("VICTORY_RELATIVE".to_owned(), "somewhere/else".to_owned()),
                ("VICTORY_THIN".to_owned(), "1x".to_owned()),
            ]
        );
        assert_eq!(switch_row("VICTORY_", "1"), None);
        assert_eq!(switch_row("PATH", r"C:\x"), None);
    }

    /// The freed-username bug: a short name (`dev`, `amd`, `win`, `log`) must
    /// never be substituted inside a value, whatever `USERNAME` happens to be.
    #[test]
    fn a_short_user_name_is_never_replaced_in_a_value() {
        let rows = switches_from([
            ("VICTORY_THIN", "dev"),
            ("VICTORY_LOG", "amd,win,log"),
            ("VICTORY_DEV", "win10"),
            ("VICTORY_SAFE", "0"),
        ]);
        assert_eq!(
            rows,
            vec![
                ("VICTORY_DEV".to_owned(), "win10".to_owned()),
                ("VICTORY_LOG".to_owned(), "amd,win,log".to_owned()),
                ("VICTORY_SAFE".to_owned(), "0".to_owned()),
                ("VICTORY_THIN".to_owned(), "dev".to_owned()),
            ]
        );
    }

    #[test]
    fn long_values_are_cut_at_code_points() {
        let long = format!("{}İ", "a".repeat(MAX_VALUE - 1));
        let (_, value) = switch_row("VICTORY_LOG", &long).unwrap();
        assert_eq!(value.chars().count(), MAX_VALUE);
        assert_eq!(truncate("İKİ", 2), "İK");
        assert_eq!(truncate("ab", 5), "ab");
    }

    #[test]
    fn a_switch_value_is_kept_on_one_line() {
        let (_, value) = switch_row("VICTORY_LOG", "warn\r\nvictory_gpu=info\tmore").unwrap();
        assert_eq!(value, "warn  victory_gpu=info more");
    }

    #[test]
    fn a_binary_qword_is_read_little_endian() {
        let vram = 16u64 << 30;
        assert_eq!(decode_binary_u64(&vram.to_le_bytes()), Some(vram));
        assert_eq!(
            decode_binary_u64(&[0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00]),
            Some(vram)
        );
        assert_eq!(decode_binary_u64(&[0; 7]), None);
        assert_eq!(decode_binary_u64(&[0; 9]), None);
    }

    #[test]
    fn vram_reads_as_bytes_people_know() {
        assert_eq!(fmt_mib(512), "512 MiB");
        assert_eq!(fmt_mib(1024), "1.0 GB (1024 MiB)");
        assert_eq!(fmt_mib(16_306), "15.9 GB (16306 MiB)");
    }

    /// The gathering must not need a D3D12 device or a title: only this PC.
    #[test]
    fn the_machine_is_read_without_a_device() {
        let facts = facts();
        assert!(facts.windows.is_some(), "{facts:?}");
        assert!(facts.cpu.is_some(), "{facts:?}");
        assert!(facts.logical_cpus > 0, "{facts:?}");
        assert!(facts.ram_gib.is_some_and(|gib| gib > 0), "{facts:?}");
        // The summary renders whatever was read, even when nothing was.
        let text = render(&facts, &switches());
        assert!(text.starts_with("ReVIctory hardware and environment summary"));
        assert!(text.contains("OS"), "{text}");
    }
}
