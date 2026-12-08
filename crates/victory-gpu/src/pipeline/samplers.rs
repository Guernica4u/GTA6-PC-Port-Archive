//! Static samplers given to the card's driver in one order in every process
//! under `VICTORY_NVIDIA`.
//!
//! NVIDIA's D3D12 driver stores static samplers in an internal table indexed by
//! the order in which a process first creates each sampler, and bakes those
//! table indices into compiled pipelines stored in `ID3D12PipelineLibrary` and
//! in the driver's disk cache. Because title pipelines are compiled on worker
//! threads in nondeterministic order, two problems occur on NVIDIA without a
//! fixed priming order:
//! 1. Pipelines loaded from `ID3D12PipelineLibrary` in a later process sample
//!    textures/LUTs through the wrong static sampler (wrong filtering,
//!    clamping, border color, or color-grading LUT).
//! 2. Unloaded pipelines miss the driver's disk cache and recompile every
//!    launch.
//!
//! One order is every run's: the samplers listed in the list beside the
//! pipeline library, then those met mid-run ([`know`]) in the order met, each
//! once. All of them are made right after `CreateDevice` ([`prime`]), before
//! FSR/Streamline or any pipeline creates a static sampler. A pipeline's name
//! takes the places of its samplers through the one value the driver's order
//! gives ([`places`]), so a pipeline whose samplers are all primed keeps the
//! same table indices across processes and can be safely stored in and loaded
//! from the pipeline library keyed by those indices.
//!
//! Active only when `VICTORY_NVIDIA` is enabled (`VICTORY_SAMPLER_ORDER=0`
//! disables it). Non-NVIDIA adapters are untouched.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, RwLock};

use victory_shader::emit::StaticSampler;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;

mod list;

/// A static sampler descriptor as passed to D3D12: filter, address U/V/W,
/// mip LOD bias bits, max anisotropy, comparison func, border color,
/// min/max LOD bits.
type Words = [u32; 10];

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Samplers already created in this process, for [`know`]'s fast path.
static SEEN: RwLock<Option<HashSet<Words>>> = RwLock::new(None);

struct Made {
    known: HashSet<Words>,
    /// Kept alive for the lifetime of the process so the driver preserves
    /// each static sampler's internal table index.
    kept: Vec<ID3D12RootSignature>,
}

// SAFETY: D3D12 root signatures are free-threaded; these are only held alive.
unsafe impl Send for Made {}

static MADE: Mutex<Option<Made>> = Mutex::new(None);

/// Samplers primed at device creation and their fixed table indices.
static PRIMED: OnceLock<HashMap<Words, u32>> = OnceLock::new();

/// Cached `AnisoFilterWithPointMipSupported` capability for the active device.
static ANISO_POINT_MIP: OnceLock<bool> = OnceLock::new();

fn enabled_for(nvidia_mode: bool, env: Option<&str>) -> bool {
    nvidia_mode && !matches!(env.map(str::trim), Some("0"))
}

pub(crate) fn on() -> bool {
    enabled_for(
        victory_shader::emit::nvidia_mode(),
        std::env::var("VICTORY_SAMPLER_ORDER").ok().as_deref(),
    )
}

pub(crate) fn aniso_point_mip(device: &ID3D12Device) -> bool {
    *ANISO_POINT_MIP.get_or_init(|| {
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS19::default();
        // SAFETY: feature query writes a struct of matching size.
        unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS19,
                (&raw mut options).cast(),
                size_of_val(&options) as u32,
            )
        }
        .is_ok()
            && options.AnisoFilterWithPointMipSupported.as_bool()
    })
}

