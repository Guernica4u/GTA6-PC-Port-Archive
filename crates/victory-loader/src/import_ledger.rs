//! Import / stub coverage ledger: one artifact answering "which imports are
//! unimplemented, and who called them".
//!
//! Two sources feed it:
//!
//! - every import the loader binds (the title's executable and each title
//!   DLL, delay-load slots included) is recorded as `resolved` or
//!   `auto-stubbed`; runtime `LoadLibrary`/`GetProcAddress` calls made by the
//!   title are recorded as `resolved` or `unresolved` (see
//!   `victory_hle::modules::kernel`);
//! - each auto-stub keeps a call count and the **first caller's return
//!   address** ([`StubStats`]), read from the stack at the stub entry by the
//!   generated thunk itself (`crates/victory-loader/src/thunks.rs`), so the
//!   hot path costs one relaxed atomic increment plus one relaxed store on
//!   the first hit and nothing else.
//!
//! Event outcomes live in a fixed-capacity ring ([`RING_CAPACITY`], newest
//! kept): memory is bounded no matter how many imports a title resolves or
//! how often it loads DLLs. Cumulative counts are kept beside the ring, so
//! dropping old ring entries never loses the summary. The pure parts (ring,
//! per-stub counters, caller formatting, JSON serialization, summary) are
//! tested without a title.
//!
//! Flushing:
//!
//! - on a crash, [`flush_on_crash`] writes `imports.json` next to the crash
//!   log (`crates/victory-loader/src/crash.rs`);
//! - with `VICTORY_IMPORT_LEDGER=<path>` set, the same JSON is written there
//!   at the title's exit, and a summary line is logged
//!   ([`flush_on_exit`]); `1`/`true`/`on` pick `imports.json` next to the
//!   crash log.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Ring entries kept; the newest survive a wrap.
pub const RING_CAPACITY: usize = 4096;
/// Longest DLL or symbol name kept (truncated at a UTF-8 boundary).
pub const NAME_MAX: usize = 96;
/// Stubs named by the summary line.
pub const SUMMARY_STUBS: usize = 5;

/// What became of one import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Our implementation, the host's, or a title DLL exported it.
    Resolved,
    /// Nobody had it at bind time: a reporting stub was installed.
    AutoStubbed,
    /// `LoadLibrary`/`GetProcAddress` asked the host and got nothing.
    Unresolved,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Resolved => "resolved",
            Outcome::AutoStubbed => "auto_stubbed",
            Outcome::Unresolved => "unresolved",
        }
    }
}

/// Where the outcome was seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Binding an image's import table.
    Bind,
    /// A `LoadLibrary` call the title made at runtime.
    LoadLibrary,
    /// A `GetProcAddress` call the title made at runtime.
    GetProcAddress,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Bind => "bind",
            Origin::LoadLibrary => "load_library",
            Origin::GetProcAddress => "get_proc_address",
        }
    }
}

/// A DLL or symbol name in a fixed buffer: ring entries never allocate.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name {
    bytes: [u8; NAME_MAX],
    len: u8,
}

impl Name {
    pub const EMPTY: Name = Name {
        bytes: [0; NAME_MAX],
        len: 0,
    };

    /// `text`, cut to [`NAME_MAX`] bytes at a UTF-8 boundary.
    pub fn new(text: &str) -> Self {
        let mut cut = text.len().min(NAME_MAX);
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        let mut bytes = [0; NAME_MAX];
        bytes[..cut].copy_from_slice(&text.as_bytes()[..cut]);
        Name {
            bytes,
            len: cut as u8,
        }
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: the bytes were copied from a `&str` and cut at a boundary.
        std::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl std::fmt::Debug for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Default for Name {
    fn default() -> Self {
        Name::EMPTY
    }
}

/// One import outcome held by the ring.
#[derive(Debug, Clone, Copy)]
pub struct Record {
    pub origin: Origin,
    pub outcome: Outcome,
    /// `Some` for an ordinal import (`#n`), `None` for a name import.
    pub ordinal: Option<u32>,
    pub dll: Name,
    /// Empty for a `LoadLibrary` (no symbol involved).
    pub symbol: Name,
}

impl Record {
    const EMPTY: Record = Record {
        origin: Origin::Bind,
        outcome: Outcome::Resolved,
        ordinal: None,
        dll: Name::EMPTY,
        symbol: Name::EMPTY,
    };
}

/// Cumulative outcome counts. Not limited by the ring: an entry dropped from
/// the ring is still counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub resolved: u64,
    pub auto_stubbed: u64,
    pub unresolved: u64,
}

impl Counts {
    const ZERO: Counts = Counts {
        resolved: 0,
        auto_stubbed: 0,
        unresolved: 0,
    };

