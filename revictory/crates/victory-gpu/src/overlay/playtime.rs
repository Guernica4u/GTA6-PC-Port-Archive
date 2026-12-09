//! Session and total playtime, checkpointed beside the overlay's settings
//! (`%LOCALAPPDATA%\revictory\playtime.txt`, whole seconds), shown on the F1
//! menu's Display page and in its footer.
//!
//! Ported from gamingwithhomie/larp#3649 (GPL-3.0-or-later), including its
//! checkpoint design: a session counts from the title's start, the total is
//! read once and only the unsaved seconds are added to it at each checkpoint
//! (so two runs keep each other's increments and a crash loses at most the
//! last minute), the write goes through a temporary file and a rename, and a
//! separate `.lock` file keeps two runs from replacing each other's total.
//! A background thread checkpoints every minute, so no disk work happens on
//! the frame, input or menu paths; the exit paths checkpoint once more.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::{Duration, Instant};

/// How often the saver thread checkpoints while the title runs.
const CHECKPOINT_EVERY: Duration = Duration::from_secs(60);

static SESSION: OnceLock<Session> = OnceLock::new();

/// Where a session's total is kept: the file, or memory in the tests.
trait Total: Send + Sync {
    /// The total as it is now (`0` when it is new; a file that does not read
    /// is an error, and a session then shows no total rather than a wrong one).
    fn read(&self) -> io::Result<u64>;

    /// The total as it is now, `add` seconds more, kept as one step (the
    /// read, the lock and the write together, so two runs do not drop each
    /// other's seconds). Returns the total saved.
    fn add(&self, add: u64) -> io::Result<u64>;
}

/// The running session: when it began, the total from earlier sessions and
/// the seconds of it already saved.
struct Session {
    total: Arc<dyn Total>,
    started: Instant,
    /// Time from other sessions (and earlier checkpoints), so the menu never
    /// waits on a disk write.
    previous: AtomicU64,
    /// Whether `previous` could be read at all.
    known: AtomicBool,
    /// The seconds of this session already added to the total.
    saved: Mutex<u64>,
}

/// The file the total is kept in, beside `overlay.txt`.
pub(crate) fn file() -> Option<PathBuf> {
    Some(super::settings_file()?.with_file_name("playtime.txt"))
}

fn read_total(path: &Path) -> io::Result<u64> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .trim()
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid playtime total")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

/// [`Total`] in `path`: the total in text, written through a temporary file
/// and a rename, under a `.lock` file's exclusive byte-range lock.
struct FileTotal {
    path: PathBuf,
}

impl FileTotal {
    fn lock(&self) -> io::Result<File> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))?;
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
            use windows_sys::Win32::Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx};
            // SAFETY: a synchronous file, offset zero and a live OVERLAPPED.
            // Closing the file releases this byte-range lock, including on
            // process termination.
            let ok = unsafe {
                LockFileEx(
                    file.as_raw_handle(),
                    LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                    0,
                    1,
                    0,
                    &mut std::mem::zeroed(),
                )
            };
            if ok == 0 {
                let e = io::Error::last_os_error();
                return Err(if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
                    io::ErrorKind::WouldBlock.into()
                } else {
                    e
                });
            }
        }
        Ok(file)
    }
}

impl Total for FileTotal {
    fn read(&self) -> io::Result<u64> {
        read_total(&self.path)
    }

    fn add(&self, add: u64) -> io::Result<u64> {
        // A separate lock file keeps its identity when the total is atomically
        // replaced.
        let _lock = self.lock()?;
        let total = self.read()?.saturating_add(add);
        let temp = self.path.with_extension("tmp");
        let mut file = File::create(&temp)?;
        writeln!(file, "{total}")?;
        file.sync_all()?;
        drop(file);
        fs::rename(temp, &self.path)?;
        Ok(total)
    }
}

impl Session {
    fn open(path: PathBuf) -> Self {
        Self::with_total(Arc::new(FileTotal { path }))
    }

    fn with_total(total: Arc<dyn Total>) -> Self {
        let previous = total.read().ok();
        Self {
            total,
            started: Instant::now(),
            previous: AtomicU64::new(previous.unwrap_or_default()),
            known: AtomicBool::new(previous.is_some()),
            saved: Mutex::new(0),
        }
    }

    fn minutes(&self, now: Instant) -> Minutes {
        let elapsed = now.saturating_duration_since(self.started).as_secs();
        Minutes {
            session: elapsed / 60,
            total: self
                .known
                .load(Ordering::Acquire)
                .then(|| self.previous.load(Ordering::Relaxed).saturating_add(elapsed) / 60),
        }
    }

    /// Adds this session's unsaved seconds to the total. Lets two ordinary
    /// exits finish their writes, but does not wait for a suspended peer or an
    /// in-flight checkpoint during a forced shutdown.
    fn save(&self, elapsed: u64) -> io::Result<()> {
        for _ in 0..3 {
            match self.try_save(elapsed) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                result => return result,
            }
        }
        self.try_save(elapsed)
    }

    fn try_save(&self, elapsed: u64) -> io::Result<()> {
        let mut saved = match self.saved.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return Err(io::ErrorKind::WouldBlock.into()),
        };
        if elapsed <= *saved {
            return Ok(());
        }
        let total = self.total.add(elapsed - *saved)?;
        self.previous.store(total.saturating_sub(elapsed), Ordering::Relaxed);
        self.known.store(true, Ordering::Release);
        *saved = elapsed;
        Ok(())
    }
}

