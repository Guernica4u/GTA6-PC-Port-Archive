#!/bin/bash
# Samples the AMD card's load, memory controller load, power and clocks twice a
# second while the game runs, into local/perf/samples-<start>.csv (UTC
# timestamps, as in the game log). Start it before the game: it waits for the
# game, prints SESSION_START with the file's name, and ends with SESSION_END
# when the game exits. tools/analyze.py reads the file beside the game's log.
root=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)
dev=
for d in /sys/class/drm/card*/device; do
  if [ "$(cat "$d/vendor" 2>/dev/null)" = 0x1002 ] && [ -r "$d/gpu_busy_percent" ]; then
    dev=$d
    break
  fi
done
if [ -z "$dev" ]; then echo "no AMD card with gpu_busy_percent under /sys/class/drm"; exit 1; fi
hw=$(echo "$dev"/hwmon/hwmon*)
out_dir=$root/local/perf
mkdir -p "$out_dir"
until pgrep -f 'victory.exe run' >/dev/null; do sleep 2; done
out=$out_dir/samples-$(date +%Y%m%d-%H%M%S).csv
echo "SESSION_START $out"
echo "utc,gpu_busy,mem_busy,power_w,sclk_mhz,mclk_mhz" > "$out"
while pgrep -f 'victory.exe run' >/dev/null; do
  printf '%s,%s,%s,%s,%s,%s\n' "$(date -u +%Y-%m-%dT%H:%M:%S.%3N)" \
    "$(cat "$dev/gpu_busy_percent")" "$(cat "$dev/mem_busy_percent")" \
    "$(( $(cat "$hw/power1_average" 2>/dev/null || echo 0) / 1000000 ))" \
    "$(( $(cat "$hw/freq1_input" 2>/dev/null || echo 0) / 1000000 ))" \
    "$(( $(cat "$hw/freq2_input" 2>/dev/null || echo 0) / 1000000 ))" >> "$out"
  sleep 0.5
done
echo "SESSION_END $out $(wc -l < "$out") samples"
