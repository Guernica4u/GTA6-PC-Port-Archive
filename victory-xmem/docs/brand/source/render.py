#!/usr/bin/env python3
"""Renders the banner fragments that gen.py writes, with headless Chromium.

    python3 render.py [out-dir] [--png]    readme-banner-NN-name.webp, 2560x800 with transparent corners
    ONLY=03,08 python3 render.py           only those banners

The images stay out of this repository, whose asset policy (xtask/src/policy.rs) allows only small text files, so
out-dir defaults to out/ beside this script, which git ignores. Needs Playwright for Python
(pip install playwright, then python3 -m playwright install chromium) and the Inter and JetBrains Mono typefaces
installed; JETBRAINS_MONO=<font file> loads JetBrains Mono from a file instead. See ../README.md.
"""
import base64
import os
import pathlib
import sys

from playwright.sync_api import sync_playwright

HERE = pathlib.Path(__file__).resolve().parent

# Chromium screenshots are PNG; it re-encodes one as WebP, alpha included, on a canvas.
TO_WEBP = """async (src) => {
  const img = new Image();
  img.src = src;
  await img.decode();
  const canvas = document.createElement('canvas');
  canvas.width = img.naturalWidth;
  canvas.height = img.naturalHeight;
  canvas.getContext('2d').drawImage(img, 0, 0);
  return canvas.toDataURL('image/webp', 0.92);
}"""


def page_html(fragment):
    face = ""
    mono = os.environ.get("JETBRAINS_MONO")
    if mono:
        face = (
            "@font-face { font-family: 'JetBrains Mono'; font-style: normal; font-weight: 100 800; "
            f"font-display: block; src: url('{pathlib.Path(mono).resolve().as_uri()}'); }}\n"
        )
    return (
        '<!doctype html>\n<html lang="en"><head><meta charset="utf-8">\n<style>\n'
        + face
        + "html, body { margin: 0; background: transparent; }\n* { box-sizing: border-box; }\n"
        + "</style></head><body>\n"
        + fragment
        + "\n</body></html>"
    )


def main():
    args = sys.argv[1:]
    png = "--png" in args
    dirs = [a for a in args if not a.startswith("--")]
    out = pathlib.Path(dirs[0]).expanduser() if dirs else HERE / "out"
    out.mkdir(parents=True, exist_ok=True)
    only = [o for o in os.environ.get("ONLY", "").split(",") if o]
    fragments = sorted((HERE / "fragments").glob("*.html"))
    if not fragments:
        sys.exit("no fragments: run gen.py first")

    with sync_playwright() as pw:
        try:
            browser = pw.chromium.launch()
        except Exception:
            browser = pw.chromium.launch(channel="chrome")
        for fragment in fragments:
            slug = fragment.stem
            if only and not any(slug.startswith(o) for o in only):
                continue
            tmp = out / f".{slug}.page.html"
            tmp.write_text(page_html(fragment.read_text(encoding="utf-8")), encoding="utf-8")
            page = browser.new_page(viewport={"width": 1280, "height": 400}, device_scale_factor=2)
            page.goto(tmp.as_uri())
            page.evaluate("document.fonts.ready.then(() => true)")
            shot = page.screenshot(omit_background=True)
            page.close()
            tmp.unlink()
            if png:
                (out / f"readme-banner-{slug}.png").write_bytes(shot)
            canvas = browser.new_page()
            data_url = canvas.evaluate(TO_WEBP, "data:image/png;base64," + base64.b64encode(shot).decode())
            canvas.close()
            (out / f"readme-banner-{slug}.webp").write_bytes(base64.b64decode(data_url.split(",", 1)[1]))
            print(slug)
        browser.close()


if __name__ == "__main__":
    main()
