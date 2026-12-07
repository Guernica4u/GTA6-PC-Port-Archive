//! SDR profiles for the title's PC FidelityFX dispatch: at the Series X
//! 4K output, and on Series S at the output size the run writes
//! (`run.rs`, `series_s_output`).
use anyhow::{Context, Result, ensure};
use victory_loader::PreparedImage;

const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SDR_MODE: u32 = 0x0615_c100;
const STOCK_SDR_MODE: [u8; 16] = [0, 15, 0, 0, 112, 8, 0, 0, 60, 0, 0, 0, 1, 0, 0, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FsrPreset {
    Native,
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
                        "VICTORY_FSR_4K={name}: expected native, quality, balanced, performance, ultra-performance or 0"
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
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::UltraPerformance => "ultra-performance",
        }
    }

    // AMD SDK FFX_UPSCALE_QUALITY_MODE values and ratios.
    pub(super) fn mode(self) -> u8 {
        match self {
            Self::Native => 0,
            Self::Quality => 1,
            Self::Balanced => 2,
            Self::Performance => 3,
            Self::UltraPerformance => 4,
        }
    }

    pub(super) fn render_scale(self) -> f32 {
        match self {
            Self::Native => 1.0,
            Self::Quality => 2.0 / 3.0,
            Self::Balanced => 1.0 / 1.7,
            Self::Performance => 0.5,
            Self::UltraPerformance => 1.0 / 3.0,
        }
    }

    /// [`FsrPreset::render_scale`], or with `VICTORY_FFX_RENDER_ALIGN`
    /// (`victory_loader::resolution::render_align`, off unless set) the nearest
    /// under it whose scene has both sides multiples of the alignment, so that
    /// the title binds its cloud pass's compute programs (MiniVI `4079343`).
    pub(super) fn scale_for(self, output: [u32; 2]) -> f32 {
        self.scale_for_align(output, victory_loader::resolution::render_align())
    }

    /// [`FsrPreset::scale_for`] with the alignment given rather than read from
    /// the variable: `1` is off, the preset's own scale.
    pub(super) fn scale_for_align(self, output: [u32; 2], align: u32) -> f32 {
        victory_loader::resolution::aligned_scale(self.render_scale(), output, align)
    }

    /// The size the scene is drawn at for an output of `output`: the title's
    /// own arithmetic (single precision, cut off) at [`FsrPreset::scale_for`].
    pub(super) fn render_size_for(self, output: [u32; 2]) -> [u32; 2] {
        victory_loader::resolution::sizes(self.scale_for(output), output)
    }

    /// The size the scene is drawn at for an output of `output` at the preset's
    /// own scale, without the alignment.
    #[cfg(test)]
    pub(super) fn stock_render_size_for(self, output: [u32; 2]) -> [u32; 2] {
        victory_loader::resolution::sizes(self.render_scale(), output)
    }
}