/// Sets the folder holding [`FILE`] (the pipeline cache folder).
pub(crate) fn use_folder(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// Primes the samplers in their order right after `CreateDevice`, before any
/// other component creates a static sampler.
pub(crate) fn prime(device: &ID3D12Device) {
    if !on() {
        return;
    }
    let _ = aniso_point_mip(device);
    let (made, taken) = sync(device, &[]);
    let places = taken.into_iter().zip(0u32..).collect();
    let _ = PRIMED.set(places);
    tracing::info!(
        samplers = made,
        "NVIDIA static samplers primed in deterministic order (VICTORY_SAMPLER_ORDER)"
    );
}

/// Returns the primed table indices of `samplers` if every sampler in the
/// slice was primed at startup, or `None` if ordering is off, unprimed, or
/// any sampler was first seen mid-run.
fn primed_places(samplers: &[StaticSampler]) -> Option<Vec<u32>> {
    if !on() {
        return None;
    }
    let primed = PRIMED.get()?;
    let host = crate::host::made_host()?;
    let supported = aniso_point_mip(&host.device);
    samplers.iter().map(|s| primed.get(&words(s, supported)).copied()).collect()
}

/// What a pipeline's name takes for its static samplers' places, beside its
/// root signature: built only by [`places`], so no name of a pipeline with
/// samplers is made without them.
pub(crate) struct Places(String);

impl Places {
    /// The bytes for the pipeline's name: none where the places are not kept.
    pub(crate) fn bytes(&self) -> &str {
        &self.0
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The places of a pipeline without static samplers.
    pub(crate) fn none() -> Self {
        Self(String::new())
    }

    /// The places `prime` made, in the order's indices: [`places`] (and the
    /// tests) build the value; nothing else does.
    pub(crate) fn of(places: &[u32]) -> Self {
        Self(format!("static samplers at {places:?}"))
    }
}

/// What the driver was given for `samplers`: the places of [`prime`]'s order
/// where every one of them is in it, or none where a sampler was first met
/// mid-run (its place is this run's own, and so is its pipelines' name).
pub(crate) fn places(samplers: &[StaticSampler]) -> Places {
    primed_places(samplers).map_or_else(Places::none, |places| Places::of(&places))
}

/// Records `samplers` in the list and creates them in their order on the
/// host device if not yet seen in this process.
pub(crate) fn know(samplers: &[StaticSampler]) {
    if samplers.is_empty() || !on() {
        return;
    }
    let Some(host) = crate::host::made_host() else { return };
    let supported = aniso_point_mip(&host.device);
    let mine: Vec<Words> = samplers.iter().map(|s| words(s, supported)).collect();
    {
        let seen = SEEN.read().unwrap_or_else(|e| e.into_inner());
        if seen.as_ref().is_some_and(|seen| mine.iter().all(|w| seen.contains(w))) {
            return;
        }
    }
    sync(&host.device, &mine);
}

/// Records any static samplers embedded in an internal root signature blob
/// (e.g. composer) before creating it so internal samplers also stay ordered.
pub(crate) fn know_own(device: &ID3D12Device, blob: &[u8]) {
    if !on() {
        return;
    }
    // SAFETY: `blob` stays alive through deserialization and reading.
    let list: Vec<Words> = unsafe {
        let mut d: Option<ID3D12VersionedRootSignatureDeserializer> = None;
        let made = D3D12CreateVersionedRootSignatureDeserializer(
            blob.as_ptr().cast(),
            blob.len(),
            &<ID3D12VersionedRootSignatureDeserializer as windows::core::Interface>::IID,
            std::ptr::from_mut(&mut d).cast(),
        );
        let Some(d) = d.filter(|_| made.is_ok()) else {
            return;
        };
        let Ok(desc) = d.GetRootSignatureDescAtVersion(D3D_ROOT_SIGNATURE_VERSION_1_1) else {
            return;
        };
        let desc = &(*desc).Anonymous.Desc_1_1;
        if desc.NumStaticSamplers == 0 {
            return;
        }
        std::slice::from_raw_parts(desc.pStaticSamplers, desc.NumStaticSamplers as usize)
            .iter()
            .map(|s| {
                [
                    s.Filter.0 as u32,
                    s.AddressU.0 as u32,
                    s.AddressV.0 as u32,
                    s.AddressW.0 as u32,
                    s.MipLODBias.to_bits(),
                    s.MaxAnisotropy,
                    s.ComparisonFunc.0 as u32,
                    s.BorderColor.0 as u32,
                    s.MinLOD.to_bits(),
                    s.MaxLOD.to_bits(),
                ]
            })
            .collect()
    };
    if !list.is_empty() {
        sync(device, &list);
    }
}

fn words(s: &StaticSampler, aniso_point_mip_supported: bool) -> Words {
    let [u, v, w] = s.address;
    [
        s.filter_for_host(aniso_point_mip_supported),
        u,
        v,
        w,
        s.mip_lod_bias.to_bits(),
        s.max_anisotropy,
        s.comparison,
        s.border,
        s.min_lod.to_bits(),
        s.max_lod.to_bits(),
    ]
}

/// The order's samplers made in this process, in their places: the list's,
/// then `mine` not in it, each once. New ones go to the list for the next
/// start (only ones the driver took are recorded; see [`root_with`]).
fn sync(device: &ID3D12Device, mine: &[Words]) -> (usize, Vec<Words>) {
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    let made = made.get_or_insert_with(|| Made { known: HashSet::new(), kept: Vec::new() });
    // One list is every run's order: the samplers it holds, then those met
    // now, each once.
    let mut new = Vec::new();
    for w in list::read() {
        if made.known.insert(w) {
            new.push(w);
        }
    }
    let mut added = Vec::new();
    for w in mine {
        if made.known.insert(*w) {
            new.push(*w);
            added.push(*w);
        }
    }
    let mut taken = Vec::with_capacity(new.len());
    for w in &new {
        match root_with(device, w) {
            Ok(root) => {
                made.kept.push(root);
                taken.push(*w);
            }
            Err(e) => tracing::warn!(error = %e, sampler = ?w, "primed static sampler refused"),
        }
    }
    list::append(&added);
    let mut seen = SEEN.write().unwrap_or_else(|e| e.into_inner());
    seen.get_or_insert_default().extend(new);
    (made.known.len(), taken)
}

fn root_with(device: &ID3D12Device, w: &Words) -> windows::core::Result<ID3D12RootSignature> {
    let sampler = D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER(w[0] as i32),
        AddressU: D3D12_TEXTURE_ADDRESS_MODE(w[1] as i32),
        AddressV: D3D12_TEXTURE_ADDRESS_MODE(w[2] as i32),
        AddressW: D3D12_TEXTURE_ADDRESS_MODE(w[3] as i32),
        MipLODBias: f32::from_bits(w[4]),
        MaxAnisotropy: w[5],
        ComparisonFunc: D3D12_COMPARISON_FUNC(w[6] as i32),
        BorderColor: D3D12_STATIC_BORDER_COLOR(w[7] as i32),
        MinLOD: f32::from_bits(w[8]),
        MaxLOD: f32::from_bits(w[9]),
        ShaderRegister: 0,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumStaticSamplers: 1,
                pStaticSamplers: &sampler,
                ..Default::default()
            },
        },
    };
    // SAFETY: `desc` points at `sampler` for the call duration; serialized
    // bytes are read before `blob` drops.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None)?;
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_ordering_is_gated_by_nvidia_mode() {
        assert!(!enabled_for(false, None));
        assert!(!enabled_for(false, Some("1")));
        assert!(enabled_for(true, None));
        assert!(enabled_for(true, Some("1")));
        assert!(!enabled_for(true, Some("0")));
    }

    /// `Places` is the one thing a pipeline's name takes for its samplers:
    /// empty where none are kept, else the primed order's indices.
    #[test]
    fn places_are_the_primed_order_or_none() {
        assert!(Places::none().is_empty());
        assert_eq!(Places::none().bytes(), "");
        let primed = Places::of(&[0, 1, 2]);
        assert!(!primed.is_empty());
        assert_eq!(primed.bytes(), "static samplers at [0, 1, 2]");
        // The bytes a name takes are exactly the places, so another order
        // is another name.
        assert_ne!(primed.bytes(), Places::of(&[0, 2, 1]).bytes());
    }
}
