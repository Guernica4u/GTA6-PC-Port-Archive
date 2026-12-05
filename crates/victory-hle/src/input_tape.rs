//! Input record/replay for repeatable benchmark and regression runs.
//!
//! `VICTORY_INPUT_RECORD=<file>` writes every change of the pads' and the
//! keyboard's readings, with the milliseconds since the input hub's first
//! poll. `VICTORY_INPUT_REPLAY=<file>` gives the title those readings at those
//! times instead of reading the devices, so an unattended run follows a route
//! someone drove once (the mouse stand-in is left at rest while replaying, and
//! a real pad or keyboard is not read). Both are off unless set; a replay file
//! wins if both name one. The hub calls [`apply`] once per poll; no device is
//! touched here, so the format and the playback can be tested without one.
//!
//! Ported from the trustno1-lineage padtape
//! (`crates/victory-hle/src/modules/gameinput.rs`, preserved at
//! `SandBar-developer/VIctory-SandBar@c1c2a45`): the pad lines and the `wait`
//! marker are its format; this version adds a version line, keyboard lines and
//! skips lines it does not understand.
//!
//! # File format, version 1
//!
//! Text, one record a line, every number hexadecimal:
//!
//! ```text
//! victory-input 1
//! p <ms> <slot> <buttons> <lt> <rt> <lx> <ly> <rx> <ry>
//! p <ms> <slot> -
//! k <ms> <count> <scan> <code> <key> <dead> ...   (count times four numbers)
//! wait
//! ```
//!
//! - The first line is the format's name and version. A file that does not
//!   start with `victory-input 1` is not replayed (the run reads its devices
//!   as usual).
//! - `p`: one pad in host `slot` (0-3) changed to that reading, or became
//!   empty with `-`. `buttons` is GameInput's button bits; the triggers and
//!   sticks are their `f32` bit patterns, so a reading round-trips exactly.
//!   A recording holds one line per change, never a fixed rate, so it stays
//!   small (a few hundred lines for a route).
//! - `k`: the held keys changed: `count` entries of scan code, code point,
//!   virtual key, and `dead` (1 = dead key).
//! - `wait`: only read in a replay. Playback holds the last readings until
//!   the file `<file>.go` exists (looked for four times a second at most),
//!   then continues; the times after it count from the moment it resumed.
//!   This lets a recorded route start after the title's load has finished.
//! - Unknown or malformed lines are skipped, so a hand-edited file still
//!   plays what it can.
//!
//! Times are milliseconds since the first poll, the same clock for recording
//! and for playback.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::modules::gameinput::{KeyState, PADS, PadState};

/// The format's first line: name and version.
const HEADER: &str = "victory-input 1";

/// A reading per host pad slot, as the input hub passes them on.
type Pads = [Option<PadState>; PADS];
/// The keys held down.
type Keys = Vec<KeyState>;

enum Tape {
    Record(Recorder),
    Replay(Replayer),
}

struct Recorder {
    file: std::fs::File,
    path: PathBuf,
    last_pads: Option<Pads>,
    last_keys: Option<Keys>,
    warned: bool,
}

enum Step {
    Pad { at_ms: u64, slot: usize, pad: Option<PadState> },
    Keys { at_ms: u64, keys: Keys },
    Wait,
}

struct Replayer {
    steps: Vec<Step>,
    at: usize,
    pads: Pads,
    keys: Keys,
    from_ms: u64,
    go: PathBuf,
    asked_ms: u64,
}

/// Writes what the title is given, or gives it the tape's readings instead.
/// Call once per poll, with the readings about to be passed on; replays also
/// put the mouse stand-in at rest. A no-op unless `VICTORY_INPUT_REPLAY` or
/// `VICTORY_INPUT_RECORD` names a file.
pub(crate) fn apply(pads: &mut Pads, keys: &mut Keys, mouse: &mut PadState) {
    let Some(tape) = tape() else {
        return;
    };
    let ms = start().elapsed().as_millis() as u64;
    let mut tape = tape.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *tape {
        Tape::Record(record) => record.record(ms, pads, keys.as_slice()),
        Tape::Replay(replay) => {
            replay.advance(ms);
            *pads = replay.pads;
            *keys = replay.keys.clone();
            *mouse = PadState::default();
        }
    }
}

