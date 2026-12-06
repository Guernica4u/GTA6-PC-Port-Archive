# Low-VRAM residency and streaming (MiniVI model)

**Status:** draft proposal - no code yet. Tracking issue: #1649. Related: #1665, #1415.

## Summary

Add a low-VRAM residency path to the world-loading pipeline so 6 GB adapters keep geometry resident instead of dropping it. Three commits behind one feature flag (`LARP_LOW_VRAM`), default off.

## Motivation (measured)

GTX 1660 SUPER 6 GB / i7-7700K (4C/8T) / 24 GB, Windows 10 19045, 1080p output.

- larp v1.1.12 and v1.2.0: character and some props render, world geometry never drawn (#1665). F3 at the failure: GPU 100%, 63.9 ms, VRAM 4.7 / 4.7 / 5.0 GB, shared 1.1 / 11.2 GB, heaps free 524 MB, 24266 pipelines, 1% low 9 fps.
- MiniVI v2026.12.04.10: same scene, same files, world loads immediately and cleanly, but 6 fps (single-thread submit, preparing 71-90 ms/frame) and no FG on GTX 16.
- The existing automatic stream budget in `crates/larp-gpu/src/pager.rs` (1/3 of min(physical VRAM, card budget) under 10 GiB) does not change the symptom.

## Approach

1. `pager.rs`: residency policy that keeps terrain/geometry pages resident under pressure, reclaim ordered by last use instead of by pool, behind `LARP_LOW_VRAM`.
2. Host pools: bounded pools with a hard ceiling (MiniVI-style) so the host does not grow past the card budget.
3. Mip streaming/reclaim: reuse the existing mip path with the low-VRAM ceiling and no extra copies.

No new generic flag: `stream_budget` and `card_budget` stay as they are.

## Acceptance criteria

- World geometry drawn from the first frames on the 6 GB rig.
- No #1417 artifacts; 1% low >= 12 fps at 720p internal with FSR FG 2x.
- Cache reused across starts; `zip-logs` clean.

## Risks

More CPU copies (preparing already 71-90 ms/frame) - must be measured, not assumed.

## Test plan

A/B on the 6 GB rig: `LARP_LOW_VRAM=0` vs `=1`, same save and camera, `play.log` + F3 + `zip-logs`.