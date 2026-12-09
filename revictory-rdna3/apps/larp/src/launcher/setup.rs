//! The setup wizard: shown at the very first start of the program (no
//! `launcher.txt` yet) and by `ReVictory-RDNA3.exe setup`. In English and
//! Simplified Chinese, it walks through
//!
//! 1. what it does,
//! 2. a check of the PC (Windows, the graphics card and its driver, memory,
//!    the page file, the processor, disk space), with a button where a fix
//!    can be made from here,
//! 3. the game (`game_scarlett_master.exe` of the user's own copy),
//! 4. installing: this program copied to a folder of its own, its packed
//!    folders written beside it, shortcuts, the high-performance graphics
//!    card for it, the launcher's settings pointed at the game, and the
//!    guide written beside it,
//! 5. the end: start it, open the guide.
//!
//! What it says of hardware and drivers is what was measured or what larp
//! needs; the guide (`guide.html`) has the rest, with what is advice marked
//! as advice.

use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, DEFAULT_CHARSET, DT_CENTER, DT_EDITCONTROL, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteObject,
    FW_NORMAL, UpdateWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{TITLE, i18n, wide};

/// What the wizard ended with.
pub(super) enum Outcome {
    /// Closed before installing (or after, without starting).
    Closed,
    /// Start the launcher: this program, or the copy installed elsewhere.
    Start(PathBuf),
    /// Updated: the new version was put in this program's place and started.
    Restarted,
}

/// The text in the chosen language.
fn t<'a>(en: &'a str, zh: &'a str) -> &'a str {
    if i18n::chinese() { zh } else { en }
}

// ---------------------------------------------------------------------------
// The checks
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Level {
    Good,
    Note,
    Warn,
    Bad,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fix {
    None,
    PageFile,
    DriverPage(&'static str),
    AmdSoftware,
}

struct Check {
    level: Level,
    what: String,
    detail: String,
    fix: Fix,
}

const AMD_DRIVERS: &str = "https://www.amd.com/en/support/download/drivers.html";
const NVIDIA_DRIVERS: &str = "https://www.nvidia.com/en-us/drivers/";
const AMD_SOFTWARE: &str = r"C:\Program Files\AMD\CNext\CNext\RadeonSoftware.exe";

/// A driver this many days old or more is called old.
const DRIVER_OLD_DAYS: i64 = 180;

/// The display driver of the adapter named `name`, from its class key:
/// (driver version, its date as `M-D-YYYY`, AMD Software's version).
fn driver_of(name: &str) -> Option<(String, String, Option<String>)> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let get = |key: &str, value: &str| -> Option<String> {
        let (key, value) = (wide(key), wide(value));
        let mut buf = vec![0u16; 512];
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: NUL-terminated names and a buffer of `bytes` bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        (status == 0).then(|| {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..n]).trim().to_owned()
        })
    };
    for i in 0..32 {
        let key = format!(
            r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e968-e325-11ce-bfc1-08002be10318}}\{i:04}"
        );
        if get(&key, "DriverDesc").is_some_and(|d| d.eq_ignore_ascii_case(name.trim())) {
            return Some((
                get(&key, "DriverVersion").unwrap_or_default(),
                get(&key, "DriverDate").unwrap_or_default(),
                get(&key, "RadeonSoftwareVersion"),
            ));
        }
    }
    None
}

/// Days since 1970 of a `M-D-YYYY` date.
fn days_of(date: &str) -> Option<i64> {
    let mut parts = date.split(['-', '/']).map(|p| p.trim().parse::<i64>());
    let (m, d, y) = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn today() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| (d.as_secs() / 86_400) as i64)
}

/// NVIDIA's driver number (`560.94`) from its Windows version (`32.0.15.6094`).
fn nvidia_number(version: &str) -> Option<String> {
    if !version.is_ascii() {
        return None;
    }
    let parts: Vec<&str> = version.split('.').collect();
    let tail = format!("{}{}", parts.get(2)?, parts.get(3)?);
    let digits = &tail[tail.len().checked_sub(5)?..];
    Some(format!("{}.{}", &digits[..3], &digits[3..]))
}

/// Windows' build number and whether it is Windows 11.
fn windows_build() -> Option<u32> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let (key, value) = (wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), wide("CurrentBuildNumber"));
    let mut buf = [0u16; 32];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: NUL-terminated names and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr().cast(), &mut bytes)
    };
    if status != 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n]).trim().parse().ok()
}

fn total_ram_mb() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return 0;
    }
    m.ullTotalPhys >> 20
}

/// Free space, in GB, of the drive holding `path` (or its nearest existing parent).
fn free_gb(path: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut at = path.to_path_buf();
    while !at.exists() {
        at = at.parent()?.to_path_buf();
    }
    let root = wide(&at.to_string_lossy());
    let mut free = 0u64;
    // SAFETY: a NUL-terminated path and a live output.
    let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut free, null_mut(), null_mut()) };
    (ok != 0).then_some(free >> 30)
}

/// Whether the card is an RX 7000 (RDNA 3), the one this build is tuned on.
pub(super) fn is_rx7000(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    ["RX 7600", "RX 7650", "RX 7700", "RX 7800", "RX 7900"].iter().any(|m| n.contains(m))
}

