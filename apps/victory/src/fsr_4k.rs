//! SDR profiles for the title's PC FidelityFX dispatch: at the Series X
//! 4K output, and on Series S at the output size the run writes
//! (`run.rs`, `series_s_output`). `VICTORY_DRS=1` puts the scale the
//! adaptive controller carries over (`victory_gpu::drs`) in place of the
//! profile's fixed one: the image is patched at load, which is the point
//! the title sizes its scene targets from.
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

    /// The size the scene is drawn at for an output of `output`: the
    /// title's own arithmetic (single precision, cut off).
    #[cfg(test)]
    pub(super) fn render_size_for(self, output: [u32; 2]) -> [u32; 2] {
        render_size_for_scale(output, self.render_scale())
    }

    #[cfg(test)]
    pub(super) fn render_size(self) -> [u32; 2] {
        self.render_size_for([3840, 2160])
    }
}

/// The size the scene is drawn at for `output` when the image is patched with
/// `literal` — the preset's own scale, or the adaptive one `VICTORY_DRS`
/// chose (the title's arithmetic: single precision, cut off).
pub(super) fn render_size_for_scale(output: [u32; 2], literal: f32) -> [u32; 2] {
    victory_gpu::drs::render_size(output, literal)
}

/// The title's stock FSR scene scale: what the Quality profile loads before
/// the patch.
const STOCK_QUALITY_SCALE: f32 = 2.0 / 3.0;

