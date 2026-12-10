//! Shared plumbing for every larp crate and tool.
//!
//! * [`config`]: where the user's files live (never inside the repository).
//! * [`policy`]: the runtime half of rule #1, refusing to write
//!   game-derived data into the source tree.
//! * [`logging`]: one tracing setup for all binaries.
//! * [`runinfo`]: facts about the run that the log's summaries repeat.

pub mod config;
pub mod i18n;
pub mod logging;
pub mod pad;
pub mod policy;
pub mod runinfo;
pub mod switch;

pub use config::Config;
pub use policy::{PolicyError, ensure_outside_repo};

/// Native ultrawide output selected and verified by the runner before GPU startup.
pub static NATIVE_OUTPUT: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();

static BUILD: std::sync::OnceLock<&str> = std::sync::OnceLock::new();

/// Names the program's build (shown by the performance panel). Given by the program, whose build
/// script asks git: a new commit then rebuilds only the program, not the crates under it.
pub fn set_build(build: &'static str) {
    let _ = BUILD.set(build);
}

/// The name [`set_build`] gave; this crate's version where none was.
pub fn build() -> &'static str {
    BUILD.get().copied().unwrap_or(env!("CARGO_PKG_VERSION"))
}
