//! The PC's commit headroom: what is left to commit, counting how far the
//! page files can still grow (ReVictory's commit valve, `victory-gpu`
//! `commit.rs`).
//!
//! Everything the layer holds counts against the PC's commit limit (its
//! memory plus the page file), the card's own memory too: on an RX 9070 XT
//! 1 GiB of buffers in the card's memory raised the PC's commit charge by
//! 1,033 MB. When nothing is left to commit every allocation fails, the
//! title's too; free physical memory says nothing of it (a ReVictory run
//! had 216 MB left to commit and 43 GB of memory free). So the caches that
//! go by free memory ([`headroom`]: `shadow.rs`'s idle windows) also go by
//! the commit left.
//!
//! Windows grows a page file with a larger maximum, or a system-managed one,
//! on demand instead of failing an allocation, so that growth counts as
//! left (`LARP_COMMIT_GROWTH=0`: today's limit only). Without it caches were
//! let go of while there was room, and remade: a stall every few seconds.

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const MIB: u64 = 1 << 20;

/// What the caches that go by free memory go by: the lesser of free
/// physical memory and the commit left. `None` where neither is known.
pub(crate) fn headroom() -> Option<u64> {
    let phys = crate::host::available_physical_ram();
    match (phys, commit_left()) {
        (Some(p), Some(c)) => Some(p.min(c)),
        (p, c) => p.or(c),
    }
}

/// The commit left, in bytes: what Windows reports against today's commit
/// limit, plus what the page files can still grow by.
pub(crate) fn commit_left() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return None;
    }
    let grow = if growth_on() {
        page_file_growth(m.ullTotalPhys, m.ullTotalPageFile)
    } else {
        0
    };
    Some(m.ullAvailPageFile.saturating_add(grow))
}

/// Whether page-file growth counts as commit left (`LARP_COMMIT_GROWTH`;
/// `0`: not).
fn growth_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_COMMIT_GROWTH").is_none_or(|v| v != "0"))
}

/// One page file as the registry names it: its drive letter (`None`: `?:`,
/// on whichever drive Windows picks) and its maximum in MiB (`None`:
/// system-managed).
#[derive(Debug, PartialEq, Eq)]
struct PageFile {
    drive: Option<char>,
    max_mib: Option<u64>,
}

/// Parses `PagingFiles` entries (`c:\pagefile.sys 32768 49152`,
/// `?:\pagefile.sys`, `c:\pagefile.sys 0 0`: the last two system-managed).
fn parse_page_files<'a>(entries: impl IntoIterator<Item = &'a str>) -> Vec<PageFile> {
    entries
        .into_iter()
        .filter_map(|e| {
            let mut parts = e.split_whitespace();
            let path = parts.next()?;
            let drive = path
                .chars()
                .next()
                .filter(|c| c.is_ascii_alphabetic())
                .map(|c| c.to_ascii_uppercase());
            let min = parts.next().and_then(|v| v.parse::<u64>().ok());
            let max = parts.next().and_then(|v| v.parse::<u64>().ok());
            let max_mib = match (min, max) {
                (Some(0), Some(0)) | (None, _) => None,
                (Some(min), None) => Some(min),
                (_, Some(max)) => Some(max),
            };
            Some(PageFile { drive, max_mib })
        })
        .collect()
}

/// How far the page files can still grow, in bytes, given the PC's memory
/// and today's commit limit (`total_commit`, memory plus page files):
/// system-managed files up to three times the memory but no more than an
/// eighth of their drive (Windows' own rule: the first alone counted the
/// growth of a 64 GB PC's page file on a 256 GB drive as 192 GB), others up
/// to their maximum, either no further than the free space of their drive
/// less 1 GiB. Looked at once every ten seconds.
fn page_file_growth(phys: u64, total_commit: u64) -> u64 {
    static CACHE: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, grow)) = *cache
        && at.elapsed().as_secs() < 10
    {
        return grow;
    }
    let files = parse_page_files(read_paging_files().iter().map(String::as_str));
    let grow = growth(&files, phys, total_commit, |letter| {
        drive_space(letter).unwrap_or((0, 0))
    });
    *cache = Some((Instant::now(), grow));
    grow
}

