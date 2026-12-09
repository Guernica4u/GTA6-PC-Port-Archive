//! `drawn-pipelines.txt`: the replacement-aware warm keys of the host
//! pipelines actual draws used, so that a warm need not make the pipelines
//! the title creates while it loads but never draws (some 82,000 of the
//! 84,000 in a book).
//!
//! A run records a key the first time a draw or dispatch asks for its host
//! pipeline ([`note`], from `library::note_used`, on the same atomic
//! transition that records the title key in `early-pipelines.txt`), keeps the
//! set bounded ([`Keys`], 100,000 keys; a hit is logged once), and writes it
//! sorted beside the other manifests — at most every [`SAVE_EVERY`] while the
//! title runs, and at exit through the pipeline cache's own save
//! (`library::save(true)`), which also writes it on demand ([`save`]).
//!
//! The header names the key space the keys belong to: `warm-done.txt`'s
//! [`super::fingerprint`] with the active shader-replacement pack folded in
//! ([`key_space`]). A list written under another build, switch, driver or pack
//! is never applied, so a stale list cannot hide pipelines from a warm of a
//! different key space. A run that draws nothing never writes an empty list
//! (which would prove every pipeline undrawn): the earlier list stays until
//! the first draw of the new space.
//!
//! A draw path pays nothing beyond the first-use atomic transition it already
//! makes: the key is a `&str` that is cloned once, and only for a pipeline
//! this run has not recorded yet. Off with `VICTORY_DRAWN_RESIDENCY=0`
//! ([`disabled`], tested without the environment through [`disabled_from`]):
//! then nothing is recorded, written or (by the warm pass) read.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// The file's name beside `known-pipelines.bin`, `early-pipelines.txt` and
/// `warm-done.txt`.
pub const FILE: &str = "drawn-pipelines.txt";

/// The most keys kept, read, or written: the title's book holds some 84,000
/// pipelines, the drawn ones ~2,000; the cap bounds a book of a longer game.
pub const MAX_KEYS: usize = 100_000;

/// How often a changed list is written while the title runs (the exit save
/// writes whatever the last interval left).
pub const SAVE_EVERY: Duration = Duration::from_secs(60);

/// The first line of every written file: its name and format version, which
/// [`parse`] requires before it reads any key.
pub const HEADER: &str =
    "# ReVIctory drawn-pipelines v1: host pipelines actual draws used, by replacement-aware warm key";
/// The key space the list's warm keys belong to: the 16-hex fingerprint
/// `warm-done.txt` tags its rows with (translator with its switches, and
/// driver) with the active shader-replacement pack folded in, because a pack
/// changes the warm key of every pipeline whose shaders it overrides.
pub fn key_space() -> String {
    key_space_from(&super::fingerprint(), crate::shader_replace::pack_key())
}

/// [`key_space`] from its parts: the translator/driver fingerprint and the
/// active replacement pack's digest (none when no pack is usable).
fn key_space_from(fingerprint: &str, pack: Option<[u8; 32]>) -> String {
    let mut h = blake3::Hasher::new();
    h.update(fingerprint.as_bytes());
    match pack {
        Some(pack) => {
            h.update(&pack);
        }
        None => {
            h.update(b"no shader-replace");
        }
    }
    h.finalize().to_hex()[..16].to_owned()
}

/// The header line that carries the key space the keys belong to (spelled
/// `fp=` as `warm-done.txt` spells its rows).
pub const FINGERPRINT_PREFIX: &str = "# fp=";
/// What the header says after the fingerprint (a comment, ignored by [`parse`]).
const NOTES: &str =
    "# sorted, one 32-hex key per line; a warm drops known pipelines absent from this list only when the fp matches";

