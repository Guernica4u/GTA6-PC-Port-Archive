//! Run with `cargo run --release -p victory-formats --example texture_layout_bench`.
//!
//! Two numbers: creating a `Texture` (its `Layout`s), and copying every mip
//! of a texture out of and back into tiled memory (`Layout::detile` and
//! `Layout::tile`).

use std::hint::black_box;
use std::time::Instant;

use victory_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};

const CALLS: u64 = 50_000;

fn cases() -> [(&'static str, TextureDesc); 6] {
    let base = TextureDesc {
        dimension: Dimension::Tex2d,
        width: 512,
        height: 512,
        depth_or_array: 1,
        mips: 0,
        format: 98, // BC7
        samples: 1,
        swizzle: Swizzle::SW_64KB_D,
    };
    [
        ("BC7 64KB_D", base),
        (
            "BC1 64KB_S",
            TextureDesc {
                format: 71,
                swizzle: Swizzle::SW_64KB_S,
                ..base
            },
        ),
        (
            "RGBA8 4KB_D",
            TextureDesc {
                format: 28,
                swizzle: Swizzle::SW_4KB_D,
                ..base
            },
        ),
        (
            "R8 64KB_S",
            TextureDesc {
                format: 61,
                swizzle: Swizzle::SW_64KB_S,
                ..base
            },
        ),
        (
            "RGBA8 volume 64KB_S",
            TextureDesc {
                dimension: Dimension::Tex3d,
                width: 128,
                height: 128,
                depth_or_array: 64,
                format: 28,
                swizzle: Swizzle::SW_64KB_S,
                ..base
            },
        ),
        (
            "RGBA8 linear",
            TextureDesc {
                format: 28,
                swizzle: Swizzle::LINEAR,
                ..base
            },
        ),
    ]
}

fn main() {
    layouts();
    println!();
    copies();
}

/// `Texture::new` for every case: the layout arithmetic and table lookup.
fn layouts() {
    for (name, desc) in cases() {
        let mut samples = [0.0; 7];
        black_box(Texture::new(black_box(&desc)).unwrap());
        let mut checksum = 0u64;
        for sample in &mut samples {
            let start = Instant::now();
            for i in 0..CALLS {
                let desc = TextureDesc {
                    width: desc.width + (i % 32) as u32,
                    ..desc
                };
                let texture = black_box(Texture::new(black_box(&desc)).unwrap());
                let layout = &texture.planes[0].layout;
                checksum =
                    checksum.wrapping_add(texture.size + layout.offset(0, 7, 11, 0).unwrap());
            }
            *sample = start.elapsed().as_secs_f64() * 1e9 / CALLS as f64;
        }
        samples.sort_by(f64::total_cmp);
        println!("{name:22} {:8.1} ns/layout  {checksum}", samples[3]);
    }
}

fn fill(buffer: &mut [u8]) {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    for byte in buffer {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *byte = x as u8;
    }
}

fn median(mut samples: [f64; 7]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[3]
}

/// Copies every mip of every case out of and back into tiled memory.
fn copies() {
    println!(
        "{:22} {:>10} {:>10} {:>9} {:>9}",
        "detile+tile all mips", "detile us", "tile us", "det MiB/s", "til MiB/s"
    );
    for (name, desc) in cases() {
        let texture = Texture::new(&desc).unwrap();
        let layout = &texture.planes[0].layout;
        assert!(layout.addressable(), "{name} is not addressable");
        let n = layout.desc.element_bytes as usize;
        let mut tiled = vec![0u8; layout.size as usize];
        fill(&mut tiled);
        let mut mips: Vec<(u32, usize, usize, Vec<u8>)> = layout
            .mips
            .iter()
            .enumerate()
            .map(|(mip, m)| {
                let row_pitch = (m.width as usize * n).next_multiple_of(256);
                let depth_pitch = row_pitch * m.height as usize;
                let slices = if layout.desc.dimension == Dimension::Tex3d {
                    m.depth as usize
                } else {
                    1
                };
                (
                    mip as u32,
                    row_pitch,
                    depth_pitch,
                    vec![0u8; depth_pitch * slices],
                )
            })
            .collect();
        let bytes: f64 = layout
            .mips
            .iter()
            .map(|m| {
                let slices = if layout.desc.dimension == Dimension::Tex3d {
                    m.depth
                } else {
                    1
                };
                f64::from(m.width) * f64::from(m.height) * f64::from(slices) * n as f64
            })
            .sum();

        let mut detile = [0.0; 7];
        let mut tile = [0.0; 7];
        for (detile_sample, tile_sample) in detile.iter_mut().zip(&mut tile) {
            let start = Instant::now();
            for (mip, row_pitch, depth_pitch, linear) in mips.iter_mut() {
                layout
                    .detile(
                        black_box(&tiled),
                        *mip,
                        0,
                        black_box(linear),
                        *row_pitch,
                        *depth_pitch,
                    )
                    .unwrap();
            }
            *detile_sample = start.elapsed().as_secs_f64();

            let start = Instant::now();
            for (mip, row_pitch, depth_pitch, linear) in mips.iter() {
                layout
                    .tile(
                        black_box(&mut tiled),
                        *mip,
                        0,
                        black_box(linear),
                        *row_pitch,
                        *depth_pitch,
                    )
                    .unwrap();
            }
            *tile_sample = start.elapsed().as_secs_f64();
        }
        let detile = median(detile);
        let tile = median(tile);
        println!(
            "{name:22} {:10.2} {:10.2} {:9.0} {:9.0}",
            detile * 1e6,
            tile * 1e6,
            bytes / detile / (1024.0 * 1024.0),
            bytes / tile / (1024.0 * 1024.0),
        );
        black_box(&tiled);
        black_box((mips.len(), layout.addressable()));
    }
}