fn checks() -> Vec<Check> {
    let mut out = Vec::new();
    let zh = i18n::chinese();

    // Windows
    let build = windows_build().unwrap_or(0);
    let name = if build >= 22_000 { "Windows 11" } else { "Windows 10" };
    out.push(if build >= 19_041 {
        Check { level: Level::Good, what: "Windows".into(), detail: format!("{name} ({build})"), fix: Fix::None }
    } else {
        Check {
            level: Level::Bad,
            what: "Windows".into(),
            detail: if zh {
                format!("{name}（{build}）：需要 Windows 10 2004（19041）或更新版本，D3D12 运行库需要它")
            } else {
                format!("{name} ({build}): Windows 10 2004 (19041) or newer is needed for the D3D12 runtime")
            },
            fix: Fix::None,
        }
    });

    // The graphics card, and which one Windows hands this program first.
    let gpus = crate::support::adapters::probe_all_adapters();
    let best = crate::support::adapters::probe_preferred_adapter();
    match &best {
        Some(g) => {
            let gb = g.vram_mb / 1024;
            let (level, detail) = if is_rx7000(&g.name) {
                (Level::Good, if zh { format!("{}，{gb} GB：本版本就是在 RX 7000 上调校的", g.name) } else { format!("{}, {gb} GB: this build is tuned on RX 7000", g.name) })
            } else if g.vendor_id == crate::support::adapters::VENDOR_INTEL || gb < 8 {
                (Level::Warn, if zh { format!("{}，{gb} GB：显存不足 8 GB 或是集成显卡，画面可能卡顿或崩溃", g.name) } else { format!("{}, {gb} GB: under 8 GB of graphics memory or an integrated GPU; expect stutter or crashes", g.name) })
            } else {
                (Level::Note, if zh { format!("{}，{gb} GB：可以运行，与 larp 相同；本版本在 RX 7000 上调校", g.name) } else { format!("{}, {gb} GB: works as with larp; this build is tuned on RX 7000", g.name) })
            };
            out.push(Check { level, what: t("Graphics card", "显卡").into(), detail, fix: Fix::None });
            if gpus.len() > 1 {
                out.push(Check {
                    level: Level::Note,
                    what: t("Several GPUs", "多块显卡").into(),
                    detail: if zh {
                        format!("将为本程序设置 Windows 的“高性能”显卡（{}），在安装这一步完成", g.name)
                    } else {
                        format!("Setup sets Windows' high-performance GPU ({}) for this program at the install step", g.name)
                    },
                    fix: Fix::None,
                });
            }
            // The driver.
            let page = if g.vendor_id == crate::support::adapters::VENDOR_NVIDIA { NVIDIA_DRIVERS } else { AMD_DRIVERS };
            match driver_of(&g.name) {
                Some((version, date, amd)) => {
                    let shown = match (&amd, g.vendor_id) {
                        (Some(v), _) => format!("AMD Software {v}"),
                        (None, crate::support::adapters::VENDOR_NVIDIA) => nvidia_number(&version).map_or(version.clone(), |n| format!("NVIDIA {n}")),
                        _ => version.clone(),
                    };
                    let age = days_of(&date).map(|d| today() - d);
                    let old = age.is_some_and(|a| a >= DRIVER_OLD_DAYS);
                    out.push(Check {
                        level: if old { Level::Warn } else { Level::Good },
                        what: t("Graphics driver", "显卡驱动").into(),
                        detail: match (old, zh) {
                            (true, true) => format!("{shown}（{date}）：已超过半年，建议首次启动前更新（更新后驱动会重新编译着色器）"),
                            (true, false) => format!("{shown} ({date}): over half a year old; update it before the first start (an update makes the driver compile shaders again)"),
                            (false, true) => format!("{shown}（{date}）"),
                            (false, false) => format!("{shown} ({date})"),
                        },
                        fix: Fix::DriverPage(page),
                    });
                }
                None => out.push(Check {
                    level: Level::Warn,
                    what: t("Graphics driver", "显卡驱动").into(),
                    detail: t("Not found: install the card maker's driver", "未找到：请安装显卡厂商的驱动").into(),
                    fix: Fix::DriverPage(page),
                }),
            }
            if g.vendor_id == crate::support::adapters::VENDOR_AMD && Path::new(AMD_SOFTWARE).is_file() {
                out.push(Check {
                    level: Level::Note,
                    what: t("AMD Software", "AMD 软件").into(),
                    detail: t(
                        "Keep Radeon Chill, Boost and frame-rate limits off for the game: they change frame rate and resolution behind the game's back (see the guide)",
                        "游戏时请关闭 Radeon Chill、Boost 和帧率限制：它们会在游戏不知情时改变帧率和分辨率（见教程）",
                    )
                    .into(),
                    fix: Fix::AmdSoftware,
                });
            }
        }
        None => out.push(Check {
            level: Level::Bad,
            what: t("Graphics card", "显卡").into(),
            detail: t("No Direct3D 12 graphics card found", "没有找到支持 Direct3D 12 的显卡").into(),
            fix: Fix::DriverPage(AMD_DRIVERS),
        }),
    }

    // Memory and the page file.
    let ram = total_ram_mb();
    let ram_gb = (ram as f64 / 1024.0).round() as u64;
    out.push(Check {
        level: if ram >= 30_000 { Level::Good } else if ram >= 15_000 { Level::Warn } else { Level::Bad },
        what: t("Memory", "内存").into(),
        detail: if ram >= 30_000 {
            format!("{ram_gb} GB")
        } else if zh {
            format!("{ram_gb} GB：建议 32 GB，游戏按主机的 16 GB 共享内存来用内存")
        } else {
            format!("{ram_gb} GB: 32 GB recommended; the game uses memory as a console with 16 GB shared")
        },
        fix: Fix::None,
    });
    let page = super::pagefile::probe();
    out.push(match page.health() {
        super::pagefile::PagefileHealth::Ok => Check {
            level: Level::Good,
            what: t("Page file", "虚拟内存（页面文件）").into(),
            detail: page.live_gb_text(),
            fix: Fix::None,
        },
        super::pagefile::PagefileHealth::PendingReboot => Check {
            level: Level::Warn,
            what: t("Page file", "虚拟内存（页面文件）").into(),
            detail: if zh { format!("已设为 {}：重启 Windows 后生效", page.configured_text()) } else { format!("Set to {}: restart Windows for it to apply", page.configured_text()) },
            fix: Fix::None,
        },
        super::pagefile::PagefileHealth::Low => Check {
            level: Level::Warn,
            what: t("Page file", "虚拟内存（页面文件）").into(),
            detail: if zh {
                format!("{}：建议 32 GB 以上。太小是运行一段时间后崩溃最常见的原因", page.live_gb_text())
            } else {
                format!("{}: 32 GB or more recommended. Too small is the most common cause of crashes after a while", page.live_gb_text())
            },
            fix: Fix::PageFile,
        },
    });

    // Processor: the pipeline workers use three quarters of its threads.
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
    out.push(Check {
        level: if threads >= 12 { Level::Good } else if threads >= 8 { Level::Note } else { Level::Warn },
        what: t("Processor", "处理器").into(),
        detail: if threads >= 12 {
            format!("{threads} {}", t("threads", "线程"))
        } else if zh {
            format!("{threads} 线程：首次启动编译着色器和管线会更久")
        } else {
            format!("{threads} threads: the first start's shader and pipeline compile takes longer")
        },
        fix: Fix::None,
    });

    // Disk: caches and saves live under %LOCALAPPDATA% (about 7 GB on the
    // test PC after some play; 20 GB leaves room).
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let gb = free_gb(Path::new(&local)).unwrap_or(0);
        out.push(Check {
            level: if gb >= 20 { Level::Good } else { Level::Warn },
            what: t("Disk space", "磁盘空间").into(),
            detail: if gb >= 20 {
                if zh { format!("系统盘可用 {gb} GB") } else { format!("{gb} GB free where caches and saves go") }
            } else if zh {
                format!("系统盘可用 {gb} GB：缓存和存档放在这里，建议至少 20 GB")
            } else {
                format!("{gb} GB free where caches and saves go (%LOCALAPPDATA%): 20 GB or more recommended")
            },
            fix: Fix::None,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Installing
// ---------------------------------------------------------------------------

const EXE_NAME: &str = "ReVictory-RDNA3.exe";
/// The guide, written beside the installed program.
const GUIDE: &str = include_str!("../../assets/guide.html");
pub(super) const GUIDE_NAME: &str = "ReVictory-RDNA3 Guide.html";

/// Where the program goes when nothing else is chosen: a folder of its own
/// on the system drive (not Program Files: it writes files beside itself).
fn default_install_dir() -> PathBuf {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    PathBuf::from(format!(r"{drive}\Games\ReVictory-RDNA3"))
}

/// The game where it is found without asking: beside this program, or in
/// a launcher setting kept from before.
fn found_game() -> Option<PathBuf> {
    let beside = super::here().join(TITLE);
    if beside.is_file() {
        return Some(beside);
    }
    let kept = super::choices::lines(&super::read("launcher.txt")).get("exe").cloned()?;
    let kept = PathBuf::from(kept.trim());
    kept.is_file().then_some(kept)
}

/// Whether a folder is unsuitable for the program: Program Files (writes
/// there need administrator rights), or not a full path. (The game's own
/// folder is allowed: the program finds the game beside it.)
fn install_dir_problem(dir: &Path) -> Option<&'static str> {
    let s = dir.to_string_lossy().to_ascii_lowercase();
    if s.contains(r"\program files") {
        return Some(t(
            "Not Program Files: the program writes files beside itself there, which needs administrator rights.",
            "不要选 Program Files：程序会在自己旁边写文件，那里需要管理员权限。",
        ));
    }
    if s.trim().is_empty() || dir.is_relative() {
        return Some(t("Choose a full folder path.", "请选择完整的文件夹路径。"));
    }
    None
}

/// One step of the install, for the report.
struct Done {
    ok: bool,
    text: String,
}

struct Plan {
    game: PathBuf,
    dir: PathBuf,
    desktop: bool,
    start_menu: bool,
    gpu_pref: bool,
}

fn install(plan: &Plan) -> (Vec<Done>, Option<PathBuf>) {
    let mut log = Vec::new();
    let mut push = |ok: bool, text: String| log.push(Done { ok, text });
    if let Err(e) = std::fs::create_dir_all(&plan.dir) {
        push(false, format!("{} {}: {e}", t("Could not make", "无法创建"), plan.dir.display()));
        return (log, None);
    }
    // The program.
    let me = super::larp();
    let target = plan.dir.join(EXE_NAME);
    let same = std::fs::canonicalize(&me).ok().zip(std::fs::canonicalize(&target).ok()).is_some_and(|(a, b)| a == b);
    if !same {
        match std::fs::copy(&me, &target) {
            Ok(_) => push(true, format!("{} {}", t("Copied the program to", "已复制程序到"), target.display())),
            Err(e) => {
                push(false, format!("{} {}: {e}", t("Could not copy the program to", "无法复制程序到"), target.display()));
                return (log, None);
            }
        }
    } else {
        push(true, format!("{} {}", t("The program is already in", "程序已在"), plan.dir.display()));
    }
    // Its packed folders (D3D12, fsr, dlss, shader-replace), written by its own start.
    let unpacked = std::process::Command::new(&target)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    push(
        unpacked && plan.dir.join("D3D12").is_dir(),
        if unpacked {
            t("Wrote D3D12, fsr, dlss and shader-replace beside it", "已在旁边写出 D3D12、fsr、dlss 和 shader-replace").into()
        } else {
            t("Its folders will be written at its first start", "它的文件夹会在第一次启动时写出").into()
        },
    );
    // The guide.
    let guide = plan.dir.join(GUIDE_NAME);
    match std::fs::write(&guide, GUIDE) {
        Ok(()) => push(true, format!("{} {}", t("Wrote the guide:", "已写出教程："), guide.display())),
        Err(e) => push(false, format!("{} {e}", t("Could not write the guide:", "无法写出教程："))),
    }
    // The launcher's settings: the game, and the language chosen here.
    let mut c = super::kept();
    c.exe = plan.game.to_string_lossy().into_owned();
    c.chinese = i18n::chinese();
    match super::keep(&c) {
        Ok(()) => push(true, format!("{} {}", t("The launcher will start", "启动器将启动"), plan.game.display())),
        Err(e) => push(false, format!("{} {e:#}", t("Could not save the launcher's settings:", "无法保存启动器设置："))),
    }
    // Windows' high-performance graphics card for it (Settings → System →
    // Display → Graphics does the same).
    if plan.gpu_pref {
        let ok = set_gpu_preference(&target);
        push(ok, if ok {
            t("Windows uses the high-performance graphics card for it", "Windows 会为它使用高性能显卡").into()
        } else {
            t("Could not set the high-performance graphics card", "无法设置高性能显卡").into()
        });
    }
    // Shortcuts.
    let name = t("ReVictory-RDNA3", "ReVictory-RDNA3");
    for (wanted, folder, label) in [
        (plan.desktop, shell_folder(Folder::Desktop), t("desktop", "桌面")),
        (plan.start_menu, shell_folder(Folder::Programs), t("Start menu", "开始菜单")),
    ] {
        if !wanted {
            continue;
        }
        let made = folder.map(|f| f.join(format!("{name}.lnk"))).is_some_and(|lnk| make_shortcut(&lnk, &target, &plan.dir));
        push(made, format!("{} {label}", if made { t("Shortcut on the", "已创建快捷方式：") } else { t("No shortcut on the", "未能创建快捷方式：") }));
    }
    (log, Some(target))
}

/// `GpuPreference=2;` for `exe` (high performance), as Windows' graphics
/// settings page writes it.
fn set_gpu_preference(exe: &Path) -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    let key = wide(r"Software\Microsoft\DirectX\UserGpuPreferences");
    let name = wide(&exe.to_string_lossy());
    let value = wide("GpuPreference=2;");
    // SAFETY: NUL-terminated strings; the data's size in bytes.
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) == 0
    }
}

