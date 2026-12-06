//! Mesh outputs pruned to what the pixel stage reads
//! (`LARP_MESH_DECLARED_PRUNE=1`): which mesh code a mesh pipeline is made
//! with, the cache that keeps each pair's linked code for the run, and
//! how well it pays (for the log).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use larp_shader::emit::{self, HostShader};

use super::Shader;

/// The mesh stage relinked to write only the outputs the pixel stage
/// declares, when that saves bytes and leaves the bindings and the stage
/// contract as they were; `None` keeps the base translation. Pipelines that
/// differ only in state share a pair: each pair is linked once per run.
pub(crate) fn pruned_mesh(ms: &Shader, ms_bytes: &[u8], ps_bytes: &[u8], shaders: &dyn std::fmt::Debug) -> Option<Arc<[u8]>> {
    if !emit::mesh_declared_prune_enabled() {
        return None;
    }
    if ms_bytes.is_empty() || ps_bytes.is_empty() {
        return None;
    }
    let pair = (*blake3::hash(ms_bytes).as_bytes(), *blake3::hash(ps_bytes).as_bytes());
    let cached = LINKED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().get(&pair).cloned();
    let hit = cached.is_some();
    // Linked outside the lock: two threads may link the same pair, and both get the same result.
    let result = cached.unwrap_or_else(|| {
        let started = Instant::now();
        let result = link_pruned(ms, ms_bytes, ps_bytes).map(|(dxil, savings)| (Arc::<[u8]>::from(dxil), savings));
        let stored = result.as_ref().map_or(0, |(dxil, _)| dxil.len() as u64);
        let inserted = LINKED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_default()
            .insert(pair, result.clone())
            .is_none();
        note_link_cache_miss(started.elapsed(), if inserted { stored } else { 0 });
        result
    });
    note_link_cache_lookup(hit);
    let (dxil, savings) = result?;
    note_pruned(savings, shaders);
    Some(dxil)
}

/// [`pruned_mesh`]'s cache: a mesh and pixel pair (BLAKE3 of each one's
/// code) to the linked mesh code and the bytes it saves, or `None` where
/// the pair is not pruned. Emptied when memory runs low ([`clear_link_cache`]).
type LinkCache = HashMap<([u8; 32], [u8; 32]), Option<(Arc<[u8]>, u64)>>;
static LINKED: Mutex<Option<LinkCache>> = Mutex::new(None);

/// Empties [`pruned_mesh`]'s cache; the bytes of linked code it held. Pairs
/// asked for again are linked again.
pub(crate) fn clear_link_cache() -> u64 {
    let Some(cache) = LINKED.lock().unwrap_or_else(|e| e.into_inner()).take() else { return 0 };
    drop(cache);
    LINK_STORED.swap(0, Ordering::Relaxed)
}

// How well [`pruned_mesh`]'s cache pays: lookups that found a pair, links
// done (and their time), and the linked code it holds.
static LINK_HITS: AtomicU64 = AtomicU64::new(0);
static LINK_MISSES: AtomicU64 = AtomicU64::new(0);
static LINK_MICROS: AtomicU64 = AtomicU64::new(0);
static LINK_STORED: AtomicU64 = AtomicU64::new(0);

fn note_link_cache_miss(took: Duration, stored: u64) {
    use Ordering;
    LINK_MISSES.fetch_add(1, Ordering::Relaxed);
    LINK_MICROS.fetch_add(took.as_micros() as u64, Ordering::Relaxed);
    LINK_STORED.fetch_add(stored, Ordering::Relaxed);
}

/// Logs the cache's standing at 1,000 lookups and every 5,000 thereafter:
/// what the hits saved is about `hits × avg_link_ms`, what it costs is
/// `stored_kib` of memory.
fn note_link_cache_lookup(hit: bool) {
    use Ordering;
    let hits = if hit { LINK_HITS.fetch_add(1, Ordering::Relaxed) + 1 } else { LINK_HITS.load(Ordering::Relaxed) };
    let misses = LINK_MISSES.load(Ordering::Relaxed);
    let total = hits + misses;
    if total != 1000 && !total.is_multiple_of(5000) {
        return;
    }
    let micros = LINK_MICROS.load(Ordering::Relaxed);
    tracing::debug!(
        hits,
        misses,
        hit_rate_pct = hits * 100 / total,
        avg_link_ms = micros as f64 / 1000.0 / misses.max(1) as f64,
        saved_ms_est = hits * micros / misses.max(1) / 1000,
        stored_kib = LINK_STORED.load(Ordering::Relaxed) / 1024,
        "mesh declared prune: link cache"
    );
}

/// [`pruned_mesh`]'s work for one mesh and pixel pair: the linked code and
/// the output bytes it saves.
fn link_pruned(ms: &Shader, ms_bytes: &[u8], ps_bytes: &[u8]) -> Option<(Vec<u8>, u64)> {
    let base = ms.translated().filter(|t| !t.replaced)?;
    let savings = emit::mesh_declared_savings(ms_bytes, ps_bytes).unwrap_or(0);
    if savings == 0 {
        return None;
    }
    let linked = emit::link_mesh_declared(&ms.container, ps_bytes).ok()?;
    if !same_bindings(&linked, &base.host)
        || !emit::mesh_declared_contract(ms_bytes, &linked.dxil, ps_bytes).unwrap_or(false)
    {
        return None;
    }
    Some((linked.dxil, savings))
}

/// Whether two translations of a stage bind the same root state, so one can
/// stand in for the other under the same root signature.
fn same_bindings(a: &HostShader, b: &HostShader) -> bool {
    a.user_data == b.user_data
        && a.samplers == b.samplers
        && a.root_cbvs == b.root_cbvs
        && a.root_srvs == b.root_srvs
        && a.root_uavs == b.root_uavs
        && a.root_indexed_views == b.root_indexed_views
}

/// Counts a pruned mesh stage; logs the first and then every 250th.
fn note_pruned(savings: u64, shaders: &dyn std::fmt::Debug) {
    static PRUNED: AtomicU64 = AtomicU64::new(0);
    static SAVED: AtomicU64 = AtomicU64::new(0);
    let n = PRUNED.fetch_add(1, Ordering::Relaxed) + 1;
    let bytes = SAVED.fetch_add(savings, Ordering::Relaxed) + savings;
    if n == 1 || n.is_multiple_of(250) {
        tracing::info!(pruned = n, saved_bytes = savings, total_saved_kb = bytes / 1024, ?shaders, "mesh declared prune: active");
    }
}
