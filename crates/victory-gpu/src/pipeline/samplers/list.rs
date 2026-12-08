//! The static samplers met so far, kept beside the pipeline cache
//! ([`FILE`], one line each, in the order first met), so that the next start
//! makes them in the same order after the ones listed before.
//!
//! One list is every run's order: under `VICTORY_NVIDIA` the title's
//! pipelines are compiled on worker threads in nondeterministic order, so
//! each distinct sampler must be given to the driver in one order before
//! anything else has one (see [`super`]). A line that is not a sampler is
//! skipped; so is a last line without its end, which a run killed while it
//! wrote left cut short, possibly in the middle of a word (another
//! sampler's prefix).

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::Words;

/// The list, beside the pipeline library.
const FILE: &str = "static-samplers.txt";

fn path() -> Option<PathBuf> {
    super::DIR.get().map(|d| d.join(FILE))
}

/// The list's samplers, in its order: none without a pipeline cache folder
/// or a list.
pub(super) fn read() -> Vec<Words> {
    path().map(|p| read_list(&p)).unwrap_or_default()
}

/// Adds `samplers` at the end of the list; said where it cannot.
pub(super) fn append(samplers: &[Words]) {
    if samplers.is_empty() {
        return;
    }
    let text: String = samplers.iter().map(|w| line(w) + "\n").collect();
    let written = path()
        .ok_or_else(|| std::io::Error::other("no pipeline cache folder"))
        .and_then(|p| append_to(&p, &text));
    match written {
        Ok(()) => tracing::debug!(added = samplers.len(), "static samplers: added to the list"),
        Err(e) => tracing::warn!(error = %e, "static sampler list was not written"),
    }
}

/// The list at `path`: empty where there is none yet, and said where it
/// cannot be read.
fn read_list(path: &Path) -> Vec<Words> {
    let Some(mut file) = open_alone(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    match file.read_to_end(&mut bytes) {
        // A byte that is not text must not cost the lines around it.
        Ok(_) => listed(&String::from_utf8_lossy(&bytes)),
        Err(e) => {
            tracing::warn!(error = %e, "static sampler list was not read");
            Vec::new()
        }
    }
}

/// The samplers of the list's `text`, in its order; lines that are not a
/// sampler, and a last line without its end (cut short by a run killed while
/// it wrote, so possibly another sampler's prefix), are passed over.
fn listed(text: &str) -> Vec<Words> {
    text.split_inclusive('\n')
        .filter(|l| l.ends_with('\n'))
        .filter_map(parse)
        .collect()
}

/// Appends `text` to the file at `path`, in place of a last line without its
/// end: [`listed`] never reads that one, and the next sampler must not be
/// glued to it.
fn append_to(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = open_alone(path).ok_or_else(|| std::io::Error::other("list not opened"))?;
    let mut old = Vec::new();
    file.read_to_end(&mut old)?;
    let whole = old.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
    file.set_len(whole as u64)?;
    file.seek(SeekFrom::Start(whole as u64))?;
    file.write_all(text.as_bytes())
}

/// The list file opened for reading and writing, alone (another process may
/// have it): `None` after ten seconds of trying, said.
fn open_alone(path: &Path) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let began = std::time::Instant::now();
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(path)
        {
            Ok(file) => return Some(file),
            Err(_) if began.elapsed() < std::time::Duration::from_secs(10) => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => {
                tracing::warn!(error = %e, "static sampler list could not be opened");
                return None;
            }
        }
    }
}

fn line(w: &Words) -> String {
    w.iter().map(|v| format!("{v:x}")).collect::<Vec<_>>().join(" ")
}

fn parse(line: &str) -> Option<Words> {
    let mut words = [0u32; 10];
    let mut given = line.split_ascii_whitespace();
    for w in &mut words {
        *w = u32::from_str_radix(given.next()?, 16).ok()?;
    }
    given.next().is_none().then_some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_reads_back_as_its_sampler() {
        let w: Words = [0x15, 3, 3, 3, 0, 1, 1, 0, 0, 0x4140_0000];
        assert_eq!(parse(&line(&w)), Some(w));
        assert_eq!(parse("15 3 3"), None);
        assert_eq!(parse("15 3 3 3 0 1 1 0 0 41400000 7"), None);
        assert_eq!(parse(""), None);
    }

    /// A sampler that differs from the others by its least LOD.
    fn w(n: u32) -> Words {
        [0x15, 3, 3, 3, 0, 1, 1, 0, n, 0x4140_0000]
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("victory-samplers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(FILE)
    }

    #[test]
    fn the_list_reads_back_in_its_order_past_lines_that_are_not_samplers() {
        let text = format!(
            "{}\nnot a sampler\n{}\n{}\n15 3 3",
            line(&w(2)),
            line(&w(1)),
            line(&w(3))
        );
        assert_eq!(listed(&text), [w(2), w(1), w(3)]);
    }

    #[test]
    fn a_list_with_a_byte_that_is_not_text_keeps_its_samplers() {
        let path = scratch("bytes");
        std::fs::write(
            &path,
            [
                line(&w(1)).as_bytes(),
                b"\n\xff\n",
                line(&w(2)).as_bytes(),
                b"\n",
            ]
            .concat(),
        )
        .unwrap();
        assert_eq!(read_list(&path), [w(1), w(2)]);
        assert!(read_list(&path.with_extension("missing")).is_empty());
    }

    /// A last line cut short inside its last word still has ten words: it
    /// is no sampler, and an append replaces it.
    #[test]
    fn a_torn_last_line_is_not_read_and_an_append_replaces_it() {
        let path = scratch("torn");
        let torn = format!("{}\n15 3 3 3 0 1 1 0 0 4140", line(&w(1)));
        std::fs::write(&path, &torn).unwrap();
        assert_eq!(read_list(&path), [w(1)]);
        append_to(&path, &(line(&w(2)) + "\n")).unwrap();
        assert_eq!(read_list(&path), [w(1), w(2)]);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{}\n{}\n", line(&w(1)), line(&w(2)))
        );
        // A torn line longer than what replaces it, and one with no line
        // before it, are cut, not overwritten in part.
        let long = "ffffffff ".repeat(9) + "fff";
        std::fs::write(&path, format!("{}\n{long}", line(&w(1)))).unwrap();
        append_to(&path, "1\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{}\n1\n", line(&w(1)))
        );
        std::fs::write(&path, &long).unwrap();
        append_to(&path, &(line(&w(2)) + "\n")).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), line(&w(2)) + "\n");
        // Control: a whole list gets no empty line.
        std::fs::write(&path, line(&w(1)) + "\n").unwrap();
        append_to(&path, &(line(&w(2)) + "\n")).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{}\n{}\n", line(&w(1)), line(&w(2)))
        );
    }
}
