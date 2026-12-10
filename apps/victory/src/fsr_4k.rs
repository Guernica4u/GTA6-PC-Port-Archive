//! SDR profiles for the title's PC FidelityFX dispatch: at the Series X
//! 4K output, and on Series S at the output size the run writes
//! (`run.rs`, `series_s_output`).
use anyhow::{Context, Result, ensure};
use victory_loader::PreparedImage;

use crate::Console;

const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SDR_MODE: u32 = 0x0615_c100;
const STOCK_SDR_MODE: [u8; 16] = [0, 15, 0, 0, 112, 8, 0, 0, 60, 0, 0, 0, 1, 0, 0, 0];

/// The pool the title makes its scene's render targets in at start, one
/// entry of its memory layout table (`.rdata` +0x6186250: a row per
/// console, a total and nine pool sizes in bytes; +0x1e1ced0 copies the
/// console's row, +0x1e1cf60 reserves the pool). Its size is fixed for the
/// console's own scene, so a larger scene fails the title's allocation
/// check (`int3` at +0x2219650) before the first frame.
struct RenderPool {
    at: u32,
    stock_mb: u64,
    stock_scene: [u32; 2],
}

const SERIES_X_POOL: RenderPool = RenderPool {
    at: 0x0618_62b8,
    stock_mb: 2199,
    stock_scene: [2560, 1440],
};
const SERIES_S_POOL: RenderPool = RenderPool {
    at: 0x0618_6268,
    stock_mb: 1277,
    stock_scene: [1280, 720],
};
/// The largest pool the title's allocator can use: its block records keep
/// offset and size in 32 bits, with 0xFFFFFFFF for a failure (+0x221a620,
/// +0x10ca6d0). With a 4948 MiB pool its 4215 MiB free block read as
/// 119 MiB, and a 500 MiB request failed the check with 733 MiB in use.
const MAX_RENDER_POOL_MB: u64 = 4095;
// Below 4 GiB, in whole blocks of the allocator's 128 KiB.
const _: () = assert!(
    MAX_RENDER_POOL_MB << 20 < 1 << 32 && (MAX_RENDER_POOL_MB << 20).is_multiple_of(0x2_0000)
);

fn render_pool(console: Console) -> &'static RenderPool {
    match console {
        Console::SeriesX => &SERIES_X_POOL,
        Console::SeriesS => &SERIES_S_POOL,
    }
}

fn console_name(console: Console) -> &'static str {
    match console {
        Console::SeriesX => "Series X",
        Console::SeriesS => "Series S",
    }
}

/// `stock` in proportion to the pixels of `scene` against the console's own
/// scene, rounded up. `None` when the scene is no larger than the console's
/// own, which the stock sizes already hold.
fn scaled(stock: u64, console: Console, scene: [u32; 2]) -> Option<u64> {
    let [w, h] = render_pool(console).stock_scene;
    let pixels = u64::from(scene[0]) * u64::from(scene[1]);
    let stock_pixels = u64::from(w) * u64::from(h);
    (pixels > stock_pixels).then(|| (stock * pixels).div_ceil(stock_pixels))
}

/// The render-target pool, in MiB, a scene of `scene` would want.
fn wanted_pool_mb(console: Console, scene: [u32; 2]) -> Option<u64> {
    scaled(render_pool(console).stock_mb, console, scene)
}

/// [`wanted_pool_mb`], at most [`MAX_RENDER_POOL_MB`].
pub(super) fn render_pool_mb(console: Console, scene: [u32; 2]) -> Option<u64> {
    wanted_pool_mb(console, scene).map(|mb| mb.min(MAX_RENDER_POOL_MB))
}

/// `VICTORY_RENDER_POOL_MB`: whole MiB from the stock size to
/// [`MAX_RENDER_POOL_MB`].
fn parse_render_pool_mb(text: &str, stock_mb: u64) -> Option<u64> {
    let mb = text.trim().parse::<u64>().ok()?;
    (stock_mb..=MAX_RENDER_POOL_MB).contains(&mb).then_some(mb)
}

