//! Fingerprints the shader translator, so that cached translations
//! (`src/shader_cache.rs`) last until the translator itself changes and not
//! only until the next build of anything.

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name != "tests.rs" && !name.ends_with("_tests.rs") {
                out.push(path);
            }
        }
    }
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let crates = here.join("..");
    let root = crates.join("..");
    // The translator, what it is built from, and the form entries are kept in.
    let mut all = vec![
        crates.join("victory-shader/Cargo.toml"),
        crates.join("victory-dxil/Cargo.toml"),
        here.join("src/shader_cache.rs"),
        root.join("Cargo.lock"),
        root.join("rust-toolchain.toml"),
    ];
    let source = crates.join("victory-shader/src");
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all);
    let dxil_source = crates.join("victory-dxil/src");
    println!("cargo:rerun-if-changed={}", dxil_source.display());
    files(&dxil_source, &mut all);
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in &all {
        println!("cargo:rerun-if-changed={}", path.display());
        // Names and line endings as they are in every checkout.
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=VICTORY_TRANSLATOR={}", hash.finalize().to_hex());

    // The build the F3 panel names (`VICTORY_VERSION`, `VICTORY_BUILD`,
    // `src/host/panel.rs`): the version of the product this library is part
    // of (`apps/victory`'s, not this crate's workspace version) and the
    // commits since its last tag with the commit (`68-g985d218a`), else the
    // manifest version and no build.
    let manifest = root.join("apps/victory/Cargo.toml");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let version = manifest_version(&manifest).unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_default());
    let build = build_stamp(&root);
    println!("cargo:rustc-env=VICTORY_VERSION={version}");
    println!("cargo:rustc-env=VICTORY_BUILD={build}");
}

/// The `version = "…"` of a package manifest's `[package]`, if it has one.
fn manifest_version(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix("version")?.trim_start().strip_prefix('=')?;
        let value = value.trim().trim_matches('"');
        (!value.is_empty() && !value.chars().any(char::is_whitespace)).then(|| value.to_owned())
    })
}

/// `git` in `root`, its standard output when it ran and said something.
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").args(args).current_dir(root).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// The commits since the last `v*` tag and the commit (`68-g985d218a`), from
/// `git describe` (`v0.6.0-68-g985d218a`); empty at the tag itself, and
/// without git.
fn build_stamp(root: &Path) -> String {
    // Only emit rerun-if-changed for paths that actually exist (missing paths
    // make Cargo re-run build.rs on every build), and skip `logs/HEAD` so
    // local commits don't force full `victory-gpu` rebuilds unnecessarily.
    for path in ["HEAD", "packed-refs", "refs/tags"] {
        if let Some(path) = git(root, &["rev-parse", "--path-format=absolute", "--git-path", path])
            && Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let Some(described) = git(root, &["describe", "--tags", "--long", "--match", "v*", "HEAD"]) else {
        return String::new();
    };
    let mut parts = described.rsplitn(3, '-');
    let (hash, since) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
    if since == "0" || !hash.starts_with('g') {
        return String::new();
    }
    format!("{since}-{hash}")
}