/// Patches the loaded image for the PC FidelityFX renderer and the profile
/// `preset`, drawing at `scale` of the output size (the preset's own scale,
/// or the adaptive one `VICTORY_DRS` carries over: see
/// [`victory_gpu::drs`]). `literal` is the constant written into the
/// title's code for that scale: `scale` itself, or
/// [`victory_gpu::drs::scale_literal`] of the controller's grid scale so
/// the title's own cut-off arithmetic lands on the size meant.
pub(super) fn prepare_fsr_4k(
    image: &mut PreparedImage,
    preset: FsrPreset,
    scale: f32,
    literal: f32,
) -> Result<()> {
    ensure!(
        scale.is_finite() && (0.25..=1.0).contains(&scale),
        "Unexpected render scale for the PC upscaler"
    );
    ensure!(
        literal.is_finite() && (0.25..=1.001).contains(&literal),
        "Unexpected render-scale constant for the PC upscaler"
    );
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
    // Quality's stock constant already is 2/3: it is repointed only when the
    // adaptive scale asks for another (VICTORY_DRS), with the same two loads
    // the other profiles repoint.
    let repoint_scale =
        preset != FsrPreset::Quality || (literal - STOCK_QUALITY_SCALE).abs() > 1e-6;
    if repoint_scale {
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
    if repoint_scale {
        // The jump makes the native-scale instruction unreachable. Reuse
        // its RIP operand bytes for a private literal, leaving the constants
        // used by other passes unchanged.
        let local_scale = NATIVE_LOAD + 4;
        *field::<4>(image, local_scale)? = literal.to_le_bytes();
        let displacement = local_scale as i32 - (QUALITY_LOAD as i32 + 8);
        *field::<4>(image, QUALITY_LOAD + 4)? = displacement.to_le_bytes();
    }
    // (The sizes are said by the caller, which knows the console mode.)
    tracing::info!(
        renderer = 7,
        preset = preset.name(),
        quality = preset.mode(),
        scale,
        stock_scale = preset.render_scale(),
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
    }

    #[test]
    fn drs_scales_draw_even_sizes_and_respect_the_limits() {
        use victory_gpu::drs::{self, Config};
        // 50% to 80% of the output, the adaptive range asked for.
        let config = Config::parse(Some("1"), Some("60"), Some("50"), Some("80"), 60.0).unwrap();
        assert!(config.enabled);
        // What the FSR dispatch sees at 1080p, 1440p and 4K: even sizes.
        for (output, scale, expected) in [
            ([1920, 1080], 0.5, [960, 540]),
            ([1920, 1080], 0.65, [1248, 702]),
            ([2560, 1440], 0.65, [1664, 936]),
            ([2560, 1440], 0.8, [2048, 1152]),
            ([3840, 2160], 0.5, [1920, 1080]),
            ([3840, 2160], 0.65, [2496, 1404]),
            ([3840, 2160], 0.8, [3072, 1728]),
        ] {
            let scale = drs::clamp_quantize(scale, &config);
            let literal = drs::scale_literal(scale);
            let size = render_size_for_scale(output, literal);
            assert_eq!(size, expected, "{output:?} at {scale}");
            assert_eq!(size[0] % 2, 0, "{size:?}");
            assert_eq!(size[1] % 2, 0, "{size:?}");
        }
        // The limits clamp what a preset's own scale would give: Native's
        // 100% is above this run's 80% maximum.
        let clamped = drs::start_scale(&config, FsrPreset::Native.render_scale(), Some(0.95));
        assert_eq!(clamped, 0.8);
        assert_eq!(
            render_size_for_scale([3840, 2160], drs::scale_literal(clamped)),
            [3072, 1728]
        );
        // A preset below the floor is raised to it.
        let clamped = drs::start_scale(&config, 0.4, None);
        assert_eq!(clamped, 0.5);
        assert_eq!(
            render_size_for_scale([1920, 1080], drs::scale_literal(clamped)),
            [960, 540]
        );
        // DRS off: the preset's own arithmetic, untouched.
        let off = Config::OFF;
        let preset = FsrPreset::Quality.render_scale();
        assert_eq!(drs::start_scale(&off, preset, Some(0.95)), preset);
        assert_eq!(
            render_size_for_scale([3840, 2160], preset),
            FsrPreset::Quality.render_size_for([3840, 2160])
        );
    }

    #[test]
    fn fsr_presets_leave_the_stock_scanout_and_settings_viewport() {
        let Some(path) = std::env::var_os("VICTORY_DISPLAY_PROFILE_TEST_IMAGE") else {
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        for (preset, size) in [
            (FsrPreset::Native, [3840, 2160]),
            (FsrPreset::Quality, [2560, 1440]),
            (FsrPreset::Balanced, [2258, 1270]),
            (FsrPreset::Performance, [1920, 1080]),
            (FsrPreset::UltraPerformance, [1280, 720]),
        ] {
            let mut image = victory_loader::prepare(&bytes).unwrap();
            let scanout = *field::<5>(&mut image, 0x0247_ad4a).unwrap();
            let settings = *field::<8>(&mut image, 0x0580_48d4).unwrap();
            prepare_fsr_4k(&mut image, preset, preset.render_scale(), preset.render_scale())
                .unwrap();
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
        }
        // The adaptive scale repoints the title's own constant, Quality's
        // stock one included (VICTORY_DRS): the image says the scale asked
        // for, and the FSR dispatch draws at that share of the output.
        for (preset, scale) in [
            (FsrPreset::Quality, 0.65),
            (FsrPreset::Balanced, 0.8),
            (FsrPreset::Performance, 0.75),
            (FsrPreset::Native, 0.9),
        ] {
            let literal = victory_gpu::drs::scale_literal(scale);
            let mut image = victory_loader::prepare(&bytes).unwrap();
            prepare_fsr_4k(&mut image, preset, scale, literal).unwrap();
            let disp = i32::from_le_bytes(*field::<4>(&mut image, 0x028e_f6b6).unwrap());
            let reference = 0x028e_f6ba_u32.wrapping_add_signed(disp);
            let written = f32::from_le_bytes(*field::<4>(&mut image, reference).unwrap());
            assert_eq!(written, literal);
            assert_eq!(
                render_size_for_scale([3840, 2160], written),
                render_size_for_scale([3840, 2160], literal)
            );
            let size = render_size_for_scale([3840, 2160], written);
            assert_eq!(size[0] % 2, 0, "{size:?}");
            assert_eq!(size[1] % 2, 0, "{size:?}");
        }
    }
}