    pub fn total(&self) -> u64 {
        self.resolved + self.auto_stubbed + self.unresolved
    }
}

/// One auto-stub's counters. Lives as long as the stub (`&'static`): the hot
/// path only touches these atomics.
#[derive(Debug, Default)]
pub struct StubStats {
    hits: AtomicU64,
    first_caller: AtomicU64,
}

impl StubStats {
    pub const fn new() -> Self {
        StubStats {
            hits: AtomicU64::new(0),
            first_caller: AtomicU64::new(0),
        }
    }

    /// Counts one call and keeps `caller` as the first caller. Returns the
    /// hit count before this one (0 for the first), so a caller can say
    /// whether this was the first call. Relaxed: the numbers read at flush
    /// need no ordering with anything else.
    pub fn record(&self, caller: u64) -> u64 {
        let previous = self.hits.fetch_add(1, Ordering::Relaxed);
        if previous == 0 {
            self.first_caller.store(caller, Ordering::Relaxed);
        }
        previous
    }

    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    /// The return address of the first call, or 0 before any.
    pub fn first_caller(&self) -> u64 {
        self.first_caller.load(Ordering::Relaxed)
    }
}

/// An address resolved to its module and relative offset when possible.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Caller {
    pub address: u64,
    pub module: Option<String>,
    pub rva: Option<u64>,
}

impl Caller {
    pub fn bare(address: u64) -> Self {
        Caller {
            address,
            module: None,
            rva: None,
        }
    }

    /// `address` inside the image `module` mapped at `base`; a bare address
    /// when it is not actually inside it.
    pub fn module_relative(address: u64, module: &str, base: u64) -> Self {
        let rva = (address >= base).then(|| address - base);
        Caller {
            address,
            module: Some(module.to_owned()),
            rva,
        }
    }

    /// `module+rva` when the module is known, else the address.
    pub fn text(&self) -> String {
        match (&self.module, self.rva) {
            (Some(module), Some(rva)) => format!("{module}+{rva:#x}"),
            _ => format!("{:#x}", self.address),
        }
    }
}

/// A stub with its counters, taken for the artifact.
#[derive(Debug, Clone)]
pub struct StubView {
    pub dll: Name,
    pub symbol: Name,
    pub ordinal: Option<u32>,
    pub hits: u64,
    pub caller: Caller,
}

impl StubView {
    /// `dll!symbol` (or `dll!#n`) as the logs spell it.
    pub fn label(&self) -> String {
        if self.symbol.is_empty() {
            match self.ordinal {
                Some(ordinal) => format!("{}!#{ordinal}", self.dll.as_str()),
                None => self.dll.as_str().to_owned(),
            }
        } else {
            format!("{}!{}", self.dll.as_str(), self.symbol.as_str())
        }
    }
}

/// The ring and the cumulative counts, copied out for writing.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub capacity: usize,
    /// Oldest kept first, newest last.
    pub records: Vec<Record>,
    pub counts: Counts,
    /// Outcomes older than the ring that were dropped from it.
    pub dropped: u64,
}

struct Ledger {
    /// Boxed: 4096 fixed-size records are ~0.8 MiB, which belongs on the
    /// heap, not in a stack frame or a test thread's stack.
    ring: Box<[Record; RING_CAPACITY]>,
    /// Total outcomes ever recorded (may exceed the ring).
    next: usize,
    /// Entries in the ring: `min(next, RING_CAPACITY)`.
    kept: usize,
    counts: Counts,
}