enum Folder {
    Desktop,
    Programs,
}

fn shell_folder(which: Folder) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    let id = match which {
        Folder::Desktop => &FOLDERID_Desktop,
        Folder::Programs => &FOLDERID_Programs,
    };
    // SAFETY: a known folder id; the returned string is freed below.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

fn make_shortcut(lnk: &Path, target: &Path, dir: &Path) -> bool {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};
    // SAFETY: COM on this thread; the link object is released on drop.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return false };
        let ok = link.SetPath(&HSTRING::from(target.as_os_str())).is_ok()
            && link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).is_ok()
            && link.SetDescription(&HSTRING::from("ReVictory-RDNA3")).is_ok();
        if !ok {
            return false;
        }
        let Ok(file) = link.cast::<IPersistFile>() else { return false };
        file.Save(&HSTRING::from(lnk.as_os_str()), true).is_ok()
    }
}

// ---------------------------------------------------------------------------
// The window: drawn as the launcher is (`window::Canvas`), in its colours
// ---------------------------------------------------------------------------

use super::window::{Canvas, paint_with, scaled};

/// The launcher's palette (`window.rs`).
mod ink {
    pub const INK: u32 = 0xeef1f6;
    pub const SUBTEXT: u32 = 0xaeb7c6;
    pub const DIM: u32 = 0x7c8696;
    pub const FAINT: u32 = 0x5c6475;
    pub const INK_DARK: u32 = 0x0b0c0f;
    pub const ACCENT: u32 = 0xf0b23a;
    pub const ACCENT_ARGB: u32 = 0xfff0b23a;
    pub const ACCENT_HOT_ARGB: u32 = 0xfff7c35c;
    pub const GOOD: u32 = 0x4bc27b;
    pub const DANGER: u32 = 0xe05b66;
    pub const INFO: u32 = 0x5ca8f0;
    pub const RAIL_ARGB: u32 = 0xff0b0c0f;
    pub const STAGE_ARGB: u32 = 0xff0e1014;
    pub const PANEL_ARGB: u32 = 0xff13161d;
    pub const PANEL_HOT_ARGB: u32 = 0xff191d27;
    pub const FIELD_ARGB: u32 = 0xff101319;
    pub const FIELD_RGB: u32 = 0x101319;
    pub const HAIRLINE_ARGB: u32 = 0xff22252d;
    pub const BORDER_ARGB: u32 = 0xff2e3442;
    pub const BORDER_HOT_ARGB: u32 = 0xff4c5569;
}
use ink::*;

const W: i32 = 880;
const H: i32 = 700;
const RAIL: i32 = 220;
const X0: i32 = RAIL + 36;
const CW: i32 = W - X0 - 36;
const BAR: i32 = H - 72;
const FIELD_Y: i32 = 168;

const LEFT: u32 = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
const WRAP: u32 = DT_LEFT | DT_WORDBREAK;
const CENTER: u32 = DT_CENTER | DT_SINGLELINE | DT_VCENTER;

const ID_GAME_EDIT: i32 = 600;
const ID_DIR_EDIT: i32 = 700;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Welcome,
    Check,
    Game,
    Install,
    Finish,
    /// Updating to the newest release (`super::update`), from the launcher.
    Update,
}

impl Page {
    const ALL: [Page; 5] = [Page::Welcome, Page::Check, Page::Game, Page::Install, Page::Finish];
    fn index(self) -> usize {
        Self::ALL.iter().position(|&p| p == self).unwrap_or(0)
    }
    fn label(self) -> &'static str {
        match self {
            Page::Welcome => t("Welcome", "欢迎"),
            Page::Check => t("Check your PC", "检查电脑"),
            Page::Game => t("Your game", "选择游戏"),
            Page::Install => t("Install", "安装"),
            Page::Finish => t("Finish", "完成"),
            Page::Update => t("Update", "更新"),
        }
    }
}

/// What a click on a region does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Act {
    Next,
    Back,
    Cancel,
    Lang,
    Fix(usize),
    Recheck,
    BrowseGame,
    BrowseDir,
    Toggle(usize),
    Update,
}