/// The tape the environment asked for, made once: a replay file if it loads,
/// else a recording file if one can be created, else none.
fn tape() -> Option<&'static Mutex<Tape>> {
    static TAPE: OnceLock<Option<Mutex<Tape>>> = OnceLock::new();
    TAPE
        .get_or_init(|| {
            if let Some(path) = env_path("VICTORY_INPUT_REPLAY") {
                match Replayer::load(&path) {
                    Some(replay) => {
                        tracing::info!(
                            path = %path.display(),
                            steps = replay.steps.len(),
                            "input: replaying a recorded route"
                        );
                        return Some(Mutex::new(Tape::Replay(replay)));
                    }
                    None => tracing::warn!(
                        path = %path.display(),
                        "input: VICTORY_INPUT_REPLAY is not a version 1 recording; \
                         the devices are read as usual"
                    ),
                }
            }
            let path = env_path("VICTORY_INPUT_RECORD")?;
            match Recorder::create(&path) {
                Some(record) => {
                    tracing::info!(path = %path.display(), "input: recording to a file");
                    Some(Mutex::new(Tape::Record(record)))
                }
                None => {
                    tracing::warn!(
                        path = %path.display(),
                        "input: VICTORY_INPUT_RECORD could not be created; \
                         the devices are read as usual"
                    );
                    None
                }
            }
        })
        .as_ref()
}

/// A non-empty environment variable as a path.
fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The poll clock: times count from the first poll of this run.
fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

impl Recorder {
    fn create(path: &Path) -> Option<Recorder> {
        let mut file = std::fs::File::create(path).ok()?;
        writeln!(file, "{HEADER}").ok()?;
        Some(Recorder {
            file,
            path: path.to_path_buf(),
            last_pads: None,
            last_keys: None,
            warned: false,
        })
    }

    /// One line per pad and for the keys only when they changed since the
    /// last poll, so a held stick costs one line, not one per poll.
    fn record(&mut self, ms: u64, pads: &Pads, keys: &[KeyState]) {
        for slot in 0..PADS {
            if self.last_pads.is_some_and(|last| last[slot] == pads[slot]) {
                continue;
            }
            let line = pad_line(ms, slot, pads[slot]);
            self.write(&line);
        }
        self.last_pads = Some(*pads);
        if self.last_keys.as_deref() != Some(keys) {
            let line = keys_line(ms, keys);
            self.write(&line);
            self.last_keys = Some(keys.to_vec());
        }
    }

    fn write(&mut self, line: &str) {
        if writeln!(self.file, "{line}").is_err() && !self.warned {
            self.warned = true;
            tracing::warn!(
                path = %self.path.display(),
                "input: the recording could not be written (further errors are not logged)"
            );
        }
    }
}

impl Replayer {
    fn load(path: &Path) -> Option<Replayer> {
        let text = std::fs::read_to_string(path).ok()?;
        let steps = parse(&text)?;
        // `<file>.go`, as an OsString's `push` makes it (the whole name plus
        // the suffix, not path joining).
        let go = {
            let mut name = path.as_os_str().to_owned();
            name.push(".go");
            PathBuf::from(name)
        };
        Some(Replayer {
            steps,
            at: 0,
            pads: [None; PADS],
            keys: Vec::new(),
            from_ms: 0,
            go,
            asked_ms: 0,
        })
    }

    /// Applies every step whose time has come. A `wait` holds until its
    /// `.go` file exists, and then restarts the clock.
    fn advance(&mut self, ms: u64) {
        while let Some(step) = self.steps.get(self.at) {
            match step {
                Step::Wait => {
                    // Looked for at most four times a second.
                    if ms < self.asked_ms + 250 {
                        break;
                    }
                    self.asked_ms = ms;
                    if !self.go.exists() {
                        break;
                    }
                    self.from_ms = ms;
                }
                Step::Pad { at_ms, slot, pad } => {
                    if *at_ms > ms.saturating_sub(self.from_ms) {
                        break;
                    }
                    self.pads[*slot] = *pad;
                }
                Step::Keys { at_ms, keys } => {
                    if *at_ms > ms.saturating_sub(self.from_ms) {
                        break;
                    }
                    self.keys.clone_from(keys);
                }
            }
            self.at += 1;
        }
    }
}

