#[cfg(windows)]
use windows::Win32::Graphics::Direct3D12::*;

pub(crate) const COMPUTE: u8 = 1;
pub(crate) const DRAWS: u8 = 2;
pub(crate) const SHADERS: u8 = COMPUTE | DRAWS;
const UNNAMED: u8 = 4;

const GLOBAL: u32 = 0;
const TEXTURE: u32 = 1;
const BUFFER: u32 = 2;
const MOST: u32 = 4096;

#[repr(C)]
struct Group {
    kind: u32,
    count: u32,
    barriers: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Scope {
    sync_before: u32,
    sync_after: u32,
    access_before: u32,
    access_after: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TextureRaw {
    scope: Scope,
    layout_before: u32,
    layout_after: u32,
    resource: *const core::ffi::c_void,
    subresources: [u32; 6],
    flags: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BufferRaw {
    scope: Scope,
    resource: *const core::ffi::c_void,
    offset: u64,
    size: u64,
}

const _: () = assert!(size_of::<TextureRaw>() == 64);
const _: () = assert!(size_of::<BufferRaw>() == 40);

#[cfg(windows)]
const _: () = {
    assert!(size_of::<TextureRaw>() == size_of::<D3D12_TEXTURE_BARRIER>());
    assert!(size_of::<BufferRaw>() == size_of::<D3D12_BUFFER_BARRIER>());
    assert!(
        std::mem::offset_of!(TextureRaw, layout_before)
            == std::mem::offset_of!(D3D12_TEXTURE_BARRIER, LayoutBefore)
    );
    assert!(
        std::mem::offset_of!(TextureRaw, layout_after)
            == std::mem::offset_of!(D3D12_TEXTURE_BARRIER, LayoutAfter)
    );
    assert!(
        std::mem::offset_of!(TextureRaw, resource)
            == std::mem::offset_of!(D3D12_TEXTURE_BARRIER, pResource)
    );
    assert!(
        std::mem::offset_of!(TextureRaw, subresources)
            == std::mem::offset_of!(D3D12_TEXTURE_BARRIER, Subresources)
    );
    assert!(std::mem::offset_of!(D3D12_BARRIER_SUBRESOURCE_RANGE, IndexOrFirstMipLevel) == 0);
    assert!(std::mem::offset_of!(D3D12_BARRIER_SUBRESOURCE_RANGE, NumMipLevels) == 4);
    assert!(
        std::mem::offset_of!(TextureRaw, flags)
            == std::mem::offset_of!(D3D12_TEXTURE_BARRIER, Flags)
    );
    assert!(D3D12_TEXTURE_BARRIER_FLAG_DISCARD.0 == 1);
    assert!(
        std::mem::offset_of!(BufferRaw, resource)
            == std::mem::offset_of!(D3D12_BUFFER_BARRIER, pResource)
    );
    assert!(D3D12_BARRIER_LAYOUT_COMMON.0 == 0);
    assert!(D3D12_BARRIER_LAYOUT_GENERIC_READ.0 == 1);
    assert!(D3D12_BARRIER_LAYOUT_RENDER_TARGET.0 == 2);
    assert!(D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS.0 == 3);
    assert!(D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_WRITE.0 == 4);
    assert!(D3D12_BARRIER_LAYOUT_DEPTH_STENCIL_READ.0 == 5);
    assert!(D3D12_BARRIER_LAYOUT_SHADER_RESOURCE.0 == 6);
    assert!(D3D12_BARRIER_LAYOUT_COPY_SOURCE.0 == 7);
    assert!(D3D12_BARRIER_LAYOUT_COPY_DEST.0 == 8);
    assert!(D3D12_BARRIER_LAYOUT_RESOLVE_SOURCE.0 == 9);
    assert!(D3D12_BARRIER_LAYOUT_RESOLVE_DEST.0 == 10);
    assert!(D3D12_BARRIER_LAYOUT_SHADING_RATE_SOURCE.0 == 11);
    assert!(D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COMMON.0 == 18);
    assert!(D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_GENERIC_READ.0 == 19);
    assert!(D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_UNORDERED_ACCESS.0 == 20);
    assert!(D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_SHADER_RESOURCE.0 == 21);
    assert!(D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COPY_SOURCE.0 == 22);
    assert!(D3D12_BARRIER_LAYOUT_DIRECT_QUEUE_COPY_DEST.0 == 23);
    assert!(D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COMMON.0 == 24);
    assert!(D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_GENERIC_READ.0 == 25);
    assert!(D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_UNORDERED_ACCESS.0 == 26);
    assert!(D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_SHADER_RESOURCE.0 == 27);
    assert!(D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_SOURCE.0 == 28);
    assert!(D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_DEST.0 == 29);
    assert!(D3D12_BARRIER_LAYOUT_UNDEFINED.0 == -1);
    assert!(D3D12_BARRIER_ACCESS_RENDER_TARGET.0 == 0x8);
    assert!(D3D12_BARRIER_ACCESS_UNORDERED_ACCESS.0 == 0x10);
    assert!(D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE.0 == 0x20);
    assert!(D3D12_BARRIER_ACCESS_DEPTH_STENCIL_READ.0 == 0x40);
    assert!(D3D12_BARRIER_ACCESS_SHADER_RESOURCE.0 == 0x80);
    assert!(D3D12_BARRIER_ACCESS_COPY_DEST.0 == 0x400);
    assert!(D3D12_BARRIER_ACCESS_COPY_SOURCE.0 == 0x800);
    assert!(D3D12_BARRIER_ACCESS_RESOLVE_DEST.0 == 0x1000);
    assert!(D3D12_BARRIER_ACCESS_RESOLVE_SOURCE.0 == 0x2000);
    assert!(D3D12_BARRIER_ACCESS_SHADING_RATE_SOURCE.0 == 0x1_0000);
    assert!(D3D12_BARRIER_ACCESS_NO_ACCESS.0 as u32 == 0x8000_0000);
    assert!(D3D12_RESOURCE_STATE_RENDER_TARGET.0 == 0x4);
    assert!(D3D12_RESOURCE_STATE_UNORDERED_ACCESS.0 == 0x8);
    assert!(D3D12_RESOURCE_STATE_DEPTH_WRITE.0 == 0x10);
    assert!(D3D12_RESOURCE_STATE_DEPTH_READ.0 == 0x20);
    assert!(D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 == 0x40);
    assert!(D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 == 0x80);
    assert!(D3D12_RESOURCE_STATE_COPY_DEST.0 == 0x400);
    assert!(D3D12_RESOURCE_STATE_COPY_SOURCE.0 == 0x800);
    assert!(D3D12_RESOURCE_STATE_RESOLVE_DEST.0 == 0x1000);
    assert!(D3D12_RESOURCE_STATE_RESOLVE_SOURCE.0 == 0x2000);
    assert!(D3D12_RESOURCE_STATE_SHADING_RATE_SOURCE.0 == 0x100_0000);
};

/// Forward guest `D3D12_TEXTURE_BARRIER` groups as resource-scoped host texture
/// barriers (`VICTORY_TEXTURE_BARRIERS=1`; off unless set).
pub(crate) fn texture_barriers_on() -> bool {
    #[cfg(windows)]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| crate::switch::on("VICTORY_TEXTURE_BARRIERS"))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Asked(u8);

impl Asked {
    pub(crate) const ALL: Asked = Asked(SHADERS | UNNAMED);
    #[cfg(test)]
    pub(crate) const NONE: Asked = Asked(0);

    pub(crate) unsafe fn of(count: u32, groups: *const u8) -> Asked {
        if groups.is_null() || count > MOST {
            return Asked::ALL;
        }
        let mut asked = 0;
        for g in 0..count as usize {
            let group = unsafe { groups.cast::<Group>().add(g).read_unaligned() };
            let stride = match group.kind {
                GLOBAL => 16,
                TEXTURE => 64,
                BUFFER => 40,
                _ => return Asked::ALL,
            };
            if group.count > MOST || (group.count > 0 && group.barriers.is_null()) {
                return Asked::ALL;
            }
            for b in 0..group.count as usize {
                let scope = unsafe {
                    group
                        .barriers
                        .add(b * stride)
                        .cast::<Scope>()
                        .read_unaligned()
                };
                #[cfg(all(windows, feature = "diagnostics"))]
                seen(group.kind, scope);
                asked |= waited(group.kind, scope);
            }
        }
        Asked(asked)
    }

    pub(crate) fn word(self) -> u64 {
        u64::from(self.0)
    }

    pub(crate) fn from_word(word: u64) -> Asked {
        Asked(word as u8 & (SHADERS | UNNAMED))
    }

    pub(crate) fn stages(self) -> u8 {
        self.0 & SHADERS
    }

    pub(crate) fn named(self) -> bool {
        self.0 & UNNAMED == 0
    }

    pub(crate) fn is_none(self) -> bool {
        self.0 == 0
    }

    pub(crate) fn merge(self, other: Asked) -> Asked {
        Asked(self.0 | other.0)
    }
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TextureWait {
    pub(crate) resource: u64,
    pub(crate) sync_before: u32,
    pub(crate) sync_after: u32,
    pub(crate) access_before: u32,
    pub(crate) access_after: u32,
    pub(crate) layout_before: u32,
    pub(crate) layout_after: u32,
}

const _: () = assert!(size_of::<TextureWait>() == 32 && align_of::<TextureWait>() == 8);

impl TextureWait {
    pub(crate) fn scoped_states(self) -> Option<(u32, u32)> {
        if self.resource == 0
            || [self.sync_before, self.sync_after]
                .into_iter()
                .any(|sync| sync == 0 || sync & !SUPPORTED_SYNCS != 0)
        {
            return None;
        }
        let (before, after) = (self.before_state()?, self.after_state()?);
        matches!((before, after), (0x8, 0x8 | 0xC0)).then_some((before, after))
    }

    pub(crate) fn asked(self) -> Asked {
        Asked(waited(
            TEXTURE,
            Scope {
                sync_before: self.sync_before,
                sync_after: self.sync_after,
                access_before: self.access_before,
                access_after: self.access_after,
            },
        ))
    }

    pub(crate) fn before_state(self) -> Option<u32> {
        barrier_state(self.layout_before, self.access_before)
    }

    pub(crate) fn after_state(self) -> Option<u32> {
        barrier_state(self.layout_after, self.access_after)
    }
}

pub(crate) struct Plan {
    pub(crate) global: Asked,
    pub(crate) all_stages: u8,
    pub(crate) textures: Vec<TextureWait>,
    pub(crate) buffer_count: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ScopeFallback {
    GlobalDependency,
    Empty,
    Disabled,
    Legacy,
    Unsupported,
    Unresolved,
    Duplicate,
}

pub(crate) struct Scoped<T> {
    pub(crate) copy: T,
    pub(crate) before: u32,
    pub(crate) after: u32,
    pub(crate) action: TextureAction,
}

/// Shared preflight for direct and thin calls. The caller supplies live host
/// copies and validates the whole batch against tracked state before emission.
pub(crate) fn scope_textures<T>(
    asked: Asked,
    textures: &[TextureWait],
    enabled: bool,
    precise: bool,
    mut resolve: impl FnMut(u64) -> Option<(usize, u32, T)>,
) -> Result<Vec<Scoped<T>>, ScopeFallback> {
    if !asked.is_none() {
        return Err(ScopeFallback::GlobalDependency);
    }
    if textures.is_empty() {
        return Err(ScopeFallback::Empty);
    }
    if !enabled {
        return Err(ScopeFallback::Disabled);
    }
    if !precise {
        return Err(ScopeFallback::Legacy);
    }
    let mut resolved = Vec::with_capacity(textures.len());
    let mut keys = Vec::new();
    for &tw in textures {
        let (before, after) = tw.scoped_states().ok_or(ScopeFallback::Unsupported)?;
        let (key, flags, copy) = resolve(tw.resource).ok_or(ScopeFallback::Unresolved)?;
        let action = classify_normal_texture(flags, before, after);
        if matches!(action, TextureAction::FallbackGlobal) {
            return Err(ScopeFallback::Unsupported);
        }
        if textures.len() > 1 {
            keys.push(key);
        }
        resolved.push(Scoped {
            copy,
            before,
            after,
            action,
        });
    }
    keys.sort_unstable();
    if keys.windows(2).any(|w| w[0] == w[1]) {
        return Err(ScopeFallback::Duplicate);
    }
    Ok(resolved)
}

fn eligible_texture_wait(raw: &TextureRaw, waited_stages: u8) -> bool {
    if waited_stages == 0 || (waited_stages & UNNAMED) != 0 {
        return false;
    }
    if raw.resource.is_null() || raw.flags != 0 {
        return false;
    }
    // Whole-resource barriers only: IndexOrFirstMipLevel == u32::MAX, NumMipLevels == 0.
    if raw.subresources[0] != u32::MAX || raw.subresources[1] != 0 {
        return false;
    }
    if raw.scope.sync_before == 0 || (raw.scope.sync_before & !SUPPORTED_SYNCS) != 0 {
        return false;
    }
    if raw.scope.sync_after == 0 || (raw.scope.sync_after & !SUPPORTED_SYNCS) != 0 {
        return false;
    }
    matches!(
        (
            barrier_state(raw.layout_before, raw.scope.access_before),
            barrier_state(raw.layout_after, raw.scope.access_after),
        ),
        (Some(0x8), Some(0x8 | 0xC0))
    )
}

impl Plan {
    pub(crate) unsafe fn of(count: u32, groups: *const u8) -> Plan {
        if groups.is_null() || count > MOST {
            return Plan {
                global: Asked::ALL,
                all_stages: SHADERS,
                textures: Vec::new(),
                buffer_count: 0,
            };
        }
        let mut global = 0u8;
        let mut all_stages = 0u8;
        let mut textures = Vec::new();
        let mut buffer_count = 0u32;
        for g in 0..count as usize {
            let group = unsafe { groups.cast::<Group>().add(g).read_unaligned() };
            if group.count > MOST || (group.count > 0 && group.barriers.is_null()) {
                return Plan {
                    global: Asked::ALL,
                    all_stages: SHADERS,
                    textures: Vec::new(),
                    buffer_count: 0,
                };
            }
            match group.kind {
                GLOBAL => {
                    for b in 0..group.count as usize {
                        let scope =
                            unsafe { group.barriers.add(b * 16).cast::<Scope>().read_unaligned() };
                        #[cfg(all(windows, feature = "diagnostics"))]
                        seen(group.kind, scope);
                        let w = waited(GLOBAL, scope);
                        if w != 0 {
                            global |= w;
                            all_stages |= if w & UNNAMED != 0 {
                                SHADERS
                            } else {
                                w & SHADERS
                            };
                        }
                    }
                }
                TEXTURE => {
                    for b in 0..group.count as usize {
                        let raw = unsafe {
                            group
                                .barriers
                                .add(b * 64)
                                .cast::<TextureRaw>()
                                .read_unaligned()
                        };
                        #[cfg(all(windows, feature = "diagnostics"))]
                        seen(group.kind, raw.scope);
                        let w = waited(TEXTURE, raw.scope);
                        if w == 0 {
                            continue;
                        }
                        all_stages |= if w & UNNAMED != 0 {
                            SHADERS
                        } else {
                            w & SHADERS
                        };
                        if eligible_texture_wait(&raw, w) {
                            textures.push(TextureWait {
                                resource: raw.resource as usize as u64,
                                sync_before: raw.scope.sync_before,
                                sync_after: raw.scope.sync_after,
                                access_before: raw.scope.access_before,
                                access_after: raw.scope.access_after,
                                layout_before: raw.layout_before,
                                layout_after: raw.layout_after,
                            });
                        } else {
                            global |= w;
                        }
                    }
                }
                BUFFER => {
                    for b in 0..group.count as usize {
                        let raw = unsafe {
                            group
                                .barriers
                                .add(b * 40)
                                .cast::<BufferRaw>()
                                .read_unaligned()
                        };
                        #[cfg(all(windows, feature = "diagnostics"))]
                        seen(group.kind, raw.scope);
                        let w = waited(BUFFER, raw.scope);
                        if w != 0 {
                            global |= w;
                            all_stages |= if w & UNNAMED != 0 {
                                SHADERS
                            } else {
                                w & SHADERS
                            };
                            buffer_count = buffer_count.saturating_add(1);
                        }
                    }
                }
                _ => {
                    return Plan {
                        global: Asked::ALL,
                        all_stages: SHADERS,
                        textures: Vec::new(),
                        buffer_count: 0,
                    };
                }
            }
        }
        Plan {
            global: Asked(global),
            all_stages,
            textures,
            buffer_count,
        }
    }

    pub(crate) fn fallback_asked(&self) -> Asked {
        self.textures
            .iter()
            .fold(self.global, |asked, tw| asked.merge(tw.asked()))
    }
}

/// Maps an explicitly supported enhanced barrier `(layout, access)` pair into
/// legacy host `D3D12_RESOURCE_STATES` bits, returning `None` for unsupported,
/// ambiguous, `DISCARD`, `UNDEFINED`, or unknown combinations.
pub(crate) fn barrier_state(layout: u32, access: u32) -> Option<u32> {
    const UNORDERED_ACCESS: u32 = 3;
    const SHADER_RESOURCE: u32 = 6;
    const DIRECT_UNORDERED_ACCESS: u32 = 20;
    const DIRECT_SHADER_RESOURCE: u32 = 21;
    const COMPUTE_UNORDERED_ACCESS: u32 = 26;
    const COMPUTE_SHADER_RESOURCE: u32 = 27;
    const ACC_UNORDERED: u32 = 0x10;
    const ACC_SHADER_RESOURCE: u32 = 0x80;

    match (layout, access) {
        (UNORDERED_ACCESS | DIRECT_UNORDERED_ACCESS | COMPUTE_UNORDERED_ACCESS, ACC_UNORDERED) => {
            Some(0x8)
        }
        (
            SHADER_RESOURCE | DIRECT_SHADER_RESOURCE | COMPUTE_SHADER_RESOURCE,
            ACC_SHADER_RESOURCE,
        ) => Some(0xC0),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TextureAction {
    Transition(u32, u32),
    Uav,
    FallbackGlobal,
}

/// Chooses the legacy host barrier for a non-twinned texture after masking states for `flags`.
pub(crate) fn classify_normal_texture(flags: u32, before: u32, after: u32) -> TextureAction {
    const ALLOW_UNORDERED_ACCESS: u32 = 0x4;
    const UNORDERED_STATE: u32 = 0x8;
    const SHADER_RESOURCE_STATE: u32 = 0xC0;
    if before == UNORDERED_STATE && after == SHADER_RESOURCE_STATE {
        TextureAction::Transition(before, after)
    } else if before == UNORDERED_STATE
        && after == UNORDERED_STATE
        && (flags & ALLOW_UNORDERED_ACCESS) != 0
    {
        TextureAction::Uav
    } else {
        TextureAction::FallbackGlobal
    }
}

const DRAWING: u32 = 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40;
const COMPUTING: u32 = 0x80 | 0x800;
const SHADING: u32 = 0x1000 | 0x2000;
const SUPPORTED_SYNCS: u32 = DRAWING | COMPUTING | SHADING;

fn waited(kind: u32, scope: Scope) -> u8 {
    const NONE: u32 = 0;
    const NO_ACCESS: u32 = 0x8000_0000;
    const UNORDERED: u32 = 0x10;
    const READS: u32 = 0x1 | 0x2 | 0x4 | 0x40 | 0x80 | 0x200 | 0x800 | 0x2000 | 0x4000 | 0x1_0000;
    if scope.sync_before == NONE || scope.access_before == NO_ACCESS {
        return 0;
    }
    let reads = |access: u32| access != 0 && access & !READS == 0;
    if reads(scope.access_before) && (reads(scope.access_after) || scope.access_after == NO_ACCESS)
    {
        return 0;
    }
    if kind == TEXTURE {
        let unordered =
            |access: u32| access == 0 || (access != NO_ACCESS && access & UNORDERED != 0);
        if !unordered(scope.access_before) && !unordered(scope.access_after) {
            return 0;
        }
    }
    if scope.sync_before & !SUPPORTED_SYNCS != 0 {
        return SHADERS | UNNAMED;
    }
    let mut stages = 0;
    if scope.sync_before & (COMPUTING | SHADING) != 0 {
        stages |= COMPUTE;
    }
    if scope.sync_before & (DRAWING | SHADING) != 0 {
        stages |= DRAWS;
    }
    stages
}

#[cfg(windows)]
pub(crate) fn precise() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let Some(host) = crate::host::host() else {
            return false;
        };
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        let known = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut options).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
            )
        };
        known.is_ok() && options.EnhancedBarriersSupported.as_bool()
    })
}

#[cfg(windows)]
pub(crate) fn after(stages: u8) -> D3D12_GLOBAL_BARRIER {
    let mut before = 0;
    if stages & COMPUTE != 0 {
        before |= D3D12_BARRIER_SYNC_COMPUTE_SHADING.0;
    }
    if stages & DRAWS != 0 {
        before |= D3D12_BARRIER_SYNC_VERTEX_SHADING.0 | D3D12_BARRIER_SYNC_PIXEL_SHADING.0;
    }
    D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC(before),
        SyncAfter: D3D12_BARRIER_SYNC_ALL_SHADING,
        AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
    }
}

#[cfg(windows)]
pub(crate) const CLAMPED: D3D12_GLOBAL_BARRIER = D3D12_GLOBAL_BARRIER {
    SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
    SyncAfter: D3D12_BARRIER_SYNC_EXECUTE_INDIRECT,
    AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
    AccessAfter: D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT,
};

#[cfg(windows)]
pub(crate) unsafe fn record(list: &ID3D12GraphicsCommandList7, barrier: &D3D12_GLOBAL_BARRIER) {
    #[cfg(feature = "diagnostics")]
    let _sample = crate::host::rtstamps::sample(|| list, "port: named barrier");
    unsafe {
        list.Barrier(&[D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 {
                pGlobalBarriers: barrier,
            },
        }]);
    }
}

