# Replacement shaders vs RDNA 3 (RX 7900 XTX) — research notes, 2026-12-06

Scope: the 85 HLSL replacements in `%LOCALAPPDATA%\revictory\shader-src` (compiled set: `bundle\shader-replace`,
86 `.dxil`: `0aa7934094794dbf.compute.dxil` has no source there), what to rewrite first for this PC, how to
measure, and which larp knobs touch shader codegen on AMD. Read-only study: nothing was built or run.

Host facts from `logs\launcher-output.txt` (2026-12-06): `host device: wave lanes min=32 max=64 effective=64`,
AMD workarounds on, `bvh_fences=true`, host ray tracing tier 1.1 on, `shader replacements ... usable=86
with_structure_views=64 with_interface=7 refused=0`. All 86 `shader replaced` lines appear in the first seconds
(pipelines made from the cache), so that line says a replacement was loaded, not that it ran this frame.

RDNA 3 points that matter here: 96 CUs (48 WGPs), 192 KB VGPR file per SIMD, 6 MB L2 + 96 MB Infinity Cache;
wave32 is native, wave64 runs as two passes or dual-issue; box/triangle tests are hardware but BVH traversal
of an inline `RayQuery` is driver-generated shader code, so each `TraceRayInline` site expands to its own
traversal loop (code size, VGPRs, I-cache). Non-uniform descriptor indices compile to waterfall loops.

Evidence on what costs time (`logs\play-20261204-182801-fast-softpages.log`, a `LARP_GPU_TIMING` run at the
town spot, no replacements loaded): commands 32-35 ms a frame; the heaviest were NOT replacement programs:
draw `[vertex e732a8b4bea4c0dd, pixel 456f02b52910aabc]` 3.05 ms, dispatch `[compute 34fb51b8a0312e82]` 0.95,
`[compute 919bafe017d59512]` 0.92, `[compute 39f0e9aeb156a61c]` 0.68, `[compute a1f6cdf8874960a9]` 0.55. No
replacement hash is in any of its top-20 lists. Memory note 2026-12-04 agrees: no single hot shader. So:
measure with `LARP_CARD_TIMES` (below) with RT on before rewriting anything.

## 1. The 85 replacements

Families: **A** RTShadowTrace32* (sun/area RT shadows, one variant per quality/resolution runs);
**B** CS_TraceShadowRays_* (local-light shadow rays, share `trace_shadow_rays.hlsli`); **C** distant/LOD/irradiance
shadow rays; **D** V-buffer / gather / deferred-gather / reflection traces; **E** screen-probe GI traces;
**F** collision; **G** non-RT passes. Columns: KB = HLSL KB / DXIL KB; thr = numthreads, wN = `[WaveSize(N)]`;
RQ = `TraceRayInline` sites; smp = Sample*/Gather* calls; prec = `precise` count; mlg = `mul_legacy(` calls;
NU = `NonUniformResourceIndex` count.

