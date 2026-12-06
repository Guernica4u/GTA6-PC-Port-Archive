#!/usr/bin/env python3
"""Unit tests for tools/bench-abba.py."""

import importlib.util
import json
import sys
sys.dont_write_bytecode = True
import tempfile
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path

TOOL_PATH = Path(__file__).resolve().parent / "bench-abba.py"
SPEC = importlib.util.spec_from_file_location("bench_abba", TOOL_PATH)
assert SPEC and SPEC.loader
bench_abba = importlib.util.module_from_spec(SPEC)
sys.modules["bench_abba"] = bench_abba
SPEC.loader.exec_module(bench_abba)


def _iso(base: datetime, offset_s: float) -> str:
    t = base + timedelta(seconds=offset_s)
    return t.strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def _write_synthetic_log(
    path: Path,
    fps_indoor: float = 40.0,
    fps_storm: float = 20.0,
    fg: bool = False,
    pso_made_post_world: int = 0,
    gpu_busy_indoor: float = 98.0,
    gpu_busy_storm: float = 84.0,
    use_world_marker: bool = True,
) -> None:
    base = datetime(2026, 12, 6, 12, 0, 0, tzinfo=timezone.utc)
    lines = [
        f"\x1b[2m{_iso(base, 0.0)}\x1b[0m  INFO victory_gpu::host: host D3D12 device ready",
        f"{_iso(base, 5.0)}  INFO stats: frame fps=500.0 frame_ms=2.0 draws=12 preparing_ms=0.5 gpu_wait_ms=0.1",
    ]
    t_world = 10.0
    if use_world_marker:
        lines.append(f"{_iso(base, t_world)}  INFO victory_gpu::host: benchmark: world_start draws=4200")

    # Simulate 60 s of world time: [0..35 s] indoor, [35..60 s] storm
    t = 0.0
    frame = 1
    while t < 60.0:
        in_storm = t >= 35.0
        fps = fps_storm if in_storm else fps_indoor
        dt_s = 1.0 / fps
        ts = t_world + t
        if fg:
            lines.append(
                f"{_iso(base, ts)}  INFO victory_gpu::framegen: present timing "
                f"frame={frame} status=0 kind=real generated=false"
            )
            lines.append(
                f"{_iso(base, ts + dt_s * 0.5)}  INFO victory_gpu::framegen: present timing "
                f"frame={frame} status=0 kind=gen generated=true"
            )
        else:
            lines.append(
                f"{_iso(base, ts)}  INFO victory_gpu::framegen: present timing "
                f"frame={frame} status=0 kind=real generated=false"
            )
        if frame % 15 == 1:
            busy = gpu_busy_storm if in_storm else gpu_busy_indoor
            idle = 12.0 if in_storm else 0.5
            sender = 34.0 if in_storm else 16.0
            gpu_w = 8.0 if in_storm else 9.0
            prep = 9.5 if in_storm else 4.5
            draws = 4400 if in_storm else 1500
            lines.append(
                f"{_iso(base, ts)}  INFO stats: frame fps={fps:.2f} frame_ms={1000.0/fps:.2f} "
                f"draws={draws} preparing_ms={prep:.2f} gpu_wait_ms={gpu_w:.2f}"
            )
            lines.append(
                f"{_iso(base, ts)}  INFO stats: sender submissions=24.0 busy_ms={sender:.2f}"
            )
            lines.append(
                f"{_iso(base, ts)}  INFO stats: clock idle_ms={idle:.2f} busy_percent={busy:.1f}"
            )
        t += dt_s
        frame += 1

    if pso_made_post_world > 0:
        lines.append(
            f"{_iso(base, t_world + 55.0)}  INFO victory_gpu::pipeline::make: "
            f"host pipelines all made made={pso_made_post_world} loaded=100 started_early=100"
        )
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


