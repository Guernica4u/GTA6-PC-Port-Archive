//! Candidate indexed bundles in a single multi-frame host capture.

use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result, ensure};
use windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_DIRECT;

use super::{Cmd, Frame, MISSING, NONE, find, wire::Wire};

#[derive(Debug, PartialEq, Eq, Hash)]
struct Run {
    bindings: usize,
    heaps: Vec<(u32, usize)>,
    draws: Vec<u8>,
}

#[derive(Default, Debug)]
struct Counts {
    indexed: usize,
    adjacent_pairs: usize,
    candidates: usize,
    candidate_draws: usize,
    matched: usize,
    matched_draws: usize,
    missing_lists: usize,
}

#[derive(Default)]
struct Census {
    // Intern the exact history of graphics state changes. A repeated setter
    // can cause a false miss, but comparing bytes avoids hash-only matches.
    bindings: HashMap<(usize, Vec<u8>), usize>,
    generations: HashMap<u32, usize>,
    previous: HashMap<Run, usize>,
    current: HashMap<Run, usize>,
    counts: Counts,
}

impl Census {
    fn next_frame(&mut self, consecutive: bool) -> Counts {
        self.previous = std::mem::take(&mut self.current);
        if !consecutive {
            self.previous.clear();
        }
        std::mem::take(&mut self.counts)
    }

    fn finish_run(&mut self, key: &mut Run, count: &mut usize) {
        let draws = std::mem::take(count);
        if draws < 2 {
            key.draws.clear();
            return;
        }
        self.counts.candidates += 1;
        self.counts.candidate_draws += draws;
        let key = Run {
            bindings: key.bindings,
            heaps: key.heaps.clone(),
            draws: std::mem::take(&mut key.draws),
        };
        if let Some(remaining) = self.previous.get_mut(&key)
            && *remaining > 0
        {
            *remaining -= 1;
            self.counts.matched += 1;
            self.counts.matched_draws += draws;
        }
        *self.current.entry(key).or_default() += 1;
    }

    fn list(&mut self, commands: &[Cmd]) {
        self.counts.indexed += commands
            .iter()
            .filter(|cmd| matches!(cmd, Cmd::DrawIndexed { .. }))
            .count();
        self.counts.adjacent_pairs += commands
            .windows(2)
            .filter(|pair| matches!(pair, [Cmd::DrawIndexed { .. }, Cmd::DrawIndexed { .. }]))
            .count();

        if commands
            .iter()
            .any(|cmd| matches!(cmd, Cmd::BeginQuery { .. } | Cmd::EndQuery { .. }))
        {
            return;
        }

        let mut key = Run {
            bindings: 0,
            heaps: Vec::new(),
            draws: Vec::new(),
        };
        let mut count = 0;
        let (mut pipeline, mut root, mut topology, mut index) = (false, false, false, false);
        for cmd in commands {
            if matches!(cmd, Cmd::DrawIndexed { .. }) && pipeline && root && topology && index {
                count += 1;
                cmd.put(&mut key.draws);
                continue;
            }

            self.finish_run(&mut key, &mut count);
            match cmd {
                Cmd::Pipeline { pso } => pipeline = *pso != NONE,
                Cmd::RootSignature {
                    graphics: true,
                    root: id,
                } => root = *id != NONE,
                Cmd::Topology { kind } => topology = *kind != 0,
                Cmd::IndexBuffer { view } => {
                    index = matches!(view, Some((super::Va::At { .. }, _, _)))
                }
                Cmd::Heaps { heaps } => {
                    key.heaps = heaps
                        .iter()
                        .map(|&id| (id, self.generations.get(&id).copied().unwrap_or(0)))
                        .collect();
                }
                Cmd::Viewports { .. }
                | Cmd::Scissors { .. }
                | Cmd::Targets { .. }
                | Cmd::BlendFactor { .. }
                | Cmd::StencilRef { .. }
                | Cmd::DepthBounds { .. }
                | Cmd::VertexBuffers { .. }
                | Cmd::Table { graphics: true, .. }
                | Cmd::Constants { graphics: true, .. }
                | Cmd::RootView { graphics: true, .. } => {}
                // ExecuteIndirect may reset root arguments and IA views. The
                // exact signature effects are outside this census.
                Cmd::Indirect { .. } => break,
                _ => continue,
            }
            let mut bytes = Vec::new();
            cmd.put(&mut bytes);
            let next = self.bindings.len() + 1;
            key.bindings = *self.bindings.entry((key.bindings, bytes)).or_insert(next);
        }
        self.finish_run(&mut key, &mut count);
    }
}

