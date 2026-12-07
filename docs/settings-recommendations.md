# Recommended Settings (`larp recommend`)

`larp recommend` turns a graphics card's VRAM, the PC's RAM and the GPU vendor
into a starting set of launch options and `F10` menu choices. It is a small
offline command: it reads no game or Larp files, asks no driver, and never starts the game.

The numbers come from the VRAM table in
**[Setup, Quick Start & Save Migration](setup-and-quickstart.md#step-4--choose-series-scmd-or-series-xcmd-by-vram)**.
Use the result as a starting point, then adjust while watching the `F9`
performance panel.

---

## Usage

```powershell
# 8 GB NVIDIA card
& "C:\path\to\Larp\bin\larp.exe" recommend --vram 8192

# 12 GB AMD card with the GPU name shown in the report
& "C:\path\to\Larp\bin\larp.exe" recommend --vram 12288 --ram 32 --vendor amd --gpu "RX 6700 XT"

# One stable JSON object for scripts
& "C:\path\to\Larp\bin\larp.exe" recommend --vram 16384 --ram 32 --vendor nvidia --json
```

| Flag | Required | Meaning |
|---|---|---|
| `--vram <MB>` | Yes | The card's VRAM in megabytes. `8192` = 8 GB, `16384` = 16 GB. Zero, non-numeric and values above 1 TiB are rejected. |
| `--ram <GB>` | No | Installed system RAM in gigabytes. Also accepted as `--ram-gb`. |
| `--vendor <name>` | No | `nvidia`, `amd` or `intel`, case-insensitive. Default `unknown`. |
| `--gpu <name>` | No | Display-only GPU name for the report. It is never parsed. |
| `--json` | No | Print one JSON object instead of Markdown. |

`--vram-mb` is accepted as an alias of `--vram`.

---

## What It Recommends

| VRAM | Launcher | `stream_budget` | `F10` settings |
|---|---|---|---|
| **16–32 GB** | `series-x.cmd` | default (leave unset) | Quality, Frame Gen 2x–4x, Texture detail full, Reflex on |
| **12 GB** | `series-s.cmd` | default (use `3000` with `series-x.cmd`) | Quality or Balanced, Frame Gen 2x, Texture detail full |
| **8–10 GB** | `series-s.cmd` | `2500` | Quality or Balanced, Frame Gen 2x, Texture detail 1 level down |
| **6 GB** | `series-s.cmd` | `1500` | Performance, Frame Gen off, Texture detail 2 levels down |
| **below 6 GB** | `series-s.cmd` | `1024` | Performance, Frame Gen off, Texture detail 2 levels down, 936p or 720p |

On a 12 GB card the command uses `series-s.cmd`; `series-x.cmd` with
`stream_budget = 3000` is the table's alternative if you prefer 4K output.
Below 6 GB it suggests `1664x936` (4–6 GB) or `1280x720` (under 4 GB) and adds
a warning, because that row is outside the documented table.

### Vendor and upscaler

| `--vendor` | Upscaler |
|---|---|
| `nvidia` | DLSS |
| `amd` or `intel` | FSR |
| absent or `unknown` | DLSS if available, else FSR |

NVIDIA Reflex is an NVIDIA driver feature, so AMD and Intel reports leave it
off and note the driver's own low-latency option instead.

### System RAM

- **Below 16 GB:** the command warns, reduces the output size one supported
  step (4K to 1440p, 1080p to 936p) and caps `stream_budget` at `2000` MB.
- **Exactly 16 GB:** it warns to keep a system-managed pagefile and close
  memory-heavy apps, but does not change the VRAM-based settings.
- RAM is not used to raise the VRAM tier: a small card with lots of RAM still
  follows its VRAM row.

### Card budget

The reports also set `--card-budget` on the direct `larp.exe run` command. The
value is about **75% of the card's VRAM, rounded down to a 256 MB step**:

| VRAM | Card budget |
|---|---|
| 6 GB | 4608 MB |
| 8 GB | 6144 MB |
| 10 GB | 7680 MB |
| 12 GB | 9216 MB |
| 16 GB | 12288 MB |
| 24 GB | 18432 MB |

The remaining quarter is headroom for Windows, overlays, browsers and driver
allocations, so the layer has a ceiling that still lets those fit. The value is
a ceiling, not an amount to fill; the stream budget controls how much of it
the title's streaming may use.

---

## Output

The default report includes copy-paste blocks for:

1. `series-s.cmd` or `series-x.cmd` (run it from the `Larp\` folder);
2. the `options.ini` lines (`stream_budget`, plus `resolution` when the profile
   changes it);
3. a direct `larp.exe run ... --stream-budget ... --card-budget ...` command;
4. the `F10` choices for upscaler, upscaler mode, frame generation, texture
   detail and Reflex;
5. warnings and notes, including the reminder that the result is a starting
   point rather than a guarantee.

`--json` emits one object with the same fields:

```json
{
  "vram_mb": 8192,
  "ram_gb": 32,
  "vendor": "nvidia",
  "gpu": "NVIDIA GeForce RTX 3070",
  "tier": "8-10 GB",
  "launcher": "series-s.cmd",
  "stream_budget_mb": 2500,
  "resolution": null,
  "card_budget_mb": 6144,
  "upscaler": "dlss",
  "upscaler_mode": "quality or balanced",
  "frame_generation": "2x",
  "texture_detail": "1 level down",
  "reflex": "on",
  "warnings": [],
  "notes": ["..."]
}
```

`ram_gb`, `gpu`, `stream_budget_mb` and `resolution` are `null` when absent;
`stream_budget_mb: null` means the launcher's default. Strings are JSON-escaped,
so quotes and backslashes in `--gpu` are safe.

---

## Why These Values

- **Series X vs Series S:** Series X allocates larger heaps and ray-tracing
  pools, so it is recommended only from 16 GB. 8–12 GB cards use Series S,
  whose native output is 1080p.
- **Stream budget:** lower values keep streamed textures inside the card's
  memory. The documented tiers are 3000 MB (12 GB, only if using Series X),
  2500 MB (8–10 GB) and 1500 MB (6 GB); Series S leaves it at default. The
  sub-6 GB fallback uses 1024 MB.
- **Texture detail:** one level down is the 8–10 GB "default/-1" choice; two
  levels down frees the most texture memory on 6 GB. Each level removes about
  three quarters of the nearest textures' memory.
- **Frame generation:** 2x leaves render time for the upscaler on 8–12 GB.
  16 GB+ can use 2x–4x. 6 GB and below turn it off to leave memory for
  streaming.
- **Upscaler mode:** Quality at 16 GB+, Quality/Balanced at 8–12 GB, and
  Performance at 6 GB and below.

## Caveats

- The command cannot see the driver version, CPU, monitor resolution, pagefile
  or background apps. Those still decide whether a profile holds.
- The 6 GB row is documented as tight, and anything below 6 GB is a fallback,
  not a supported target.
- If the card's memory fills, lower `stream_budget` by 250–500 MB, set Texture
  detail one step lower, or lower the output size. If frames stutter while
  driving, try `LARP_PIPELINE_WAIT_MS=8` and check the `F9` panel.
- On NVIDIA, still run `larp.exe nv-profile --mb 2048` (or `1024` on 8 GB
  cards) once as Administrator; see the
  [setup guide](setup-and-quickstart.md#step-2--apply-the-nvidia-shader-heap-fix-nvidia-gpus-only).
