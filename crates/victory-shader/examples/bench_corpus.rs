//! Times translation of a shader catalog and fingerprints every result, so
//! two builds can be compared for both speed and exact output.
//!
//! The catalog is the title's shader cache packing: 37-byte records of a kind
//! byte, a 32-byte digest and a little-endian u32 payload size, then the
//! DXBC container. Records are deduplicated by digest and sampled by size
//! order, so the same stride gives the same shaders on two builds.
//!
//! ```text
//! cargo run --release -p victory-shader --example bench_corpus -- <catalog> [stride] [rounds]
//! ```
//!
//! Compare `total_ms` and `fp` between the two builds: the fingerprint of
//! every translated shader (DXIL and the host bindings) must be identical.
use std::collections::HashSet;
use std::time::Instant;
use victory_shader::emit::{HostShader, translate};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x100_0000_01b3;

struct Hasher(u64);

impl Hasher {
    fn new() -> Self {
        Self(FNV_OFFSET)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(FNV_PRIME);
        }
    }
}

/// Everything the host binds for a shader, and its DXIL.
fn fingerprint(result: &Result<HostShader, victory_shader::ShaderError>) -> u64 {
    let mut h = Hasher::new();
    match result {
        Ok(host) => {
            h.bytes(format!("{:?}", host.stage).as_bytes());
            h.bytes(&host.dxil);
            h.bytes(
                format!(
                    "{:?}{:?}{:?}{:?}{:?}{:?}{:?}{:?}",
                    host.user_data,
                    host.samplers,
                    host.static_samplers,
                    host.root_cbvs,
                    host.root_srvs,
                    host.root_uavs,
                    host.root_indexed_views,
                    host.ray_queries
                )
                .as_bytes(),
            );
        }
        Err(e) => h.bytes(format!("ERR {e:?}").as_bytes()),
    }
    h.0
}

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("catalog path");
    let stride: usize = args.next().unwrap_or_else(|| "32".into()).parse().expect("stride");
    let rounds: usize = args.next().unwrap_or_else(|| "1".into()).parse().expect("rounds");
    let data = std::fs::read(&path).expect("catalog readable");
    let mut seen = HashSet::new();
    let mut shaders: Vec<&[u8]> = Vec::new();
    let mut rest = data.as_slice();
    while !rest.is_empty() {
        let (header, after) = rest.split_at(37);
        let size = u32::from_le_bytes(header[33..37].try_into().unwrap()) as usize;
        let (shader, next) = after.split_at(size);
        rest = next;
        let digest: [u8; 32] = header[1..33].try_into().unwrap();
        if seen.insert(digest) {
            shaders.push(shader);
        }
    }
    shaders.sort_by_key(|s| s.len());
    let sample: Vec<&[u8]> = shaders.into_iter().step_by(stride).collect();
    eprintln!("sample={}", sample.len());
    for round in 0..rounds {
        let mut fp = 0u64;
        let mut errors = 0usize;
        let start = Instant::now();
        for shader in &sample {
            let result = translate(shader);
            fp ^= fingerprint(&result);
            errors += usize::from(result.is_err());
        }
        println!(
            "round={round} total_ms={:.1} errors={errors} fp={fp:016x}",
            start.elapsed().as_secs_f64() * 1e3
        );
    }
}
