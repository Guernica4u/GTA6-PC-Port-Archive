#!/usr/bin/env bash
# One row per four-minute game run. Pass result directories in run order.
set -eu
export LC_ALL=C
if [ "$#" -eq 0 ]; then
    echo "usage: bash tools/cap-exchange-summary.sh BENCHMARK_DIR [...]" >&2
    exit 2
fi
printf 'arm\tfps\tp99_ms\thitches_per_min\twait_start\twait_end\twait_peak\tup\texchange_down\tcold_down\tquick_returns\trefused\tdirectory\n'
for dir do
    awk -F, -v dir="$dir" '
      FILENAME == ARGV[1] {split($0,kv,"="); stats[kv[1]]=kv[2]; next}
      FNR == 1 {if ($0 != "seconds,live_bytes,device_free_mib,waiting,up,exchange_down,cold_down,quick_returns,driver_refused") bad=1; next}
      $1 >= 60 {
        if (!n++) {first=$1; start=$4; for(i=5;i<=9;i++) base[i]=$i}
        last=$1; end=$4; if($4>peak) peak=$4; for(i=5;i<=9;i++) final[i]=$i
      }
      END {
        if (bad || stats["title_room_mib"] != 512 || stats["seconds"] < 175 || stats["seconds"] > 185 ||
            stats["cap_exchange"] !~ /^[01]$/ || !("p99_ms" in stats) || !("over_200_ms_per_min" in stats) ||
            n < 2 || last-first < 170) {print "Invalid or incomplete 512 MiB run: " dir > "/dev/stderr"; exit 1}
        printf "%s\t%s\t%s\t%s\t%d\t%d\t%d", stats["cap_exchange"] ? "B" : "A", stats["average"],
          stats["p99_ms"], stats["over_200_ms_per_min"], start,end,peak
        for(i=5;i<=9;i++) printf "\t%d",final[i]-base[i]
        printf "\t%s\n",dir
      }' "$dir/bench_stats.txt" "$dir/residency.csv"
done