class BenchAbbaTests(unittest.TestCase):
    def test_score_log_strata_and_bottleneck_classification(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            log = Path(td) / "run.log"
            _write_synthetic_log(log, fps_indoor=40.0, fps_storm=20.0, fg=True)
            strata = bench_abba.parse_strata_arg("indoor:10:35,storm:35:60")
            res = bench_abba.score_log(log, warmup_s=10.0, strata=strata)
            self.assertTrue(res["valid"])
            self.assertTrue(res["fg_detected"])
            self.assertEqual(res["world_start_source"], "benchmark_world_start")
            self.assertAlmostEqual(res["boot_to_world_s"], 10.0, delta=0.1)
            self.assertAlmostEqual(res["strata"]["indoor"]["base_fps"], 40.0, delta=0.5)
            self.assertAlmostEqual(res["strata"]["indoor"]["displayed_fg_fps"], 80.0, delta=1.5)
            self.assertEqual(res["strata"]["indoor"]["telemetry"]["bottleneck"], "gpu-bound")
            self.assertAlmostEqual(res["strata"]["storm"]["base_fps"], 20.0, delta=0.5)
            self.assertEqual(res["strata"]["storm"]["telemetry"]["bottleneck"], "mixed")
            self.assertAlmostEqual(
                res["strata"]["storm"]["telemetry"]["sender_minus_gpu_wait_ms"], 26.0, delta=0.1
            )

    def test_score_log_falls_back_to_draws_threshold_without_marker(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            log = Path(td) / "run.log"
            _write_synthetic_log(log, use_world_marker=False)
            res = bench_abba.score_log(log, warmup_s=10.0)
            self.assertTrue(res["valid"])
            self.assertEqual(res["world_start_source"], "stats_draws_threshold")

    def test_abba_computes_e_ctrl_and_clears_noise(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            p = Path(td)
            _write_synthetic_log(p / "a1.log", fps_indoor=40.0, fps_storm=20.0)
            _write_synthetic_log(p / "b1.log", fps_indoor=44.0, fps_storm=24.0)
            _write_synthetic_log(p / "b2.log", fps_indoor=43.8, fps_storm=23.8)
            _write_synthetic_log(p / "a2.log", fps_indoor=39.8, fps_storm=19.8)
            strata = bench_abba.parse_strata_arg("indoor:10:35,storm:35:60")
            arms = [
                bench_abba.score_log(p / name, warmup_s=10.0, strata=strata)
                for name in ("a1.log", "b1.log", "b2.log", "a2.log")
            ]
            abba = bench_abba.compute_abba_summary(*arms)
            self.assertTrue(abba["all_arms_valid"])
            storm_fps = abba["sections"]["storm"]["base_fps"]
            self.assertGreater(storm_fps["mean_d"], 3.5)
            self.assertLess(storm_fps["e_ctrl"], 0.4)
            self.assertTrue(storm_fps["clears_e_ctrl"])
            self.assertTrue(storm_fps["both_pairs_improve"])

    def test_run_early_aborts_on_b1_pso_miss(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            p = Path(td)
            ro_dir = p / "saves"
            ro_dir.mkdir()
            (ro_dir / "slot1.sav").write_bytes(b"immutable-save-bytes")

            helper = p / "emit.py"
            helper.write_text(
                "import sys\n"
                "from pathlib import Path\n"
                f"sys.path.insert(0, {str(TOOL_PATH.parent)!r})\n"
                "import importlib.util\n"
                f"spec = importlib.util.spec_from_file_location('t', {str(Path(__file__).resolve())!r})\n"
                "mod = importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)\n"
                "misses = int(sys.argv[1])\n"
                "tmp = Path(sys.argv[2])\n"
                "mod._write_synthetic_log(tmp, pso_made_post_world=misses)\n"
                "sys.stdout.write(tmp.read_text())\n",
                encoding="utf-8",
            )
            out_dir = p / "out"
            rc = bench_abba.main(
                [
                    "run",
                    "--ctrl-cmd",
                    f"{sys.executable} -B {helper} 0 {p / 'tmp_ctrl.log'}",
                    "--cand-cmd",
                    f"{sys.executable} -B {helper} 3 {p / 'tmp_cand.log'}",
                    "--out-dir",
                    str(out_dir),
                    "--warmup-s",
                    "10",
                    "--max-pso-misses",
                    "0",
                    "--ro-dir",
                    str(ro_dir),
                ]
            )
            self.assertEqual(rc, 2)
            summary = json.loads((out_dir / "abba_summary.json").read_text(encoding="utf-8"))
            self.assertTrue(summary["early_aborted"])
            self.assertIn("pso_misses:3>0", summary["abort_reasons"])
            self.assertIn("A1", summary["arms"])
            self.assertIn("B1", summary["arms"])
            self.assertNotIn("B2", summary["arms"])
            self.assertNotIn("A2", summary["arms"])

    def test_ro_manifest_detects_single_byte_tamper(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            f = d / "save.bin"
            f.write_bytes(b"hello")
            m1 = bench_abba.compute_dir_manifest(d)
            f.write_bytes(b"hellp")
            m2 = bench_abba.compute_dir_manifest(d)
            self.assertEqual(bench_abba.diff_manifests(m1, m2), ["modified:save.bin"])


if __name__ == "__main__":
    unittest.main()