/// The switches: desktop shortcut, Start menu shortcut, GPU, open the guide.
const OPT_DESKTOP: usize = 0;
const OPT_STARTMENU: usize = 1;
const OPT_GPU: usize = 2;
const OPT_GUIDE: usize = 3;

struct State {
    page: Page,
    checks: Vec<Check>,
    installed: Option<PathBuf>,
    report: Vec<Done>,
    outcome: Option<Outcome>,
    options: [bool; 4],
    regions: Vec<([i32; 4], Act)>,
    hot: Option<Act>,
    field_brush: isize,
    edit_font: isize,
    /// The newest release, once GitHub answered, if it is another than this build.
    release: Option<super::update::Release>,
    /// What the update is doing or did, shown on its card.
    update_note: Option<String>,
    updating: bool,
    /// The install runs (on its own thread).
    installing: bool,
    /// The update put the new program in place and started it.
    restarted: bool,
}

/// Posted when the install (on its own thread) ended ([`INSTALL_DONE`]).
const WM_INSTALLED: u32 = WM_APP + 8;
static INSTALL_DONE: Mutex<Option<(Vec<Done>, Option<PathBuf>)>> = Mutex::new(None);

/// Posted when GitHub answered ([`UPDATE_FOUND`]) or the update ended ([`UPDATE_DONE`]).
const WM_UPDATE: u32 = WM_APP + 7;
static UPDATE_FOUND: Mutex<Option<super::update::Release>> = Mutex::new(None);
static UPDATE_DONE: Mutex<Option<Result<PathBuf, String>>> = Mutex::new(None);

/// Looks for a newer release on a thread of its own; the window hears of it.
fn look_for_update(hwnd: HWND) {
    let target = hwnd as usize;
    std::thread::spawn(move || {
        if let Ok(rel) = super::update::latest(8)
            && rel.is_other()
        {
            *UPDATE_FOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some(rel);
            // SAFETY: a message to our window (gone: not delivered).
            unsafe { PostMessageW(target as HWND, WM_UPDATE, 0, 0) };
        }
    });
}

/// Downloads and puts in place the release found, on a thread of its own.
fn start_update(hwnd: HWND) {
    let Some(rel) = with(|s| {
        if s.updating {
            return None;
        }
        s.updating = true;
        s.update_note = Some(t("Downloading and checking...", "正在下载并校验...").to_owned());
        s.release.clone()
    })
    .flatten() else {
        return;
    };
    redraw(hwnd);
    let target = hwnd as usize;
    std::thread::spawn(move || {
        let done = super::update::install(&rel);
        *UPDATE_DONE.lock().unwrap_or_else(|e| e.into_inner()) = Some(done);
        // SAFETY: a message to our window (gone: not delivered).
        unsafe { PostMessageW(target as HWND, WM_UPDATE, 1, 0) };
    });
}

/// The update's card: the versions, what it is doing, and its button.
fn update_card(c: &Canvas, regions: &mut Vec<([i32; 4], Act)>, hot: Option<Act>, s: &State, y: i32) {
    let Some(rel) = &s.release else { return };
    let card = [X0, y, CW, 64];
    c.round_argb(card, 10, argb(INFO, 0x1c));
    c.stroke_round_argb(card, 10, 1.0, argb(INFO, 0x70));
    let head = if i18n::chinese() {
        format!("有新版本：{}（当前 {}）", rel.tag, super::update::current())
    } else {
        format!("{} is available (this is {})", rel.tag, super::update::current())
    };
    c.text(&head, [X0 + 18, y + 10, CW - 200, 22], 14, 700, INK, LEFT);
    let note = s.update_note.clone().unwrap_or_else(|| {
        t("From GitHub Releases, checked against its SHA-256; saves and settings stay.", "来自 GitHub Releases，按 SHA-256 校验；存档和设置会保留。").to_owned()
    });
    c.text(&note, [X0 + 18, y + 34, CW - 200, 20], 12, 400, SUBTEXT, LEFT);
    if !s.updating {
        button(c, regions, hot, [X0 + CW - 156, y + 14, 140, 36], t("Update now", "立即更新"), Act::Update, true);
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(f)
}

fn edit_text(hwnd: HWND, id: i32) -> String {
    // SAFETY: a child of ours (null if none); a buffer of that many characters.
    unsafe {
        let h = GetDlgItem(hwnd, id);
        let mut buf = vec![0u16; 2048];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().trim_matches('"').to_owned()
    }
}

fn set_edit(hwnd: HWND, id: i32, text: &str) {
    let w = wide(text);
    // SAFETY: a child of ours; a NUL-terminated string.
    unsafe { SetWindowTextW(GetDlgItem(hwnd, id), w.as_ptr()) };
}

fn redraw(hwnd: HWND) {
    // SAFETY: our window.
    unsafe { windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, null(), 0) };
}

/// Places and shows the two path fields for `page`: real edit controls,
/// over the fields the page paints.
fn place_edits(hwnd: HWND, page: Page, installed: bool) {
    for (id, on) in [(ID_GAME_EDIT, page == Page::Game), (ID_DIR_EDIT, page == Page::Install && !installed)] {
        // SAFETY: a child of ours.
        unsafe {
            let h = GetDlgItem(hwnd, id);
            SetWindowPos(h, null_mut(), scaled(X0 + 14), scaled(FIELD_Y + 11), scaled(CW - 136 - 28), scaled(22), SWP_NOZORDER);
            ShowWindow(h, if on { SW_SHOW } else { SW_HIDE });
        }
    }
}

fn argb(rgb: u32, alpha: u32) -> u32 {
    alpha << 24 | rgb
}

