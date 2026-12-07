//! `larp gpu-report`: a hardware and capability report for support issues.
//!
//! Markdown goes to stdout by default, one JSON object with `--json`, and
//! `--out <file>` writes either to a file and prints the path. A machine
//! whose capabilities are below what the layer needs still gets a report
//! (and exit code 0); the report is for triage, not a gate.

use std::path::PathBuf;

use anyhow::{Context, Result};

pub fn run(json: bool, out: Option<PathBuf>) -> Result<()> {
    // `agility::choose` runs first in `main`; this reads the decision it
    // recorded and never touches the D3D12 runtime itself.
    let capabilities = larp_gpu::capabilities::Capabilities::collect(crate::agility::runtime());
    let text = if json {
        capabilities.to_json()
    } else {
        capabilities.to_markdown()
    };
    match out {
        Some(path) => {
            std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
            println!("{}", path.display());
        }
        None => print!("{text}"),
    }
    Ok(())
}
