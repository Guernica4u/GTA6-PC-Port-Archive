//! C3: fixed shader-corpus regression gate.
//!
//! A user-supplied directory of exported console shader containers is
//! translated and validated. The corpus cannot live in this repository (no
//! game files are ever committed — the asset policy forbids them), so the
//! test skips, with a message, when `VICTORY_SHADER_CORPUS` is unset. On a
//! machine with a dump:
//!
//! ```text
//! set VICTORY_SHADER_CORPUS=D:\dump\shaders
//! cargo test -p victory-shader --test shader_corpus -- --nocapture
//! ```
//!
//! `VICTORY_SHADER_CORPUS_EXPECT_MISSES=1` inverts the verdict (the gate must
//! report at least one failure), which is how the gate proves it can fail —
//! a corpus of only good containers can otherwise pass while doing nothing.
//!
//! The negative controls below always run: a shell that looks like a shader
//! container at its start but is not one must be refused.

use std::path::{Path, PathBuf};

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

/// The containers under `dir`: every file that starts like a console shader
/// container (`DXBC`), so a stray log next to them does not count as a miss.
fn containers(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.sort();
    files.retain(|path| {
        std::fs::read(path)
            .map(|bytes| bytes.starts_with(b"DXBC"))
            .unwrap_or(false)
    });
    files
}

#[test]
fn shader_corpus_translates_and_validates() {
    // The gate's negative controls, on every run.
    let not_containers: [&[u8]; 3] = [
        b"DXBC",
        b"not a shader at all",
        // A 20-byte DXBC header naming no part.
        b"DXBC\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
    ];
    for bytes in not_containers {
        assert!(
            victory_shader::emit::translate(bytes).is_err(),
            "the gate accepted {bytes:?} as a shader container"
        );
    }

    let Some(dir) = std::env::var_os("VICTORY_SHADER_CORPUS") else {
        eprintln!(
            "skipping the shader-corpus gate: set VICTORY_SHADER_CORPUS to a directory of \
             exported console shader containers (no game files are committed to this repository)"
        );
        return;
    };
    let dir = PathBuf::from(dir);
    let files = containers(&dir);
    assert!(
        !files.is_empty(),
        "VICTORY_SHADER_CORPUS={} holds no DXBC container",
        dir.display()
    );

    // The host's DXIL validator when the machine has one (Windows SDK); a
    // machine without it still checks translation.
    let mut validator = victory_shader::emit::validator::Validator::load(
        victory_shader::emit::validator::Validator::default_path().as_deref(),
    )
    .ok();
    if validator.is_none() {
        eprintln!("no dxil.dll found; the corpus gate checks translation only");
    }

    let mut failures = Vec::new();
    let mut validated = 0usize;
    for file in &files {
        let bytes = std::fs::read(file).expect("a corpus container is readable");
        match victory_shader::emit::translate(&bytes) {
            Ok(shader) => match validator.as_mut() {
                Some(validator) => {
                    let mut container = shader.dxil.clone();
                    if let Err(error) = validator.validate(&mut container) {
                        failures.push(format!("{}: DXIL validation: {error}", file.display()));
                    } else {
                        validated += 1;
                    }
                }
                None => validated += 1,
            },
            Err(error) => failures.push(format!("{}: {error}", file.display())),
        }
    }

    let total = files.len();
    if std::env::var_os("VICTORY_SHADER_CORPUS_EXPECT_MISSES").is_some() {
        assert!(
            !failures.is_empty(),
            "the corpus gate did not report a miss in {total} containers, so it cannot fail; \
             the expect-misses control proves nothing"
        );
        eprintln!("corpus gate control: {} of {total} containers failed, as expected", failures.len());
        return;
    }
    assert!(
        failures.is_empty(),
        "{} of {} corpus containers failed (translated+validated: {validated}):\n  {}",
        failures.len(),
        total,
        failures.join("\n  ")
    );
    eprintln!("shader corpus: {validated}/{total} containers translated and validated");
}