fn rgb_ref(rgb: u32) -> u32 {
    (rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16
}

// ---- drawing pieces ----

fn button(c: &Canvas, regions: &mut Vec<([i32; 4], Act)>, hot: Option<Act>, at: [i32; 4], label: &str, act: Act, primary: bool) {
    let is_hot = hot == Some(act);
    if primary {
        c.round_argb(at, 8, if is_hot { ACCENT_HOT_ARGB } else { ACCENT_ARGB });
        c.text(label, at, 14, 700, INK_DARK, CENTER);
    } else {
        c.round_argb(at, 8, if is_hot { PANEL_HOT_ARGB } else { PANEL_ARGB });
        c.stroke_round_argb(at, 8, 1.0, if is_hot { BORDER_HOT_ARGB } else { BORDER_ARGB });
        c.text(label, at, 13, 600, if is_hot { INK } else { SUBTEXT }, CENTER);
    }
    regions.push((at, act));
}

#[allow(clippy::too_many_arguments)]
fn switch(c: &Canvas, regions: &mut Vec<([i32; 4], Act)>, hot: Option<Act>, y: i32, on: bool, label: &str, note: &str, i: usize) {
    let row = [X0, y, CW, 52];
    let is_hot = hot == Some(Act::Toggle(i));
    c.round_argb(row, 10, if is_hot { PANEL_HOT_ARGB } else { PANEL_ARGB });
    c.stroke_round_argb(row, 10, 1.0, HAIRLINE_ARGB);
    let track = [X0 + CW - 62, y + 15, 42, 22];
    c.round_argb(track, 11, if on { ACCENT_ARGB } else { 0xff2a2f3a });
    let knob_x = if on { track[0] + 22 } else { track[0] + 2 };
    c.round_argb([knob_x, y + 17, 18, 18], 9, if on { 0xff0b0c0f } else { 0xff8a93a3 });
    c.text(label, [X0 + 18, y + 8, CW - 100, 20], 14, 600, INK, LEFT);
    c.text(note, [X0 + 18, y + 27, CW - 100, 18], 12, 400, DIM, LEFT);
    regions.push((row, Act::Toggle(i)));
}

fn level_colour(l: Level) -> (u32, &'static str) {
    match l {
        Level::Good => (GOOD, t("OK", "正常")),
        Level::Note => (INFO, t("INFO", "提示")),
        Level::Warn => (ACCENT, t("CHECK", "建议")),
        Level::Bad => (DANGER, t("PROBLEM", "问题")),
    }
}

fn numbered_card(c: &Canvas, y: i32, h: i32, n: usize, head: &str, body: &str) {
    let card = [X0, y, CW, h];
    c.round_argb(card, 10, PANEL_ARGB);
    c.stroke_round_argb(card, 10, 1.0, HAIRLINE_ARGB);
    c.round_argb([X0 + 16, y + 14, 28, 28], 8, argb(ACCENT, 0x26));
    c.text(&n.to_string(), [X0 + 16, y + 14, 28, 28], 13, 800, ACCENT, CENTER);
    c.text(head, [X0 + 60, y + 9, CW - 76, 20], 14, 700, INK, LEFT);
    c.text(body, [X0 + 60, y + 30, CW - 76, h - 34], 12, 400, DIM, WRAP);
}

fn path_field(c: &Canvas, regions: &mut Vec<([i32; 4], Act)>, hot: Option<Act>, label: &str, act: Act) {
    c.text(label, [X0, FIELD_Y - 26, CW, 18], 11, 800, DIM, LEFT);
    let field = [X0, FIELD_Y, CW - 136, 44];
    c.round_argb(field, 10, FIELD_ARGB);
    c.stroke_round_argb(field, 10, 1.0, BORDER_ARGB);
    button(c, regions, hot, [X0 + CW - 124, FIELD_Y + 2, 124, 40], t("Browse...", "浏览..."), act, false);
}

fn draw(c: &Canvas, s: &mut State, hwnd: HWND) {
    let mut regions = Vec::new();
    let hot = s.hot;
    // The rail: the brand and the steps.
    c.fill_rect_argb([0, 0, RAIL, H], RAIL_ARGB);
    c.fill_rect_argb([RAIL, 0, W - RAIL, H], STAGE_ARGB);
    c.line_argb(RAIL, 0, RAIL, H, 1.0, HAIRLINE_ARGB);
    c.text("ReVictory", [28, 30, RAIL - 40, 30], 22, 800, INK, LEFT);
    c.text(t("RDNA3  ·  SETUP", "RDNA3  ·  安装向导"), [28, 60, RAIL - 40, 18], 11, 700, ACCENT, LEFT);
    let now = s.page.index();
    for (i, p) in Page::ALL.iter().enumerate() {
        let y = 120 + i as i32 * 52;
        let dot = [28, y, 28, 28];
        if i < now {
            c.round_argb(dot, 14, argb(GOOD, 0x30));
            c.text("\u{2713}", dot, 14, 700, GOOD, CENTER);
        } else if i == now {
            c.round_argb(dot, 14, ACCENT_ARGB);
            c.text(&(i + 1).to_string(), dot, 13, 800, INK_DARK, CENTER);
        } else {
            c.stroke_round_argb(dot, 14, 1.2, BORDER_ARGB);
            c.text(&(i + 1).to_string(), dot, 13, 700, FAINT, CENTER);
        }
        if i + 1 < Page::ALL.len() {
            c.line_argb(42, y + 32, 42, y + 48, 1.0, if i < now { argb(GOOD, 0x80) } else { HAIRLINE_ARGB });
        }
        let colour = if i == now { INK } else if i < now { SUBTEXT } else { DIM };
        c.text(p.label(), [68, y, RAIL - 76, 28], 14, if i == now { 700 } else { 500 }, colour, LEFT);
    }
    button(c, &mut regions, hot, [28, H - 56, RAIL - 56, 34], t("中文", "English"), Act::Lang, false);

    // The header.
    let installed = s.installed.is_some();
    let (title, sub) = match s.page {
        Page::Update => (t("Update ReVictory-RDNA3", "更新 ReVictory-RDNA3"), t("A newer release is out. Updating replaces only the program; saves, settings and caches stay.", "有新版本发布。更新只替换程序本身；存档、设置和缓存都会保留。")),
        Page::Welcome => (t("Set up ReVictory-RDNA3", "安装 ReVictory-RDNA3"), t("About five minutes. Nothing changes on your PC until you press Install.", "大约五分钟。按下“安装”之前不会改动你的电脑。")),
        Page::Check => (t("Your PC", "你的电脑"), t("What matters for this game. Fix what is marked CHECK before the first start.", "与本游戏有关的项目。首次启动前请处理标为“建议”的项目。")),
        Page::Game => (t("Your copy of the game", "你的游戏"), t("Nothing of the game comes with this program: point it at your own copy.", "本程序不含任何游戏内容：请指向你自己的游戏副本。")),
        Page::Install if !installed => (t("Where to install", "安装位置"), t("A folder of its own, not Program Files: it writes D3D12, fsr, dlss and shader-replace beside itself.", "单独的文件夹，不要用 Program Files：它会在旁边写出 D3D12、fsr、dlss 和 shader-replace。")),
        Page::Install => (t("Installed", "安装完成"), t("What was done:", "已完成：")),
        Page::Finish => (t("Ready to play", "可以开始了"), t("Three things to know before the first start.", "首次启动前需要知道的三件事。")),
    };
    c.text(title, [X0, 30, CW, 40], 28, 700, INK, LEFT);
    c.text(sub, [X0, 74, CW, 44], 14, 400, SUBTEXT, WRAP);

    // The page.
    let top = 132;
    match s.page {
        Page::Welcome => {
            let items: [(&str, &str); 5] = [
                (t("Check your PC", "检查电脑"), t("Windows, graphics card and driver, memory, page file, processor, disk", "Windows、显卡和驱动、内存、虚拟内存、处理器、磁盘")),
                (t("Find your game", "找到游戏"), t("game_scarlett_master.exe of your own copy", "你自己副本里的 game_scarlett_master.exe")),
                (t("Install", "安装"), t("A folder of its own, shortcuts, the high-performance graphics card", "单独的文件夹、快捷方式、高性能显卡")),
                (t("Point the launcher at the game", "让启动器指向游戏"), t("And keep the language you chose here", "并保留你在这里选的语言")),
                (t("Write the guide", "写出教程"), t("Everything from drivers to troubleshooting, beside the program", "从驱动到故障排除的全部内容，放在程序旁边")),
            ];
            for (i, (head, body)) in items.iter().enumerate() {
                numbered_card(c, top + i as i32 * 66, 56, i + 1, head, body);
            }
            update_card(c, &mut regions, hot, s, top + 5 * 66 + 8);
        }
        Page::Update => {
            update_card(c, &mut regions, hot, s, top);
            if s.release.is_none() {
                c.text(t("This is the newest release.", "这已经是最新版本。"), [X0, top, CW, 24], 14, 500, SUBTEXT, LEFT);
            }
        }
        Page::Check => {
            let n = s.checks.len().max(1) as i32;
            let gap = 6;
            let h = ((BAR - 16 - top - (n - 1) * gap) / n).clamp(40, 56);
            for (i, chk) in s.checks.iter().enumerate() {
                let y = top + i as i32 * (h + gap);
                let card = [X0, y, CW, h];
                let (col, tag) = level_colour(chk.level);
                c.round_argb(card, 10, PANEL_ARGB);
                c.stroke_round_argb(card, 10, 1.0, HAIRLINE_ARGB);
                c.round_argb([X0, y + 8, 4, h - 16], 2, argb(col, 0xff));
                let fix_w = if chk.fix == Fix::None { 0 } else { 112 };
                c.round_argb([X0 + 16, y + (h - 22) / 2, 66, 22], 11, argb(col, 0x2a));
                c.text(tag, [X0 + 16, y + (h - 22) / 2, 66, 22], 10, 800, col, CENTER);
                c.text(&chk.what, [X0 + 94, y, 150, h], 13, 700, INK, LEFT);
                // One line, centred, when it fits (about 6.5 units a character at 12);
                // else two, from the top.
                let room = CW - 248 - fix_w - 12;
                let one_line = (chk.detail.chars().map(|ch| if ch.is_ascii() { 6.5 } else { 12.5 }).sum::<f32>()) < room as f32;
                if one_line {
                    c.text(&chk.detail, [X0 + 248, y, room, h], 12, 400, SUBTEXT, LEFT);
                } else {
                    c.text(&chk.detail, [X0 + 248, y + (h - 34) / 2, room, 36], 12, 400, SUBTEXT, DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_EDITCONTROL);
                }
                if chk.fix != Fix::None {
                    let label = match chk.fix {
                        Fix::PageFile => t("Fix", "修复"),
                        Fix::DriverPage(_) => t("Driver page", "驱动下载"),
                        Fix::AmdSoftware => t("Open", "打开"),
                        Fix::None => "",
                    };
                    button(c, &mut regions, hot, [X0 + CW - 108, y + (h - 30) / 2, 96, 30], label, Act::Fix(i), false);
                }
            }
        }
        Page::Game => {
            path_field(c, &mut regions, hot, t("GAME FILE", "游戏文件"), Act::BrowseGame);
            let game = edit_text(hwnd, ID_GAME_EDIT);
            let path = Path::new(&game);
            let ok = path.is_file() && path.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(TITLE));
            let (col, msg) = if ok {
                (GOOD, t("\u{2713}  Found. The launcher will start this game.", "\u{2713}  已找到。启动器将启动这个游戏。"))
            } else {
                (DIM, t("Choose game_scarlett_master.exe in your game's folder (for example D:\\game\\).", "请选择游戏文件夹里的 game_scarlett_master.exe（例如 D:\\game\\）。"))
            };
            c.text(msg, [X0, FIELD_Y + 56, CW, 20], 13, 500, col, LEFT);
            let tip = [X0, FIELD_Y + 100, CW, 92];
            c.round_argb(tip, 10, PANEL_ARGB);
            c.stroke_round_argb(tip, 10, 1.0, HAIRLINE_ARGB);
            c.text(
                t(
                    "The game folder holds game_scarlett_master.exe and the game's own files. Keep it where it is: ReVictory reads it in place and writes nothing into it, except a fidelityfx folder if you add FSR 4 Lite yourself.",
                    "游戏文件夹里有 game_scarlett_master.exe 和游戏自己的文件。保持原位即可：ReVictory 直接读取它，不往里写任何东西（除非你自己添加 FSR 4 Lite 的 fidelityfx 文件夹）。",
                ),
                [X0 + 18, FIELD_Y + 112, CW - 36, 72],
                13,
                400,
                SUBTEXT,
                WRAP,
            );
        }
        Page::Install if !installed && s.installing => {
            c.text(t("Installing: copying the program and writing its folders...", "正在安装：复制程序并写出它的文件夹..."), [X0, top + 20, CW, 24], 14, 600, ACCENT, LEFT);
        }
        Page::Install if !installed => {
            path_field(c, &mut regions, hot, t("INSTALL FOLDER", "安装文件夹"), Act::BrowseDir);
            let opts: [(&str, &str); 3] = [
                (t("Desktop shortcut", "桌面快捷方式"), t("ReVictory-RDNA3 on the desktop", "在桌面放一个 ReVictory-RDNA3")),
                (t("Start menu shortcut", "开始菜单快捷方式"), t("Find it by typing ReVictory", "输入 ReVictory 即可找到")),
                (t("High-performance graphics card", "高性能显卡"), t("Windows hands it the strongest GPU (matters on PCs with two GPUs)", "让 Windows 给它最强的显卡（有两块显卡的电脑需要）")),
            ];
            for (i, (label, note)) in opts.iter().enumerate() {
                switch(c, &mut regions, hot, FIELD_Y + 70 + i as i32 * 62, s.options[i], label, note, i);
            }
        }
        Page::Install => {
            for (i, d) in s.report.iter().enumerate() {
                let y = top + i as i32 * 46;
                c.round_argb([X0, y, CW, 40], 10, PANEL_ARGB);
                let col = if d.ok { GOOD } else { DANGER };
                c.text(if d.ok { "\u{2713}" } else { "\u{2715}" }, [X0 + 12, y, 24, 40], 15, 800, col, CENTER);
                c.text(&d.text, [X0 + 44, y, CW - 56, 40], 13, 400, SUBTEXT, LEFT);
            }
        }
        Page::Finish => {
            let items: [(&str, &str); 3] = [
                (t("Check two settings", "检查两项设置"), t("In the launcher: Settings → Display (your monitor's resolution) and Upscaling. FSR 3.1 is the fastest on RX 7000.", "启动器里：设置 → 显示（选你的显示器分辨率）和超分辨率。在 RX 7000 上 FSR 3.1 最快。")),
                (t("The first start takes 20 to 30 minutes", "第一次启动需要 20 到 30 分钟"), t("It compiles the game's shaders and pipelines once. Leave it running; later starts take a minute or two.", "它会编译一次游戏的着色器和管线。请让它运行完；之后每次启动只要一两分钟。")),
                (t("Keys in game", "游戏中的按键"), t("F1 ReVictory's menu  ·  F10 larp's settings  ·  F3 performance panel", "F1 ReVictory 菜单  ·  F10 larp 设置  ·  F3 性能面板")),
            ];
            for (i, (head, body)) in items.iter().enumerate() {
                numbered_card(c, top + i as i32 * 84, 74, i + 1, head, body);
            }
            switch(c, &mut regions, hot, top + 3 * 84 + 8, s.options[OPT_GUIDE], t("Open the guide", "打开教程"), t("Drivers, settings, troubleshooting: everything on one page", "驱动、设置、故障排除：全部在一页里"), OPT_GUIDE);
        }
    }

    // The bottom bar.
    c.line_argb(RAIL, BAR, W, BAR, 1.0, HAIRLINE_ARGB);
    let next_label = match s.page {
        Page::Install if !installed => t("Install", "安装"),
        Page::Finish => t("Start ReVictory", "启动 ReVictory"),
        Page::Update => t("Update now", "立即更新"),
        _ => t("Next", "下一步"),
    };
    if !(s.page == Page::Update && (s.updating || s.release.is_none())) && !s.installing {
        button(c, &mut regions, hot, [W - 36 - 168, BAR + 18, 168, 38], next_label, if s.page == Page::Update { Act::Update } else { Act::Next }, true);
    }
    if !matches!(s.page, Page::Welcome | Page::Finish | Page::Update) && !(s.page == Page::Install && installed) {
        button(c, &mut regions, hot, [W - 36 - 168 - 12 - 110, BAR + 18, 110, 38], t("Back", "上一步"), Act::Back, false);
    }
    let mut x = X0;
    if s.page == Page::Check {
        button(c, &mut regions, hot, [x, BAR + 18, 130, 38], t("Check again", "重新检查"), Act::Recheck, false);
        x += 142;
    }
    let cancel = if s.page == Page::Update { t("Later", "以后再说") } else if s.page == Page::Finish || installed { t("Close", "关闭") } else { t("Cancel", "取消") };
    button(c, &mut regions, hot, [x, BAR + 18, 100, 38], cancel, Act::Cancel, false);
    s.regions = regions;
}