impl Ledger {
    fn new() -> Self {
        Ledger {
            ring: Box::new([Record::EMPTY; RING_CAPACITY]),
            next: 0,
            kept: 0,
            counts: Counts::ZERO,
        }
    }

    fn push(&mut self, record: Record) {
        self.ring[self.next % RING_CAPACITY] = record;
        self.next = self.next.wrapping_add(1);
        if self.kept < RING_CAPACITY {
            self.kept += 1;
        }
        match record.outcome {
            Outcome::Resolved => self.counts.resolved += 1,
            Outcome::AutoStubbed => self.counts.auto_stubbed += 1,
            Outcome::Unresolved => self.counts.unresolved += 1,
        }
    }

    fn snapshot(&self) -> Snapshot {
        let start = self.next.saturating_sub(self.kept) % RING_CAPACITY;
        let records = (0..self.kept)
            .map(|i| self.ring[(start + i) % RING_CAPACITY])
            .collect();
        Snapshot {
            capacity: RING_CAPACITY,
            records,
            counts: self.counts,
            dropped: self.next.saturating_sub(self.kept) as u64,
        }
    }
}

/// One registered auto-stub: its names plus the counters the stub updates.
struct StubEntry {
    dll: Name,
    symbol: Name,
    ordinal: Option<u32>,
    stats: &'static StubStats,
}

static LEDGER: std::sync::LazyLock<Mutex<Ledger>> =
    std::sync::LazyLock::new(|| Mutex::new(Ledger::new()));
static STUBS: Mutex<Vec<StubEntry>> = Mutex::new(Vec::new());

/// Records one import outcome. Called at bind time and from the title's
/// `LoadLibrary`/`GetProcAddress` paths, never from the hot stub path.
pub fn record(
    origin: Origin,
    outcome: Outcome,
    dll: &str,
    symbol: Option<&str>,
    ordinal: Option<u32>,
) {
    let record = Record {
        origin,
        outcome,
        ordinal,
        dll: Name::new(dll),
        symbol: symbol.map(Name::new).unwrap_or(Name::EMPTY),
    };
    let mut ledger = LEDGER.lock().unwrap_or_else(|e| e.into_inner());
    ledger.push(record);
}

/// Registers an auto-stub so the artifact can list it even before it is ever
/// called. Its [`StubStats`] must outlive the process (the stub's code holds
/// the address), hence `&'static`.
pub fn register_stub(dll: &str, symbol: &str, ordinal: Option<u32>, stats: &'static StubStats) {
    let entry = StubEntry {
        dll: Name::new(dll),
        symbol: Name::new(symbol),
        ordinal,
        stats,
    };
    let mut stubs = STUBS.lock().unwrap_or_else(|e| e.into_inner());
    stubs.push(entry);
}

/// The ring as it stands, or `None` while another thread holds the ledger
/// (only for the crash path: a ledger lock held by a suspended thread must
/// not hang the report).
fn snapshot() -> Option<Snapshot> {
    LEDGER.try_lock().ok().map(|ledger| ledger.snapshot())
}

/// Auto-stubs whose caller gets a module lookup at flush. Every lookup asks
/// the loader which image an address is in; on the crash path a thread may
/// have died holding the loader lock, so the count stays bounded. The
/// most-called stubs (the ones that matter) are resolved first.
const RESOLVED_CALLERS: usize = 128;

/// The registered stubs with their counters, most-called first, the hottest
/// callers named `module+rva` ([`RESOLVED_CALLERS`] of them at most).
fn stub_views() -> Option<Vec<StubView>> {
    let stubs = STUBS.try_lock().ok()?;
    let mut views: Vec<StubView> = stubs
        .iter()
        .map(|entry| StubView {
            dll: entry.dll,
            symbol: entry.symbol,
            ordinal: entry.ordinal,
            hits: entry.stats.hits(),
            caller: Caller::bare(entry.stats.first_caller()),
        })
        .collect();
    views.sort_by(|a, b| {
        b.hits
            .cmp(&a.hits)
            .then_with(|| a.dll.as_str().cmp(b.dll.as_str()))
            .then_with(|| a.symbol.as_str().cmp(b.symbol.as_str()))
    });
    let mut resolved = 0;
    for stub in &mut views {
        if resolved >= RESOLVED_CALLERS {
            break;
        }
        if stub.hits == 0 || stub.caller.address == 0 || stub.caller.module.is_some() {
            continue;
        }
        stub.caller = caller_of(stub.caller.address);
        if stub.caller.module.is_some() {
            resolved += 1;
        }
    }
    Some(views)
}