Cross-cutting, true of most files: SPIRV-Cross/decompile output with `precise` on almost every float (blocks
FMA contraction/reassociation in AMD's compiler); `static RayQuery` globals instead of locals in 19 files
(0873f80d, 306e8053, 32ed072b, 3592426e x8, 36f04a4e, 3adb6fc8, 3d121c93, 4e816e1e, 51ada146, 5f13c955, 9ac4b1d1,
a74a0746, aeb93e08, b58eb3ca x8, be1e7049, be59cd59, c44697c4, f22a76fc, f607780a): query state with long live
ranges; console wave64 programs run as two host waves of 32 meeting through LDS + group barriers although this
card allows `[WaveSize(64)]`; the build compiles with `-O3 -HV 2021 -Qstrip_reflect`, no `-enable-16bit-types`
(`apps/larp/build.rs:100`), no file uses `min16float`.

| hash | st | pass | KB | thr | RQ | smp | prec | mlg | NU | notes |
|---|---|---|---|---|---|---|---|---|---|---|
| 002e93a6cc2aa355 | co | CS_TraceShadowRays_Half (local-light shadow rays) | 268/58 | 32x1x1 w32 | 0 | 3 | 1136 | 0 | 24 | B: 2 inlined RQ copies via trace_shadow_rays.hlsli; per-lane NonUniform alpha fetch in candidate body (AMD waterfall); console was wave-coherent |
| 02737aba304c298a | co | ComputeClosestDepth (8 rays/thread) | 21/6 | 32x1x1 w32 | 1 | 0 | 38 | 0 | 0 | small; 8 rays serial per thread, loop of RQ ok |
| 07c93bfb77fecebb | co | CS_TraceShadowRays_Full | 243/51 | 64x1x1 w32 | 0 | 2 | 1036 | 0 | 24 | B; wave64 run as 2x wave32 with LDS _79[1155] + 6 group barriers |
| 07fb4c723c4241ed | co | Underwater mask combine (16x16 tile) | 12/4 | 16x16x1 | 0 | 0 | 4 | 0 | 0 | tiny; fine |
| 0873f80dd84a3c5c | co | (unnamed) RQ program | 36/10 | 32x1x1 w32 | 4 | 0 | 47 | 0 | 0 | small |
| 08e50a381bf0a55d | co | RaytraceVBuffer_RayBinning_ShaderBinning_Shared (reflections V-buffer) | 467/49 | 32x1x1 w32 | 3 | 5 | 623 | 0 | 32 | D: FORCE_NON_OPAQUE facing walk; precise everywhere |
| 0e64f14fae060d04 | co | CS_TraceShadowRays_Quarter | 344/72 | 32x1x1 w32 | 0 | 5 | 1282 | 0 | 24 | B |
| 0f9382de73901605 | co | ScreenProbes_TraceRays_BVH_Shared_ShaderBinning (GI probes) | 193/29 | 64x1x1 w32 | 3 | 0 | 169 | 0 | 0 | E: wave64 as 2x wave32, LDS[1027] + 13 barriers; 2 FORCE_NON_OPAQUE facing walks |
| 0fa0a1fcb90a8d21 | co | RaytraceVBuffer_ShaderBinning | 446/50 | 32x1x1 w32 | 3 | 5 | 625 | 0 | 32 | D |
| 1250dc0656b3c091 | co | RTShadowTrace32TemporalHQ_Tiled (sun/area RT shadow) | 2959/297 | 32x1x1 w32 | 36 | 57 | 5919 | 0 | 172 | A: 36 inlined RQ sites (12 paths x near/cont/far), 107 ballots, 5.9k precise, 297 KB DXIL: I-cache/VGPR pressure |
| 136986812880cead | co | CS_GatherDensityAreaForReadBack | 35/26 | 64x1x1 | 0 | 12 | 127 | 85 | 0 | small; mul_legacy 85 |
| 17829ac71aab4e8d | co | CS_RTDistantShadowTraceTemporalUpsample4X32_Tiled | 160/41 | 32x1x1 w32 | 2 | 10 | 549 | 0 | 3 | C: 2 structures serial (2nd on misses only) fine |
| 191ecaed66eea3b1 | co | CS_ShadowRenderTiledCascades (cascaded shadow resolve, 16x16 tiles) | 386/169 | 256x1x1 | 0 | 95 | 27 | 718 | 0 | G: ISA emulation, 3634 `if (ex)` guards, 718 mul_legacy, vmax/vmin -0 emulation; 89 SampleLevel + 6 SampleCmpLevelZero; no WaveSize |
| 1f1fbd86759b3da2 | co | CS_ProjDecalReduceClassification_Scalarized | 25/11 | 64x1x1 | 0 | 0 | 34 | 2 | 3 | small |
| 221925bf9ed4e06e | co | RTShadowTrace32TemporalHQ_OneOver8RPP_TiledFarOnly | 1736/299 | 32x1x1 w32 | 6 | 63 | 4138 | 0 | 79 | A |
| 22f3f0f74693bff9 | co | RTShadowTrace32TemporalHQ_OneOver4RPP_TiledFarOnly | 1299/212 | 32x1x1 w32 | 6 | 39 | 2638 | 0 | 79 | A |
| 2561af9577c47289 | co | ptfx_CS_lightAtlas_Sprite (particle light atlas) | 787/131 | 64x1x1 w32 | 0 | 76 | 1723 | 0 | 0 | G: wave64 as 2x wave32 via meet[26] + 7 barriers; 76 samples; 1.7k precise; good WaveSize(64) case |
| 306e8053bb5c7b83 | co | ScreenProbes_TraceRays_RayBinning_BVH_Shared_ShaderBinning_WithFar | 258/30 | 32x1x1 w32 | 6 | 0 | 178 | 0 | 0 | E: 2 FORCE_NON_OPAQUE walks |
| 32ed072b9f845048 | co | LaserLightShadowRaytracing | 8/3 | 32x1x1 w32 | 2 | 0 | 1 | 0 | 0 | tiny |
| 3592426e3e9142d8 | co | Primary_GatherVBuffer_WithFar | 472/49 | 32x1x1 w32 | 9 | 1 | 222 | 0 | 35 | D: 8 FORCE_NON_OPAQUE facing walks (every candidate returns to the shader) |
| 36f04a4ed0ad1d9b | co | GatherAlphaVBuffer_WithFar | 186/19 | 32x1x1 w32 | 5 | 1 | 72 | 0 | 27 | D: 3 FORCE_NON_OPAQUE |
| 381ef16494cc782d | co | RaytraceVBuffer_ShaderBinning_WithFar | 959/76 | 32x1x1 w32 | 7 | 9 | 1045 | 0 | 133 | D: 7 sites, 133 NonUniform |
| 3adb6fc86da11a5b | co | ScreenProbes_TraceRays_RayBinning_BVH_Shared_ShaderBinning | 172/25 | 32x1x1 w32 | 4 | 0 | 169 | 0 | 0 | E |
| 3d121c93c7f9a057 | co | GatherAlphaVBuffer | 97/17 | 32x1x1 w32 | 3 | 1 | 63 | 0 | 27 | D |
| 41d9434155880e8a | co | RaytraceVBuffer_RayBinning_ShaderBinning_Mixed | 580/47 | 32x1x1 w32 | 3 | 5 | 622 | 0 | 54 | D |
| 43ce3255529b200a | co | RTShadowTrace32TemporalHQ | 1067/138 | 32x1x1 w32 | 12 | 26 | 3190 | 0 | 61 | A: 12 sites |
| 47c46db387f30d7e | co | DeferredGather_Shared_Wave32 | 115/19 | 32x1x1 w32 | 1 | 0 | 165 | 0 | 0 | D: one RQ, fine |
| 4e816e1ef600ddcf | co | TraceShadowRays_Fullres | 131/35 | 64x1x1 w32 | 1 | 1 | 260 | 0 | 0 | B: wave64 as 2x wave32 (counter + 5 barriers) |
| 51ada146938b49a2 | co | RaytraceShadows_Shared | 38/10 | 32x1x1 w32 | 4 | 0 | 48 | 0 | 0 | C small |
| 534b3645dd344ab2 | co | RTShadowTrace32HQ_TiledFarOnly | 1874/197 | 32x1x1 w32 | 12 | 27 | 5048 | 0 | 157 | A: 12 sites |
| 559d9f0184e15fe3 | co | CS_TraceShadowRays_Checkerboard | 117/26 | 32x1x1 w32 | 1 | 1 | 575 | 0 | 0 | B |
| 5f13c9550dc4ab39 | co | IrradianceCache_ShadowTrace | 13/5 | 32x1x1 w32 | 2 | 0 | 17 | 0 | 0 | C small |
| 645f920002a6a43f | co | DeferredGather_Mixed_Wave32 | 113/19 | 32x1x1 w32 | 1 | 0 | 165 | 0 | 0 | D: one RQ, fine |
| 6871d6e4b3ac9a10 | co | CS_TransmissionVolumetrics (water in-scatter, half res) | 142/117 | 64x1x1 | 0 | 43 | 1 | 0 | 11 | G: hand-written; 39 samples, 53 heap indexings in march; candidate for fp16 |
| 693d1d787d4a22eb | co | RTShadowTrace32TemporalHQ_OneOver4RPP_Tiled | 1744/252 | 32x1x1 w32 | 18 | 51 | 2644 | 0 | 91 | A: 18 sites |
| 6d7fe7745ab9c6d8 | co | RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar | 951/64 | 32x1x1 w32 | 7 | 9 | 1022 | 0 | 133 | D |
| 7c1419b5888b6d38 | co | CS_Gather_Classified_4 (7 class dispatches a frame) | 238/64 | 8x4x1 | 0 | 34 | 691 | 0 | 0 | G: 33 samples; 8x4 groups |
| 7c649c422f6208e4 | pi | Final full-screen picture pass, 3840x2160 (ps) | 66/21 | ps | 0 | 19 | 263 | 0 | 0 | G: 58 loads + 19 samples/pixel at 4K; ~0.3 ms class |
| 7ec122fc9eedf367 | co | RTShadowTrace32TemporalHQ_OneOver8RPP_Tiled | 2215/343 | 32x1x1 w32 | 18 | 75 | 4144 | 0 | 82 | A: 18 sites, 344 KB DXIL (largest) |
| 813783478ebb80e6 | co | RTShadowTrace32TemporalHQ_TiledFarOnly | 1968/217 | 32x1x1 w32 | 12 | 33 | 5402 | 0 | 157 | A: 12 sites |
| 881646f629ed5b13 | co | RTShadowTrace32HQFarOnly | 771/99 | 32x1x1 w32 | 4 | 14 | 2780 | 0 | 53 | A: 4 sites |
| 8e5d070d8d4793ea | co | RaytraceVBuffer_RayBinning_ShaderBinning_Shared_WithFar | 1000/75 | 32x1x1 w32 | 7 | 9 | 1043 | 0 | 133 | D |
| 926c46bab3b86bd6 | co | CS_TransmissionVolumetricsSubmerged (water, camera under) | 124/64 | 64x1x1 | 0 | 27 | 1 | 0 | 10 | G: hand-written |
| 96ccb14ef981fd85 | co | CS_TraceShadowRays_Eighth | 440/94 | 32x1x1 w32 | 0 | 9 | 1552 | 0 | 24 | B |
| 9701445db7a7e2f9 | co | RTShadowTrace32TemporalHQ_OneOver4RPPFarOnly | 612/120 | 32x1x1 w32 | 2 | 24 | 1635 | 0 | 27 | A |
| 9ac4b1d124bf5473 | co | ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning | 169/21 | 32x1x1 w32 | 5 | 0 | 169 | 0 | 0 | E |
| 9ad3577822ed8af2 | co | RTShadowTrace32TemporalHQ_OneOver4RPP | 714/133 | 32x1x1 w32 | 6 | 28 | 1637 | 0 | 31 | A |
| a10179ab7eda0dc3 | co | CS_TransmissionVolumetrics_VolumePortalsOnly | 145/116 | 64x1x1 | 0 | 41 | 1 | 0 | 11 | G: hand-written |
| a1b20bc47e3c9597 | co | CS_RTDistantShadowTrace32_Tiled (directional distant shadow) | 126/30 | 32x1x1 w32 | 4 | 3 | 421 | 0 | 2 | C |
| a1bf269d5b19f025 | co | CS_SortRayTiles (radix sort, 256 thr) | 13/4 | 256x1x1 | 0 | 0 | 0 | 0 | 0 | tiny; 11 barriers inherent |
| a41f0b553a07e79d | co | RTShadowTrace32TemporalHQ_OneOver2RPP_TiledFarOnly | 2114/242 | 32x1x1 w32 | 12 | 39 | 5800 | 0 | 157 | A |
| a74a0746279f960d | co | IrradianceCache_GatherVBuffer | 211/35 | 32x1x1 w32 | 4 | 1 | 180 | 0 | 35 | D: 3 FORCE_NON_OPAQUE |
| a96bb7e19625fc8d | co | RTShadowTrace32TemporalHQ_OneOver2RPPFarOnly | 906/131 | 32x1x1 w32 | 4 | 22 | 3283 | 0 | 53 | A |
| aeb93e0888250bd3 | co | Primary_GatherVBuffer | 251/42 | 32x1x1 w32 | 4 | 1 | 203 | 0 | 35 | D: 3 FORCE_NON_OPAQUE |
| afeea48bbb9913ad | co | CS_RTDistantShadowTraceLeakPlugTemporalUpsample4X32_Tiled | 192/43 | 32x1x1 w32 | 3 | 10 | 567 | 0 | 2 | C |
| b0f711280e298008 | co | RTDistantLODLightShadow | 178/31 | 32x1x1 w32 | 5 | 12 | 438 | 0 | 0 | C: 4 sites serial |
| b1e1f8b58b12a8bb | co | RTShadowTrace32TemporalHQFarOnly | 829/112 | 32x1x1 w32 | 4 | 18 | 3018 | 0 | 53 | A |
| b1eb5db361c10621 | co | (unnamed, 12-byte records x coarse-cell textures) | 96/26 | 64x1x1 w32 | 0 | 0 | 243 | 0 | 0 | G small |
| b58eb3ca6ee46427 | co | IrradianceCache_GatherVBuffer_WithFar | 428/45 | 32x1x1 w32 | 9 | 1 | 199 | 0 | 35 | D: 8 FORCE_NON_OPAQUE |
| b8f3f7979d6bbc50 | co | CS_WriteRasterClassificationResults (1024 thr) | 17/12 | 1024x1x1 w32 | 0 | 0 | 3 | 0 | 0 | wave64 as 2x wave32 via xch[832]; small |
| b96880482a17f632 | co | CS_ProjDecalReduceClassification_Vectorized | 18/11 | 64x1x1 | 0 | 0 | 29 | 18 | 3 | small |
| be1e7049f0bd75d0 | co | DeferredGather_Shared (wave64 console) | 113/19 | 64x1x1 w32 | 1 | 0 | 165 | 0 | 0 | D: 2x wave32 + barrier; one RQ |
| be59cd593738e557 | co | PPR_Raytrace (planar/screen reflections) | 115/18 | 32x1x1 w32 | 4 | 8 | 308 | 0 | 0 | D |
| c07823591d4c66c0 | co | (unnamed, 2 records/group variant of b1eb5db3) | 97/26 | 64x1x1 w32 | 0 | 0 | 243 | 0 | 0 | G small |
| c2d3fdeffa839418 | co | RTShadowTrace32TemporalHQ_OneOver2RPP | 1144/156 | 32x1x1 w32 | 12 | 30 | 3455 | 0 | 61 | A |
| c3f65a5eb6b8cbb3 | pi | Depth-slice item binning (ps, per grid cell) | 106/26 | ps | 0 | 0 | 500 | 0 | 0 | G: 500 precise |
| c4183d3cbee28e8e | co | CS_ProjDecalResolve_Vectorized | 58/34 | 64x1x1 | 0 | 2 | 311 | 165 | 4 | G: 165 mul_legacy |
| c44697c4f620d86e | co | DeferredGather_Mixed (wave64 console) | 113/19 | 64x1x1 w32 | 1 | 0 | 165 | 0 | 0 | D |
| ca91c1392fd098a4 | co | ScreenProbes_TraceRays_BVH_Shared_ShaderBinning_WithFar | 307/34 | 64x1x1 w32 | 5 | 0 | 177 | 0 | 0 | E: 13 barriers, LDS[1027] |
| caf96a3229145fa6 | co | CollisionRaytraced (particles vs scene) | 260/52 | 64x1x1 w32 | 1 | 20 | 403 | 0 | 6 | F: wave64 as 2x wave32 |
| d3c330847c597f3c | co | CS_ClassifyTilesOptimised_v2 (underwater mask) | 19/8 | 32x1x1 | 0 | 0 | 11 | 0 | 0 | tiny |
| d50c03da6d935d87 | co | RTShadowTrace32TemporalHQ_OneOver8RPP | 971/189 | 32x1x1 w32 | 6 | 44 | 2637 | 0 | 31 | A |
| d5f6125b52723fc9 | co | ScreenProbes_TraceRays_BVH_Mixed_ShaderBinning_WithFar | 307/34 | 64x1x1 w32 | 5 | 0 | 177 | 0 | 0 | E |
| d72397c79be4bd1a | co | Underwater mask combine, BoundsCheck | 13/4 | 16x16x1 | 0 | 0 | 4 | 0 | 0 | tiny |
| dbdbf36298727135 | co | TraceShadowRays_FullAdaptive | 544/97 | 32x1x1 w32 | 0 | 4 | 1966 | 0 | 24 | B: 4 RQ copies; trace 2 depends on wave agreement (wave32 vs console 64 changes how often it runs) |
| e4a9f58e3acfcf7b | co | CS_ProjDecalResolve_Scalarized | 68/34 | 64x1x1 | 0 | 2 | 316 | 140 | 3 | G: 140 mul_legacy |
| e8c962358d862e3f | co | CS_RTDistantShadowTraceLeakPlug32_Tiled | 143/31 | 32x1x1 w32 | 5 | 3 | 454 | 0 | 1 | C |
| e9c39e7efe3c508d | co | RTShadowTrace32HQ | 1006/125 | 32x1x1 w32 | 12 | 22 | 2952 | 0 | 61 | A |
| ecbdc68c0c21db6f | co | CS_ClassifyTilesOptimised_v2 BoundsCheck | 20/8 | 32x1x1 | 0 | 0 | 11 | 0 | 0 | tiny |
| f22a76fcb967ee59 | co | ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar | 249/25 | 32x1x1 w32 | 7 | 0 | 177 | 0 | 0 | E |
| f607780aa8e502d0 | co | IrradianceCache_ShadowTrace_WithFar | 17/6 | 32x1x1 w32 | 3 | 0 | 33 | 0 | 0 | C small |
| f656e96a62bb116b | co | RTShadowTrace32TemporalHQ_OneOver8RPPFarOnly | 865/175 | 32x1x1 w32 | 2 | 40 | 2635 | 0 | 27 | A |
| f76abe011ea678b3 | co | ScreenProbes_TraceRays_BVH_Mixed_ShaderBinning | 193/29 | 64x1x1 w32 | 3 | 0 | 169 | 0 | 0 | E: 13 barriers, LDS[1027] |
| fb515ca95d694c18 | co | RTShadowTrace32HQ_Tiled | 2833/275 | 32x1x1 w32 | 36 | 51 | 5564 | 0 | 172 | A: 36 sites |
| ffd9788ba9fec033 | co | RTShadowTrace32TemporalHQ_OneOver2RPP_Tiled | 3099/325 | 32x1x1 w32 | 36 | 63 | 6316 | 0 | 177 | A: 36 sites, 326 KB DXIL |

(B rows show RQ 0: their queries are in `trace_shadow_rays.hlsli`.)

## 2. Candidates, ranked for this card

1. **RTShadowTrace32 family (A, 20 files; one template fixes all).** `1250dc0656b3c091` (297 KB DXIL),
   `ffd9788ba9fec033` (326), `7ec122fc9eedf367` (344), `fb515ca95d694c18`, `693d1d787d4a22eb`, ... Each is the
   whole console program with up to 36 inlined query sites: 12 code paths x (near, continuation, far); site table
   at `1250dc0656b3c091.compute.hlsl:66-101`, a site at `:6955-7010`. On RDNA 3 every site is a separate
   traversal loop: huge code, high VGPRs (low occupancy), I-cache misses, and long driver compiles (hitches the
   first time a variant is used: a spike source). Changes: (a) one `RayQuery` in a loop over the (at most 3)
   segments of the lane's path, ray/structure/flags/mask chosen per iteration (`scene0`/`scene1`, flags
   runtime), so the traversal is emitted once; (b) template flags `ACCEPT_FIRST_HIT_AND_END_SEARCH |
   SKIP_PROCEDURAL_PRIMITIVES` on the near sites too (now plain ACCEPT_FIRST, `:6973`, `:7309`, `:9023`);
   (c) drop `precise` (5,919 here); (d) do not carry the walk's "scratch" values through the query
   (`:7372-7382`), recompute after it. Expect fewer VGPRs and much smaller DXIL; verify with `LARP_CARD_TIMES`.
