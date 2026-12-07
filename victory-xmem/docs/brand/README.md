# Brand artwork

[`readme-banner.svg`](readme-banner.svg) is the banner at the top of the [README](../../README.md): option 4 of the
ten that the scripts in [`source/`](source/) draw. It is 1280x400 with rounded corners, the same shape as the banners
of [Pindu launcher](https://github.com/Tim-van-Oudheusden/pindu-launcher) and
[Pindu OS](https://github.com/Tim-van-Oudheusden/pindu-os), and every letter in it is an outline, so it looks the same
wherever it is shown, without fonts.

The asset policy in [`xtask/src/policy.rs`](../../xtask/src/policy.rs) allows small text files only, and `.svg` is
not on its list of file types. GitHub shows an image only from a file with an image's extension, so the banner is
listed in the policy's `EXCEPTIONS` instead. The other nine options are rendered on demand and not kept here.

| Option | Alt text |
| --- | --- |
| 1 · Launcher window | VIctory xmem: set up and play from one launcher. VIctory on Linux for AMD cards; Xmemlauncher checks what is missing, builds it and starts the game. Beside the name, Xmemlauncher's Play & Status page shows a Play button above a readiness checklist with every step ticked. |
| 2 · Shared pages | VIctory xmem: the game's memory, shared with the card. Pages move between RAM and the card in the driver, between frames, a batch at a time. Beside the name, lines run from pages in a RAM grid to their copies in a VRAM grid. |
| 3 · Terminal | VIctory xmem: clone it, run one script, play. Beside the name, a terminal runs git clone and ./install-launcher.sh, which downloads the Xmemlauncher bundle, verifies its SHA-256 checksum and installs it. |
| 4 · Minimal (in use) | VIctory xmem in white on black, beside the launcher's white and orange X: VIctory on Linux for AMD cards, set up and played from Xmemlauncher. |
| 5 · Emblem | VIctory xmem on dark red: launch, configure and maintain it from one app, a GNOME app in a Flatpak for Linux and AMD cards. The Xmemlauncher icon, a white and orange X, fills the right side. |
| 6 · Blueprint | VIctory xmem: console-style memory on your AMD card. A blueprint drawing joins a graphics card to a RAM module with a line marked shared pages and Resizable BAR; a title block lists RDNA 2, 3 and 4, Xmemlauncher and GPL-3.0+. |
| 7 · Frame time | VIctory xmem: measured, one run at a time. A frame-time trace runs along a dashed line at 33.3 ms, the 30 fps cap that VICTORY_FRAME_INTERVAL_MS=33 sets. |
| 8 · Steps to Play | VIctory xmem: from a fresh clone to Play, checked step by step in Xmemlauncher. Six ticked steps (game folder, drivers, FSR 4, build, shaders and pipelines) lead to a Play button. |
| 9 · Name and tags | VIctory xmem: VIctory on Linux, with the game's memory shared with your AMD card. Tags under the name read Linux, AMD RADV, RDNA 2 · 3 · 4, Flatpak, GNOME 51 and GPL-3.0+. |
| 10 · Isometric pages | VIctory xmem: pages go to the card when it reads them. On an isometric grid of memory pages, orange copies float above the pages they came from, which stay in place. |

Only option 4 is drawn as a standalone SVG. The others are laid out in HTML and CSS with live text, so they render
to WebP; moving to one of them means redrawing it as a standalone SVG first, the way `b04` in `gen.py` is drawn.

## Drawing them

[`source/gen.py`](source/gen.py) writes `readme-banner.svg` and an HTML fragment of each option, and
[`source/render.py`](source/render.py) renders the fragments to WebP with headless Chromium. They need Python 3 with
fontTools, uharfbuzz and [Playwright](https://playwright.dev/python/), and the [Inter](https://github.com/rsms/inter)
(Inter and Inter Display) and [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) typefaces installed. None
of it is a dependency of VIctory or of the launcher.

```sh
cd docs/brand/source
pip install --user fonttools uharfbuzz playwright
python3 gen.py                                    # ../readme-banner.svg, and fragments/ for render.py
python3 -m playwright install chromium
python3 render.py ~/victory-xmem-banners          # readme-banner-NN-name.webp for all ten
ONLY=04 python3 render.py ~/victory-xmem-banners  # just option 4
```

- The words are in `gen.py`, one function per banner, `b01` to `b10`.
- The name is drawn as outlines from Inter Display with its serifed capital I (the `cv08` feature), so "VIctory"
  never reads as "Vlctory". The rest of the text uses `cv08` too.
- Banner 3 shows the clone address. If the repository moves, change it in `b03` and render again.
- The colours come from the Xmemlauncher icon, [`launcher/data/icons/app-icon.svg.txt`](../../launcher/data/icons/app-icon.svg.txt):
  `#241f31` and `#3d3846` for the body, red `#e01b24` and orange `#ff7800` for the accents.

## Licence

The scripts and the images are [GPL-3.0-or-later](../../LICENSE). The text in the images is set in
[Inter](https://github.com/rsms/inter) and [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono), both under
the SIL Open Font License 1.1.