// ---- behaviour ----

fn message_box(hwnd: HWND, text: &str, flags: MESSAGEBOX_STYLE) -> i32 {
    let (text, title) = (wide(text), wide(t("ReVictory-RDNA3 setup", "ReVictory-RDNA3 安装向导")));
    // SAFETY: NUL-terminated strings, our window.
    unsafe { MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), flags) }
}

fn open(target: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let (verb, target) = (wide("open"), wide(target));
    // SAFETY: NUL-terminated strings.
    unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), target.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

fn browse_game(hwnd: HWND) {
    use windows_sys::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OPENFILENAMEW};
    let mut file = vec![0u16; 1024];
    let filter = wide(&format!("{TITLE}\0{TITLE}\0Programs\0*.exe\0"));
    let mut d = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: a filled description whose buffers outlive the call.
    if unsafe { GetOpenFileNameW(&mut d) } != 0 {
        let n = file.iter().position(|&c| c == 0).unwrap_or(0);
        set_edit(hwnd, ID_GAME_EDIT, &String::from_utf16_lossy(&file[..n]));
    }
}

fn browse_dir(hwnd: HWND) {
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
    use windows_sys::Win32::UI::Shell::{BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW};
    let title = wide(t("Choose the folder for ReVictory-RDNA3", "选择 ReVictory-RDNA3 的安装文件夹"));
    let mut name = vec![0u16; 260];
    let info = BROWSEINFOW {
        hwndOwner: hwnd,
        pszDisplayName: name.as_mut_ptr(),
        lpszTitle: title.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        ..Default::default()
    };
    // SAFETY: COM on this thread; buffers outlive the call; the list freed.
    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let list = SHBrowseForFolderW(&info);
        if list.is_null() {
            return;
        }
        let mut path = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(list, path.as_mut_ptr()) != 0;
        CoTaskMemFree(list as *const _);
        if ok {
            let n = path.iter().position(|&c| c == 0).unwrap_or(0);
            let mut dir = PathBuf::from(String::from_utf16_lossy(&path[..n]));
            // A folder of its own inside the one picked, unless it is one already.
            if dir.file_name().is_none_or(|f| !f.to_string_lossy().to_ascii_lowercase().contains("revictory")) {
                dir.push("ReVictory-RDNA3");
            }
            set_edit(hwnd, ID_DIR_EDIT, &dir.to_string_lossy());
        }
    }
}