/// `address` as a module-relative caller when the module can be named.
fn caller_of(address: u64) -> Caller {
    #[cfg(windows)]
    {
        let at = usize::try_from(address).unwrap_or(0);
        if at == 0 {
            return Caller::bare(0);
        }
        if let Some((module, base)) = crate::crash::module_name_and_base(at) {
            return Caller::module_relative(address, &module, base as u64);
        }
    }
    Caller::bare(address)
}

/// The summary line: cumulative counts, then the most-hit stubs with the
/// first caller's `module+rva`.
pub fn summary_line(counts: &Counts, stubs: &[StubView]) -> String {
    let mut text = format!(
        "import ledger: {} resolved, {} auto-stubbed, {} unresolved",
        counts.resolved, counts.auto_stubbed, counts.unresolved
    );
    let mut hit: Vec<&StubView> = stubs.iter().filter(|stub| stub.hits > 0).collect();
    hit.sort_by(|a, b| {
        b.hits
            .cmp(&a.hits)
            .then_with(|| a.dll.as_str().cmp(b.dll.as_str()))
            .then_with(|| a.symbol.as_str().cmp(b.symbol.as_str()))
    });
    if hit.is_empty() {
        text.push_str("; no stub was called");
        return text;
    }
    text.push_str("; top stubs:");
    for stub in hit.iter().take(SUMMARY_STUBS) {
        let _ = write!(
            text,
            " {} ({} calls, {})",
            stub.label(),
            stub.hits,
            stub.caller.text()
        );
    }
    text
}

/// Writes `text` as a JSON string, escaping everything JSON requires.
fn push_json_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_nullable_name(out: &mut String, name: &Name) {
    if name.is_empty() {
        out.push_str("null");
    } else {
        push_json_string(out, name.as_str());
    }
}

/// The whole artifact, as JSON. A tiny hand-written writer: the crate has no
/// serde dependency.
///
/// `stubs` are sorted by hit count (most called first) here, so callers need
/// not pre-sort.
pub fn render_json(
    snapshot: &Snapshot,
    stubs: &[StubView],
    generated_unix: u64,
    process: u32,
) -> String {
    let mut out = String::with_capacity(512 + snapshot.records.len() * 128 + stubs.len() * 192);
    out.push_str("{\n  \"tool\": \"ReVIctory\",\n  \"ledger_version\": 1,\n");
    let _ = writeln!(out, "  \"generated_unix\": {generated_unix},");
    let _ = writeln!(out, "  \"process\": {process},");
    let _ = writeln!(
        out,
        "  \"summary\": {{\"resolved\": {}, \"auto_stubbed\": {}, \"unresolved\": {}}},",
        snapshot.counts.resolved, snapshot.counts.auto_stubbed, snapshot.counts.unresolved
    );
    let _ = writeln!(
        out,
        "  \"ring\": {{\"capacity\": {}, \"kept\": {}, \"dropped\": {}}},",
        snapshot.capacity,
        snapshot.records.len(),
        snapshot.dropped
    );

    out.push_str("  \"imports\": [");
    for (i, record) in snapshot.records.iter().enumerate() {
        out.push_str(if i == 0 { "\n    " } else { ",\n    " });
        out.push_str("{\"origin\": ");
        push_json_string(&mut out, record.origin.as_str());
        out.push_str(", \"outcome\": ");
        push_json_string(&mut out, record.outcome.as_str());
        out.push_str(", \"dll\": ");
        push_json_string(&mut out, record.dll.as_str());
        out.push_str(", \"name\": ");
        push_nullable_name(&mut out, &record.symbol);
        match record.ordinal {
            Some(ordinal) => {
                let _ = write!(out, ", \"ordinal\": {ordinal}}}");
            }
            None => out.push_str(", \"ordinal\": null}"),
        }
    }
    out.push_str(if snapshot.records.is_empty() {
        "],\n"
    } else {
        "\n  ],\n"
    });

    let mut ordered: Vec<&StubView> = stubs.iter().collect();
    ordered.sort_by(|a, b| {
        b.hits
            .cmp(&a.hits)
            .then_with(|| a.dll.as_str().cmp(b.dll.as_str()))
            .then_with(|| a.symbol.as_str().cmp(b.symbol.as_str()))
    });
    out.push_str("  \"stubs\": [");
    for (i, stub) in ordered.iter().enumerate() {
        out.push_str(if i == 0 { "\n    " } else { ",\n    " });
        out.push_str("{\"dll\": ");
        push_json_string(&mut out, stub.dll.as_str());
        out.push_str(", \"name\": ");
        push_nullable_name(&mut out, &stub.symbol);
        match stub.ordinal {
            Some(ordinal) => {
                let _ = write!(out, ", \"ordinal\": {ordinal}");
            }
            None => out.push_str(", \"ordinal\": null"),
        }
        let _ = write!(out, ", \"hits\": {}, \"first_caller\": ", stub.hits);
        if stub.hits == 0 || stub.caller.address == 0 {
            // Never called: there is no caller to name yet.
            out.push_str("null, \"first_caller_address\": null}");
        } else {
            push_json_string(&mut out, &stub.caller.text());
            let _ = write!(
                out,
                ", \"first_caller_address\": \"{:#x}\"}}",
                stub.caller.address
            );
        }
    }
    out.push_str(if ordered.is_empty() {
        "]\n}\n"
    } else {
        "\n  ]\n}\n"
    });
    out
}