/// The steps of a version 1 file, or `None` when it is another version (or
/// not a recording at all). Lines it does not understand are skipped.
fn parse(text: &str) -> Option<Vec<Step>> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    if lines.next()?.trim() != HEADER {
        return None;
    }
    let mut steps = Vec::new();
    for line in lines {
        match step(line) {
            Some(step) => steps.push(step),
            None => {
                tracing::warn!(line, "input: skipping a recording line that is not understood")
            }
        }
    }
    Some(steps)
}

/// One recording line, or `None` when it is unknown or malformed.
fn step(line: &str) -> Option<Step> {
    let mut words = line.split_whitespace();
    match words.next()? {
        "wait" => Some(Step::Wait),
        "p" => {
            let at_ms = u64::from_str_radix(words.next()?, 16).ok()?;
            let slot = usize::from_str_radix(words.next()?, 16)
                .ok()
                .filter(|&slot| slot < PADS)?;
            let rest: Vec<&str> = words.collect();
            if rest == ["-"] {
                return Some(Step::Pad { at_ms, slot, pad: None });
            }
            let numbers = numbers(rest)?;
            if numbers.len() != 7 {
                return None;
            }
            let pad = PadState {
                buttons: numbers[0],
                left_trigger: f32::from_bits(numbers[1]),
                right_trigger: f32::from_bits(numbers[2]),
                left_x: f32::from_bits(numbers[3]),
                left_y: f32::from_bits(numbers[4]),
                right_x: f32::from_bits(numbers[5]),
                right_y: f32::from_bits(numbers[6]),
            };
            Some(Step::Pad { at_ms, slot, pad: Some(pad) })
        }
        "k" => {
            let at_ms = u64::from_str_radix(words.next()?, 16).ok()?;
            let count = usize::from_str_radix(words.next()?, 16).ok()?;
            let numbers = numbers(words.collect())?;
            if numbers.len() != count * 4 {
                return None;
            }
            let keys = numbers
                .chunks_exact(4)
                .map(|key| {
                    Some(KeyState {
                        scan_code: key[0],
                        code_point: key[1],
                        virtual_key: u8::try_from(key[2]).ok()?,
                        dead_key: match key[3] {
                            0 => false,
                            1 => true,
                            _ => return None,
                        },
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Some(Step::Keys { at_ms, keys })
        }
        _ => None,
    }
}

/// `words` as hexadecimal numbers, or `None` if one is not.
fn numbers(words: Vec<&str>) -> Option<Vec<u32>> {
    words.into_iter().map(|word| u32::from_str_radix(word, 16).ok()).collect()
}

/// `<ms> <slot> <buttons> <lt> <rt> <lx> <ly> <rx> <ry>`, all hex.
fn pad_line(ms: u64, slot: usize, pad: Option<PadState>) -> String {
    match pad {
        None => format!("p {ms:x} {slot:x} -"),
        Some(pad) => format!(
            "p {ms:x} {slot:x} {:x} {:x} {:x} {:x} {:x} {:x} {:x}",
            pad.buttons,
            pad.left_trigger.to_bits(),
            pad.right_trigger.to_bits(),
            pad.left_x.to_bits(),
            pad.left_y.to_bits(),
            pad.right_x.to_bits(),
            pad.right_y.to_bits(),
        ),
    }
}

/// `k <ms> <count>`, then four hex numbers per key.
fn keys_line(ms: u64, keys: &[KeyState]) -> String {
    let mut line = format!("k {ms:x} {:x}", keys.len());
    for key in keys {
        line.push_str(&format!(
            " {:x} {:x} {:x} {:x}",
            key.scan_code,
            key.code_point,
            key.virtual_key,
            u8::from(key.dead_key),
        ));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(buttons: u32, left_x: f32) -> PadState {
        PadState {
            buttons,
            left_trigger: 0.5,
            right_trigger: 0.0,
            left_x,
            left_y: -1.0,
            right_x: 0.25,
            right_y: 0.0,
        }
    }

    fn key(vk: u8) -> KeyState {
        KeyState { scan_code: u32::from(vk) + 0x100, code_point: 0, virtual_key: vk, dead_key: false }
    }

    /// A wire round-trip through the text, the way a recording is written and
    /// then replayed: no device and no file needed.
    fn round_trip(steps: &[(u64, Pads, Keys)]) -> Vec<(u64, Pads, Keys)> {
        let mut lines = format!("{HEADER}\n");
        for &(ms, pads, ref keys) in steps {
            for slot in 0..PADS {
                lines.push_str(&pad_line(ms, slot, pads[slot]));
                lines.push('\n');
            }
            lines.push_str(&keys_line(ms, keys));
            lines.push('\n');
        }
        // Each state's pad lines are applied together at its time, so read
        // them back as one step per state: the last pad line at a time wins.
        let parsed = parse(&lines).expect("a file this module wrote");
        let mut states: Vec<(u64, Pads, Keys)> = Vec::new();
        for step in parsed {
            match step {
                Step::Pad { at_ms, slot, pad } => {
                    if states.last().is_none_or(|(ms, ..)| *ms != at_ms) {
                        states.push((at_ms, [None; PADS], Vec::new()));
                    }
                    let state = states.last_mut().expect("just pushed");
                    state.1[slot] = pad;
                }
                Step::Keys { at_ms, keys } => {
                    if states.last().is_none_or(|(ms, ..)| *ms != at_ms) {
                        states.push((at_ms, [None; PADS], Vec::new()));
                    }
                    states.last_mut().expect("just pushed").2 = keys;
                }
                Step::Wait => panic!("no wait lines here"),
            }
        }
        states
    }

    #[test]
    fn a_recording_round_trips_pads_and_keys_through_the_text() {
        let first: Pads = [Some(pad(0x4, 0.0)), None, None, None];
        let second: Pads = [Some(pad(0x4, 0.75)), None, Some(pad(0, -1.0)), None];
        let states = [
            (0u64, first, Vec::new()),
            (120, second, vec![key(0x20), key(0x41)]),
            (500, second, Vec::new()),
        ];
        let read = round_trip(&states);
        assert_eq!(read.len(), 3);
        assert_eq!(read[0].1, first);
        assert!(read[0].2.is_empty());
        assert_eq!(read[1].1, second);
        assert_eq!(read[1].2, vec![key(0x20), key(0x41)]);
        // The floats come back bit for bit, including the negative ones.
        assert_eq!(read[1].1[0].expect("pad").left_x.to_bits(), 0.75f32.to_bits());
        assert_eq!(read[2].1, second);
        assert!(read[2].2.is_empty(), "keys released at 500 ms");
    }

    #[test]
    fn the_header_is_required_and_other_versions_are_not_replayed() {
        assert!(parse("").is_none());
        assert!(parse("victory-input 2\np 0 0 -\n").is_none());
        assert!(parse("p 0 0 -\n").is_none(), "no version line");
        assert_eq!(parse("victory-input 1\n").map(|s| s.len()), Some(0));
    }

    #[test]
    fn unknown_and_malformed_lines_are_skipped() {
        let text = "victory-input 1\n\
                    # a comment-ish line\n\
                    p 0 0 -\n\
                    p 0 9 -\n\
                    p 0 0 4\n\
                    p x 0 -\n\
                    k 0 2 1 2 3 0\n\
                    k 0 1 1 2 300 0\n\
                    wait extra\n\
                    k 10 1 1 2 65 0\n";
        let steps = parse(text).expect("a version 1 file");
        // Only the empty slot, the `wait` (with its extra word ignored), and
        // the valid key line survive.
        assert_eq!(steps.len(), 3);
        assert!(matches!(steps[0], Step::Pad { at_ms: 0, slot: 0, pad: None }));
        assert!(matches!(steps[1], Step::Wait));
        assert!(matches!(steps[2], Step::Keys { at_ms: 0x10, .. }));
    }

    #[test]
    fn playback_follows_the_recorded_times() {
        // Times are hexadecimal: 0, 10 ms, 20 ms.
        let text = "victory-input 1\n\
                    p 0 0 4 0 0 0 0 0 0\n\
                    p a 0 8 0 0 0 0 0 0\n\
                    p 14 0 - \n";
        let mut replayer = Replayer::load(&write_temp("timing", text)).expect("a replay");
        replayer.advance(5);
        assert_eq!(replayer.pads[0].map(|p| p.buttons), Some(0x4), "the 0 ms step at once");
        replayer.advance(9);
        assert_eq!(replayer.pads[0].map(|p| p.buttons), Some(0x4), "10 ms not yet");
        replayer.advance(10);
        assert_eq!(replayer.pads[0].map(|p| p.buttons), Some(0x8));
        replayer.advance(19);
        assert!(replayer.pads[0].is_some());
        replayer.advance(20);
        assert_eq!(replayer.pads[0], None, "the pad was released at 20 ms");
    }

    #[test]
    fn wait_holds_the_last_readings_until_the_go_file_exists() {
        let dir = temp_dir("wait");
        let tape = dir.join("route.padtape");
        std::fs::write(
            &tape,
            "victory-input 1\nwait\np 0 0 4 0 0 0 0 0 0\np a 0 8 0 0 0 0 0 0\n",
        )
        .expect("write the tape");
        let mut replayer = Replayer::load(&tape).expect("a replay");
        // Without the `.go` file nothing is applied (at most four looks a
        // second: 1000 ms is a look, 1100 ms is inside its 250 ms window).
        replayer.advance(1000);
        assert_eq!(replayer.pads[0], None);
        assert_eq!(replayer.at, 0);
        std::fs::write(dir.join("route.padtape.go"), "").expect("touch the go file");
        replayer.advance(1300);
        assert_eq!(replayer.pads[0].map(|p| p.buttons), Some(0x4), "resumed at 1300 ms");
        replayer.advance(1309);
        assert_eq!(replayer.pads[0].map(|p| p.buttons), Some(0x4), "the 10 ms step not yet");
        replayer.advance(1310);
        assert_eq!(replayer.pads[0].map(|p| p.buttons), Some(0x8));
    }

    #[test]
    fn the_recorder_writes_a_change_once_and_replays_identically() {
        let path = temp_dir("record").join("route.padtape");
        let first: Pads = [Some(pad(0x4, 0.5)), None, None, None];
        let keys = vec![key(0x20)];
        let released: Keys = Vec::new();
        {
            let mut recorder = Recorder::create(&path).expect("a recording");
            recorder.record(0, &first, &keys);
            recorder.record(8, &first, &keys); // a held still: nothing new
            let mut second = first;
            second[0] = Some(pad(0x8, 0.5));
            recorder.record(16, &second, &keys);
            recorder.record(24, &second, &released);
        }
        let text = std::fs::read_to_string(&path).expect("read the recording");
        let header = text.lines().next().expect("a header");
        assert_eq!(header, HEADER);
        // 4 pads + keys at 0, the changed pad at 16, the released keys at 24.
        assert_eq!(text.lines().count(), 1 + 4 + 1 + 1 + 1);
        let mut replayer = Replayer::load(&path).expect("a replay");
        replayer.advance(16);
        assert_eq!(replayer.pads[0].map(|p| p.buttons), Some(0x8));
        assert_eq!(replayer.keys, keys, "still held at 16 ms");
        replayer.advance(24);
        assert!(replayer.keys.is_empty(), "released at 24 ms");
    }

    /// A unique temporary directory per test (no environment, no devices).
    fn temp_dir(name: &str) -> PathBuf {
        static NEXT: Mutex<u32> = Mutex::new(0);
        let n = {
            let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
            *next += 1;
            *next
        };
        let dir = std::env::temp_dir()
            .join(format!("victory-input-tape-{}-{n}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the temporary directory");
        dir
    }

    fn write_temp(name: &str, text: &str) -> PathBuf {
        let path = temp_dir(name).join("route.padtape");
        std::fs::write(&path, text).expect("write the tape");
        path
    }
}
