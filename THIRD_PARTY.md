# Third-party components and references

This repository ships no game files or assets; the user supplies the title at
runtime. The licence of this work is GPL-3.0-or-later (see `LICENSE`).

## Bundled redistributables (not from the game)

| component | licence | where |
|---|---|---|
| AMD FidelityFX SDK 2.4.0 loader, upscaler and frame generation | MIT | `bin/fidelityfx-2.4.0/` |
| NVIDIA Streamline 2.14.1 plugins and NGX DLSS | MIT / NVIDIA SDK terms | `bin/streamline/` |
| BCPack constant tables | format constants, owner's decision | `crates/victory-formats/src/bcpack-tables.bin` |

The asset policy (`cargo xtask policy`) is an allowlist for these; see the
comments beside each exception in `xtask/src/policy.rs`.

## References consulted (no code included)

- **XCL** — <https://github.com/ivall/xcl> (and its `xcl-dev` mirror), claimed
  GPL-2.0-only, consulted for which console-only CPU instructions the title
  needs and the shape of the vectored exception handler. The decoder in
  `crates/victory-loader/src/console_insn_decode.rs` and the handler are our
  own implementations, written from AMD's and Intel's public instruction-set
  references; no XCL source is copied. Its repository (and its fork network)
  was removed by a DMCA takedown on 2026-12-03 (GitHub notice
  `2026/12/2026-12-03-take-two-3.md`), so it cannot be cited as a source of
  code even if a future maintainer wanted to.
- `gamingwithhomie/larp`, `lobomfz/VIctory-xmem`, `tyr0nsur/Darner` and other
  projects in the VIctory family: where a file is ported from one of them, the
  file's own module documentation names the upstream file, PR and licence
  (GPL-3.0-or-later in every case). Run `git grep -n "Ported from" -- crates`
  for the list.

If a port's provenance is not stated in its header, that is a bug: open an
issue and pin the upstream commit before changing the file.