/// The path `VICTORY_IMPORT_LEDGER` names: a file path, or `imports.json`
/// next to the crash log for `1`/`true`/`on`.
pub fn env_path() -> Option<PathBuf> {
    let value = std::env::var_os("VICTORY_IMPORT_LEDGER")?;
    if value.is_empty() {
        return None;
    }
    let text = value.to_string_lossy();
    if text == "1" || text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("on") {
        #[cfg(windows)]
        if let Some(log) = crate::crash::crash_log_file() {
            return Some(log.with_file_name("imports.json"));
        }
        return Some(PathBuf::from("imports.json"));
    }
    Some(PathBuf::from(value.to_os_string()))
}

/// Whether `VICTORY_IMPORT_LEDGER` asks for the artifact and summary at exit.
pub fn enabled() -> bool {
    env_path().is_some()
}

/// The ring and stubs copied out, retrying briefly while another thread is
/// in the middle of a `record`/`register_stub`/hit: those locks are held for
/// one push, so one of a few yields settles it. It never blocks, because the
/// crash and exit paths run this.
fn artifact() -> Option<(Snapshot, Vec<StubView>)> {
    for _ in 0..16 {
        let Some(snapshot) = snapshot() else {
            std::thread::yield_now();
            continue;
        };
        let Some(stubs) = stub_views() else {
            std::thread::yield_now();
            continue;
        };
        return Some((snapshot, stubs));
    }
    None
}

/// Writes the JSON to `path` (creating its folder) and returns the summary
/// line for the log. `Err` when the ledger is being written elsewhere or the
/// file cannot be written; both are best-effort on purpose: this runs on
/// crash and exit paths.
pub fn write_json_to(path: &Path) -> std::io::Result<String> {
    let (snapshot, stubs) =
        artifact().ok_or_else(|| std::io::Error::other("the import ledger is being written"))?;
    let generated_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let json = render_json(&snapshot, &stubs, generated_unix, std::process::id());
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, json)?;
    Ok(summary_line(&snapshot.counts, &stubs))
}

/// At the title's exit: with `VICTORY_IMPORT_LEDGER` set, write the JSON
/// there and log the summary line.
pub fn flush_on_exit() -> Option<String> {
    let path = env_path()?;
    match write_json_to(&path) {
        Ok(summary) => {
            tracing::info!("{summary} ({})", path.display());
            Some(summary)
        }
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "could not write the import ledger");
            None
        }
    }
}