#[cfg(all(windows, feature = "diagnostics"))]
#[derive(Clone, Copy)]
pub(crate) enum Count {
    Groups,
    GroupsNothing,
    GroupsCompute,
    GroupsDraws,
    GroupsUnnamed,
    Syncs,
    ClampsAfterWait,
    ClampsAsRecorded,
    GroupsTextureScoped,
    TextureTransitions,
    TextureUavs,
    TextureFallbacks,
    BufferGlobals,
}

#[cfg(all(windows, feature = "diagnostics"))]
static COUNTS: [std::sync::atomic::AtomicU64; 13] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 13];

#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn count(what: Count) {
    COUNTS[what as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn add(what: Count, n: u64) {
    COUNTS[what as usize].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn count_groups(asked: Asked, precise: bool, has_texture_barriers: bool) {
    count(Count::Groups);
    if asked.stages() == 0 && asked.named() && has_texture_barriers {
        count(Count::GroupsTextureScoped);
        return;
    }
    count(match (precise && asked.named(), asked.stages()) {
        (false, _) => Count::GroupsUnnamed,
        (true, 0) => Count::GroupsNothing,
        (true, COMPUTE) => Count::GroupsCompute,
        (true, _) => Count::GroupsDraws,
    });
}

#[cfg(all(windows, feature = "diagnostics"))]
static SEEN: std::sync::Mutex<Option<std::collections::HashMap<(u32, Scope), u64>>> =
    std::sync::Mutex::new(None);

#[cfg(all(windows, feature = "diagnostics"))]
fn seen(kind: u32, scope: Scope) {
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_default();
    if seen.len() < 256 || seen.contains_key(&(kind, scope)) {
        *seen.entry((kind, scope)).or_default() += 1;
    }
}

#[cfg(all(windows, feature = "diagnostics"))]
pub(crate) fn line(frames: f64) {
    let c = COUNTS
        .each_ref()
        .map(|c| c.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames);
    if c.iter().all(|&v| v == 0.0) {
        return;
    }
    tracing::info!(
        "waits per frame (precise {}): {:.0} barrier group calls of the title ({:.0} wait for nothing, {:.0} for compute, {:.0} for draws too, {:.0} for every shader, {:.0} texture-scoped only), {:.0} pipeline syncs; clamp passes: {:.0} after a wait of their own, {:.0} as recorded",
        precise(),
        c[0],
        c[1],
        c[2],
        c[3],
        c[4],
        c[8],
        c[5],
        c[6],
        c[7]
    );
    if texture_barriers_on() || c[8..].iter().any(|&v| v > 0.0) {
        tracing::info!(
            "texture barriers per frame: {:.0} transitions, {:.0} resource UAVs, {:.0} fallbacks; {:.0} buffer global barriers",
            c[9],
            c[10],
            c[11],
            c[12]
        );
    }
    let mut seen: Vec<_> = SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default()
        .into_iter()
        .collect();
    seen.sort_by_key(|&(shape, count)| {
        (
            std::cmp::Reverse(count),
            shape.0,
            shape.1.sync_before,
            shape.1.access_before,
        )
    });
    let top: Vec<String> = seen
        .iter()
        .take(24)
        .map(|((kind, s), count)| {
            format!(
                "{:.1}x {}{:#x}/{:#x}>{:#x}/{:#x}={}",
                *count as f64 / frames,
                ["global ", "texture ", "buffer "]
                    .get(*kind as usize)
                    .copied()
                    .unwrap_or("? "),
                s.sync_before,
                s.access_before,
                s.sync_after,
                s.access_after,
                waited(*kind, *s)
            )
        })
        .collect();
    tracing::info!(
        "the title's barriers per frame, sync/access before>after=stages waited for: {}",
        top.join("; ")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYNC_COMPUTE: u32 = 0x80;
    const SYNC_PIXEL: u32 = 0x4;
    const SYNC_COPY: u32 = 0x200;
    const SYNC_ALL: u32 = 0x1;
    const SYNC_SPLIT: u32 = 0x8000_0000;
    const ACC_UNORDERED: u32 = 0x10;
    const ACC_SHADER_RESOURCE: u32 = 0x80;
    const ACC_COPY_SOURCE: u32 = 0x800;
    const ACC_NO_ACCESS: u32 = 0x8000_0000;
    const LAYOUT_COMMON: u32 = 0;
    const LAYOUT_GENERIC_READ: u32 = 1;
    const LAYOUT_RENDER_TARGET: u32 = 2;
    const LAYOUT_UNORDERED_ACCESS: u32 = 3;
    const LAYOUT_DEPTH_STENCIL_WRITE: u32 = 4;
    const LAYOUT_DEPTH_STENCIL_READ: u32 = 5;
    const LAYOUT_SHADER_RESOURCE: u32 = 6;
    const LAYOUT_COPY_SOURCE: u32 = 7;
    const LAYOUT_COPY_DEST: u32 = 8;
    const LAYOUT_UNDEFINED: u32 = u32::MAX;

    fn make_texture_raw(
        resource: u64,
        sync_before: u32,
        sync_after: u32,
        access_before: u32,
        access_after: u32,
        layout_before: u32,
        layout_after: u32,
    ) -> TextureRaw {
        TextureRaw {
            scope: Scope {
                sync_before,
                sync_after,
                access_before,
                access_after,
            },
            layout_before,
            layout_after,
            resource: resource as usize as *const core::ffi::c_void,
            subresources: [u32::MAX, 0, 0, 0, 0, 0],
            flags: 0,
            _pad: 0,
        }
    }

    #[test]
    fn plan_parses_texture_buffer_and_global_groups() {
        let tex_barriers = [
            // Non-noop UAV -> SRV texture transition: kept as TextureWait, no global barrier.
            make_texture_raw(
                0x1111_0000,
                SYNC_COMPUTE,
                SYNC_PIXEL,
                ACC_UNORDERED,
                ACC_SHADER_RESOURCE,
                LAYOUT_UNORDERED_ACCESS,
                LAYOUT_SHADER_RESOURCE,
            ),
            // No-op read -> read texture barrier: skipped completely.
            make_texture_raw(
                0x2222_0000,
                SYNC_PIXEL,
                SYNC_COMPUTE,
                ACC_SHADER_RESOURCE,
                ACC_COPY_SOURCE,
                LAYOUT_SHADER_RESOURCE,
                LAYOUT_COPY_SOURCE,
            ),
            // Null resource UAV -> UAV texture barrier: promoted to global.
            make_texture_raw(
                0,
                SYNC_COMPUTE,
                SYNC_COMPUTE,
                ACC_UNORDERED,
                ACC_UNORDERED,
                LAYOUT_UNORDERED_ACCESS,
                LAYOUT_UNORDERED_ACCESS,
            ),
        ];
        let buf_barriers = [
            BufferRaw {
                scope: Scope {
                    sync_before: SYNC_PIXEL,
                    sync_after: SYNC_COMPUTE,
                    access_before: ACC_UNORDERED,
                    access_after: ACC_SHADER_RESOURCE,
                },
                resource: 0x3333_0000usize as *const core::ffi::c_void,
                offset: 0,
                size: 4096,
            },
            // NO_ACCESS before: no-op buffer barrier.
            BufferRaw {
                scope: Scope {
                    sync_before: SYNC_COMPUTE,
                    sync_after: SYNC_PIXEL,
                    access_before: ACC_NO_ACCESS,
                    access_after: ACC_SHADER_RESOURCE,
                },
                resource: 0x4444_0000usize as *const core::ffi::c_void,
                offset: 0,
                size: 1024,
            },
        ];

        let groups_tex_only = [Group {
            kind: TEXTURE,
            count: 2,
            barriers: tex_barriers.as_ptr().cast(),
        }];
        let plan = unsafe { Plan::of(1, groups_tex_only.as_ptr().cast()) };
        assert_eq!(plan.global, Asked::NONE);
        assert!(plan.global.is_none());
        assert_eq!(plan.all_stages, COMPUTE);
        assert_eq!(plan.buffer_count, 0);
        assert_eq!(plan.textures.len(), 1);
        assert_eq!(plan.textures[0].resource, 0x1111_0000);
        assert_eq!(plan.textures[0].before_state(), Some(0x8));
        assert_eq!(plan.textures[0].after_state(), Some(0xC0));

        // Mixed group with texture + buffer + null-resource texture barrier.
        let mixed_groups = [
            Group {
                kind: TEXTURE,
                count: tex_barriers.len() as u32,
                barriers: tex_barriers.as_ptr().cast(),
            },
            Group {
                kind: BUFFER,
                count: buf_barriers.len() as u32,
                barriers: buf_barriers.as_ptr().cast(),
            },
        ];
        let mixed = unsafe { Plan::of(2, mixed_groups.as_ptr().cast()) };
        assert_eq!(mixed.textures.len(), 1);
        assert_eq!(mixed.buffer_count, 1);
        assert_eq!(mixed.global.stages(), COMPUTE | DRAWS);
        assert_eq!(mixed.all_stages, COMPUTE | DRAWS);

        // Malformed pointers/counts safely fall back to Asked::ALL.
        let null_plan = unsafe { Plan::of(1, core::ptr::null()) };
        assert_eq!(null_plan.global, Asked::ALL);
        assert!(null_plan.textures.is_empty());
        let bad_kind = [Group {
            kind: 99,
            count: 0,
            barriers: core::ptr::null(),
        }];
        let bad_plan = unsafe { Plan::of(1, bad_kind.as_ptr().cast()) };
        assert_eq!(bad_plan.global, Asked::ALL);
    }

    #[test]
    fn plan_rejects_ineligible_texture_barriers_into_global_asked() {
        let mut subresource = make_texture_raw(
            0x1111_0000,
            SYNC_COMPUTE,
            SYNC_PIXEL,
            ACC_UNORDERED,
            ACC_SHADER_RESOURCE,
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_SHADER_RESOURCE,
        );
        subresource.subresources = [0, 1, 0, 0, 0, 0];

        let mut discard = make_texture_raw(
            0x1111_0000,
            SYNC_COMPUTE,
            SYNC_PIXEL,
            ACC_UNORDERED,
            ACC_SHADER_RESOURCE,
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_SHADER_RESOURCE,
        );
        discard.flags = 1;

        let split_before = make_texture_raw(
            0x1111_0000,
            SYNC_COMPUTE | SYNC_SPLIT,
            SYNC_PIXEL,
            ACC_UNORDERED,
            ACC_SHADER_RESOURCE,
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_SHADER_RESOURCE,
        );
        let split_after_none = make_texture_raw(
            0x1111_0000,
            SYNC_COMPUTE,
            0,
            ACC_UNORDERED,
            ACC_SHADER_RESOURCE,
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_SHADER_RESOURCE,
        );
        let unsupported_after_sync = make_texture_raw(
            0x1111_0000,
            SYNC_COMPUTE,
            SYNC_COPY,
            ACC_UNORDERED,
            ACC_SHADER_RESOURCE,
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_SHADER_RESOURCE,
        );
        let unnamed_before = make_texture_raw(
            0x1111_0000,
            SYNC_ALL,
            SYNC_PIXEL,
            ACC_UNORDERED,
            ACC_SHADER_RESOURCE,
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_SHADER_RESOURCE,
        );
        let ambiguous_access = make_texture_raw(
            0x1111_0000,
            SYNC_COMPUTE,
            SYNC_PIXEL,
            ACC_UNORDERED | ACC_SHADER_RESOURCE,
            ACC_SHADER_RESOURCE,
            LAYOUT_UNORDERED_ACCESS,
            LAYOUT_SHADER_RESOURCE,
        );
        let undefined_layout = make_texture_raw(
            0x1111_0000,
            SYNC_COMPUTE,
            SYNC_PIXEL,
            ACC_UNORDERED,
            ACC_SHADER_RESOURCE,
            LAYOUT_UNDEFINED,
            LAYOUT_SHADER_RESOURCE,
        );
        let unsupported_layout = make_texture_raw(
            0x1111_0000,
            SYNC_COMPUTE,
            SYNC_PIXEL,
            ACC_UNORDERED,
            ACC_SHADER_RESOURCE,
            LAYOUT_COMMON,
            LAYOUT_GENERIC_READ,
        );

        let rejected = [
            subresource,
            discard,
            split_before,
            split_after_none,
            unsupported_after_sync,
            unnamed_before,
            ambiguous_access,
            undefined_layout,
            unsupported_layout,
        ];
        for (i, raw) in rejected.iter().enumerate() {
            let expected_asked = unsafe {
                let g = [Group {
                    kind: TEXTURE,
                    count: 1,
                    barriers: (raw as *const TextureRaw).cast(),
                }];
                Asked::of(1, g.as_ptr().cast())
            };
            let g = [Group {
                kind: TEXTURE,
                count: 1,
                barriers: (raw as *const TextureRaw).cast(),
            }];
            let plan = unsafe { Plan::of(1, g.as_ptr().cast()) };
            assert!(plan.textures.is_empty(), "case {i} must be rejected");
            assert_eq!(
                plan.global, expected_asked,
                "case {i} must merge into Asked"
            );
        }
    }

    #[test]
    fn barrier_state_whitelist_requires_matching_supported_pairs() {
        assert_eq!(
            barrier_state(LAYOUT_UNORDERED_ACCESS, ACC_UNORDERED),
            Some(0x8)
        );
        assert_eq!(barrier_state(20, ACC_UNORDERED), Some(0x8));
        assert_eq!(barrier_state(26, ACC_UNORDERED), Some(0x8));
        assert_eq!(
            barrier_state(LAYOUT_SHADER_RESOURCE, ACC_SHADER_RESOURCE),
            Some(0xC0)
        );
        assert_eq!(barrier_state(21, ACC_SHADER_RESOURCE), Some(0xC0));
        assert_eq!(barrier_state(27, ACC_SHADER_RESOURCE), Some(0xC0));

        // Unsupported layouts, mismatched pairs, and ambiguous/no-access masks return None.
        assert_eq!(barrier_state(LAYOUT_RENDER_TARGET, ACC_NO_ACCESS), None);
        assert_eq!(
            barrier_state(LAYOUT_DEPTH_STENCIL_WRITE, ACC_NO_ACCESS),
            None
        );
        assert_eq!(
            barrier_state(LAYOUT_DEPTH_STENCIL_READ, ACC_NO_ACCESS),
            None
        );
        assert_eq!(barrier_state(LAYOUT_COPY_SOURCE, ACC_COPY_SOURCE), None);
        assert_eq!(barrier_state(LAYOUT_COPY_DEST, ACC_NO_ACCESS), None);
        assert_eq!(
            barrier_state(LAYOUT_GENERIC_READ, ACC_SHADER_RESOURCE),
            None
        );
        assert_eq!(barrier_state(LAYOUT_COMMON, ACC_UNORDERED), None);
        assert_eq!(barrier_state(LAYOUT_UNDEFINED, ACC_SHADER_RESOURCE), None);
        assert_eq!(barrier_state(LAYOUT_UNDEFINED, ACC_NO_ACCESS), None);
        assert_eq!(barrier_state(LAYOUT_COMMON, 0), None);
        assert_eq!(
            barrier_state(LAYOUT_UNORDERED_ACCESS, ACC_SHADER_RESOURCE),
            None
        );
        assert_eq!(barrier_state(LAYOUT_SHADER_RESOURCE, ACC_UNORDERED), None);
        assert_eq!(
            barrier_state(LAYOUT_UNORDERED_ACCESS, ACC_UNORDERED | ACC_SHADER_RESOURCE),
            None
        );
        assert_eq!(barrier_state(999, ACC_UNORDERED), None);
    }

    #[test]
    fn classify_normal_texture_handles_transitions_uavs_and_non_uav_fallback() {
        const ALLOW_UAV: u32 = 0x4;
        const DEPTH_ONLY: u32 = 0x2;
        assert_eq!(
            classify_normal_texture(ALLOW_UAV, 0x8, 0xC0),
            TextureAction::Transition(0x8, 0xC0)
        );
        assert_eq!(
            classify_normal_texture(ALLOW_UAV, 0x8, 0x8),
            TextureAction::Uav
        );
        // Non-UAV texture with before == after must not emit an illegal UAV barrier.
        assert_eq!(
            classify_normal_texture(DEPTH_ONLY, 0x8, 0x8),
            TextureAction::FallbackGlobal
        );
        // Non-whitelisted pairs fall back.
        assert_eq!(
            classify_normal_texture(ALLOW_UAV, 0xC0, 0x8),
            TextureAction::FallbackGlobal
        );
        assert_eq!(
            classify_normal_texture(ALLOW_UAV, 0x4, 0x4),
            TextureAction::FallbackGlobal
        );
        assert_eq!(
            classify_normal_texture(ALLOW_UAV, 0, 0),
            TextureAction::FallbackGlobal
        );
    }

    #[test]
    fn texture_wait_asked_and_merge_preserve_stage_and_unnamed_bits() {
        let tw = TextureWait {
            resource: 0x5555_0000,
            sync_before: SYNC_COMPUTE,
            sync_after: SYNC_PIXEL,
            access_before: ACC_UNORDERED,
            access_after: ACC_SHADER_RESOURCE,
            layout_before: LAYOUT_UNORDERED_ACCESS,
            layout_after: LAYOUT_SHADER_RESOURCE,
        };
        assert_eq!(tw.asked().stages(), COMPUTE);
        assert!(tw.asked().named());
        let merged = Asked::NONE.merge(tw.asked());
        assert_eq!(merged.stages(), COMPUTE);
        assert!(Asked::from_word(merged.word()).named());
        // Unknown sync_before bit promotes to UNNAMED (all shaders).
        let broad = TextureWait {
            sync_before: 1 << 30,
            ..tw
        };
        assert!(!broad.asked().named());
        assert_eq!(broad.asked(), Asked::ALL);
    }

    #[test]
    #[ignore = "microbenchmark: rustc --edition 2024 --test -O waits.rs && /tmp/waits_rel --ignored --nocapture"]
    fn bench_plan_parse_1000_groups() {
        let mut raws = Vec::with_capacity(1000);
        for i in 0..1000u64 {
            raws.push(make_texture_raw(
                0x1000_0000 + i * 64,
                SYNC_COMPUTE,
                SYNC_PIXEL,
                ACC_UNORDERED,
                if i.is_multiple_of(2) {
                    ACC_SHADER_RESOURCE
                } else {
                    ACC_UNORDERED
                },
                LAYOUT_UNORDERED_ACCESS,
                if i.is_multiple_of(2) {
                    LAYOUT_SHADER_RESOURCE
                } else {
                    LAYOUT_UNORDERED_ACCESS
                },
            ));
        }
        let groups: Vec<Group> = raws
            .chunks(1)
            .map(|c| Group {
                kind: TEXTURE,
                count: 1,
                barriers: c.as_ptr().cast(),
            })
            .collect();
        let start = std::time::Instant::now();
        let mut total = 0usize;
        for _ in 0..1000 {
            let plan = unsafe { Plan::of(groups.len() as u32, groups.as_ptr().cast()) };
            total += plan.textures.len();
            std::hint::black_box(plan);
        }
        let elapsed = start.elapsed() / 1000;
        println!("Plan::of(1000 texture groups): {elapsed:?}, total={total}");
    }
}