/// Report conservative exact matches among contiguous direct indexed runs.
/// Stable captured bindings alone cannot prove bundle eligibility.
pub fn report(folder: &Path) -> Result<()> {
    let path = find(folder)?.join("frame.bin");
    let frame = Frame::read(&path)?;
    ensure!(
        frame
            .submits
            .first()
            .zip(frame.submits.last())
            .is_some_and(|(first, last)| first.frame < last.frame),
        "the indexed bundle census needs a single capture with submissions from multiple frames"
    );
    ensure!(
        !frame.notes.iter().any(|note| [
            "SetPredication",
            "ExecuteBundle",
            "ClearState",
            "SOSetTargets",
            "SetSamplePositions",
            "SetViewInstanceMask",
            "RenderPass"
        ]
        .iter()
        .any(|name| note.contains(name))),
        "the capture contains graphics state outside the replay wire format"
    );

    for note in frame.notes.iter().filter(|note| {
        note.contains("command list method") || note.contains("a GPU address in no buffer")
    }) {
        println!("INDEXED_BUNDLE_CENSUS capture_note={note}");
    }

    let mut census = Census::default();
    let mut frame_number = None;
    for submit in &frame.submits {
        if frame_number != Some(submit.frame) {
            if let Some(number) = frame_number {
                let counts = census.next_frame(submit.frame.checked_sub(number) == Some(1));
                print_counts(number, &counts);
            }
            frame_number = Some(submit.frame);
        }
        // Treat every observed write as a new heap generation even if the
        // descriptor bytes are identical. Direct indexing can read any slot.
        for &(heap, _, _) in &submit.views {
            *census.generations.entry(heap).or_default() += 1;
        }
        for &id in &submit.lists {
            if id == MISSING {
                census.counts.missing_lists += 1;
                continue;
            }
            let list = frame
                .lists
                .get(id as usize)
                .with_context(|| format!("unknown capture list {id}"))?;
            if list.kind == D3D12_COMMAND_LIST_TYPE_DIRECT.0 {
                census.list(&Cmd::all(&list.commands.0)?);
            }
        }
    }
    if let Some(number) = frame_number {
        print_counts(number, &census.counts);
    }
    Ok(())
}

fn print_counts(frame: u32, counts: &Counts) {
    println!(
        "INDEXED_BUNDLE_CENSUS frame={frame} indexed={} adjacent_pairs={} candidates={} candidate_draws={} matched={} matched_draws={} missing_lists={}",
        counts.indexed,
        counts.adjacent_pairs,
        counts.candidates,
        counts.candidate_draws,
        counts.matched,
        counts.matched_draws,
        counts.missing_lists
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Va;

    fn commands() -> Vec<Cmd> {
        vec![
            Cmd::Pipeline { pso: 1 },
            Cmd::RootSignature {
                graphics: true,
                root: 2,
            },
            Cmd::Topology { kind: 4 },
            Cmd::Heaps { heaps: vec![3] },
            Cmd::IndexBuffer {
                view: Some((Va::At { res: 4, offset: 0 }, 24, 57)),
            },
            Cmd::DrawIndexed {
                indices: 3,
                instances: 1,
                first: 0,
                base: 0,
                first_instance: 0,
            },
            Cmd::DrawIndexed {
                indices: 3,
                instances: 1,
                first: 3,
                base: 0,
                first_instance: 0,
            },
        ]
    }

    #[test]
    fn exact_runs_match_only_across_consecutive_frames() {
        let commands = commands();
        let mut census = Census::default();
        census.list(&commands);
        assert_eq!(census.next_frame(true).matched, 0);
        census.list(&commands);
        assert_eq!(census.counts.matched_draws, 2);
        census.list(&commands);
        assert_eq!(census.counts.matched_draws, 2);
        census.next_frame(false);
        census.list(&commands);
        assert_eq!(census.counts.matched_draws, 0);
    }

    #[test]
    fn a_changed_argument_barrier_or_heap_write_prevents_a_match() {
        let original = commands();
        for change in 0..3 {
            let mut census = Census::default();
            census.list(&original);
            census.next_frame(true);
            let mut changed = original.clone();
            match change {
                0 => {
                    if let Cmd::DrawIndexed { first, .. } = &mut changed[6] {
                        *first += 1;
                    }
                }
                1 => changed.insert(6, Cmd::Barriers { all: Vec::new() }),
                _ => {
                    census.generations.insert(3, 1);
                }
            }
            census.list(&changed);
            assert_eq!(census.counts.matched, 0);
            assert_eq!(census.counts.indexed, 2);
        }
    }
}
