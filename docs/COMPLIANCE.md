# Compliance and acceptable use

ReVIctory-RDNA3 is an unofficial compatibility layer. It runs the supported
Xbox Series title on Windows from a copy the user supplies. It is not
affiliated with the game's developer or publisher, Microsoft/Xbox, AMD or
NVIDIA.

This page summarizes the project's scope and distribution rules. It is not
legal advice. See [INTEROPERABILITY.md](INTEROPERABILITY.md) for the technical
side and [asset-policy.md](asset-policy.md) for the repository allowlist.

## Scope

- The project is about compatibility: making the title's code run, render and
  behave correctly on a Windows PC from the user's own copy.
- It does not defeat DRM, anti-cheat, authentication, payment, licensing or
  integrity controls, and it does not decrypt content or extract keys.
- It does not provide the title, game files, dumps, accounts, tokens or
  entitlements, and it does not help obtain, decrypt or extract a copy.
- It does not provide online services, matchmaking, purchases, telemetry or
  game servers. Online console APIs are answered as an offline console.
- It does not provide cheats or automate gameplay. Diagnostics that script
  input exist to reproduce bugs.

## Distribution

- Official downloads come only from this repository's
  [Releases](https://github.com/VGLALALA/ReVictory-RDNA3/releases).
- Releases contain the compatibility layer and its tooling, including the
  documented vendor redistributables embedded in the launcher. They do not
  contain the game or any game asset. Repacks or bundles from elsewhere are
  not ours and are not endorsed or checked by the project.
- AMD FidelityFX SDK files are AMD's, under the MIT licence in
  `bin/fidelityfx-2.4.0/LICENSE.txt`. NVIDIA Streamline/DLSS files are
  NVIDIA's and remain under NVIDIA's terms. Neither is covered by the GPL;
  see [asset-policy.md](asset-policy.md).
- The project's own code is GPL-3.0-or-later (see [../LICENSE](../LICENSE)).
  The BCPack constant tables are the single documented game-format exception
  and are not covered by that licence.

## Repository rules

- Nothing from the game may be committed: no files, code, assets, dumps,
  shader dumps, extracted tables, saves, logs with game data or screenshots.
- `cargo xtask policy` and the pre-commit hook enforce the allowlist. Derived
  data belongs outside the repository, under `%LOCALAPPDATA%\revictory` by
  default; `victory_core::ensure_outside_repo` enforces this at run time.
- Do not share game files in issues, pull requests, chats or private groups.
  Requests for game files or links to them are closed.
- Describe work in compatibility terms. Avoid framing it as stealth, evasion,
  spoofing or a way to avoid a ban.
- Contributions must follow the project's licence and the asset policy. The
  maintainer may ask for wording or scope changes before merging.

## No warranty

The project is provided "as is", without warranty of any kind. Nothing here is
legal advice or a guarantee that a particular use is lawful where you live.
