//! What the title hands the two unimplemented pipeline slots, written out
//! (`LARP_DUMP_UNKNOWN_PIPELINES=<folder>`; unset: nothing is read, nothing is
//! written and the refused calls answer exactly as they do today).
//!
//! Device methods `0x1c8` and `0x218` (`device::unknown_pipeline`) are calls the
//! title makes for a pipeline state this tree does not implement. They fail as they
//! always have, with the out pointer set to null, and the title goes on without that
//! pipeline, falling back to a creation method that is written. The bytes these calls
//! carry are what would make those slots writable, or what rules out that they are:
//! a description, and whatever its words point at. Reading them from a log line means
//! guessing at the layout; writing them out means reading it at leisure.
//!
//! So the dump writes the first [`MOST`] descriptions of each slot, as far as a safe
//! read reaches. The folder is a path given by whoever runs the pass, and it must be
//! outside the repository (`larp_core::ensure_outside_repo`): the bytes written are the
//! title's own, and rule #1 keeps game-derived data out of the source tree. Nothing is
//! read when the switch is unset, so an ordinary run pays nothing for it.
//!
//! The words are read through the kernel (`crate::host::read_into`), as every read of
//! title memory here is: neither the description nor what a word points at is known to
//! be mapped, and a fault would be a fault inside the title's call. They are decoded
//! big-endian, the console's order (`crate::capture` reads title bytes the same way),
//! so the numbers printed are the ones the title's own code holds. A word that looks
//! like an address is then read for [`POINTED`] bytes: the title's GPU addresses are CPU
//! addresses (`lib.rs`, console memory is unified), so a plausible one is memory of this
//! process and may be looked at.
//!
//! Behavioural reference: foxhound's dump beside its refused slots
//! (`readmet3xt-lab/foxhound`, commit `7281175`), carried into VIctory-NVIDIA as
//! `VICTORY_DUMP_UNKNOWN_PIPELINES`. foxhound's licence is GPL-3.0-only, so this is a
//! clean-room reimplementation of the behaviour, not a copy: no code from either tree
//! appears here, the policy check and the naming are larp's own, and foxhound's
//! thread-local follow-count is not reproduced. Their counts beside these methods
//! (`0x1c8` 16,384 calls or more, `0x218` 2,048 or more, both in the title's first
//! seconds, most `0x218` calls followed on the same thread by a creation through a
//! written method) are self-reported prose and are named as that: nothing here was
//! measured.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::host;

/// The most descriptions written of a slot: enough to see what its calls hold, not the
/// whole run. The dumps are per call, so a title that asks 16,000 times does not write
/// 16,000 files.
const MOST: u32 = 48;

/// Words read at a description. The console's descriptions are longer than this; the
/// first words are the ones that name the pipeline and what it reads.
const WORDS: usize = 16;

/// Bytes read at a word that looks like an address: what it points at, enough words to
/// see the shape of it.
const POINTED: usize = 32;

/// The least address a process may hold, and the greatest: Windows never gives the
/// first pages, and reads above the top of the user range cannot reach memory.
const LOW: u64 = 0x10000;
const TOP: u64 = (usize::MAX / 2) as u64;

/// Whether a value names a dump folder: present and not empty. Pure, so the rule is
/// unit-tested without touching this process's environment.
fn parse_folder(raw: Option<&OsStr>) -> Option<PathBuf> {
    raw.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The dumps' folder, once: the value if it names one and lies outside the repository.
/// A folder inside the source tree is refused, because what is written there is the
/// title's own bytes; a refusal is said rather than quietly dropped.
fn folder() -> Option<&'static PathBuf> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER
        .get_or_init(|| {
            let dir = parse_folder(std::env::var_os("LARP_DUMP_UNKNOWN_PIPELINES").as_deref())?;
            if let Err(why) = larp_core::ensure_outside_repo(&dir) {
                tracing::warn!(folder = %dir.display(), %why, "pipeline slots: LARP_DUMP_UNKNOWN_PIPELINES off");
                return None;
            }
            tracing::info!(folder = %dir.display(), MOST, "pipeline slots: the refused calls' descriptions are dumped");
            Some(dir)
        })
        .as_ref()
}

/// The words among `words` that could name memory of this process: an address rather
/// than a small number, a length or a bit pattern. Pure, so a test reads it with no
/// title, no device and no adapter.
fn pointed(words: &[u64]) -> Vec<usize> {
    words
        .iter()
        .filter(|&&w| (LOW..TOP).contains(&w))
        .map(|&w| w as usize)
        .collect()
}

/// `WORDS` words at `at`, decoded big-endian; nothing when `at` is null or unreadable.
fn words_at(at: usize) -> Option<Vec<u64>> {
    if at == 0 {
        return None;
    }
    let mut bytes = [0u8; WORDS * 8];
    if !host::read_into(at as *const u8, &mut bytes) {
        return None;
    }
    Some(
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|w: &[u8; 8]| u64::from_be_bytes(*w))
            .collect(),
    )
}

/// `POINTED` bytes at a word that looks like an address, as words; nothing when it is
/// not readable.
fn pointed_at(at: usize) -> Option<Vec<u64>> {
    if at == 0 {
        return None;
    }
    let mut bytes = [0u8; POINTED];
    if !host::read_into(at as *const u8, &mut bytes) {
        return None;
    }
    Some(
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|w: &[u8; 8]| u64::from_be_bytes(*w))
            .collect(),
    )
}

/// Calls made of each slot since the process began, so the dumps are numbered and a
/// run knows how often the title asked. Counted only when a dump was asked for: an
/// ordinary run adds nothing to these calls.
static CALLS: [AtomicU32; 2] = [const { AtomicU32::new(0) }, const { AtomicU32::new(0) }];