fn go(hwnd: HWND, page: Page) {
    let installed = with(|s| {
        s.page = page;
        s.hot = None;
        s.installed.is_some()
    })
    .unwrap_or(false);
    place_edits(hwnd, page, installed);
    redraw(hwnd);
}

fn act(hwnd: HWND, a: Act) {
    let Some(page) = with(|s| s.page) else { return };
    match a {
        Act::Lang => {
            i18n::set_chinese(!i18n::chinese());
            if page != Page::Welcome {
                let found = checks();
                with(|s| s.checks = found);
            }
            redraw(hwnd);
        }
        Act::Cancel => {
            // SAFETY: our window.
            unsafe { DestroyWindow(hwnd) };
        }
        Act::Recheck => {
            let found = checks();
            with(|s| s.checks = found);
            redraw(hwnd);
        }
        Act::BrowseGame => {
            browse_game(hwnd);
            redraw(hwnd);
        }
        Act::BrowseDir => browse_dir(hwnd),
        Act::Toggle(i) => {
            with(|s| s.options[i] = !s.options[i]);
            redraw(hwnd);
        }
        Act::Fix(i) => {
            let Some(fix) = with(|s| s.checks.get(i).map(|c| c.fix)).flatten() else { return };
            match fix {
                Fix::PageFile => {
                    let info = super::pagefile::probe();
                    let _ = super::pagefile::assist(hwnd, &info);
                    let found = checks();
                    with(|s| s.checks = found);
                    redraw(hwnd);
                }
                Fix::DriverPage(url) => open(url),
                Fix::AmdSoftware => open(AMD_SOFTWARE),
                Fix::None => {}
            }
        }
        Act::Back => go(
            hwnd,
            match page {
                Page::Check => Page::Welcome,
                Page::Game => Page::Check,
                Page::Install => Page::Game,
                other => other,
            },
        ),
        Act::Update => start_update(hwnd),
        Act::Next => match page {
            Page::Welcome => {
                let found = checks();
                with(|s| s.checks = found);
                go(hwnd, Page::Check);
            }
            Page::Check => go(hwnd, Page::Game),
            Page::Game => {
                let game = PathBuf::from(edit_text(hwnd, ID_GAME_EDIT));
                let named = game.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(TITLE));
                if game.is_file() && named {
                    go(hwnd, Page::Install);
                } else {
                    message_box(hwnd, t("Choose game_scarlett_master.exe of your own copy of the game.", "请选择你自己游戏副本里的 game_scarlett_master.exe。"), MB_OK | MB_ICONWARNING);
                }
            }
            Page::Install if with(|s| s.installed.is_some()).unwrap_or(false) => go(hwnd, Page::Finish),
            Page::Install => {
                let dir = PathBuf::from(edit_text(hwnd, ID_DIR_EDIT));
                if let Some(why) = install_dir_problem(&dir) {
                    message_box(hwnd, why, MB_OK | MB_ICONWARNING);
                    return;
                }
                let options = with(|s| s.options).unwrap_or([true; 4]);
                let plan = Plan {
                    game: PathBuf::from(edit_text(hwnd, ID_GAME_EDIT)),
                    dir,
                    desktop: options[OPT_DESKTOP],
                    start_menu: options[OPT_STARTMENU],
                    gpu_pref: options[OPT_GPU],
                };
                if with(|s| std::mem::replace(&mut s.installing, true)).unwrap_or(true) {
                    return;
                }
                redraw(hwnd);
                let target = hwnd as usize;
                std::thread::spawn(move || {
                    let done = install(&plan);
                    *INSTALL_DONE.lock().unwrap_or_else(|e| e.into_inner()) = Some(done);
                    // SAFETY: a message to our window (gone: not delivered).
                    unsafe { PostMessageW(target as HWND, WM_INSTALLED, 0, 0) };
                });
            }
            Page::Update => start_update(hwnd),
            Page::Finish => {
                let (installed, guide) = with(|s| (s.installed.clone(), s.options[OPT_GUIDE])).unwrap_or((None, false));
                if guide && let Some(exe) = &installed {
                    open(&exe.with_file_name(GUIDE_NAME).to_string_lossy());
                }
                with(|s| s.outcome = installed.map(Outcome::Start));
                // SAFETY: our window.
                unsafe { DestroyWindow(hwnd) };
            }
        },
    }
}

/// A client point in 96-DPI units.
fn logical(x: i32, y: i32) -> (i32, i32) {
    let one = scaled(1000) as f32 / 1000.0;
    ((x as f32 / one) as i32, (y as f32 / one) as i32)
}

fn region_at(x: i32, y: i32) -> Option<Act> {
    with(|s| s.regions.iter().rev().find(|(r, _)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).map(|(_, a)| *a)).flatten()
}

fn region_at_cursor(hwnd: HWND) -> Option<Act> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: plain queries into a local point.
    unsafe {
        GetCursorPos(&mut p);
        ScreenToClient(hwnd, &mut p);
    }
    let (x, y) = logical(p.x, p.y);
    region_at(x, y)
}

fn mouse(l: LPARAM) -> (i32, i32) {
    logical((l & 0xffff) as u16 as i16 as i32, ((l >> 16) & 0xffff) as u16 as i16 as i32)
}

