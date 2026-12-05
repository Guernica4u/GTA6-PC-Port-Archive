//! A CSV of the frames presented (`VICTORY_FRAME_CSV=<path>`; off unless set).
//!
//! From RAZDA4A-ENGINE's `VICTORY_FRAME_TIMES_FILE` (round-2 survey, T1-15):
//! one line per presented frame, so an A/B of a switch or a card can be read
//! without the log's five-second averages. The columns are
//! `elapsed_s,frame_ms,prep_ms,gpu_ms,present_ms,draws`: seconds since the
//! first frame, the frame's time (present to present), the time spent
//! preparing its submissions on the CPU, the time waited for the GPU, the
//! time in the swap chain's `Present`, and the draws recorded.
//!
//! As the logs are, the file is kept outside the source tree
//! ([`victory_core::policy`]); unlike a log it is bounded: at [`LIMIT`] bytes
//! it is moved to `<path>.1` (one old file is kept) and a new one begun, so a
//! long run cannot fill the disk. Nothing is written when the switch is unset.

use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::Instant;

/// The columns, in order.
pub(crate) const HEADER: &str = "elapsed_s,frame_ms,prep_ms,gpu_ms,present_ms,draws";
/// Bytes after which the file is rotated (about an hour at 30 frames a second).
const LIMIT: u64 = 8 << 20;

/// The header line, newline included.
pub(crate) fn header_line() -> String {
    format!("{HEADER}\n")
}

/// One row: the six columns, the numbers with three decimals.
pub(crate) fn row_line(
    elapsed_s: f64,
    frame_ms: f32,
    prep_ms: f64,
    gpu_ms: f64,
    present_ms: f64,
    draws: u64,
) -> String {
    format!("{elapsed_s:.3},{frame_ms:.3},{prep_ms:.3},{gpu_ms:.3},{present_ms:.3},{draws}\n")
}

/// The path a `VICTORY_FRAME_CSV` setting names, if it names one (empty: off).
fn path_for(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The writer, once `VICTORY_FRAME_CSV` named a path.
pub(crate) struct FrameCsv {
    path: PathBuf,
    file: Option<BufWriter<std::fs::File>>,
    started: Instant,
    bytes: u64,
}

impl FrameCsv {
    /// From `VICTORY_FRAME_CSV`; `None` when unset or empty (off).
    pub(crate) fn from_env() -> Option<Self> {
        let path = path_for(std::env::var_os("VICTORY_FRAME_CSV"))?;
        let mut csv = FrameCsv { path, file: None, started: Instant::now(), bytes: 0 };
        csv.begin();
        Some(csv)
    }

    /// Creates the file, writes the header, and says why not if it cannot.
    fn begin(&mut self) {
        let path = self.path.clone();
        if let Err(e) = victory_core::policy::ensure_outside_repo(&path) {
            tracing::warn!(path = %path.display(), error = %e, "VICTORY_FRAME_CSV refused");
            return;
        }
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(dir);
        }
        let opened = std::fs::File::create(&path)
            .and_then(|mut file| file.write_all(header_line().as_bytes()).map(|()| file));
        match opened {
            Ok(file) => {
                self.bytes = header_line().len() as u64;
                self.file = Some(BufWriter::with_capacity(16 * 1024, file));
                tracing::info!(path = %path.display(), "frame times to a CSV (VICTORY_FRAME_CSV)");
            }
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "VICTORY_FRAME_CSV not written"
                );
            }
        }
    }

    /// Moves the file to `<path>.1`, replacing an older one, and begins again.
    fn rotate(&mut self) {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
        }
        let mut old = self.path.clone().into_os_string();
        old.push(".1");
        if let Err(e) = std::fs::rename(&self.path, PathBuf::from(old)) {
            tracing::warn!(
                path = %self.path.display(),
                error = %e,
                "the frame CSV was not rotated"
            );
        }
        self.begin();
    }

    /// One line for the frame presented at `now`: its time, and the
    /// microseconds preparing its submissions (0), waiting for the GPU (1) and
    /// in `Present` (2) since the last presented frame.
    pub(crate) fn row(
        &mut self,
        now: Instant,
        frame_ms: f32,
        prep_us: u64,
        gpu_us: u64,
        present_us: u64,
        draws: u64,
    ) {
        let elapsed_s = now.saturating_duration_since(self.started).as_secs_f64();
        let line = row_line(
            elapsed_s,
            frame_ms,
            prep_us as f64 / 1000.0,
            gpu_us as f64 / 1000.0,
            present_us as f64 / 1000.0,
            draws,
        );
        let wrote = match self.file.as_mut() {
            Some(file) => file.write_all(line.as_bytes()).is_ok(),
            None => return,
        };
        if wrote {
            self.bytes = self.bytes.saturating_add(line.len() as u64);
        }
        if self.bytes >= LIMIT {
            self.rotate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_names_the_columns() {
        assert_eq!(header_line(), "elapsed_s,frame_ms,prep_ms,gpu_ms,present_ms,draws\n");
    }

    #[test]
    fn a_row_has_the_six_fields_with_three_decimals() {
        assert_eq!(
            row_line(12.3456, 33.3334, 7.5, 0.0, 1.23456, 42),
            "12.346,33.333,7.500,0.000,1.235,42\n"
        );
        // Whole seconds and no draws still fill every column.
        assert_eq!(row_line(0.0, 0.0, 0.0, 0.0, 0.0, 0), "0.000,0.000,0.000,0.000,0.000,0\n");
    }

    #[test]
    fn no_path_is_off() {
        assert_eq!(path_for(None), None);
        assert_eq!(path_for(Some(std::ffi::OsString::new())), None);
        assert_eq!(
            path_for(Some(std::ffi::OsString::from(r"C:\logs\frames.csv"))),
            Some(PathBuf::from(r"C:\logs\frames.csv"))
        );
    }

    /// A file that reaches the limit is moved to `<path>.1` and begun again,
    /// with the header and no rows.
    #[test]
    fn a_long_file_is_rotated_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frames.csv");
        let mut csv = FrameCsv {
            path: path.clone(),
            file: None,
            started: Instant::now(),
            bytes: 0,
        };
        csv.begin();
        assert!(path.is_file(), "the file is made");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, header_line(), "only the header at first");
        for i in 0..4 {
            csv.row(Instant::now(), 16.6, 1000, 2000, 3000, i);
        }
        csv.bytes = LIMIT;
        csv.row(Instant::now(), 16.6, 1000, 2000, 3000, 4);
        let old = dir.path().join("frames.csv.1");
        assert!(old.is_file(), "the full file is kept as .1");
        let old_text = std::fs::read_to_string(&old).unwrap();
        assert!(old_text.starts_with(HEADER));
        assert_eq!(old_text.lines().count(), 6, "the header and the rows up to the rotation");
        let new_text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(new_text, header_line(), "the new file begins with the header again");
    }
}