pub(super) fn prepare_fsr_4k(image: &mut PreparedImage, preset: FsrPreset, output: [u32; 2]) -> Result<()> {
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
    // The scene sides are made multiples of `VICTORY_FFX_RENDER_ALIGN` (off
    // unless set), where the preset's own scale does not give such sides
    // already: at 2/3 of 2560x1440 the title drew 1706x960 and its cloud pass
    // was never bound (MiniVI `4079343`).
    let scale = preset.scale_for(output);
    if preset != FsrPreset::Quality || scale != preset.render_scale() {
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
    if preset != FsrPreset::Quality || scale != preset.render_scale() {
        // The jump makes the native-scale instruction unreachable. Reuse
        // its RIP operand bytes for a private literal, leaving the constants
        // used by other passes unchanged.
        let local_scale = NATIVE_LOAD + 4;
        *field::<4>(image, local_scale)? = scale.to_le_bytes();
        let displacement = local_scale as i32 - (QUALITY_LOAD as i32 + 8);
        *field::<4>(image, QUALITY_LOAD + 4)? = displacement.to_le_bytes();
    }
    // (The sizes are said by the caller, which knows the console mode.)
    tracing::info!(
        renderer = 7,
        preset = preset.name(),
        quality = preset.mode(),
        scale,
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
            assert_eq!(FsrPreset::Native.stock_render_size_for(output), output);
            assert_eq!(FsrPreset::Quality.stock_render_size_for(output), quality);
            assert_eq!(FsrPreset::Balanced.stock_render_size_for(output), balanced);
            assert_eq!(FsrPreset::Performance.stock_render_size_for(output), performance);
        }
    }

    /// The aligned scenes behind the PC upscaler: 1664x936 at 2/3 of
    /// 2560x1440 and 952x536 at 1/2 of 1920x1080, as the title draws its clouds
    /// there; each preset's own scale when its scene is aligned already. The
    /// sizes the run reports are the ones the title's own arithmetic gives at
    /// the scale patched in, so the log and the title agree.
    #[test]
    fn aligned_render_sizes_are_the_ones_the_title_draws() {
        let (qhd, uhd, fhd) = ([2560, 1440], [3840, 2160], [1920, 1080]);
        let align = victory_loader::resolution::render_align();
        let sizes = victory_loader::resolution::sizes;
        let aligned = victory_loader::resolution::aligned_scale;
        assert_eq!(FsrPreset::Quality.scale_for(qhd), aligned(FsrPreset::Quality.render_scale(), qhd, align));
        assert_eq!(sizes(FsrPreset::Quality.scale_for(qhd), qhd), FsrPreset::Quality.render_size_for(qhd));
        // Off until checked in-game: the title's own 1706x960 at 2/3 of
        // 2560x1440. The switch's own value decides these otherwise.
        if align == 1 {
            assert_eq!(FsrPreset::Quality.render_size_for(qhd), [1706, 960]);
            assert_eq!(FsrPreset::Performance.render_size_for(fhd), [960, 540]);
        }
        if align == 8 {
            assert_eq!(FsrPreset::Quality.render_size_for(qhd), [1664, 936]);
            assert_eq!(FsrPreset::Performance.render_size_for(fhd), [952, 536]);
        }
        // Where the preset's own scale already gives aligned sides (or the
        // switch is off), nothing moves.
        for (preset, output) in [
            (FsrPreset::Quality, uhd),
            (FsrPreset::Quality, fhd),
            (FsrPreset::Performance, qhd),
            (FsrPreset::Native, uhd),
        ] {
            let own = sizes(preset.render_scale(), output);
            if align <= 1 || own.iter().all(|s| s % align == 0) {
                assert_eq!(preset.scale_for(output), preset.render_scale(), "{preset:?} {output:?}");
            }
        }
    }

    /// The switch is opt-in: off, the preset's own scale and the title's own
    /// sizes (1706x960 at 2/3 of 2560x1440, 960x540 at 1/2 of 1920x1080); `8`
    /// rounds the scene to 1664x936 and 952x536, the sizes the title binds its
    /// cloud pass at. Both sides are pure, so this does not depend on the test
    /// process's environment.
    #[test]
    fn render_align_off_keeps_the_titles_sizes_and_eight_rounds_them() {
        let (qhd, fhd) = ([2560, 1440], [1920, 1080]);
        let sizes = victory_loader::resolution::sizes;
        let (quality, performance) = (FsrPreset::Quality, FsrPreset::Performance);
        assert_eq!(quality.scale_for_align(qhd, 1), quality.render_scale(), "off: the preset's own scale");
        assert_eq!(sizes(quality.scale_for_align(qhd, 1), qhd), [1706, 960]);
        assert_eq!(sizes(performance.scale_for_align(fhd, 1), fhd), [960, 540]);
        assert_eq!(sizes(quality.scale_for_align(qhd, 8), qhd), [1664, 936]);
        assert_eq!(sizes(performance.scale_for_align(fhd, 8), fhd), [952, 536]);
        // The variable's value is what `scale_for` uses.
        let align = victory_loader::resolution::render_align();
        assert_eq!(quality.scale_for(qhd), quality.scale_for_align(qhd, align));
    }

    #[test]
    fn fsr_presets_leave_the_stock_scanout_and_settings_viewport() {
        let Some(path) = std::env::var_os("VICTORY_DISPLAY_PROFILE_TEST_IMAGE") else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        let output = [3840, 2160];
        for preset in [
            FsrPreset::Native,
            FsrPreset::Quality,
            FsrPreset::Balanced,
            FsrPreset::Performance,
            FsrPreset::UltraPerformance,
        ] {
            let size = preset.render_size_for(output);
            let mut image = victory_loader::prepare(&bytes).unwrap();
            let scanout = *field::<5>(&mut image, 0x0247_ad4a).unwrap();
            let settings = *field::<8>(&mut image, 0x0580_48d4).unwrap();
            prepare_fsr_4k(&mut image, preset, output).unwrap();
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
            let disp = i32::from_le_bytes(*field::<4>(&mut image, 0x028e_f6b6).unwrap());
            let reference = 0x028e_f6ba_u32.wrapping_add_signed(disp);
            let scale = f32::from_le_bytes(*field::<4>(&mut image, reference).unwrap());
            assert_eq!(scale, preset.scale_for(output));
            assert_eq!([3840.0, 2160.0].map(|w| (w * scale) as u32), size);
        }
    }
}
