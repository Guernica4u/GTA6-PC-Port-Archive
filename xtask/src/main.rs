//! Repository maintenance. Run with `cargo xtask <command>`.

mod policy;
mod scorecard;
#[cfg(test)]
mod scripts;
#[cfg(test)]
mod switches;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "xtask")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Enforce the asset policy: the repository holds only small text files
    /// we wrote. Checks tracked and untracked-but-not-ignored files.
    Policy {
        /// Check only what is staged for commit (used by the pre-commit hook).
        #[arg(long)]
        staged: bool,
    },
    /// Point git at .githooks/ so every commit runs the policy check.
    InstallHooks,
    /// Score a run's frame times from the diagnostics CSVs and list the
    /// slowest frames, each tagged with the column that explains it.
    ///
    /// `PACING` is the pacing CSV (`VICTORY_FRAME_TIMES_FILE`):
    /// `frame,t_ms,dt_ms,prep_ms,gpu_wait_ms,gpu_ms,present_ms,draws`,
    /// one line per presented frame. `--route` adds the route-gate CSV
    /// (`VICTORY_ROUTE_GATE_FILE`):
    /// `frame,t_ms,dt_ms,ok,draws,mesh,submits,psos,pipe_making,dropped,tex,tex_waiting,tex_away,tex_mb`,
    /// whose rows are joined to the pacing rows by `frame`. Each file is
    /// parsed on its own; malformed lines are skipped and counted.
    ///
    /// A slow frame is tagged in this order: `PSO` (pipeline-making time
    /// > 0 ms, or 16 psos created), `texture-load` (any texture waiting or
    /// away, or 32 MB in flight), then whichever of `GPU`, `gpu_wait`
    /// (`wait`), `prep` (`CPU prep`) or `present` is the largest share of
    /// `dt_ms` (at least 35% of the frame). A frame with none is `unknown`.
    /// `--json` prints the input counts, summary and top frames
    /// machine-readably.
    Scorecard {
        /// The pacing CSV (`VICTORY_FRAME_TIMES_FILE`).
        pacing: PathBuf,
        /// The route-gate CSV (`VICTORY_ROUTE_GATE_FILE`), joined by frame.
        #[arg(long)]
        route: Option<PathBuf>,
        /// How many of the slowest frames to list (default 10).
        #[arg(long, default_value_t = 10)]
        top: usize,
        /// Print JSON (input counts, summary and frames) instead of a table.
        #[arg(long)]
        json: bool,
    },
}

fn main() -> Result<()> {
    let root = workspace_root();
    match Cli::parse().command {
        Cmd::Policy { staged } => policy::run(&root, staged),
        Cmd::InstallHooks => {
            let status = Command::new("git")
                .args(["config", "core.hooksPath", ".githooks"])
                .current_dir(&root)
                .status()
                .context("running git")?;
            anyhow::ensure!(
                status.success(),
                "git config failed (is this a git repository?)"
            );
            println!("hooks installed: commits now run `cargo xtask policy --staged`");
            Ok(())
        }
        Cmd::Scorecard {
            pacing,
            route,
            top,
            json,
        } => scorecard::run(&pacing, route.as_deref(), top, json),
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace")
        .into()
}
