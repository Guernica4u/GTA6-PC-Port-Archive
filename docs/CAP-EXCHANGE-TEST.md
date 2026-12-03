# Test title-cap page exchange at 512 MiB

This experiment targets the plateau reported on the RX 6700 XT in
[upstream #303](https://github.com/lobomfz/VIctory-xmem/pull/303#issuecomment-7390057240).
The two arms use the same binary and title budget. Only arm B enables exchange.

## Local planner replay

```sh
cargo test --locked -p victory-gpu --features diagnostics --lib replay_five_thousand_waiters -- --nocapture
```

The simulated driver starts with 8,192 resident pages and 5,000 fixed requests.
With enough eligible victims and all moves accepted, 450 passes serve zero
requests with exchange disabled and 3,600 with it enabled. With 64 eligible
victims, 64 requests are served. A rejected demotion creates no promotion room.

## Matched hardware runs

Build once on Linux with the project RADV/Wine stack. Record commit, GPU, driver,
resolution and preset. Warm the shaders once. Restore the same city save before
each session and repeat the same camera movement or input script. Keep RT off.

```sh
PROFILE=diag ./build.sh
export EXE="$PWD/target/x86_64-pc-windows-msvc/diag/victory.exe"

cap_run() {
  ./run.sh play BENCH_ONCE=1 VICTORY_BENCH=nort VICTORY_BENCH_MINUTES=4 \
    VICTORY_BENCH_TITLE_512=1 VICTORY_PAGE_CAP_EXCHANGE="$1" \
    VICTORY_PAGES=1 \
    VICTORY_PAGE_PASS_MS=400 VICTORY_PAGE_MOVE_MB=32 VICTORY_PAGE_ADAPTIVE=0 \
    VICTORY_LOG=info
}
```

Run eight four-minute sessions in order **A B B A A B B A**. Use
`cap_run 0` for A and `cap_run 1` for B. Keep the output directory from each run.
The first minute is warm-up. Check that the benchmark reports a 512 MiB title
budget and that A reproduces the persistent waiting queue.

```sh
bash tools/cap-exchange-summary.sh "$A1" "$B1" "$B2" "$A2" "$A3" "$B3" "$B4" "$A4"
```

Please share the per-run summary or the eight pairs of `bench_stats.txt` and
`residency.csv`. Compare successful promotions and exchange demotions alongside
P99 frame interval, frames over 200 ms per minute, FPS, quick returns and refused
moves. The waiting count can also fall when demand disappears. Report crashes,
driver faults or visible regressions together with the affected arm.