/// Whether `VICTORY_DRAWN_RESIDENCY` disables the list: `0`, `off`, `false`,
/// `no`, any case. Unset or any other value keeps it on (it is on by
/// default).
pub fn disabled_from(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

/// Whether the switch is off (see [`disabled_from`]).
pub fn disabled() -> bool {
    static DISABLED: OnceLock<bool> = OnceLock::new();
    *DISABLED.get_or_init(|| disabled_from(std::env::var("VICTORY_DRAWN_RESIDENCY").ok().as_deref()))
}

/// A 32-hex pipeline key as the manifests spell it.
fn is_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A bounded set of warm keys, and whether the bound was hit.
#[derive(Clone, Debug, Default)]
pub struct Keys {
    keys: HashSet<String>,
    capped: bool,
}

impl Keys {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts `key` under `cap`: false when it was there already or the cap
    /// has no room (then [`capped`](Self::capped) is set).
    fn insert_with(&mut self, key: &str, cap: usize) -> bool {
        if self.keys.contains(key) {
            return false;
        }
        if self.keys.len() >= cap {
            self.capped = true;
            return false;
        }
        self.keys.insert(key.to_owned());
        true
    }

    /// Inserts `key` into the list bounded by [`MAX_KEYS`]: false when it was
    /// there already or the cap has no room.
    pub fn insert(&mut self, key: &str) -> bool {
        self.insert_with(key, MAX_KEYS)
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Whether the list names `key` (exactly, as the warm keys are spelled).
    pub fn contains(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    /// Whether an insert was refused for want of room (the cap was hit).
    pub fn capped(&self) -> bool {
        self.capped
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.keys.iter().map(String::as_str)
    }

    /// The keys in the order the file writes them.
    pub fn sorted(&self) -> Vec<&str> {
        let mut sorted: Vec<&str> = self.iter().collect();
        sorted.sort_unstable();
        sorted
    }
}

/// The file's whole text for `keys` under `fingerprint`: the header, the key
/// space, and the keys sorted.
pub fn format(keys: &Keys, fingerprint: &str) -> String {
    let mut out = String::with_capacity(HEADER.len() + NOTES.len() + 48 + keys.len() * 33);
    out.push_str(HEADER);
    out.push('\n');
    out.push_str(FINGERPRINT_PREFIX);
    out.push_str(fingerprint);
    out.push('\n');
    out.push_str(NOTES);
    out.push('\n');
    for key in keys.sorted() {
        out.push_str(key);
        out.push('\n');
    }
    out
}

/// The keys of a `drawn-pipelines.txt` written under `fingerprint`.
///
/// `None` without the header or when the file's fingerprint is another
/// (another translator, switch or driver): a list of another key space proves
/// nothing about this one's pipelines. Comments and blank lines are ignored;
/// lines that are not a 32-hex key are skipped. `Some` may be empty (a file
/// with no keys), which callers take as no list at all; the writer never
/// makes one.
pub fn parse(text: &str, fingerprint: &str) -> Option<Keys> {
    let mut named = false;
    let mut found: Option<&str> = None;
    let mut keys = Keys::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix('#') {
            let comment = comment.trim_start();
            if comment.starts_with("ReVIctory drawn-pipelines") {
                named = true;
            } else if let Some(fp) = comment.strip_prefix("fp=") {
                found = Some(fp.trim());
            }
            continue;
        }
        if named && found.is_some() && is_key(line) {
            keys.insert(&line.to_ascii_lowercase());
        }
    }
    (named && found == Some(fingerprint)).then_some(keys)
}

/// Reads `dir`'s `drawn-pipelines.txt` for this process's [`key_space`] (see
/// [`parse`]); `None` when there is no file, or it is of another key space
/// (said in the log, as that is worth knowing before a full warm).
pub fn read(dir: &std::path::Path) -> Option<Keys> {
    let path = dir.join(FILE);
    let text = std::fs::read_to_string(&path).ok()?;
    let space = key_space();
    let keys = parse(&text, &space);
    if keys.is_none() {
        tracing::info!(
            path = %path.display(),
            space,
            "drawn-pipelines.txt is of another key space (translator, switches, driver or shader replacements): it is not used"
        );
    }
    keys
}

/// The keys this run drew with (this run's and the earlier runs' that the
/// list held when it was first read), and when it was last written.
struct State {
    keys: Keys,
    changed: bool,
    saved: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The cap was reported once.
static CAP_LOGGED: AtomicBool = AtomicBool::new(false);

fn folder() -> Option<PathBuf> {
    super::super::library::folder()
}

/// This run's list, read from the file on first use: a list of another key
/// space is not carried over (the file is rewritten under ours at the next
/// save).
fn state() -> MutexGuard<'static, Option<State>> {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.is_none() {
        let mut keys = Keys::new();
        let mut loaded = false;
        if let Some(dir) = folder()
            && let Ok(text) = std::fs::read_to_string(dir.join(FILE))
        {
            keys = parse(&text, &key_space()).unwrap_or_default();
            loaded = !keys.is_empty();
        }
        if loaded {
            tracing::info!(
                pipelines = keys.len(),
                "drawn pipelines from earlier runs (drawn-pipelines.txt)"
            );
        }
        *state = Some(State {
            keys,
            changed: false,
            saved: None,
        });
    }
    state
}

/// A draw or dispatch asked for the host pipeline with warm key `key`.
///
/// Called only on a pipeline's first use (the same transition that records
/// its title key in `early-pipelines.txt`): one look-up and, for a new key, a
/// clone. A write is left to the next [`save`] when the last is under
/// [`SAVE_EVERY`] old.
pub(crate) fn note(key: &str) {
    if disabled() {
        return;
    }
    let due = {
        let mut guard = state();
        let Some(state) = guard.as_mut() else { return };
        let added = state.keys.insert(key);
        if added {
            state.changed = true;
        }
        if state.keys.capped() && !CAP_LOGGED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                cap = MAX_KEYS,
                "drawn-pipelines.txt: the cap of pipeline keys was reached; pipelines drawn after it are not listed"
            );
        }
        state.changed && state.saved.is_none_or(|at| at.elapsed() >= SAVE_EVERY)
    };
    if due {
        save(false);
    }
}