/// The render-target pool this start gives the title: `VICTORY_RENDER_POOL_MB`
/// if set, else the size for `scene`. `None` keeps the stock size.
pub(super) fn render_pool_for(console: Console, scene: [u32; 2]) -> Option<u64> {
    let stock_mb = render_pool(console).stock_mb;
    match std::env::var("VICTORY_RENDER_POOL_MB") {
        Ok(text) if !text.trim().is_empty() => match parse_render_pool_mb(&text, stock_mb) {
            Some(mb) => return (mb != stock_mb).then_some(mb),
            None => tracing::warn!(
                value = %text,
                stock_mb,
                max_mb = MAX_RENDER_POOL_MB,
                "VICTORY_RENDER_POOL_MB: expected whole MiB from the stock size to the maximum; ignored"
            ),
        },
        _ => {}
    }
    if let Some(wanted) = wanted_pool_mb(console, scene)
        && wanted > MAX_RENDER_POOL_MB
    {
        tracing::warn!(
            wanted_mb = wanted,
            max_mb = MAX_RENDER_POOL_MB,
            scene = ?scene,
            "The scene would want a larger render-target pool than the title's allocator can address; it gets the most it can"
        );
    }
    render_pool_mb(console, scene)
}

/// Sets the title's render-target pool to `mb` MiB.
pub(super) fn grow_render_pool(image: &mut PreparedImage, console: Console, mb: u64) -> Result<()> {
    let pool = render_pool(console);
    ensure!(
        *field::<8>(image, pool.at)? == (pool.stock_mb << 20).to_le_bytes(),
        "Unexpected {} render-target pool size",
        console_name(console)
    );
    *field::<8>(image, pool.at)? = (mb << 20).to_le_bytes();
    tracing::info!(
        console = console_name(console),
        stock_mb = pool.stock_mb,
        mb,
        "Sized the title's render-target pool for the scene"
    );
    Ok(())
}

/// The physical pages the title places each frame's render targets in,
/// group by group over the same pages: +0x2473e20 checks a group's size
/// against their count (`int3` at +0x2473e88). The count is an immediate of
/// +0x1d488a0, in 64 KiB pages; +0x5eb2780 allocates them with
/// `XMemAllocatePhysicalPages` into a page-number array at +0x75eaee0 with
/// room for [`ALIAS_ARRAY_PAGES`] (the next object starts 0x20000 bytes
/// on). Native at 4K asked for a 1293 MiB group against the stock 710.
struct AliasPool {
    count_at: u32,
    stock_pages: u32,
}

const SERIES_X_ALIAS: AliasPool = AliasPool {
    count_at: 0x01d4_88b2,
    stock_pages: 0x2c60,
};
const SERIES_S_ALIAS: AliasPool = AliasPool {
    count_at: 0x01d4_88ad,
    stock_pages: 0x1290,
};
const ALIAS_ARRAY: u32 = 0x075e_aee0;
const ALIAS_ARRAY_PAGES: u32 = 0x4000;
/// The displacements of the four `lea` instructions that take the array's
/// address, its only references.
const ALIAS_ARRAY_LEAS: [u32; 4] = [0x0247_3fa4, 0x0247_407c, 0x0247_40ef, 0x05eb_2790];
/// +0x1d488a0 turns the count into bytes in 32 bits.
const MAX_ALIAS_PAGES: u32 = 0xfff0;

fn alias_pool(console: Console) -> &'static AliasPool {
    match console {
        Console::SeriesX => &SERIES_X_ALIAS,
        Console::SeriesS => &SERIES_S_ALIAS,
    }
}

/// The aliasing pages for a scene of `scene`; `None` keeps the stock count.
pub(super) fn alias_pages(console: Console, scene: [u32; 2]) -> Option<u32> {
    scaled(u64::from(alias_pool(console).stock_pages), console, scene)
        .map(|pages| pages.min(u64::from(MAX_ALIAS_PAGES)) as u32)
}