/// Path of the artifact written beside the crash log, if a crash log is
/// registered.
fn crash_artifact_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        crate::crash::crash_log_file().map(|log| log.with_file_name("imports.json"))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// A crash is reported once: the first flush keeps the state at the fault.
/// (The same process may log more fatal failures afterwards; the artifact
/// already answers which imports were unimplemented and who called them.)
#[cfg(windows)]
static CRASH_FLUSHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// On a crash: write `imports.json` next to the crash log (and to
/// `VICTORY_IMPORT_LEDGER`'s path when that names a different file), print
/// the summary, and return the lines for the crash log. Runs inside the
/// crash handler, so every step is best-effort and takes no blocking lock.
#[cfg(windows)]
pub fn flush_on_crash() -> Option<String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(path) = crash_artifact_path() {
        paths.push(path);
    }
    if let Some(path) = env_path()
        && !paths.contains(&path)
    {
        paths.push(path);
    }
    if paths.is_empty() || CRASH_FLUSHED.swap(true, Ordering::Relaxed) {
        return None;
    }
    let mut text = String::new();
    for path in &paths {
        let line = match write_json_to(path) {
            Ok(summary) => format!("  import ledger: {summary} ({})\n", path.display()),
            Err(error) => format!(
                "  import ledger: could not write {}: {error}\n",
                path.display()
            ),
        };
        eprint!("{line}");
        text.push_str(&line);
    }
    (!text.is_empty()).then_some(text)
}