/// [`page_file_growth`] for `files`, with `space` a drive's free bytes and
/// size.
fn growth(files: &[PageFile], phys: u64, total_commit: u64, space: impl Fn(char) -> (u64, u64)) -> u64 {
    let current = total_commit.saturating_sub(phys);
    let system = || {
        std::env::var("SystemDrive")
            .ok()
            .and_then(|d| d.chars().next())
            .unwrap_or('C')
    };
    let most: u64 = files
        .iter()
        .map(|f| {
            f.max_mib.map_or_else(
                || phys.saturating_mul(3).min(space(f.drive.unwrap_or_else(system)).1 / 8),
                |mb| mb * MIB,
            )
        })
        .sum();
    let room = files
        .iter()
        .map(|f| space(f.drive.unwrap_or_else(system)).0)
        .max()
        .unwrap_or(0)
        .saturating_sub(1 << 30);
    most.saturating_sub(current).min(room)
}

/// The `PagingFiles` value of the memory manager's key.
fn read_paging_files() -> Vec<String> {
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ, RegGetValueW,
    };
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = wide(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management");
    let name = wide("PagingFiles");
    let mut buf = vec![0u16; 2048];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: NUL-terminated names and a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_MULTI_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return Vec::new();
    }
    buf.truncate(bytes as usize / 2);
    String::from_utf16_lossy(&buf)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Free bytes and size of drive `letter`.
fn drive_space(letter: char) -> Option<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let root: Vec<u16> = format!("{letter}:\\")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let (mut free, mut size) = (0u64, 0u64);
    // SAFETY: a NUL-terminated root and a live output.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            root.as_ptr(),
            &mut free,
            &mut size,
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some((free, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn page_file_entries_name_their_drive_and_maximum() {
        let files = parse_page_files([
            "c:\\pagefile.sys 32768 49152",
            "?:\\pagefile.sys",
            "d:\\pagefile.sys 0 0",
            "e:\\pagefile.sys 4096",
        ]);
        assert_eq!(
            files,
            [
                PageFile {
                    drive: Some('C'),
                    max_mib: Some(49152)
                },
                PageFile {
                    drive: None,
                    max_mib: None
                },
                PageFile {
                    drive: Some('D'),
                    max_mib: None
                },
                PageFile {
                    drive: Some('E'),
                    max_mib: Some(4096)
                },
            ]
        );
    }

    #[test]
    fn growth_is_up_to_the_maximum_within_the_free_space() {
        // 32 GiB of memory, a 16 GiB page file that may grow to 48 GiB.
        let files = [PageFile {
            drive: Some('C'),
            max_mib: Some(48 * 1024),
        }];
        let total = 48 * GIB;
        assert_eq!(growth(&files, 32 * GIB, total, |_| (500 * GIB, 2000 * GIB)), 32 * GIB);
        // Less room on the drive (1 GiB is left free).
        assert_eq!(growth(&files, 32 * GIB, total, |_| (11 * GIB, 2000 * GIB)), 10 * GIB);
        // System-managed: up to three times the memory.
        let managed = [PageFile {
            drive: Some('C'),
            max_mib: None,
        }];
        assert_eq!(growth(&managed, 32 * GIB, total, |_| (500 * GIB, 2000 * GIB)), 80 * GIB);
        // ... but no more than an eighth of its drive: 32 GiB of a 256 GiB one.
        assert_eq!(growth(&managed, 32 * GIB, total, |_| (200 * GIB, 256 * GIB)), 16 * GIB);
        // At its maximum, or no page file: nothing.
        let full = [PageFile {
            drive: Some('C'),
            max_mib: Some(16 * 1024),
        }];
        assert_eq!(growth(&full, 32 * GIB, total, |_| (500 * GIB, 2000 * GIB)), 0);
        assert_eq!(growth(&[], 32 * GIB, total, |_| (500 * GIB, 2000 * GIB)), 0);
    }
}
