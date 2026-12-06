//! Which build this is, for what must not cross builds: the save
//! compatibility guard (`victory_hle::profiles`) stamps the saves it last
//! ran with, and a build refuses saves stamped by a newer one.
//!
//! `build.rs` takes the id and the order from git (the commit and its
//! time); a release can set `VICTORY_BUILD_ID` and `VICTORY_BUILD_SERIAL`
//! itself; without git, the id says `unknown` and the order is 0.

/// The build, e.g. `0.1.0+cfd60a5893c6`: the package version and the
/// commit it was built from.
pub const BUILD: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("VICTORY_BUILD_ID"));

/// When the commit was made (Unix seconds), which orders builds: a later
/// commit is a later build. 0 when the build did not know (no git, and no
/// `VICTORY_BUILD_SERIAL`).
pub fn serial() -> u64 {
    env!("VICTORY_BUILD_SERIAL").parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_build_names_its_version_and_commit() {
        assert!(super::BUILD.starts_with(env!("CARGO_PKG_VERSION")));
        assert!(super::BUILD.contains('+'));
        // A real commit's time, unless this was built outside git.
        assert!(super::serial() == 0 || super::serial() > 1_600_000_000, "{}", super::serial());
    }
}
