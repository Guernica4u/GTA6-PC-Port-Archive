use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use super::{CANCELLED_CODE, Choices};

fn snapshot_path(home: &Path, choices: &Choices) -> std::path::PathBuf {
    let mut hash = blake3::Hasher::new();
    hash.update(choices.exe.as_bytes());
    hash.update(b"\0");
    hash.update(choices.save_profile.as_bytes());
    home.join(format!("launcher-last-playable-{}.txt", hash.finalize()))
}
const VERSION: &str = "victory-last-playable=1\n";
pub(super) const MARKER: &[u8] = b"VICTORY_PLAYABLE_SCENE";

pub(super) fn reached_scene(log: &Path) -> bool {
    let Ok(file) = std::fs::File::open(log) else {
        return false;
    };
    BufReader::new(file)
        .split(b'\n')
        .map_while(Result::ok)
        .any(|line| line.strip_suffix(b"\r").unwrap_or(&line) == MARKER)
}

pub(super) fn remember(home: &Path, choices: &Choices) -> std::io::Result<()> {
    let path = snapshot_path(home, choices);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = home.join(format!(".last-playable.{}.{stamp}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        write!(file, "{VERSION}{}{}", choices.own(), choices.menu(""))?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

pub(super) fn last_playable(home: &Path, current: &Choices) -> Option<Choices> {
    let text = std::fs::read_to_string(snapshot_path(home, current)).ok()?;
    let settings = text.strip_prefix(VERSION)?;
    let last = Choices::read_for(settings, settings, None);
    (last.exe == current.exe && last.save_profile == current.save_profile).then_some(last)
}

pub(super) fn safe_mode(mut choices: Choices) -> Choices {
    choices.apply_safe_mode();
    choices.extra.clear();
    choices
}

pub(super) fn offer(code: u32, play: bool, retry: bool) -> bool {
    play && !retry && !matches!(code, 0 | CANCELLED_CODE | u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_failed_normal_play_offers_a_retry() {
        assert!(offer(0xc0000005, true, false));
        assert!(!offer(0xc0000005, true, true));
        assert!(!offer(0xc0000005, false, false));
        assert!(!offer(0, true, false));
        assert!(!offer(CANCELLED_CODE, true, false));
    }

    #[test]
    fn safe_retry_drops_custom_overrides_only_from_its_copy() {
        let mut current = Choices::default_for(None);
        current.performance_mode = true;
        current.extra = "VICTORY_PERFORMANCE_MODE=1".into();
        current.save_profile = "My save".into();
        let retry = safe_mode(current.clone());
        assert!(retry.safe());
        assert!(!retry.performance_mode && retry.extra.is_empty());
        assert_eq!(retry.save_profile, current.save_profile);
        assert!(current.performance_mode && !current.extra.is_empty());
    }

    #[test]
    fn marker_requires_the_exact_line() {
        let home = tempfile::tempdir().unwrap();
        let log = home.path().join("run.log");
        std::fs::write(&log, b"logged VICTORY_PLAYABLE_SCENE\n").unwrap();
        assert!(!reached_scene(&log));
        std::fs::write(&log, b"\xff\nVICTORY_PLAYABLE_SCENE\r\n").unwrap();
        assert!(reached_scene(&log));
    }

    #[test]
    fn snapshot_replaces_the_prior_record_and_keeps_retries_scoped() {
        let home = tempfile::tempdir().unwrap();
        let mut choices = Choices::default_for(None);
        choices.exe = "game.exe".into();
        choices.save_profile = "My save".into();
        remember(home.path(), &choices).unwrap();
        choices.cap = "33.333".into();
        remember(home.path(), &choices).unwrap();
        let last = last_playable(home.path(), &choices).unwrap();
        assert_eq!(last.settings(false), choices.settings(false));
        assert_eq!(last.cap, choices.cap);
        choices.save_profile = "Another save".into();
        assert!(last_playable(home.path(), &choices).is_none());
    }
}
