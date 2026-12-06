//! `revictory`: ReVictory's launcher for larp. It chooses what a run gets
//! and starts `larp.exe run <game> --execute` from the same folder, with the
//! choices as larp's settings (`LARP_*`).
#![windows_subsystem = "windows"]

#[cfg(windows)]
mod launcher;
#[cfg(windows)]
mod support;

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    launcher::run()
}

#[cfg(not(windows))]
fn main() {
    eprintln!("revictory: the launcher is a Windows program");
}