/// Gives the title `pages` aliasing pages, with a page-number array of its
/// own past the image's sections when the title's holds too few.
pub(super) fn grow_alias_pool(
    image: &mut PreparedImage,
    console: Console,
    pages: u32,
) -> Result<()> {
    let pool = alias_pool(console);
    ensure!(
        *field::<4>(image, pool.count_at)? == pool.stock_pages.to_le_bytes(),
        "Unexpected {} aliasing page count",
        console_name(console)
    );
    for at in ALIAS_ARRAY_LEAS {
        ensure!(
            lea_target(image, at)? == ALIAS_ARRAY,
            "Unexpected aliasing page array reference at {at:#x}"
        );
    }
    let array = if pages > ALIAS_ARRAY_PAGES {
        let array = add_zeroed_section(image, *b".vpages\0", pages * 8)?;
        for at in ALIAS_ARRAY_LEAS {
            *field::<4>(image, at)? = (array.wrapping_sub(at + 4) as i32).to_le_bytes();
        }
        array
    } else {
        ALIAS_ARRAY
    };
    *field::<4>(image, pool.count_at)? = pages.to_le_bytes();
    tracing::info!(
        console = console_name(console),
        stock_mb = pool.stock_pages >> 4,
        mb = pages >> 4,
        array = format_args!("{array:#x}"),
        "Sized the title's aliasing render-target pages for the scene"
    );
    Ok(())
}

/// Where the RIP-relative operand whose displacement is at `at` points
/// (the displacement ends the instruction).
fn lea_target(image: &mut PreparedImage, at: u32) -> Result<u32> {
    let displacement = i32::from_le_bytes(*field::<4>(image, at)?);
    Ok((at + 4).wrapping_add_signed(displacement))
}

/// Appends a zero-filled, writable section of `size` bytes to the image's
/// headers (the loader maps it, the file holds none of it); its RVA.
fn add_zeroed_section(image: &mut PreparedImage, name: [u8; 8], size: u32) -> Result<u32> {
    let bytes = &mut image.bytes;
    let u16_at = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]);
    let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let pe = u32_at(bytes, 0x3c) as usize;
    ensure!(bytes.get(pe..pe + 4) == Some(b"PE\0\0"), "No PE header");
    let count = u16_at(bytes, pe + 6);
    let optional = pe + 24;
    ensure!(u16_at(bytes, optional) == 0x20b, "Not a PE32+ image");
    let section_alignment = u32_at(bytes, optional + 32);
    let size_of_image = u32_at(bytes, optional + 56);
    let size_of_headers = u32_at(bytes, optional + 60) as usize;
    let header = optional + usize::from(u16_at(bytes, pe + 20)) + 40 * usize::from(count);
    ensure!(
        header + 40 <= size_of_headers && bytes[header..header + 40].iter().all(|&b| b == 0),
        "No room for another section header"
    );
    ensure!(
        size_of_image.is_multiple_of(section_alignment),
        "Unaligned image size"
    );
    let rva = size_of_image;
    let mut section = [0u8; 40];
    section[..8].copy_from_slice(&name);
    section[8..12].copy_from_slice(&size.to_le_bytes());
    section[12..16].copy_from_slice(&rva.to_le_bytes());
    // Uninitialized data, readable and writable.
    section[36..40].copy_from_slice(&0xc000_0080u32.to_le_bytes());
    bytes[header..header + 40].copy_from_slice(&section);
    bytes[pe + 6..pe + 8].copy_from_slice(&(count + 1).to_le_bytes());
    let end = rva + size.next_multiple_of(section_alignment);
    bytes[optional + 56..optional + 60].copy_from_slice(&end.to_le_bytes());
    Ok(rva)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FsrPreset {
    Native,
    /// 1/1.3 of the output: between Native and Quality, for cards that native
    /// fills (a 16 GB card in a long session at 4K).
    UltraQuality,
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}

impl FsrPreset {
    pub(super) fn requested() -> Result<Option<Self>> {
        match std::env::var("VICTORY_FSR_4K") {
            Err(std::env::VarError::NotPresent) => Ok(None),
            Ok(name) if name == "0" => Ok(None),
            Ok(name) => Self::from_name(&name.trim().to_ascii_lowercase())
                .map(Some)
                .with_context(|| {
                    format!(
                        "VICTORY_FSR_4K={name}: expected native, ultra-quality, quality, balanced, performance, ultra-performance or 0"
                    )
                }),
            Err(error) => Err(error.into()),
        }
    }

