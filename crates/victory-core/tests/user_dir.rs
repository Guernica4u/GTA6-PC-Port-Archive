//! An empty `LOCALAPPDATA`, `XDG_CACHE_HOME` or `HOME` counts as unset.

use std::path::PathBuf;

#[test]
fn empty_user_dir_variables_do_not_make_a_relative_path() {
    // SAFETY: the only test in this binary, so nothing else reads the environment.
    unsafe {
        std::env::set_var("LOCALAPPDATA", "");
        std::env::set_var("XDG_CACHE_HOME", "");
        std::env::set_var("HOME", "home");
    }
    let expected = PathBuf::from("home")
        .join(".cache")
        .join("revictory")
        .join("bindings.txt");
    assert_eq!(victory_core::bindings::path(), Some(expected));
}