#[cfg(not(windows))]
pub fn flush_on_crash() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(symbol: &str) -> Record {
        Record {
            origin: Origin::Bind,
            outcome: Outcome::Resolved,
            ordinal: None,
            dll: Name::new("xgameruntime.dll"),
            symbol: Name::new(symbol),
        }
    }

    fn ledger_with(records: impl IntoIterator<Item = Record>) -> Ledger {
        let mut ledger = Ledger::new();
        for record in records {
            ledger.push(record);
        }
        ledger
    }

    #[test]
    fn ring_overflow_keeps_the_newest() {
        let over = 3;
        let ledger = ledger_with((0..RING_CAPACITY + over).map(|i| rec(&format!("import{i}"))));
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot.records.len(), RING_CAPACITY);
        assert_eq!(snapshot.dropped, over as u64);
        assert_eq!(snapshot.records.first().unwrap().symbol.as_str(), "import3");
        assert_eq!(
            snapshot.records.last().unwrap().symbol.as_str(),
            format!("import{}", RING_CAPACITY + over - 1)
        );
        // Dropped events still count.
        assert_eq!(snapshot.counts.resolved, (RING_CAPACITY + over) as u64);
        assert_eq!(snapshot.counts.total(), (RING_CAPACITY + over) as u64);
    }

    #[test]
    fn counts_split_by_outcome_and_keep_dropped_entries() {
        let mut ledger = Ledger::new();
        ledger.push(Record {
            outcome: Outcome::Resolved,
            ..rec("resolved")
        });
        ledger.push(Record {
            outcome: Outcome::AutoStubbed,
            ..rec("missing")
        });
        ledger.push(Record {
            outcome: Outcome::Unresolved,
            ..rec("unresolved")
        });
        let snapshot = ledger.snapshot();
        assert_eq!(
            snapshot.counts,
            Counts {
                resolved: 1,
                auto_stubbed: 1,
                unresolved: 1
            }
        );
        assert_eq!(snapshot.counts.total(), 3);
    }

    #[test]
    fn per_stub_hits_and_first_caller_are_preserved() {
        let stats = StubStats::new();
        assert_eq!(stats.hits(), 0);
        assert_eq!(stats.first_caller(), 0);
        assert_eq!(stats.record(0x1000), 0);
        assert_eq!(stats.record(0x2000), 1);
        assert_eq!(stats.record(0x3000), 2);
        assert_eq!(stats.hits(), 3);
        assert_eq!(stats.first_caller(), 0x1000);
    }

    #[test]
    fn caller_text_carries_the_module_rva() {
        let inside = Caller::module_relative(0x1_0010, "game.exe", 0x1_0000);
        assert_eq!(inside.text(), "game.exe+0x10");
        assert_eq!(inside.address, 0x1_0010);
        assert_eq!(inside.rva, Some(0x10));
        // Not inside the module: the address alone, as the crash log spells it.
        let outside = Caller::module_relative(0x5, "game.exe", 0x1000);
        assert_eq!(outside.text(), "0x5");
        assert_eq!(outside.rva, None);
        assert_eq!(Caller::bare(0x7ff6_1234).text(), "0x7ff61234");
    }

    #[test]
    fn name_truncates_at_a_char_boundary() {
        let mut text = "a".repeat(NAME_MAX - 1);
        text.push('é'); // 2 bytes: the cut at NAME_MAX would split it
        let name = Name::new(&text);
        assert_eq!(name.as_str().len(), NAME_MAX - 1);
        assert_eq!(Name::new("short.dll").as_str(), "short.dll");
        assert!(Name::EMPTY.is_empty());
    }

    #[test]
    fn json_escapes_strings() {
        let stats = StubStats::new();
        let stubs = [StubView {
            dll: Name::new("weird\"dll\\path"),
            symbol: Name::new("line\nbreak\tand\rreturn"),
            ordinal: None,
            hits: 1,
            caller: Caller::bare(0x1234),
        }];
        let snapshot = Snapshot {
            capacity: RING_CAPACITY,
            records: vec![Record {
                origin: Origin::LoadLibrary,
                outcome: Outcome::Unresolved,
                ordinal: None,
                dll: Name::new("a\\b\"c"),
                symbol: Name::EMPTY,
            }],
            counts: Counts {
                resolved: 0,
                auto_stubbed: 0,
                unresolved: 1,
            },
            dropped: 0,
        };
        let json = render_json(&snapshot, &stubs, 7, 42);
        assert!(json.contains(r#""dll": "a\\b\"c""#), "{json}");
        assert!(json.contains(r#""dll": "weird\"dll\\path""#), "{json}");
        assert!(
            json.contains(r#""name": "line\nbreak\tand\rreturn""#),
            "{json}"
        );
        assert!(!json.contains("break\tand"), "a raw tab was not escaped");
        assert!(
            !json.contains("line\nbreak"),
            "a raw newline was not escaped"
        );
        assert!(json.contains("\"unresolved\": 1"), "{json}");
        assert!(json.contains("\"first_caller\": \"0x1234\""), "{json}");
        assert!(json.contains("\"ledger_version\": 1"), "{json}");
        assert!(stats.hits() == 0);
    }

    #[test]
    fn json_lists_imports_and_stubs_in_order() {
        let mut ledger = Ledger::new();
        ledger.push(rec("first"));
        ledger.push(rec("second"));
        let snapshot = ledger.snapshot();
        let stubs = [
            StubView {
                dll: Name::new("d.dll"),
                symbol: Name::new("rare"),
                ordinal: None,
                hits: 1,
                caller: Caller::bare(1),
            },
            StubView {
                dll: Name::new("d.dll"),
                symbol: Name::new("hot"),
                ordinal: None,
                hits: 9,
                caller: Caller::bare(2),
            },
            StubView {
                dll: Name::new("d.dll"),
                symbol: Name::new("never"),
                ordinal: None,
                hits: 0,
                caller: Caller::bare(0),
            },
        ];
        let json = render_json(&snapshot, &stubs, 0, 1);
        let first = json.find("first").unwrap();
        let second = json.find("second").unwrap();
        assert!(first < second, "imports keep oldest-first order");
        let hot = json.find("\"hot\"").unwrap();
        let rare = json.find("\"rare\"").unwrap();
        assert!(hot < rare, "stubs are sorted by hits, most called first");
        // A stub nobody called has no first caller yet.
        assert!(
            json.contains("\"hits\": 0, \"first_caller\": null"),
            "{json}"
        );
    }

    #[test]
    fn summary_counts_and_top_stubs() {
        let counts = Counts {
            resolved: 12,
            auto_stubbed: 3,
            unresolved: 1,
        };
        let stubs = [
            StubView {
                dll: Name::new("x.dll"),
                symbol: Name::new("Cold"),
                ordinal: None,
                hits: 1,
                caller: Caller::module_relative(0x5010, "game.exe", 0x5000),
            },
            StubView {
                dll: Name::new("x.dll"),
                symbol: Name::new("Hot"),
                ordinal: None,
                hits: 7,
                caller: Caller::bare(0x9000),
            },
        ];
        let line = summary_line(&counts, &stubs);
        assert!(
            line.starts_with("import ledger: 12 resolved, 3 auto-stubbed, 1 unresolved"),
            "{line}"
        );
        let hot = line.find("Hot (7 calls, 0x9000)").expect(&line);
        let cold = line.find("Cold (1 calls, game.exe+0x10)").expect(&line);
        assert!(hot < cold, "most-hit stub first: {line}");
        // Never-called stubs are named in the artifact but not the summary.
        let never = [StubView {
            dll: Name::new("x.dll"),
            symbol: Name::new("Never"),
            ordinal: None,
            hits: 0,
            caller: Caller::bare(0),
        }];
        let line = summary_line(&counts, &never);
        assert!(line.contains("no stub was called"), "{line}");
    }

    #[test]
    fn a_written_artifact_reads_back_as_json_text() {
        let stats = StubStats::new();
        stats.record(0);
        let snapshot = Snapshot {
            capacity: RING_CAPACITY,
            records: Vec::new(),
            counts: Counts::ZERO,
            dropped: 0,
        };
        let json = render_json(&snapshot, &[], 3, 4);
        assert_eq!(json.matches('{').count(), json.matches('}').count());
        assert_eq!(json.matches('[').count(), json.matches(']').count());
    }

    /// The child half of [`the_exit_switch_writes_the_artifact`]: with
    /// `VICTORY_IMPORT_LEDGER` naming a file, it records a resolved and an
    /// auto-stubbed import, calls a stub twice, and flushes at exit exactly
    /// as the title's exit path does.
    #[test]
    fn exit_switch_child() {
        let Ok(path) = std::env::var("VICTORY_IMPORT_LEDGER") else {
            return;
        };
        if std::env::var_os("VIctory_LEDGER_CHILD").is_none() {
            return;
        }
        record(
            Origin::Bind,
            Outcome::Resolved,
            "kernel32.dll",
            Some("Sleep"),
            None,
        );
        record(
            Origin::Bind,
            Outcome::AutoStubbed,
            "xgameruntime.dll",
            None,
            Some(7),
        );
        let stats: &'static StubStats = Box::leak(Box::new(StubStats::new()));
        register_stub("xgameruntime.dll", "#7", Some(7), stats);
        stats.record(0x10);
        stats.record(0x20);
        let summary = flush_on_exit().expect("VICTORY_IMPORT_LEDGER was set");
        assert!(
            summary.contains("1 resolved, 1 auto-stubbed, 0 unresolved"),
            "{summary}"
        );
        assert!(
            summary.contains("xgameruntime.dll!#7 (2 calls, 0x10)"),
            "{summary}"
        );
        let json = std::fs::read_to_string(&path).expect("the artifact was written");
        assert!(json.contains("\"resolved\": 1"), "{json}");
        assert!(json.contains("\"auto_stubbed\": 1"), "{json}");
        assert!(json.contains("\"hits\": 2"), "{json}");
        assert!(json.contains("\"first_caller\": \"0x10\""), "{json}");
    }

    /// `VICTORY_IMPORT_LEDGER=<path>` writes the JSON there at exit (creating
    /// the folder) and the summary line carries the counts and top stubs.
    /// Run in a child process: no test process mutates the environment.
    #[test]
    fn the_exit_switch_writes_the_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger").join("imports.json");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "import_ledger::tests::exit_switch_child",
                "--nocapture",
            ])
            .env("VICTORY_IMPORT_LEDGER", &path)
            .env("VIctory_LEDGER_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "child failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let json = std::fs::read_to_string(&path).unwrap();
        assert!(json.contains("\"ledger_version\": 1"), "{json}");
    }
}
