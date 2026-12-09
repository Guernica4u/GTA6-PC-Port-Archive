//! Shared plumbing for every VIctory crate and tool.
//!
//! * [`config`]: where the user's files live (never inside the repository).
//! * [`bindings`]: the player's keyboard and mouse bindings (`bindings.txt`).
//! * [`policy`]: the runtime half of rule #1, refusing to write
//!   game-derived data into the source tree.
//! * [`profile`]: a title build as data (patch sites and their expected bytes).
//! * [`logging`]: one tracing setup for all binaries.
//! * [`last_words`]: what ends the process written down without allocating.

pub mod bindings;
pub mod config;
pub mod last_words;
pub mod logging;
pub mod policy;
pub mod profile;

pub use config::Config;
pub use policy::{PolicyError, ensure_outside_repo};

pub mod pad;
pub mod restart;