/// Begins counting the run's playtime and the thread that checkpoints it every
/// minute. Called once, after the title starts; nothing is kept when the
/// overlay is off (there is nowhere to show it).
pub fn start() {
    if !super::enabled() {
        return;
    }
    let Some(path) = file() else { return };
    if SESSION.set(Session::open(path)).is_err() {
        return;
    }
    std::thread::Builder::new()
        .name("playtime".to_owned())
        .spawn(|| {
            loop {
                std::thread::sleep(CHECKPOINT_EVERY);
                checkpoint();
            }
        })
        .ok();
}

/// Saves the session's unsaved seconds now. Called from the exit paths (the
/// title returning, its exit/termination calls, and the menu's Quit/Restart),
/// and every minute by [`start`]'s thread.
pub fn checkpoint() {
    if let Some(s) = SESSION.get()
        && let Err(e) = s.save(s.started.elapsed().as_secs())
    {
        tracing::warn!("playtime not saved: {e}");
    }
}

/// The run's minutes: this session's and the total with the earlier ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Minutes {
    pub(crate) session: u64,
    pub(crate) total: Option<u64>,
}

/// [`Minutes`] as they are right now (`None` before [`start`]).
pub(crate) fn minutes() -> Option<Minutes> {
    Some(SESSION.get()?.minutes(Instant::now()))
}

/// Minutes as the menu writes them: `0:00`, `0:15`, `2:30`, `12:05`.
pub(crate) fn clock(minutes: u64) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

/// The one line the menu's footer and session card show: this session and the
/// total (`?` when the total's file could not be read).
pub(crate) fn line(minutes: Minutes) -> String {
    let total = minutes.total.map_or_else(|| "?".to_owned(), clock);
    format!("Session {} · Total {total}", clock(minutes.session))
}

/// The session card's parts (`session`, `total`), for the menu's key/value
/// rows; `?` when the total could not be read.
pub(crate) fn summary() -> Option<(String, String)> {
    let minutes = minutes()?;
    Some((clock(minutes.session), minutes.total.map_or_else(|| "?".to_owned(), clock)))
}

/// The footer's one-line form, or `None` before [`start`].
pub(crate) fn footer_line() -> Option<String> {
    Some(line(minutes()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    /// The total in memory: what [`FileTotal`] is to the tests (a test runner
    /// may be confined to the checkout, so no timer or other user directory).
    #[derive(Default)]
    struct MemoryTotal {
        total: AtomicU64,
        /// Reads fail (a damaged file), as an `InvalidData` error.
        unreadable: AtomicBool,
        /// Adds find the lock busy, as a `WouldBlock` error.
        busy: AtomicBool,
    }

    impl Total for MemoryTotal {
        fn read(&self) -> io::Result<u64> {
            if self.unreadable.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "damaged"));
            }
            Ok(self.total.load(Ordering::Relaxed))
        }

        fn add(&self, add: u64) -> io::Result<u64> {
            if self.busy.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.read()?;
            Ok(self.total.fetch_add(add, Ordering::Relaxed).saturating_add(add))
        }
    }

    fn memory() -> Arc<MemoryTotal> {
        Arc::new(MemoryTotal::default())
    }

    #[test]
    fn minutes_are_written_as_hours_and_minutes() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(15), "0:15");
        assert_eq!(clock(90), "1:30");
        assert_eq!(clock(12 * 60 + 5), "12:05");
        assert_eq!(line(Minutes { session: 15, total: Some(150) }), "Session 0:15 · Total 2:30");
        assert_eq!(line(Minutes { session: 0, total: None }), "Session 0:00 · Total ?");
    }

    #[test]
    fn checkpoints_merge_only_unsaved_seconds_and_a_bad_total_is_not_a_zero() {
        let total = memory();
        let first = Session::with_total(total.clone());
        let overlap = Session::with_total(total.clone());
        assert_eq!(first.minutes(Instant::now()).total, Some(0));
        first.save(60).unwrap();
        overlap.save(21).unwrap();
        // The same session checkpointing again adds only its new seconds.
        first.save(60).unwrap();
        first.save(83).unwrap();
        assert_eq!(total.read().unwrap(), 104);
        assert_eq!(first.previous.load(Ordering::Relaxed), 21);
        // A total that cannot be read shows no total (not a wrong one) and
        // refuses to be written over.
        total.unreadable.store(true, Ordering::Relaxed);
        let unreadable = Session::with_total(total.clone());
        let now = unreadable.started + Duration::from_secs(120);
        assert_eq!(unreadable.minutes(now), Minutes { session: 2, total: None });
        assert!(unreadable.save(120).is_err());
        // When it reads again, both the old total and both sessions' seconds
        // are kept.
        total.unreadable.store(false, Ordering::Relaxed);
        let next = Session::with_total(total.clone());
        next.save(12).unwrap();
        assert_eq!(total.read().unwrap(), 116);
        unreadable.save(120).unwrap();
        assert_eq!(total.read().unwrap(), 236);
        assert_eq!(unreadable.minutes(now), Minutes { session: 2, total: Some(3) });
    }

    #[test]
    fn a_busy_checkpoint_is_retried_then_left_for_the_next_one() {
        let total = memory();
        let session = Session::with_total(total.clone());
        total.busy.store(true, Ordering::Relaxed);
        // Every lock attempt finds the peer: the save gives up (and the next
        // checkpoint, a minute later, tries again).
        let error = session.save(30).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(total.read().unwrap(), 0);
        total.busy.store(false, Ordering::Relaxed);
        session.save(31).unwrap();
        assert_eq!(total.read().unwrap(), 31);
    }

    #[test]
    fn concurrent_writers_keep_both_sessions() {
        let total = memory();
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for elapsed in [65, 37] {
                let session = Session::with_total(total.clone());
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    session.save(elapsed).unwrap();
                });
            }
        });
        assert_eq!(total.read().unwrap(), 102);
    }
}