2. **Facing-body walks with `FORCE_NON_OPAQUE` (D/E):** `3592426e3e9142d8` and `b58eb3ca6ee46427` (8 each,
   `static RayQuery` at `3592426e...:235-242`, traces `:817`, `:1971` with flags 2 = FORCE_NON_OPAQUE),
   `aeb93e08`, `a74a0746`, `36f04a4e`, screen probes `0f9382de/f76abe01/ca91c139/d5f6125b/306e8053/3adb6fc8/
   9ac4b1d1/f22a76fc`, V-buffers (e.g. `08e50a381bf0a55d.compute.hlsl:5265-5294`). Every triangle candidate
   returns to the shader (min of front-face t, commit of back faces). Rewrite as opaque closest-hit queries:
   one closest hit; if it is back-facing, done; if front-facing, its t is the front min and a second query with
   `CULL_FRONT_FACING_TRIANGLES` (t max as before) gives the back face. Hardware-only traversal, no shader round
   trips. Not bit-exact with the candidate-order-dependent console walk; check GI/reflections visually. Make the
   queries locals.
3. **`191ecaed66eea3b1` CS_ShadowRenderTiledCascades** (runs every frame, RT or not; 169 KB DXIL). It is the
   console ISA emulated one instruction per statement: 3,634 `if (ex)` guards, 718 `mul_legacy` (`:204`,
   select + mul), `vmax`/`vmin` -0 emulation (`:206`), 89 SampleLevel + 6 SampleCmpLevelZero, 256 threads, no
   WaveSize (`:263`). Rewrite in structured HLSL: plain mul/max where operands cannot be +-0 x inf (as
   `3592426e`'s header shows how to prove), PCF via `GatherCmpRed`/`SampleCmpLevelZero` taps, `min16float`
   weights with `-enable-16bit-types` or relaxed precision, and A/B `[WaveSize(64)]` (texture-bound coherent
   work often favors wave64 on RDNA 3).
4. **CS_TraceShadowRays_* (B) via `trace_shadow_rays.hlsli:168-217`.** The alpha-test body reads per lane through
   `NonUniformResourceIndex` (24 per program): on AMD each is a waterfall loop; the console was wave-coherent
   (`:19-24`). Add a fast path: `if (WaveActiveAllEqual(slot))` use `WaveReadLaneFirst(slot)` (scalar
   descriptor, one fetch), else the per-lane path. Also two inlined query copies per trace (heap slot vs fixed
   view): one query with the structure picked before it, if the binding allows. Plus `precise` removal (1-2k).
5. **Console-wave64 programs split into 2 x wave32:** `2561af9577c47289` (light atlas, `meet[26]` `:141`, 7
   barriers, `[WaveSize(32)]` `:10029`), `07c93bfb77fecebb` (LDS 1155 dwords, 6 barriers), `4e816e1ef600ddcf`
   (`:11-12`, `:2195`), `0f9382de/f76abe01/ca91c139/d5f6125b` (LDS 1027, 13 barriers), `caf96a32`, `be1e7049`,
   `c44697c4`, `b8f3f797`. This card reports `max=64`, so `[WaveSize(64)] [numthreads(64,1,1)]` with
   `WaveActive*`/`WavePrefix*`/`WaveReadLaneAt` replaces the LDS meetings and barriers. Best for non-RT
   `2561af95`; for RT ones measure (wave32 usually traces better on RDNA 3).
6. **Cheap global A/B:** compile the whole set with `-Dprecise=` (preprocessor removes the keyword) into a
   second folder and switch with `LARP_SHADER_REPLACE=<folder>`. Results drift by float rounding only; mul_legacy
   and -0 handling are selects, unaffected.

Outside the replacements, the timing run points at `456f02b52910aabc` (pixel, PS_CompositeIndirectDrawBlend,
~3 ms) and computes `34fb51b8a0312e82`, `919bafe017d59512`, `39f0e9aeb156a61c`: new replacements there may pay
more than tuning these 85.

## 3. How to measure

- **`LARP_CARD_TIMES=1`** (any build; `crates/larp-gpu/src/cardzones.rs:105-110`, report `:830-935`, printed
  after the fps line every 5 s, `host.rs:13013-13022`). A timestamp wherever a list's work changes program;
  sums per name per queue. Log line: `the card's time by what ran (LARP_CARD_TIMES), per frame over N frames:
  graphics queue X ms in K kinds, compute queue Y ms ...; the heaviest as ms a frame (stretches a frame, the
  longest stretch in ms): <name> [compute <hash>] 1.234 (2.0, 0.700); ...; the draws ... the heaviest thirty`.
  Name programs with **`LARP_SHADER_NAMES=<file>`** (lines `hash<TAB>name`, `cardzones.rs:960-978`). Caveats: a
  stretch runs to the next mark (includes trailing barriers/clears), queues overlap, 4095 marks per list
  (`marks not taken` counted). Followed by the `between lists` gaps and wait lines.
- **`LARP_GPU_TIMING=1`** (diagnostics builds only; `host.rs:2640-2646`): each list is sent and waited alone, so
  fps is not representative (`late()` off, `host.rs:3722-3725`), but per command: `the card's time by command
  (timing run): 0.95 ms a frame in 1.0 commands a frame, the longest 1.31 ms: dispatch [compute 34fb51b8...]`,
  `the card's time by list (timing run) ...`, and with `LARP_LOG=debug` `the programs that walk structures X ms
  a frame: <name> ...` (`bvh.rs:286-316`).
- **`LARP_FRAMETIMES=<file>`** (`frametimes.rs`): one line per present, microseconds; for 1% lows and spikes.
- A/B switches: `LARP_SHADER_REPLACE=<folder>` (another compiled set) or `=0` (all off);
  `LARP_NATIVE_SHADERS="<hash> <hash>"` drops chosen replacements back to the translation
  (`shader_replace.rs`, `read`). On an NVIDIA GPU the replacements of `NOT_ON_NVIDIA` are dropped the
  same way (`191ecaed66eea3b1`: the driver's compile never ends and fills the PC's memory, issue #97;
  the four `CS_ProjDecal*` programs: decals land on the wrong surfaces, car paint striped or green);
  `LARP_SHADER_REPLACE_NVIDIA=all` keeps them. The `shader replaced ... blake3=` line proves which bytes
  were used.
- Compile: `scripts\shader-replace.ps1 -Source <hlsl dir> -Out <dir> -Only <hash>` (cs_6_6, -O3 -HV 2021
  -Qstrip_reflect). Same spot, alternate A/B rounds (noise about +-0.5 fps release).

## 4. Other RDNA 3 knobs in larp

- `LARP_HOST_MAX_WAVE` / `LARP_HOST_WAVE` (`host.rs:1855-1867`; offline `apps/larp/src/translate.rs:182`):
  default here 64. `=32` makes the translator split console wave64 programs into wave32 forms where exact
  (`crates/larp-shader/src/emit/lower.rs:2496-2520`, `host_uses_wave32` `:2187`). Translation-wide A/B; part of
  the shader-cache key (`lib.rs:91-100`), so first run recompiles.
- `LARP_LOOP_EXIT`, `LARP_JOIN_EDGES` (`emit/mod.rs:210-238`): on by default on Windows, measured on RX 7900 XT
  (256 -> 144 and 144 -> 72 VGPRs). Leave on.
- `LARP_SHADER_OPT` (`emit/mod.rs:240-257`): clean-up passes, all by default; only for bisecting.
- `LARP_BVH_FENCES=0|1` (`lower.rs:1989-2000`): UAV fences in BVH-builder atomics, on for AMD; `0` might save
  build time, risk of broken structures.
- `LARP_SHADER_LOOP_LIMIT`, `LARP_LOOP_REPORT` (diagnostics, `emit/mod.rs:141-175`): find loops that run to the
  limit (runaway loops are a spike source).
- `LARP_MESH_EDGE_FLAGS=1` (`emit/mod.rs:925-936`): correctness of mesh primitive indices, not speed. No mesh
  wave-size switch exists. `LARP_AMD_GLASS_PREPASS` is a crash workaround.
- Replacements fix their own wave size; the README's "host waves are 32 lanes on this card"
  (`shader-src/README.md:143-144`) is not true of the 7900 XTX.
