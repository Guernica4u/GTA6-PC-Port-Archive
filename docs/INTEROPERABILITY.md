# Interoperability scope

ReVIctory-RDNA3 is an unofficial compatibility layer for the supported Xbox
Series title, tuned for AMD Radeon RX 7000 (RDNA 3) cards. This page describes
how it stays within interoperability practices. It is a technical summary, not
legal advice. See [COMPLIANCE.md](COMPLIANCE.md) for scope and distribution
rules.

## How it works

- The layer reimplements the console APIs the title imports at a high level
  (`crates/victory-hle`) so the title's own x86-64 code runs natively.
- It translates the title's GPU work and shaders to host Direct3D 12, with
  RDNA-specific shader and DXIL optimizations.
- It reads the user's own copy from outside the repository and writes derived
  data to the user's cache and data folders.
- Load-time patches are byte-checked against the title's code, identified by
  build and guarded by signatures. They are applied to a derived copy that
  lives in the user's cache folder, outside the repository. The project does
  not distribute patched binaries or modify the user's original file.
- The network layer answers online console APIs as an offline console and
  keeps outbound connections to loopback. It is a compatibility shim, not a
  general-purpose sandbox.
- Saves are local files; they are not a service.

## What is distributed

- Source code for the layer and its tooling under GPL-3.0-or-later.
- Original build, test, diagnostic and documentation files.
- Original launcher artwork.
- Build identities, per-build offsets and byte-pattern signatures used to
  recognize the user's own executable.
- The BCPack constant tables described below.
- AMD FidelityFX and NVIDIA Streamline/DLSS redistributables, under their own
  licences, in the repository or embedded in the launcher (see
  [asset-policy.md](asset-policy.md)).

## What is not distributed

- The title, its executable, code, assets, art, audio, video, fonts, data or
  archives.
- Dumps, decryption keys, extracted tables, shader dumps, decompiled or
  disassembled code, saves, accounts or tokens.
- Installers, repacks, links to game files, or help obtaining a copy.

The user must obtain the title lawfully and supply their own copy. The project
does not provide, link to or help obtain one.

## Asset policy

Nothing from the game is stored in this repository. The allowlist is enforced
by `cargo xtask policy` and documented in [asset-policy.md](asset-policy.md).

The one game-format exception is `crates/victory-formats/src/bcpack-tables.bin`,
the constant tables needed to decode the BCPack format. They cannot be derived,
ship by the owner's decision and are not covered by the project's licence.

## Vendor components

- AMD FidelityFX SDK 2.4.0 files are AMD's, under the MIT licence in
  `bin/fidelityfx-2.4.0/LICENSE.txt`. They are not from the game.
- NVIDIA Streamline/DLSS files are NVIDIA's, not from the game, and are not
  covered by the GPL. The Streamline SDK files are MIT-licensed; the NGX DLSS
  binaries remain subject to NVIDIA's terms.
- The optional DLSS 5 neural-rendering runtime is a separate third-party
  project; the user obtains and installs it under that project's terms.

## Licensing and attribution

The project keeps the history and attribution of VIctory, ReVIctory and the
forks named in [README.md](../README.md). Upstream notices and licences remain
in effect. Vendor components remain under their vendors' licences; the BCPack
tables are the documented game-format exception.

## Limits

- Online play, accounts, purchases and game servers are not provided.
- The console profile the layer presents (Series X or Series S) is local
  compatibility metadata, not a real console, credential or attestation.
- Compatibility is a work in progress and is not guaranteed.
- The project is provided "as is" and this page is not legal advice.