/// Which of the two counters a slot's calls go to: `0x1c8` the first, anything else
/// (the table holds only `0x218` beside it) the second. Pure, so a test reads it with
/// no device and no title.
fn slot_index(slot: usize) -> usize {
    usize::from(slot != 0x1c8)
}

/// The dump of one refused call, when a folder was given: the description's words and
/// what each of them points at as far as a safe read reaches.
///
/// With the switch unset it reads nothing and writes nothing, so the refused call
/// answers exactly as today. A dump that cannot be written is not the title's failure:
/// the call still returns `E_NOTIMPL`.
pub(crate) fn note(slot: usize, description: *const u8) {
    let Some(dir) = folder() else {
        return;
    };
    let calls = CALLS[slot_index(slot)].fetch_add(1, Ordering::Relaxed) + 1;
    if calls > MOST {
        if calls == MOST + 1 {
            // Said once per slot: the dumps stop, so a title that asks 16,000 times
            // writes 48 files, and a reader knows the run kept asking.
            tracing::info!(
                slot = format_args!("{slot:#x}"),
                MOST,
                "pipeline slots: later calls of this slot are not dumped"
            );
        }
        return;
    }
    let words = words_at(description as usize).unwrap_or_default();
    let mut text = format!("slot {slot:#x}, call {calls}\n  description: {words:x?}\n");
    for at in pointed(&words) {
        match pointed_at(at) {
            Some(bytes) => text.push_str(&format!("  {at:#x}: {bytes:x?}\n")),
            None => text.push_str(&format!("  {at:#x}: nothing readable\n")),
        }
    }
    if let Err(why) = std::fs::create_dir_all(dir) {
        static MADE_SAID: AtomicBool = AtomicBool::new(false);
        if !MADE_SAID.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                folder = %dir.display(),
                %why,
                "pipeline slots: the dumps' folder cannot be made; dumping off"
            );
        }
        return;
    }
    if let Err(why) = std::fs::write(
        dir.join(format!("pipeline-slot-{slot:#x}-{calls}.txt")),
        text,
    ) {
        static WRITTEN_SAID: AtomicBool = AtomicBool::new(false);
        if !WRITTEN_SAID.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                folder = %dir.display(),
                %why,
                "pipeline slots: a description could not be written (said once); the call is refused as before"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MOST, folder, parse_folder, pointed, slot_index};
    use std::ffi::OsStr;

    /// Unset means no folder, so nothing is read and nothing is written: the refused
    /// calls answer as they do today, with no file and no second read of title memory.
    /// A run that asked for a dump is not the case this test checks, and says so.
    #[test]
    fn unset_names_no_folder() {
        assert!(parse_folder(None).is_none(), "unset names no folder");
        assert!(
            parse_folder(Some(OsStr::new(""))).is_none(),
            "an empty value names no folder"
        );
        assert_eq!(
            parse_folder(Some(OsStr::new("dumps"))),
            Some(std::path::PathBuf::from("dumps"))
        );
        if std::env::var_os("LARP_DUMP_UNKNOWN_PIPELINES").is_some() {
            return;
        }
        assert!(folder().is_none(), "no dump was asked for in this process");
    }

    /// A folder inside the source tree is refused: what is written there is the title's
    /// own bytes, and rule #1 keeps game-derived data out of the repository.
    #[test]
    fn a_folder_inside_the_repo_is_refused() {
        let inside = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("pipeline-dumps");
        assert!(
            larp_core::ensure_outside_repo(&inside).is_err(),
            "{} lies inside the source tree",
            inside.display()
        );
        // Anywhere else is allowed, and the folder need not exist yet.
        let outside = std::env::temp_dir().join("larp-pipeline-slot-dump");
        assert!(
            larp_core::ensure_outside_repo(&outside).is_ok(),
            "{} lies outside it",
            outside.display()
        );
    }

    /// The addresses among the words, read as numbers with no memory involved: a small
    /// number, a length and a bit pattern are not pointers; a plausible address is.
    #[test]
    fn only_plausible_addresses_are_pointed_at() {
        let words = [
            0u64,
            1,
            4096,
            96,
            0x2477_5780,
            0x2_000_000_000_000,
            0xffff_ffff_ffff_ffff,
        ];
        let found = pointed(&words);
        assert!(
            found.contains(&0x2477_5780),
            "an address the title may hold is read"
        );
        assert!(!found.contains(&0), "null is not read");
        assert!(
            !found.contains(&1),
            "the first pages a process never holds are not read"
        );
        assert!(
            !found.contains(&96) && !found.contains(&4096),
            "lengths and small numbers are not read"
        );
        assert!(
            !found.contains(&0xffff_ffff_ffff_ffff),
            "past the range a process holds is not read"
        );
        assert_eq!(pointed(&[]), Vec::<usize>::new());
        assert_eq!(MOST, 48, "the first 48 of each slot, no more");
    }

    /// A null description names nothing, so a call carrying one costs no read of memory.
    #[test]
    fn a_null_description_reads_nothing() {
        assert!(super::words_at(0).is_none(), "null is not read");
        assert!(super::pointed_at(0).is_none(), "null is not read");
    }

    /// The two slots are counted apart, so a dump run says which of them asked.
    #[test]
    fn the_slots_are_counted_apart() {
        assert_eq!(slot_index(0x1c8), 0, "0x1c8 counted first");
        assert_eq!(slot_index(0x218), 1, "0x218 counted second");
        assert_eq!(
            slot_index(0x1f0),
            1,
            "a slot the table does not refuse is not the 0x1c8 counter"
        );
    }
}
