//! Rule #1, enforced at runtime: game-derived data never lands in the repo.
//!
//! Everything larp produces from the user's files (converted assets,
//! prepared images, shader caches, crash dumps) is as much "from the game"
//! as the files themselves. Every tool that writes such output must call
//! [`ensure_outside_repo`] on the destination first.

use std::path::{Component, Path, PathBuf};

/// Marker file at the root of the source tree.
pub const ROOT_MARKER: &str = ".larp-root";

/// The source tree this binary was compiled from.
fn compiled_workspace_root() -> PathBuf {
    // crates/larp-core -> workspace root
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// A marker alone is not enough: release packages can carry the marker while
/// containing no source checkout. A source tree also has the workspace
/// manifest; this keeps the release's adjacent cache/data directories usable.
fn is_source_tree(root: &Path) -> bool {
    root.join(ROOT_MARKER).is_file() && root.join("Cargo.toml").is_file()
}

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error(
        "refusing to use {path} for game-derived data: it is inside the larp source tree \
         ({root}). Keep game files, caches and outputs outside the repository"
    )]
    InsideRepo { path: PathBuf, root: PathBuf },
    #[error("cannot resolve {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Returns `Ok` only if `path` is outside every larp source tree.
///
/// `path` does not have to exist yet. Two checks are made:
/// 1. it is not below the source tree this binary was built from;
/// 2. none of its ancestors contains both the source marker and workspace
///    manifest (catches other clones/copies of the repository without
///    mistaking a packaged release folder for a source checkout).
pub fn ensure_outside_repo(path: &Path) -> Result<(), PolicyError> {
    let resolved = resolve(path)?;

    if let Ok(root) = std::fs::canonicalize(compiled_workspace_root())
        && is_source_tree(&root)
        && resolved.starts_with(&root)
    {
        return Err(PolicyError::InsideRepo {
            path: path.to_path_buf(),
            root,
        });
    }

    for ancestor in resolved.ancestors() {
        if is_source_tree(ancestor) {
            return Err(PolicyError::InsideRepo {
                path: path.to_path_buf(),
                root: ancestor.to_path_buf(),
            });
        }
    }
    Ok(())
}

/// Canonicalizes the longest existing prefix of `path` and re-appends the
/// rest, so that paths which do not exist yet can still be compared.
fn resolve(path: &Path) -> Result<PathBuf, PolicyError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| PolicyError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .join(path)
    };

    let mut existing = absolute.as_path();
    let mut rest = Vec::new();
    loop {
        match std::fs::canonicalize(existing) {
            Ok(canon) => {
                let mut out = canon;
                for component in rest.iter().rev() {
                    out.push(component);
                }
                return Ok(normalize(&out));
            }
            Err(source) => match (existing.parent(), existing.file_name()) {
                (Some(parent), Some(name)) => {
                    rest.push(name.to_os_string());
                    existing = parent;
                }
                _ => {
                    return Err(PolicyError::Io {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            },
        }
    }
}

/// Removes `.` and resolves `..` lexically (only used on the non-existing tail).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("larp-policy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("the scratch directory");
        dir
    }

    #[test]
    fn a_release_folder_with_only_the_marker_is_not_a_source_tree() {
        let root = scratch("release");
        std::fs::write(root.join(ROOT_MARKER), b"").expect("the release marker");
        let cache = root.join("cache").join("images");
        assert!(ensure_outside_repo(&cache).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_copied_source_tree_with_marker_and_manifest_is_refused() {
        let root = scratch("source");
        std::fs::write(root.join(ROOT_MARKER), b"").expect("the source marker");
        std::fs::write(root.join("Cargo.toml"), b"[workspace]")
            .expect("the workspace manifest");
        let cache = root.join("cache").join("images");
        assert!(ensure_outside_repo(&cache).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_cache_folder_inside_the_compiled_source_tree_is_refused() {
        let inside = Path::new(env!("CARGO_MANIFEST_DIR")).join("cache-never-made");
        assert!(ensure_outside_repo(&inside).is_err());
        assert!(!inside.exists());
    }
}
