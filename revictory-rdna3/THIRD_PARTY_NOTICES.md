# Third-party notices

ReVictory-RDNA3 is GPL-3.0-or-later ([LICENSE](LICENSE)). This file lists what in the
repository, or in a release build, is not the project's own work, and the terms it is under.
The repository holds **no files from the game** and none from Microsoft's console SDKs; what it
may hold is set out in [docs/asset-policy.md](docs/asset-policy.md).

## The engine

This branch (`larp-base`) is [larp](https://github.com/gamingwithhomie/larp) v1.1.6 by
gamingwithhomie and contributors, GPL-3.0-or-later, with ReVictory's work on top
([docs/MIGRATION.md](docs/MIGRATION.md)). larp descends from
[VIctory](https://github.com/Marvisak/VIctory) (Marvisak and contributors, GPL-3.0-or-later)
and credits [Darner](https://github.com/tyr0nsur/Darner) and
[XCL](https://github.com/ivall/xcl) ([its README](docs/larp-README.md)).

## Files carried in the repository (not covered by the GPL)

| Path | What | Owner and licence |
|---|---|---|
| `crates/larp-gpu/d3d12ma/D3D12MemAlloc.h`, `.cpp` | D3D12 Memory Allocator | Advanced Micro Devices, Inc., MIT (notice in the files) |
| `crates/larp-gpu/src/nis/` | NVIDIA Image Scaling SDK 1.0.3 (sharpening) | NVIDIA Corporation, MIT ([nis/LICENSE.txt](crates/larp-gpu/src/nis/LICENSE.txt)) |
| `crates/larp-formats/src/bcpack-tables.bin` | Constant tables of the BCPack texture-compression format | Not the project's work; part of the format, kept by the owner's decision (2026-11-23, [docs/asset-policy.md](docs/asset-policy.md)). The GPL does not cover it |
| `apps/larp/assets/background.jpg` | Launcher artwork | From upstream [ReVIctory](https://github.com/ReTerryDavis/ReVIctory), recorded there as not from the game |

## Compiled into the program from source

| Crate | What | Owner and licence |
|---|---|---|
| `mimalloc` 0.1.52 (bundles mimalloc 3.3.2) | The program's Rust allocator (`apps/larp/src/main.rs`), larp's choice since v1.2: per-thread heaps, so the shader-translation and recording threads do not queue on the system heap's lock. The title's own `malloc`, the graphics runtime and the driver keep the system heaps | Microsoft Corporation (mimalloc) and the crate's authors, MIT |

## Files packed into a release build

A release `ReVictory-RDNA3.exe` carries these (compressed) and writes them beside itself at
start; they are not in the repository. Anyone redistributing a release redistributes them too
and must keep these notices with it.

| Folder | What | Owner and licence |
|---|---|---|
| `D3D12\` | Microsoft D3D12 Agility SDK 1.620 runtime (`D3D12Core.dll`, `d3d12SDKLayers.dll`) | Microsoft Corporation, redistributable under the Agility SDK's licence (NuGet `Microsoft.Direct3D.D3D12`) |
| `fsr\` | AMD FidelityFX SDK redistributables (loader, FSR upscaler, frame generation) | Advanced Micro Devices, Inc., MIT |
| `dlss\` | NVIDIA NGX DLSS runtimes (`nvngx_dlss.dll`, `nvngx_dlssd.dll`, `nvngx_dlssg.dll`), used only on NVIDIA RTX GPUs | NVIDIA Corporation, NVIDIA RTX SDKs licence (<https://github.com/NVIDIA/DLSS/blob/main/LICENSE.txt>); object code only, NVIDIA's terms, not the GPL, apply to them |
| `shader-replace\` | larp's replacement shaders, compiled | larp's authors, GPL-3.0-or-later; translations of the game's programs, so kept out of the repository |

## Code ported or adapted from other projects

Notices are also kept in the files named.

| Source | Licence | Where |
|---|---|---|
| FFmpeg `libavcodec/wmaprodec.c`, `wmaprodata.h` | LGPL-2.1-or-later, used under GPL-3.0-or-later | `crates/larp-formats/src/xma.rs`, `xma/tables.rs` |
| AMD addrlib (Mesa `src/amd/addrlib`) | MIT, © Advanced Micro Devices, Inc. | `crates/larp-formats/src/texture.rs` |
| Mesa `src/amd/compiler/aco_opcodes.py` (opcode names) | MIT, © 2018 Valve Corporation | `crates/larp-shader/src/gfx10/opcodes.rs` |
| ReVictory's launcher, overlay, cheats and tools (ReVictory contributors) | GPL-3.0-or-later | `apps/larp/src/launcher*`, `support/`, `crates/larp-gpu/src/rv*`, `crates/larp-hle/src/rv*` |

## Libraries

Rust crates come from crates.io under their own licences (listed in `Cargo.lock`), among them
[egui](https://github.com/emilk/egui) (MIT OR Apache-2.0) for the F1 drawer, `windows` /
`windows-sys` (MIT OR Apache-2.0), `zlib-rs` (Zlib) and `blake3` (CC0-1.0 OR Apache-2.0).

## Open licence questions

- **NVIDIA's RTX SDKs licence** forbids using the SDK in a way that would subject it to an
  open-source licence. The NGX DLLs are separate, dynamically loaded files under NVIDIA's own
  terms, but a GPL program shipping them has not been confirmed with NVIDIA.
