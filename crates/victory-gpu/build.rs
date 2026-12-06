//! Fingerprints the shader translator, so that cached translations
//! (`src/shader_cache.rs`) last until the translator itself changes and not
//! only until the next build of anything. Also stamps the build itself
//! (`src/version.rs`) with the commit and its time, which the save
//! compatibility guard uses to tell a newer build from an older one.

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

/// What git answers in `dir`, trimmed, or `None` when it cannot (no git, a
/// source tree without `.git`).
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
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
    // The build itself: the commit (short) and the commit's time, which
    // orders builds. A release can set both itself; without git they are
    // "unknown" and 0.
    let id = std::env::var("VICTORY_BUILD_ID")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .or_else(|| git(&root, &["rev-parse", "--short=12", "HEAD"]))
        .unwrap_or_else(|| "unknown".to_owned());
    let serial = std::env::var("VICTORY_BUILD_SERIAL")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or_else(|| git(&root, &["show", "-s", "--format=%ct", "HEAD"]).and_then(|v| v.parse().ok()))
        .unwrap_or(0);
    println!("cargo:rustc-env=VICTORY_BUILD_ID={id}");
    println!("cargo:rustc-env=VICTORY_BUILD_SERIAL={serial}");
    // The stamp is remade when the commit moves: a checkout (HEAD) or a new
    // commit on the branch (its ref).
    if let Some(git_dir) = git(&root, &["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={git_dir}/HEAD");
        if let Some(refname) = git(&root, &["symbolic-ref", "-q", "HEAD"]) {
            let common = git(&root, &["rev-parse", "--git-common-dir"]).map(PathBuf::from);
            let common = common.map_or_else(|| PathBuf::from(&git_dir), |p| if p.is_absolute() { p } else { root.join(p) });
            println!("cargo:rerun-if-changed={}", common.join(refname).display());
        }
    }
}