extern "system" fn proc_(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
    match msg {
        WM_PAINT => {
            paint_with(hwnd, (W, H), |c| {
                with(|s| draw(c, s, hwnd));
            });
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = mouse(l);
            let now = region_at(x, y);
            if with(|s| std::mem::replace(&mut s.hot, now) != now).unwrap_or(false) {
                redraw(hwnd);
            }
            let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            // SAFETY: a filled structure for our window.
            unsafe { TrackMouseEvent(&mut track) };
            0
        }
        // WM_MOUSELEAVE
        0x02A3 => {
            if with(|s| s.hot.take().is_some()).unwrap_or(false) {
                redraw(hwnd);
            }
            0
        }
        WM_SETCURSOR if (l & 0xffff) as u32 == HTCLIENT && region_at_cursor(hwnd).is_some() => {
            // SAFETY: a system cursor.
            unsafe { SetCursor(LoadCursorW(null_mut(), IDC_HAND)) };
            1
        }
        WM_LBUTTONUP => {
            let (x, y) = mouse(l);
            if let Some(a) = region_at(x, y) {
                act(hwnd, a);
            }
            0
        }
        WM_KEYDOWN if w == 0x0D => {
            act(hwnd, Act::Next);
            0
        }
        WM_KEYDOWN if w == 0x1B => {
            act(hwnd, Act::Cancel);
            0
        }
        WM_COMMAND => {
            // The game's path typed in: its "found" line follows.
            if ((w >> 16) & 0xffff) as u32 == EN_CHANGE {
                redraw(hwnd);
            }
            0
        }
        WM_CTLCOLOREDIT => {
            // SAFETY: the DC the edit control hands us.
            unsafe {
                use windows_sys::Win32::Graphics::Gdi::{SetBkColor, SetTextColor};
                SetTextColor(w as _, rgb_ref(INK));
                SetBkColor(w as _, rgb_ref(FIELD_RGB));
            }
            with(|s| s.field_brush).unwrap_or(0) as LRESULT
        }
        WM_INSTALLED => {
            if let Some((report, installed)) = INSTALL_DONE.lock().unwrap_or_else(|e| e.into_inner()).take() {
                with(|s| {
                    s.report = report;
                    s.installed = installed;
                    s.installing = false;
                });
                go(hwnd, Page::Install);
            }
            0
        }
        WM_UPDATE if w == 0 => {
            let found = UPDATE_FOUND.lock().unwrap_or_else(|e| e.into_inner()).take();
            with(|s| s.release = found);
            redraw(hwnd);
            0
        }
        WM_UPDATE => {
            let done = UPDATE_DONE.lock().unwrap_or_else(|e| e.into_inner()).take();
            match done {
                Some(Ok(exe)) => {
                    // The new program, started where this one was; this one ends.
                    let started = std::process::Command::new(&exe)
                        .current_dir(exe.parent().unwrap_or(Path::new(".")))
                        .spawn()
                        .is_ok();
                    with(|s| {
                        s.updating = false;
                        s.update_note = Some(if started { t("Updated. Starting the new version...", "已更新，正在启动新版本...") } else { t("Updated. Start ReVictory again.", "已更新，请重新启动 ReVictory。") }.to_owned());
                        s.outcome = None;
                        s.restarted = true;
                    });
                    // SAFETY: our window.
                    unsafe { DestroyWindow(hwnd) };
                }
                Some(Err(why)) => {
                    with(|s| {
                        s.updating = false;
                        s.update_note = Some(format!("{} {why}", t("Not updated:", "未更新：")));
                    });
                    redraw(hwnd);
                }
                None => {}
            }
            0
        }
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// Runs the wizard to its end, on this thread.
pub(super) fn run() -> Outcome {
    run_at(Page::Welcome, None)
}

/// The update page for `release` (the launcher found it). Returns whether
/// the new version was put in place and started (this program then ends).
pub(super) fn run_update(release: super::update::Release) -> bool {
    matches!(run_at(Page::Update, Some(release)), Outcome::Restarted)
}

fn run_at(first: Page, release: Option<super::update::Release>) -> Outcome {
    if !super::window::start_drawing() {
        return Outcome::Closed;
    }
    // SAFETY: plain Win32 calls on this thread; the class and window are ours.
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = wide("ReVictorySetup");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            hIcon: LoadIconW(instance, 1 as _),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: scaled(W), bottom: scaled(H) };
        AdjustWindowRect(&mut r, style, 0);
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let title = wide("ReVictory-RDNA3 · Setup / 安装向导");
        let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, (sw - ww) / 2, (sh - wh) / 2, ww, wh, null_mut(), null_mut(), instance, null());
        if hwnd.is_null() {
            return Outcome::Closed;
        }
        // A dark title bar, as Windows' dark apps have.
        let dark: i32 = 1;
        windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(hwnd, 20, (&dark as *const i32).cast(), 4);
        let field_brush = windows_sys::Win32::Graphics::Gdi::CreateSolidBrush(rgb_ref(FIELD_RGB));
        let face = wide("Segoe UI");
        let edit_font = CreateFontW(-scaled(15), 0, 0, 0, FW_NORMAL as i32, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, 5, 0, face.as_ptr());
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
            page: Page::Welcome,
            checks: Vec::new(),
            installed: None,
            report: Vec::new(),
            outcome: None,
            options: [true; 4],
            regions: Vec::new(),
            hot: None,
            field_brush: field_brush as isize,
            edit_font: edit_font as isize,
            release: None,
            update_note: None,
            updating: false,
            installing: false,
            restarted: false,
        });
        let edit_class = wide("EDIT");
        for id in [ID_GAME_EDIT, ID_DIR_EDIT] {
            let e = CreateWindowExW(0, edit_class.as_ptr(), null(), WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32, 0, 0, 10, 10, hwnd, id as usize as _, instance, null());
            SendMessageW(e, WM_SETFONT, edit_font as usize, 1);
        }
        if let Some(game) = found_game() {
            set_edit(hwnd, ID_GAME_EDIT, &game.to_string_lossy());
        }
        // Already in a ReVictory folder: installed where it is; else the default.
        let here = super::here();
        let ours = here.file_name().is_some_and(|f| f.to_string_lossy().to_ascii_lowercase().contains("revictory"));
        let dir = if ours && install_dir_problem(&here).is_none() { here } else { default_install_dir() };
        set_edit(hwnd, ID_DIR_EDIT, &dir.to_string_lossy());
        with(|s| {
            s.page = first;
            s.release = release.clone();
        });
        if release.is_none() {
            look_for_update(hwnd);
        }
        place_edits(hwnd, first, false);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            // Enter or Esc in a path field acts as on the window.
            if msg.message == WM_KEYDOWN && (msg.wParam == 0x0D || msg.wParam == 0x1B) && msg.hwnd != hwnd {
                SendMessageW(hwnd, WM_KEYDOWN, msg.wParam, 0);
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let state = STATE.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(s) = &state {
            DeleteObject(s.field_brush as _);
            DeleteObject(s.edit_font as _);
        }
        UnregisterClassW(class.as_ptr(), instance);
        match state {
            Some(s) if s.restarted => Outcome::Restarted,
            Some(s) => s.outcome.unwrap_or(Outcome::Closed),
            None => Outcome::Closed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_dates_and_numbers() {
        assert_eq!(days_of("1-1-1970"), Some(0));
        assert_eq!(days_of("12-6-2026").map(|d| d - days_of("6-9-2026").unwrap()), Some(180));
        assert_eq!(days_of("13-1-2026"), None);
        assert_eq!(nvidia_number("32.0.15.6094").as_deref(), Some("560.94"));
        assert_eq!(nvidia_number("31.0.15.5222").as_deref(), Some("552.22"));
    }

    #[test]
    fn rx7000_is_recognised() {
        assert!(is_rx7000("AMD Radeon RX 7900 XTX"));
        assert!(is_rx7000("AMD Radeon RX 7800 XT"));
        assert!(!is_rx7000("AMD Radeon RX 9070 XT"));
        assert!(!is_rx7000("NVIDIA GeForce RTX 4070"));
    }

    #[test]
    fn not_program_files() {
        assert!(install_dir_problem(Path::new(r"C:\Program Files\ReVictory")).is_some());
        assert!(install_dir_problem(Path::new(r"C:\Program Files (x86)\x")).is_some());
        assert!(install_dir_problem(Path::new(r"relative\dir")).is_some());
        assert!(install_dir_problem(Path::new(r"D:\Games\ReVictory-RDNA3")).is_none());
    }
}