    /// The profile the overlay's menu chose for the next start
    /// (`fsr_profile`); `None` for off or nothing chosen.
    pub(super) fn saved() -> Option<Self> {
        let name = victory_hle::modules::fidelityfx::saved_setting("fsr_profile")?;
        Self::from_name(&name.trim().to_ascii_lowercase())
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "native" | "nativeaa" | "native_aa" => Some(Self::Native),
            "ultra-quality" | "ultra_quality" | "ultraquality" => Some(Self::UltraQuality),
            "quality" => Some(Self::Quality),
            "balanced" => Some(Self::Balanced),
            "performance" => Some(Self::Performance),
            "ultra-performance" | "ultra_performance" | "ultraperformance" => {
                Some(Self::UltraPerformance)
            }
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::UltraQuality => "ultra-quality",
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::UltraPerformance => "ultra-performance",
        }
    }

    // AMD SDK FFX_UPSCALE_QUALITY_MODE values and ratios. The SDK has no
    // ultra quality mode: that preset records Quality's, and the scene's size
    // comes from its own scale (`render_scale`), which the render-resolution
    // query is answered with (`fidelityfx::use_render_scale`).
    pub(super) fn mode(self) -> u8 {
        match self {
            Self::Native => 0,
            Self::UltraQuality | Self::Quality => 1,
            Self::Balanced => 2,
            Self::Performance => 3,
            Self::UltraPerformance => 4,
        }
    }

    pub(super) fn render_scale(self) -> f32 {
        match self {
            Self::Native => 1.0,
            Self::UltraQuality => 1.0 / 1.3,
            Self::Quality => 2.0 / 3.0,
            Self::Balanced => 1.0 / 1.7,
            Self::Performance => 0.5,
            Self::UltraPerformance => 1.0 / 3.0,
        }
    }

    /// The size the scene is drawn at for an output of `output`: the
    /// title's own arithmetic (single precision, cut off).
    pub(super) fn render_size_for(self, output: [u32; 2]) -> [u32; 2] {
        output.map(|size| (size as f32 * self.render_scale()) as u32)
    }

    #[cfg(test)]
    pub(super) fn render_size(self) -> [u32; 2] {
        self.render_size_for([3840, 2160])
    }
}

pub(super) fn prepare_fsr_4k(image: &mut PreparedImage, preset: FsrPreset) -> Result<()> {
    ensure!(
        image.original_hash.to_hex().as_str() == RETAIL_BUILD,
        "FSR at 4K is unavailable for this retail game build"
    );
    ensure!(
        *field::<16>(image, SDR_MODE)? == STOCK_SDR_MODE,
        "Unexpected Series X SDR mode"
    );
    ensure!(
        *field::<4>(image, 0x0615_d95c)? == (2.0f32 / 3.0).to_le_bytes(),
        "Unexpected Series X FSR scene scale"
    );
    ensure!(
        *field::<8>(image, 0x007e_9421)? == [0xb8, 6, 0, 0, 0, 0x0f, 0x45, 0xc1],
        "Unexpected Series X temporal renderer selection"
    );
    ensure!(
        *field::<14>(image, 0x028e_f69a)?
            == [
                0x0f, 0xb6, 0xc0, 0x41, 0x89, 0x86, 0x90, 0, 0, 0, 0x84, 0xc0, 0x75, 0x0a
            ],
        "Unexpected Series X FSR render size selection"
    );
    const NATIVE_LOAD: u32 = 0x028e_f6a8;
    const QUALITY_LOAD: u32 = 0x028e_f6b2;
    if preset != FsrPreset::Quality {
        ensure!(
            *field::<10>(image, NATIVE_LOAD)?
                == [0xc5, 0xfa, 0x10, 0x05, 0x28, 0x78, 0x6d, 0x03, 0xeb, 0x08]
                && *field::<8>(image, QUALITY_LOAD)?
                    == [0xc5, 0xfa, 0x10, 0x05, 0xa2, 0xe2, 0x86, 0x03],
            "Unexpected Series X FSR scale instructions"
        );
    }
    // The original selector has already run its capability check. An
    // explicit FSR session uses renderer 7 every time it queries this.
    *field::<8>(image, 0x007e_9421)? = [0xb8, 7, 0, 0, 0, 0x90, 0x90, 0x90];
    // Record the SDK mode and jump to the scaled-scene branch.
    *field::<14>(image, 0x028e_f69a)? = [
        0xb8,
        preset.mode(),
        0,
        0,
        0,
        0x41,
        0x89,
        0x86,
        0x90,
        0,
        0,
        0,
        0xeb,
        0x0a,
    ];
    if preset != FsrPreset::Quality {
        // The jump makes the native-scale instruction unreachable. Reuse
        // its RIP operand bytes for a private literal, leaving the constants
        // used by other passes unchanged.
        let local_scale = NATIVE_LOAD + 4;
        *field::<4>(image, local_scale)? = preset.render_scale().to_le_bytes();
        let displacement = local_scale as i32 - (QUALITY_LOAD as i32 + 8);
        *field::<4>(image, QUALITY_LOAD + 4)? = displacement.to_le_bytes();
    }
    // (The sizes are said by the caller, which knows the console mode.)
    tracing::info!(
        renderer = 7,
        preset = preset.name(),
        quality = preset.mode(),
        scale = preset.render_scale(),
        "Selected the PC FSR renderer and profile in the title's image"
    );
    Ok(())
}

