import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile

root = Path.cwd()
fixtures = root / "tools/dr23-fence-timing"
baseline_pin = "b087632d3a2ee7059324f8b261083758b92bbf2d"
candidate_pin = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
print("DR23_FENCE_PINS", baseline_pin, candidate_pin, flush=True)
scratch = Path(tempfile.mkdtemp(prefix="fence-ab-"))
trees = {}
bins = {}
env = dict(os.environ, VICTORY_D3D12_WARP="1", CARGO_TARGET_DIR=str(scratch / "target"))

for arm, pin in [("baseline", baseline_pin), ("candidate", candidate_pin)]:
    tree = scratch / arm
    subprocess.run(["git", "worktree", "add", "--detach", str(tree), pin], check=True)
    trees[arm] = tree
    for target, fixture in [("queue/behind.rs", "queue.rs"), ("host.rs", "relay.rs")]:
        with (tree / "crates/victory-gpu/src" / target).open("a", encoding="utf-8") as f:
            f.write((fixtures / fixture).read_text(encoding="utf-8"))
    cmd = ["cargo", "test", "--locked", "-p", "victory-gpu", "--release", "--lib", "--no-run", "--message-format=json"]
    result = subprocess.run(cmd, cwd=tree, env=env, stdout=subprocess.PIPE, text=True, check=True)
    artifacts = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    exe = next(a["executable"] for a in artifacts if a.get("reason") == "compiler-artifact" and a.get("executable") and a.get("profile", {}).get("test") and a["target"]["name"] == "victory_gpu")
    # Keep both independently compiled binaries, even if Cargo reuses a filename.
    import shutil
    bins[arm] = scratch / (arm + ".exe")
    shutil.copyfile(exe, bins[arm])

def measure(arm):
    result = subprocess.run([str(bins[arm]), "dr23_fence_timing", "--nocapture", "--test-threads=1"], cwd=trees[arm], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=180)
    if result.returncode:
        print(result.stdout, flush=True)
        result.check_returncode()
    values = {}
    for kind, ns in re.findall(r"DR23_FENCE_TIMING (immediate|blocked|relay|signal_only|met_wait_only) (\d+)", result.stdout):
        values.setdefault(kind, []).append(int(ns))
    assert set(values) == {"immediate", "blocked", "relay", "signal_only", "met_wait_only"} and all(len(v) == 4 for v in values.values()), result.stdout
    return {k: statistics.median(v) for k, v in values.items()}

measure("baseline")
measure("candidate")
deltas = {k: [] for k in ("immediate", "blocked", "relay", "signal_only", "met_wait_only")}
for pair in range(16):
    arms = ["baseline", "candidate"] if pair % 2 == 0 else ["candidate", "baseline"]
    results = {arm: measure(arm) for arm in arms}
    for kind in deltas:
        b, c = results["baseline"][kind], results["candidate"][kind]
        delta = (c / b - 1) * 100
        deltas[kind].append(delta)
        print(f"DR23_FENCE_PAIR {kind} {pair} baseline_ns={b} candidate_ns={c} delta_pct={delta:+.6f}", flush=True)
gates = {k: statistics.median(v) for k, v in deltas.items()}
for kind, delta in gates.items():
    print(f"DR23_FENCE_GATE {kind} {delta:+.6f}", flush=True)
assert all(delta <= 0 for delta in gates.values()), gates
