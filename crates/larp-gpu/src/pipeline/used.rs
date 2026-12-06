//! The pipelines draws and dispatches asked for, kept across runs
//! (ReVictory): `used-pipelines.txt` beside the list of the title's
//! creations, one key (`make::key_of`) a line.
//!
//! At a start after the first, every listed pipeline is made from its blob
//! and, nothing having asked for it yet, released (`make::Pending::make`):
//! the first draw with it makes it again on the drawing thread, which waits.
//! Entering the world asks for thousands at once (its materials are mesh
//! pipelines), and a run showed the title's recording thread in
//! `make::ready` behind them: hitches of 0.3 to 3.9 s through its first
//! minutes. The pipelines named here are made and kept instead, so their
//! first draw finds them made; the rest are released as before, which keeps
//! the memory larp's release saves for the pipelines no session draws with.
//!
//! The asking thread only notes a key ([`note`]); the file is appended to
//! by whoever saves the list (`super::blobs::save_created`).

use std::collections::HashSet;
use std::io::Write;
use std::sync::Mutex;

const FILE: &str = "used-pipelines.txt";

#[derive(Default)]
struct Used {
    /// Every key known: read from the file, and noted since.
    known: HashSet<String>,
    /// Noted since the last save.
    fresh: Vec<String>,
}

static USED: Mutex<Option<Used>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Used) -> T) -> T {
    let mut used = USED.lock().unwrap_or_else(|e| e.into_inner());
    f(used.get_or_insert_with(Used::default))
}

/// A draw or dispatch asked for the pipeline of `key` for the first time.
pub(crate) fn note(key: &str) {
    if super::blobs::dir().is_none() {
        return;
    }
    with(|u| {
        if u.known.insert(key.to_owned()) {
            u.fresh.push(key.to_owned());
        }
    });
}

/// The keys earlier runs drew with (read once, at the start's queueing).
pub(crate) fn listed() -> HashSet<String> {
    let read: HashSet<String> = super::blobs::dir()
        .and_then(|dir| std::fs::read_to_string(dir.join(FILE)).ok())
        .map(|text| parse(&text))
        .unwrap_or_default();
    with(|u| u.known.extend(read.iter().cloned()));
    read
}

/// The keys in the file's text: one a line, blank lines skipped.
fn parse(text: &str) -> HashSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether keys noted since the last save wait for one.
pub(crate) fn waiting() -> bool {
    with(|u| !u.fresh.is_empty())
}

/// Appends the keys noted since the last save.
pub(crate) fn save() {
    let Some(dir) = super::blobs::dir() else {
        return;
    };
    let fresh = with(|u| std::mem::take(&mut u.fresh));
    if fresh.is_empty() {
        return;
    }
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(FILE))
        .and_then(|mut file| {
            file.write_all(
                fresh
                    .iter()
                    .map(|k| format!("{k}\n"))
                    .collect::<String>()
                    .as_bytes(),
            )
        });
    match written {
        Ok(()) => tracing::debug!(
            new = fresh.len(),
            "pipelines drawn with: listed for the next start"
        ),
        Err(e) => {
            tracing::warn!(error = %e, "pipelines drawn with: not saved");
            with(|u| u.fresh.extend(fresh));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_a_key_a_line() {
        let keys = parse("abc\n\n  def  \nabc\n");
        assert_eq!(keys.len(), 2);
        assert!(keys.contains("abc") && keys.contains("def"));
    }
}