fn field<const N: usize>(image: &mut PreparedImage, rva: u32) -> Result<&mut [u8; N]> {
    let offset = image
        .info
        .rva_to_file_offset(rva)
        .context("Display profile field missing")? as usize;
    image
        .bytes
        .get_mut(offset..offset + N)
        .context("Incomplete display profile field")?
        .try_into()
        .context("Invalid display profile field length")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_sizes_follow_the_output_size() {
        assert_eq!(FsrPreset::from_name("native"), Some(FsrPreset::Native));
        assert_eq!(FsrPreset::Native.mode(), 0);
        for (output, quality, balanced, performance) in [
            ([3840, 2160], [2560, 1440], [2258, 1270], [1920, 1080]),
            ([2560, 1440], [1706, 960], [1505, 847], [1280, 720]),
            ([1920, 1080], [1280, 720], [1129, 635], [960, 540]),
        ] {
            assert_eq!(FsrPreset::Native.render_size_for(output), output);
            assert_eq!(FsrPreset::Quality.render_size_for(output), quality);
            assert_eq!(FsrPreset::Balanced.render_size_for(output), balanced);
            assert_eq!(FsrPreset::Performance.render_size_for(output), performance);
        }
        // Ultra quality: 1/1.3 of the output, recorded as the SDK's quality mode.
        assert_eq!(
            FsrPreset::from_name("ultra-quality"),
            Some(FsrPreset::UltraQuality)
        );
        assert_eq!(FsrPreset::UltraQuality.name(), "ultra-quality");
        assert_eq!(FsrPreset::UltraQuality.mode(), 1);
        assert_eq!(
            FsrPreset::UltraQuality.render_size_for([3840, 2160]),
            [2953, 1661]
        );
        assert_eq!(
            FsrPreset::UltraQuality.render_size_for([2560, 1440]),
            [1969, 1107]
        );
    }

    #[test]
    fn render_pool_follows_the_scene_pixels() {
        let x = Console::SeriesX;
        let s = Console::SeriesS;
        // The consoles' own scenes and smaller ones keep the stock pool.
        assert_eq!(render_pool_mb(x, FsrPreset::Quality.render_size()), None);
        assert_eq!(
            render_pool_mb(x, FsrPreset::Performance.render_size()),
            None
        );
        assert_eq!(render_pool_mb(s, [1280, 720]), None);
        // Native at 4K: 2.25 times the pixels would want 4948 MiB, past what
        // the title's 32-bit offsets reach.
        assert_eq!(
            wanted_pool_mb(x, FsrPreset::Native.render_size()),
            Some(4948)
        );
        assert_eq!(
            render_pool_mb(x, FsrPreset::Native.render_size()),
            Some(4095)
        );
        assert_eq!(render_pool_mb(s, [3840, 2160]), Some(4095));
        // Quality at 5120x2160 draws 3413x1440.
        let wide = FsrPreset::Quality.render_size_for([5120, 2160]);
        assert_eq!(wide, [3413, 1440]);
        assert_eq!(
            render_pool_mb(x, wide),
            Some((2199u64 * 3413 * 1440).div_ceil(2560 * 1440))
        );
        // Series S native at 1920x1080.
        assert_eq!(render_pool_mb(s, [1920, 1080]), Some(2874));
        // Ultra quality at 4K: 1.33 times Quality's pixels, under the ceiling.
        assert_eq!(
            render_pool_mb(x, FsrPreset::UltraQuality.render_size()),
            Some((2199u64 * 2953 * 1661).div_ceil(2560 * 1440))
        );
    }

    #[test]
    fn render_pool_override_is_whole_mib_from_stock_to_the_maximum() {
        assert_eq!(parse_render_pool_mb("3072", 2199), Some(3072));
        assert_eq!(parse_render_pool_mb(" 3584 ", 2199), Some(3584));
        assert_eq!(parse_render_pool_mb("2199", 2199), Some(2199));
        assert_eq!(parse_render_pool_mb("4095", 2199), Some(4095));
        assert_eq!(parse_render_pool_mb("2198", 2199), None);
        assert_eq!(parse_render_pool_mb("4096", 2199), None);
        assert_eq!(parse_render_pool_mb("4948", 2199), None);
        assert_eq!(parse_render_pool_mb("4.5", 2199), None);
        assert_eq!(parse_render_pool_mb("big", 2199), None);
    }

    #[test]
    fn fsr_presets_leave_the_stock_scanout_and_settings_viewport() {
        let Some(path) = std::env::var_os("VICTORY_DISPLAY_PROFILE_TEST_IMAGE") else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        for (preset, size) in [
            (FsrPreset::Native, [3840, 2160]),
            (FsrPreset::UltraQuality, [2953, 1661]),
            (FsrPreset::Quality, [2560, 1440]),
            (FsrPreset::Balanced, [2258, 1270]),
            (FsrPreset::Performance, [1920, 1080]),
            (FsrPreset::UltraPerformance, [1280, 720]),
        ] {
            let mut image = victory_loader::prepare(&bytes).unwrap();
            let scanout = *field::<5>(&mut image, 0x0247_ad4a).unwrap();
            let settings = *field::<8>(&mut image, 0x0580_48d4).unwrap();
            prepare_fsr_4k(&mut image, preset).unwrap();
            assert_eq!(*field::<16>(&mut image, SDR_MODE).unwrap(), STOCK_SDR_MODE);
            assert_eq!(*field::<5>(&mut image, 0x0247_ad4a).unwrap(), scanout);
            assert_eq!(*field::<8>(&mut image, 0x0580_48d4).unwrap(), settings);
            assert_eq!(
                *field::<4>(&mut image, 0x007e_9422).unwrap(),
                7u32.to_le_bytes()
            );
            assert_eq!(
                *field::<4>(&mut image, 0x028e_f69b).unwrap(),
                u32::from(preset.mode()).to_le_bytes()
            );
            assert_eq!(preset.render_size(), size);
            let disp = i32::from_le_bytes(*field::<4>(&mut image, 0x028e_f6b6).unwrap());
            let reference = 0x028e_f6ba_u32.wrapping_add_signed(disp);
            let scale = f32::from_le_bytes(*field::<4>(&mut image, reference).unwrap());
            assert_eq!([3840.0, 2160.0].map(|w| (w * scale) as u32), size);
            // Only the scenes larger than the console's get a larger pool,
            // and the other console's entry is left alone.
            for (console, other) in [
                (Console::SeriesX, Console::SeriesS),
                (Console::SeriesS, Console::SeriesX),
            ] {
                let mut image = image.clone();
                let pool = render_pool(console);
                let other = render_pool(other);
                assert_eq!(
                    *field::<8>(&mut image, pool.at).unwrap(),
                    (pool.stock_mb << 20).to_le_bytes()
                );
                let stock_other = *field::<8>(&mut image, other.at).unwrap();
                let mb = render_pool_mb(console, size);
                if let Some(mb) = mb {
                    grow_render_pool(&mut image, console, mb).unwrap();
                }
                assert_eq!(
                    *field::<8>(&mut image, pool.at).unwrap(),
                    (mb.unwrap_or(pool.stock_mb) << 20).to_le_bytes()
                );
                assert_eq!(*field::<8>(&mut image, other.at).unwrap(), stock_other);
                if let Some(mb) = mb {
                    assert!(grow_render_pool(&mut image, console, mb).is_err());
                }
                aliasing_pages_fit_the_scene(&image, console, size);
            }
        }
    }

    /// `grow_alias_pool` on a copy of `image`: the count, the array the four
    /// `lea`s take, and a PE that still parses, with the new section last.
    fn aliasing_pages_fit_the_scene(image: &PreparedImage, console: Console, scene: [u32; 2]) {
        let mut image = image.clone();
        let pool = alias_pool(console);
        let sections = victory_pe::ImageInfo::parse(&image.bytes)
            .unwrap()
            .sections
            .len();
        let Some(pages) = alias_pages(console, scene) else {
            return;
        };
        grow_alias_pool(&mut image, console, pages).unwrap();
        assert_eq!(
            *field::<4>(&mut image, pool.count_at).unwrap(),
            pages.to_le_bytes()
        );
        let parsed = victory_pe::ImageInfo::parse(&image.bytes).unwrap();
        let targets = ALIAS_ARRAY_LEAS.map(|at| lea_target(&mut image, at).unwrap());
        if pages > ALIAS_ARRAY_PAGES {
            assert_eq!(parsed.sections.len(), sections + 1);
            let added = parsed.sections.last().unwrap();
            assert_eq!(added.name, ".vpages");
            assert_eq!(added.rva, image.info.size_of_image);
            assert_eq!(added.virtual_size, pages * 8);
            assert_eq!(added.file_size, 0);
            assert_eq!(added.characteristics, 0xc000_0080);
            assert_eq!(
                parsed.size_of_image,
                added.rva + (pages * 8).next_multiple_of(0x1000)
            );
            assert_eq!(targets, [added.rva; 4]);
        } else {
            assert_eq!(parsed.sections.len(), sections);
            assert_eq!(targets, [ALIAS_ARRAY; 4]);
        }
        // Once only: the count is no longer the stock one.
        assert!(grow_alias_pool(&mut image, console, pages).is_err());
    }

    #[test]
    fn aliasing_pages_follow_the_scene_pixels() {
        let x = Console::SeriesX;
        let s = Console::SeriesS;
        assert_eq!(alias_pages(x, FsrPreset::Quality.render_size()), None);
        assert_eq!(alias_pages(s, [1280, 720]), None);
        // Native at 4K: 2.25 times 710 MiB, past the title's array of 1 GiB.
        assert_eq!(
            alias_pages(x, FsrPreset::Native.render_size()),
            Some(25_560)
        );
        const { assert!(25_560 > ALIAS_ARRAY_PAGES) };
        // The group that stopped native at 4K: 0x50d40000 bytes.
        let native = alias_pages(x, FsrPreset::Native.render_size()).unwrap();
        assert!(u64::from(native) << 16 >= 0x50d4_0000);
        // Series S native at 1920x1080 fits the title's array.
        assert_eq!(alias_pages(s, [1920, 1080]), Some(10_692));
        // Ultra quality at 4K: more pages than stock, still in the title's array.
        let ultra = alias_pages(x, FsrPreset::UltraQuality.render_size()).unwrap();
        assert_eq!(
            u64::from(ultra),
            (0x2c60u64 * 2953 * 1661).div_ceil(2560 * 1440)
        );
        assert!(ultra <= ALIAS_ARRAY_PAGES);
        // Never past what +0x1d488a0 turns into bytes in 32 bits.
        assert_eq!(alias_pages(s, [7680, 4320]), Some(MAX_ALIAS_PAGES));
        const { assert!((MAX_ALIAS_PAGES as u64) << 16 < 1 << 32) };
    }
}