/// Writes a changed list to `dir/drawn-pipelines.txt` if `now`, the last write
/// is [`SAVE_EVERY`] old, or none was made yet. Never writes an empty list.
pub(crate) fn save(now: bool) {
    if disabled() {
        return;
    }
    let Some(dir) = folder() else { return };
    let bytes = {
        let mut state = state();
        let Some(state) = state.as_mut() else { return };
        if !state.changed || state.keys.is_empty() {
            return;
        }
        if !now && state.saved.is_some_and(|at| at.elapsed() < SAVE_EVERY) {
            return;
        }
        format(&state.keys, &key_space())
    };
    match super::super::library::write_atomically(&dir.join(FILE), bytes.as_bytes()) {
        Ok(()) => {
            let mut state = state();
            if let Some(state) = state.as_mut() {
                state.changed = false;
                state.saved = Some(Instant::now());
            }
        }
        Err(e) => tracing::warn!(error = %e, "drawn-pipelines.txt not written"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: char) -> String {
        c.to_string().repeat(32)
    }

    /// The writer and the parser agree: sorted keys, header, and a matching
    /// fingerprint come back as the same set.
    #[test]
    fn a_written_list_parses_back_to_the_same_keys_under_its_fingerprint() {
        let mut keys = Keys::new();
        for c in ['4', '0', 'a', 'F', '2'] {
            assert!(keys.insert(&key(c.to_ascii_lowercase())), "{c}");
        }
        // A duplicate and a bad key prove the writer only holds what it says.
        assert!(!keys.insert(&key('4')));
        let fp = "0123456789abcdef";
        let text = format(&keys, fp);
        assert!(text.starts_with(HEADER), "{text:?}");
        assert!(text.contains(&format!("\n{FINGERPRINT_PREFIX}{fp}\n")), "{text:?}");
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(
            lines,
            vec![key('0'), key('2'), key('4'), key('a'), key('f')],
            "sorted, one key a line"
        );

        let parsed = parse(&text, fp).expect("the list of this key space");
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed.sorted(), keys.sorted());
        // The file's own writer output is stable: a second format is identical.
        assert_eq!(format(&parsed, fp), text);
    }

    /// A list of another fingerprint is not applied (the keys are of another
    /// translator/switch/driver key space), and a file without the header is
    /// not a list at all.
    #[test]
    fn a_list_of_another_key_space_is_ignored() {
        let mut keys = Keys::new();
        keys.insert(&key('1'));
        let text = format(&keys, "aaaaaaaaaaaaaaaa");
        assert!(parse(&text, "bbbbbbbbbbbbbbbb").is_none(), "another fingerprint was applied");
        assert!(parse(&text, "aaaaaaaaaaaaaaaa").is_some());
        // The header is required, however many valid keys follow.
        let bare = format!("{}\n", key('1'));
        assert!(parse(&bare, "aaaaaaaaaaaaaaaa").is_none());
        // A file from before this format has no header either.
        assert!(parse("# fp=aaaaaaaaaaaaaaaa\n11111111111111111111111111111111\n", "aaaaaaaaaaaaaaaa").is_none());
        // An empty list parses (the warm pass takes it as no list).
        let empty = format(&Keys::new(), "aaaaaaaaaaaaaaaa");
        assert_eq!(parse(&empty, "aaaaaaaaaaaaaaaa").map(|k| k.len()), Some(0));
        // Comments, blank lines and junk do not stop the keys that are well formed.
        let mixed = format!("# a comment\n\nnot-a-key\n{}\n", key('2'));
        let mixed = format!("{HEADER}\n{FINGERPRINT_PREFIX}aaaaaaaaaaaaaaaa\n{mixed}");
        let parsed = parse(&mixed, "aaaaaaaaaaaaaaaa").expect("the list");
        assert_eq!(parsed.sorted(), vec![key('2')]);
    }

    /// The set is bounded: a duplicate costs nothing, the cap refuses new
    /// keys and says so, and the refusals do not grow the set.
    #[test]
    fn the_key_set_is_bounded_and_reports_the_cap() {
        let mut keys = Keys::new();
        assert!(keys.insert_with(&key('1'), 3));
        assert!(!keys.insert_with(&key('1'), 3), "a duplicate");
        assert!(keys.insert_with(&key('2'), 3));
        assert!(keys.insert_with(&key('3'), 3));
        assert!(!keys.capped());
        assert!(!keys.insert_with(&key('4'), 3), "past the cap");
        assert!(keys.capped());
        assert_eq!(keys.len(), 3, "a refused key is not kept");
        assert!(!keys.insert_with(&key('4'), 3), "still past the cap");
        assert_eq!(keys.len(), 3);
        // The same key at the cap is "there already", not a new refusal.
        assert!(!keys.insert_with(&key('1'), 3));
        // The real bound is the documented one.
        assert_eq!(MAX_KEYS, 100_000);
        assert_eq!(SAVE_EVERY, Duration::from_secs(60));
    }

    /// Only the documented off words disable the list; unset keeps it on.
    #[test]
    fn the_switch_is_on_by_default_and_off_only_for_zero_off_false_no() {
        assert!(!disabled_from(None), "unset: on");
        for on in [Some(""), Some("1"), Some("on"), Some("true"), Some("yes"), Some("junk")] {
            assert!(!disabled_from(on), "{on:?}");
        }
        for off in [Some("0"), Some("off"), Some("false"), Some("no"), Some(" OFF "), Some("False")] {
            assert!(disabled_from(off), "{off:?}");
        }
    }

    /// The key space a list is honoured under folds in the shader-replacement
    /// pack: a list written without one is ignored under a pack (the warm keys
    /// of the pipelines it touches differ), and two different packs do not
    /// share a list either.
    #[test]
    fn the_key_space_folds_in_the_shader_replacement_pack() {
        let fp = "0123456789abcdef";
        let base = key_space_from(fp, None);
        assert_eq!(base.len(), 16);
        assert_eq!(base, key_space_from(fp, None));
        let packed = key_space_from(fp, Some([0u8; 32]));
        assert_ne!(base, packed);
        assert_ne!(packed, key_space_from(fp, Some([1u8; 32])));

        let mut keys = Keys::new();
        keys.insert(&key('1'));
        let text = format(&keys, &base);
        assert!(parse(&text, &base).is_some(), "its own space");
        assert!(
            parse(&text, &packed).is_none(),
            "a list written without the pack was applied under it"
        );
    }
}
