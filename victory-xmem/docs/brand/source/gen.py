#!/usr/bin/env python3
"""Writes the README's banner and the ten banner options.

    python3 gen.py      ../readme-banner.svg (option 4), and fragments/NN-name.html, one per option, for render.py

Each fragment is one 1280x400 element with inline styles only (option 4's is its SVG). The name is drawn as outlines from Inter Display
with its serifed capital I (cv08), so "VIctory" never reads as "Vlctory"; that needs fontTools and uharfbuzz
(pip install fonttools uharfbuzz) and Inter Display installed, found through fontconfig. See ../README.md.
"""
import math
import pathlib

OUT = pathlib.Path(__file__).with_name("fragments")
OUT.mkdir(exist_ok=True)

W, H, R = 1280, 400, 28
SANS = "'Inter', system-ui, sans-serif"
MONO = "'JetBrains Mono', ui-monospace, monospace"

TITLE = "VIctory xmem"


def root(bg, inner, color="#ffffff", edge="rgba(255,255,255,.10)"):
    return (
        f'<div style="position: relative; width: {W}px; height: {H}px; border-radius: {R}px; overflow: hidden; '
        f'isolation: isolate; background: {bg}; color: {color}; font-family: {SANS}; '
        f'font-optical-sizing: auto; font-feature-settings: \'cv08\' 1; -webkit-font-smoothing: antialiased;">\n'
        f"{inner}\n"
        f'<div aria-hidden="true" style="position: absolute; inset: 0; border-radius: {R}px; '
        f'border: 1.5px solid {edge}; pointer-events: none; z-index: 50;"></div>\n'
        f"</div>\n"
    )


def icon(size, extra=""):
    """The Xmemlauncher app icon (launcher/data/icons/app-icon.svg.txt), drawn at `size` px."""
    return (
        f'<svg aria-hidden="true" viewBox="12 12 104 104" width="{size}" height="{size}" style="display: block; flex: none; {extra}">'
        '<rect x="12" y="20" width="104" height="96" rx="20" fill="#241f31"/>'
        '<rect x="12" y="12" width="104" height="96" rx="20" fill="#3d3846"/>'
        '<rect x="20" y="20" width="88" height="80" rx="14" fill="#1e1a28"/>'
        '<rect x="30" y="28" width="42" height="6" rx="3" fill="#e01b24"/>'
        '<rect x="76" y="28" width="22" height="6" rx="3" fill="#ff7800"/>'
        '<path d="M36 44h16l12 18 12-18h16L73 68l20 24H77L64 74 51 92H35l20-24z" fill="#f6f5f4"/>'
        '<path d="M76 44h16L73 68l20 24H77L64 74z" fill="#ff7800"/>'
        "</svg>"
    )


def emblem_paths(white="#f6f5f4", orange="#ff7800"):
    return (
        f'<path d="M36 44h16l12 18 12-18h16L73 68l20 24H77L64 74 51 92H35l20-24z" fill="{white}"/>'
        f'<path d="M76 44h16L73 68l20 24H77L64 74z" fill="{orange}"/>'
    )


def _font_file(pattern):
    import subprocess

    return subprocess.run(["fc-match", "-f", "%{file}", pattern], check=True, capture_output=True, text=True).stdout


INTER_DISPLAY = {
    700: _font_file("Inter Display:style=Bold"),
    800: _font_file("Inter Display:style=ExtraBold"),
}


INTER = {500: _font_file("Inter:style=Medium")}


def outline(text, font_file, size, x=0.0, baseline=0.0, track=0.0):
    """`text` as one SVG path from `font_file`, its baseline starting at (x, baseline), and its width.

    Shaped with HarfBuzz (kerning on) and the serifed capital I (cv08), drawn with fontTools; `track` is the
    letter-spacing in em, as in CSS. Coordinates are rounded to a hundredth of a pixel.
    """
    import uharfbuzz as hb
    from fontTools.ttLib import TTFont
    from fontTools.pens.svgPathPen import SVGPathPen
    from fontTools.pens.transformPen import TransformPen

    face = hb.Face(hb.Blob.from_file_path(font_file))
    buf = hb.Buffer()
    buf.add_str(text)
    buf.guess_segment_properties()
    hb.shape(hb.Font(face), buf, {"kern": True, "liga": True, "cv08": True})
    tt = TTFont(font_file)
    order = tt.getGlyphOrder()
    gs = tt.getGlyphSet()
    upem = tt["head"].unitsPerEm
    k = size / upem
    pen = SVGPathPen(gs, ntos=lambda n: (f"{n:.2f}".rstrip("0").rstrip(".") or "0"))
    advance = 0.0
    infos, poss = buf.glyph_infos, buf.glyph_positions
    for i, (info, pos) in enumerate(zip(infos, poss)):
        dx = x + (advance + pos.x_offset) * k
        gs[order[info.codepoint]].draw(TransformPen(pen, (k, 0, 0, -k, dx, baseline - pos.y_offset * k)))
        advance += pos.x_advance + (track * upem if i < len(infos) - 1 else 0)
    return pen.getCommands(), advance * k


def line_baseline(font_file, size, top=0.0):
    """Where the baseline of a line set `size` tall (CSS line-height: 1) starting at `top` falls."""
    from fontTools.ttLib import TTFont

    tt = TTFont(font_file)
    k = size / tt["head"].unitsPerEm
    asc, desc = tt["hhea"].ascent, -tt["hhea"].descent
    return top + (size - (asc + desc) * k) / 2 + asc * k


def wordmark_svg(text, size, color, weight=700, track=-0.035):
    """The name as outlines from Inter Display, with the serifed capital I (cv08) so it never reads as an l.

    The box is `size` tall, as a line-height of 1 would be.
    """
    font_file = INTER_DISPLAY[weight]
    d, width = outline(text, font_file, size, baseline=line_baseline(font_file, size), track=track)
    return (
        f'<svg role="img" aria-label="{text}" width="{width:.1f}" height="{size}" viewBox="0 0 {width:.2f} {size}" '
        f'style="display: block; overflow: visible;"><path fill="{color}" d="{d}"/></svg>'
    )


def h1(text, size, color, weight=700, track="-0.035em", extra=""):
    t = float(track.replace("em", ""))
    return f'<h1 style="margin: 0; line-height: 1; font-size: {size}px; {extra}">{wordmark_svg(text, size, color, weight, t)}</h1>'


def p(text, size, color, weight=500, extra=""):
    return f'<p style="margin: 0; font-size: {size}px; line-height: 1.35; font-weight: {weight}; color: {color}; {extra}">{text}</p>'


CHECK = (
    '<svg aria-hidden="true" viewBox="0 0 16 16" width="{s}" height="{s}" style="display: block; flex: none;">'
    '<circle cx="8" cy="8" r="8" fill="{bg}"/>'
    '<path d="M4.6 8.3l2.2 2.2 4.6-4.9" fill="none" stroke="{fg}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>'
    "</svg>"
)


def check(size=18, bg="#2ec27e", fg="#ffffff"):
    return CHECK.format(s=size, bg=bg, fg=fg)


# --------------------------------------------------------------------------------------------------------------
# 1 · Launcher window: the name beside Xmemlauncher's Play & Status page
# --------------------------------------------------------------------------------------------------------------
def b01():
    side_icon = {
        "play": '<path d="M5 3.5v9l7.5-4.5z" fill="currentColor"/>',
        "sliders": '<path d="M2 4h12M2 8h12M2 12h12" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><circle cx="5" cy="4" r="1.8" fill="currentColor"/><circle cx="11" cy="8" r="1.8" fill="currentColor"/><circle cx="7" cy="12" r="1.8" fill="currentColor"/>',
        "wrench": '<path d="M10.5 2.2a3.3 3.3 0 0 0-3.9 4.3L2.4 10.7a1.4 1.4 0 0 0 2 2l4.2-4.2a3.3 3.3 0 0 0 4.3-3.9l-2 2-1.8-.5-.5-1.8z" fill="currentColor"/>',
        "layers": '<path d="M8 2 1.8 5.3 8 8.6l6.2-3.3zM2.6 8.2 1.8 8.6 8 12l6.2-3.4-.8-.4L8 11.1z" fill="currentColor"/>',
        "chip": '<rect x="4" y="4" width="8" height="8" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M6 1.5v2M10 1.5v2M6 12.5v2M10 12.5v2M1.5 6h2M1.5 10h2M12.5 6h2M12.5 10h2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>',
    }

    def side_row(label, ic, active=False):
        bg = "background: rgba(255,255,255,.10);" if active else ""
        col = "#ffffff" if active else "rgba(255,255,255,.80)"
        return (
            f'<div style="display: flex; align-items: center; gap: 10px; height: 34px; padding: 0 10px; border-radius: 8px; {bg} '
            f'font-size: 13px; font-weight: {600 if active else 500}; color: {col}; white-space: nowrap;">'
            f'<svg aria-hidden="true" viewBox="0 0 16 16" width="16" height="16" style="flex: none; color: {col};">{side_icon[ic]}</svg>'
            f"{label}</div>"
        )

    def group_label(text):
        return f'<div style="font-size: 11.5px; font-weight: 700; color: rgba(255,255,255,.45); padding: 12px 10px 6px;">{text}</div>'

    rows = [
        ("Game Dump Folder", "Set in run.conf"),
        ("Patched Drivers &amp; Dependencies", "Mesa RADV, vkd3d-proton and the prefix"),
        ("AMD FSR 4 &amp; Frame Generation DLLs", "Installed in deps/fsr4/"),
        ("VIctory Binary", "Up to date"),
        ("Translated Shaders", "25,694 cached shader files"),
        ("Warmed GPU Pipelines", "99,329 compiled pipelines ready"),
    ]
    row_html = ""
    for i, (t, s) in enumerate(rows):
        border = "border-top: 1px solid rgba(255,255,255,.07);" if i else ""
        row_html += (
            f'<div style="display: flex; align-items: center; gap: 12px; height: 41px; padding: 0 14px; {border}">'
            f"{check(18)}"
            f'<div style="display: flex; flex-direction: column; gap: 1px; min-width: 0;">'
            f'<div style="font-size: 13px; font-weight: 600; color: #ffffff; white-space: nowrap;">{t}</div>'
            f'<div style="font-size: 11.5px; color: rgba(255,255,255,.55); white-space: nowrap;">{s}</div>'
            f"</div></div>"
        )

    window = f"""
<div style="position: absolute; left: 590px; top: 50px; width: 668px; height: 440px; border-radius: 14px; overflow: hidden; display: flex; background: #242424; border: 1px solid rgba(255,255,255,.10); box-shadow: 0 40px 90px rgba(0,0,0,.55), 0 8px 24px rgba(0,0,0,.35); z-index: 2;">
  <div style="width: 214px; flex: none; background: #2e2e32; padding: 0 8px; display: flex; flex-direction: column;">
    <div style="height: 46px; display: flex; align-items: center; gap: 8px; padding: 0 6px; font-size: 14px; font-weight: 700; color: #ffffff;">{icon(22)}Xmemlauncher</div>
    {group_label("Game")}
    {side_row("Play &amp; Status", "play", True)}
    {side_row("Game Settings", "sliders")}
    {group_label("Maintenance")}
    {side_row("Prepare &amp; Build", "wrench")}
    {side_row("Shader &amp; Pipeline Cache", "layers")}
    {side_row("Hardware &amp; Tuning", "chip")}
  </div>
  <div style="flex: 1; display: flex; flex-direction: column; min-width: 0; background: #1f1f23;">
    <div style="height: 46px; flex: none; display: flex; align-items: center; justify-content: center; position: relative; background: #29292d; border-bottom: 1px solid rgba(0,0,0,.35);">
      <div style="font-size: 14px; font-weight: 700; color: #ffffff;">Play &amp; Status</div>
    </div>
    <div style="padding: 16px 22px 0; display: flex; flex-direction: column; gap: 12px;">
      <div style="display: flex; align-items: center; justify-content: space-between; padding: 12px 14px 12px 16px; border-radius: 12px; background: #2c2c31;">
        <div style="display: flex; flex-direction: column; gap: 2px;">
          <div style="font-size: 15px; font-weight: 700; color: #ffffff;">VIctory-xmem</div>
          <div style="font-size: 12px; color: rgba(255,255,255,.55);">Everything is prepared</div>
        </div>
        <div style="display: flex; align-items: center; gap: 8px; height: 36px; padding: 0 20px 0 16px; border-radius: 18px; background: #3584e4; color: #ffffff; font-size: 14px; font-weight: 700;">
          <svg aria-hidden="true" viewBox="0 0 16 16" width="14" height="14"><path d="M4 2.5v11l9-5.5z" fill="#ffffff"/></svg>Play
        </div>
      </div>
      <div style="font-size: 13px; font-weight: 700; color: rgba(255,255,255,.85); padding-left: 2px;">Readiness Checklist</div>
      <div style="border-radius: 12px; background: #2c2c31; overflow: hidden;">{row_html}</div>
    </div>
  </div>
</div>"""

    text = f"""
<div style="position: absolute; left: 72px; top: 0; bottom: 0; width: 480px; display: flex; flex-direction: column; justify-content: center; gap: 0; z-index: 3;">
  {icon(84, "margin-bottom: 26px; filter: drop-shadow(0 10px 18px rgba(0,0,0,.45));")}
  {h1(TITLE, 74, "#ffffff")}
  {p("Set up and play from one launcher", 26, "#ffa348", 600, "margin-top: 16px; letter-spacing: -0.01em;")}
  {p("VIctory on Linux for AMD cards. Xmemlauncher checks what is missing, builds it and starts the game.", 17.5, "rgba(246,245,244,.72)", 450, "margin-top: 12px; max-width: 430px;")}
</div>"""

    bg = (
        "radial-gradient(55% 85% at 80% 45%, rgba(255,120,0,.22) 0%, rgba(255,120,0,0) 60%), "
        "radial-gradient(40% 70% at 0% 100%, rgba(224,27,36,.18) 0%, rgba(224,27,36,0) 70%), "
        "linear-gradient(135deg, #2b2539 0%, #1d1828 55%, #141019 100%)"
    )
    return root(bg, text + window)


# --------------------------------------------------------------------------------------------------------------
# 2 · Shared pages: RAM and VRAM as two grids of 64 KiB pages, some of them shown to the card
# --------------------------------------------------------------------------------------------------------------
def b02():
    cols, rows, cell, gap = 9, 6, 22, 6
    gw = cols * cell + (cols - 1) * gap
    gh = rows * cell + (rows - 1) * gap
    ram_x, vram_x, top = 640, 960, 132
    shared = [(1, 1), (2, 1), (5, 2), (6, 2), (2, 3), (3, 3), (4, 3), (7, 4), (1, 5), (6, 5)]
    shared_v = [(0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (0, 1), (1, 1), (2, 1), (3, 1)]

    def grid(x0, hi, hi_style):
        out = ""
        for r in range(rows):
            for c in range(cols):
                x = x0 + c * (cell + gap)
                y = top + r * (cell + gap)
                if (c, r) in hi:
                    out += f'<rect x="{x}" y="{y}" width="{cell}" height="{cell}" rx="4" {hi_style}/>'
                else:
                    out += f'<rect x="{x}" y="{y}" width="{cell}" height="{cell}" rx="4" fill="rgba(160,190,255,.07)" stroke="rgba(160,190,255,.16)"/>'
        return out

    svg = '<svg aria-hidden="true" width="1280" height="400" viewBox="0 0 1280 400" style="position: absolute; inset: 0; font-feature-settings: normal; z-index: 1;">'
    svg += "<defs><filter id='g2' x='-50%' y='-50%' width='200%' height='200%'><feGaussianBlur stdDeviation='6'/></filter></defs>"
    # panels
    for x0, label, sub in ((ram_x, "RAM", "title memory"), (vram_x, "VRAM", "the card")):
        svg += f'<rect x="{x0-22}" y="{top-58}" width="{gw+44}" height="{gh+92}" rx="18" fill="rgba(20,30,60,.55)" stroke="rgba(160,190,255,.18)"/>'
        svg += f'<text x="{x0}" y="{top-26}" font-family="JetBrains Mono, monospace" font-size="15" font-weight="700" fill="#e6edff" letter-spacing="0.08em">{label}</text>'
        svg += f'<text x="{x0+gw}" y="{top-26}" text-anchor="end" font-family="JetBrains Mono, monospace" font-size="12.5" fill="rgba(200,215,255,.55)">{sub}</text>'
    svg += grid(ram_x, shared, 'fill="rgba(255,181,71,.16)" stroke="#ffb547" stroke-width="1.6"')
    svg += grid(vram_x, shared_v, 'fill="#33d1c6" stroke="#7af0e6" stroke-width="1"')
    # links: each shared RAM page to its copy on the card
    for (c, r), (vc, vr) in zip(shared, shared_v):
        x1 = ram_x + c * (cell + gap) + cell
        y1 = top + r * (cell + gap) + cell / 2
        x2 = vram_x + vc * (cell + gap)
        y2 = top + vr * (cell + gap) + cell / 2
        mx = (x1 + x2) / 2
        svg += (
            f'<path d="M{x1},{y1} C{mx},{y1} {mx},{y2} {x2},{y2}" fill="none" stroke="#33d1c6" stroke-opacity=".38" stroke-width="1.4"/>'
        )
    svg += f'<text x="{ram_x}" y="{top+gh+24}" font-family="JetBrains Mono, monospace" font-size="12.5" fill="rgba(200,215,255,.55)">64 KiB pages</text>'
    svg += f'<text x="{vram_x+gw}" y="{top+gh+24}" text-anchor="end" font-family="JetBrains Mono, monospace" font-size="12.5" fill="#7af0e6">copies the card reads</text>'
    svg += "</svg>"

    dots = (
        '<div aria-hidden="true" style="position: absolute; inset: 0; z-index: 0; '
        "background-image: radial-gradient(rgba(160,190,255,.10) 1px, transparent 1.2px); background-size: 22px 22px; "
        '-webkit-mask-image: linear-gradient(90deg, rgba(0,0,0,.25), #000 60%); mask-image: linear-gradient(90deg, rgba(0,0,0,.25), #000 60%);"></div>'
    )

    text = f"""
<div style="position: absolute; left: 72px; top: 0; bottom: 0; width: 520px; display: flex; flex-direction: column; justify-content: center; z-index: 3;">
  <div style="display: flex; align-items: center; gap: 12px; margin-bottom: 22px;">{icon(40)}<span style="font-family: {MONO}; font-feature-settings: normal; font-size: 13px; font-weight: 600; letter-spacing: 0.08em; color: #7af0e6;">RADV · UNIFIED MEMORY</span></div>
  {h1(TITLE, 76, "#ffffff")}
  {p("The game's memory, shared with the card", 26, "#ffcf7a", 600, "margin-top: 16px; letter-spacing: -0.01em;")}
  {p("Pages move between RAM and the card in the driver, between frames, a batch at a time.", 17.5, "rgba(214,224,255,.70)", 450, "margin-top: 12px; max-width: 450px;")}
</div>"""

    bg = (
        "radial-gradient(50% 80% at 82% 50%, rgba(51,209,198,.14) 0%, rgba(51,209,198,0) 65%), "
        "linear-gradient(160deg, #0d1426 0%, #0a1020 50%, #070b17 100%)"
    )
    return root(bg, dots + svg + text, edge="rgba(160,190,255,.14)")


# --------------------------------------------------------------------------------------------------------------
# 3 · Terminal: the three commands and what install-launcher.sh prints
# --------------------------------------------------------------------------------------------------------------
def b03():
    G, B, Y, D, Wt = "#57e389", "#78aeed", "#f8e45c", "rgba(255,255,255,.55)", "#f6f5f4"

    def prompt(cmd, where="~"):
        return (
            f'<div><span style="color: {B}; font-weight: 700;">{where}</span>'
            f'<span style="color: {G}; font-weight: 700;"> $ </span><span style="color: {Wt};">{cmd}</span></div>'
        )

    lines = (
        prompt("git clone https://github.com/lobomfz/VIctory-xmem.git")
        + prompt("cd VIctory-xmem")
        + prompt("./install-launcher.sh", "~/VIctory-xmem")
        + f'<div style="color: {D};">Downloading prebuilt Xmemlauncher bundle (xmemlauncher-latest)…</div>'
        + f'<div style="color: {G};">SHA-256 checksum verified.</div>'
        + f'<div style="color: {D};">Installing io.github.tim_van_oudheusden.Xmemlauncher from bundle…</div>'
        + '<div style="height: 8px;"></div>'
        + f'<div style="color: {Y}; font-weight: 700;">Xmemlauncher installed successfully!</div>'
        + f'<div style="color: {D};">  Run from app menu:   <span style="color: {Wt};">Xmemlauncher</span></div>'
        + f'<div><span style="color: {B}; font-weight: 700;">~/VIctory-xmem</span><span style="color: {G}; font-weight: 700;"> $ </span>'
        f'<span style="display: inline-block; width: 9px; height: 17px; vertical-align: -3px; background: {Wt};"></span></div>'
    )

    term = f"""
<div style="position: absolute; left: 556px; top: 46px; width: 700px; height: 308px; border-radius: 14px; overflow: hidden; background: #1c1b22; border: 1px solid rgba(255,255,255,.10); box-shadow: 0 36px 80px rgba(0,0,0,.6); z-index: 2; display: flex; flex-direction: column;">
  <div style="height: 40px; flex: none; display: flex; align-items: center; justify-content: center; position: relative; background: #2a2930; border-bottom: 1px solid rgba(0,0,0,.4);">
    <div style="font-size: 13px; font-weight: 700; color: rgba(255,255,255,.85);">~/VIctory-xmem</div>
    <div style="position: absolute; right: 12px; top: 11px; display: flex; gap: 8px;">
      <span style="width: 18px; height: 18px; border-radius: 9px; background: rgba(255,255,255,.10);"></span>
      <span style="width: 18px; height: 18px; border-radius: 9px; background: rgba(255,255,255,.10);"></span>
      <span style="width: 18px; height: 18px; border-radius: 9px; background: rgba(255,255,255,.16);"></span>
    </div>
  </div>
  <div style="padding: 16px 20px; font-family: {MONO}; font-feature-settings: normal; font-size: 14px; line-height: 1.62; white-space: pre; letter-spacing: -0.01em;">{lines}</div>
</div>"""

    text = f"""
<div style="position: absolute; left: 72px; top: 0; bottom: 0; width: 440px; display: flex; flex-direction: column; justify-content: center; z-index: 3;">
  {icon(64, "margin-bottom: 24px;")}
  {h1(TITLE, 66, "#ffffff")}
  {p("Clone it, run one script, play", 24, "#ffa348", 600, "margin-top: 16px; letter-spacing: -0.01em;")}
  {p("install-launcher.sh fetches the Xmemlauncher Flatpak, checks its SHA-256 sum and installs it for your user.", 17, "rgba(246,245,244,.70)", 450, "margin-top: 12px; max-width: 400px;")}
</div>"""

    bg = (
        "radial-gradient(45% 80% at 15% 100%, rgba(255,120,0,.16) 0%, rgba(255,120,0,0) 70%), "
        "radial-gradient(50% 70% at 75% 0%, rgba(120,174,237,.10) 0%, rgba(120,174,237,0) 70%), "
        "linear-gradient(135deg, #17151c 0%, #121016 60%, #0c0b0f 100%)"
    )
    return root(bg, text + term)


# --------------------------------------------------------------------------------------------------------------
# 4 · Minimal: white on black, the icon's two accent bars above the name
# --------------------------------------------------------------------------------------------------------------
B04_LINE = "VIctory on Linux for AMD cards, set up and played from Xmemlauncher"
B04_ALT = (
    "VIctory xmem in white on black, beside the launcher's white and orange X: VIctory on Linux for AMD cards, "
    "set up and played from Xmemlauncher."
)


def b04():
    """Drawn as a standalone SVG with every letter as outlines, so it needs no fonts where it is shown.

    This one is also written to docs/brand/readme-banner.svg, the README's banner.
    """
    x0 = 260  # the left edge of the bars, the name and the line under it
    word_top, line_base = 134.8, 292.8
    word_font = INTER_DISPLAY[800]
    word, _ = outline(TITLE, word_font, 112, x0, line_baseline(word_font, 112, word_top), track=-0.045)
    line, _ = outline(B04_LINE, INTER[500], 24, x0, line_base, track=-0.005)
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{W}" height="{H}" viewBox="0 0 {W} {H}" role="img" '
        'aria-labelledby="title desc">\n'
        f"<title id=\"title\">{TITLE}</title>\n"
        f"<desc id=\"desc\">{B04_ALT}</desc>\n"
        f'<rect width="{W}" height="{H}" rx="{R}" fill="#000"/>\n'
        f'<g transform="translate(28 64) scale(2)">{emblem_paths("#fff", "#ff7800")}</g>\n'
        f'<rect x="{x0}" y="98.8" width="120" height="10" rx="5" fill="#e01b24"/>\n'
        f'<rect x="{x0 + 130}" y="98.8" width="62" height="10" rx="5" fill="#ff7800"/>\n'
        f'<path fill="#fff" d="{word}"/>\n'
        f'<path fill="#fff" fill-opacity=".62" d="{line}"/>\n'
        f'<rect x=".75" y=".75" width="{W - 1.5}" height="{H - 1.5}" rx="{R - 0.75}" fill="none" stroke="#fff" '
        'stroke-opacity=".12" stroke-width="1.5"/>\n'
        "</svg>\n"
    )


# --------------------------------------------------------------------------------------------------------------
# 5 · Emblem: the icon's X, large and cropped, on the app's brand red
# --------------------------------------------------------------------------------------------------------------
def b05():
    big = (
        '<svg aria-hidden="true" viewBox="0 0 128 128" width="620" height="620" style="position: absolute; right: -96px; top: -110px; z-index: 1; transform: rotate(-8deg);">'
        '<rect x="12" y="20" width="104" height="96" rx="20" fill="rgba(0,0,0,.28)"/>'
        '<rect x="12" y="12" width="104" height="96" rx="20" fill="#3d3846"/>'
        '<rect x="20" y="20" width="88" height="80" rx="14" fill="#1e1a28"/>'
        '<rect x="30" y="28" width="42" height="6" rx="3" fill="#e01b24"/>'
        '<rect x="76" y="28" width="22" height="6" rx="3" fill="#ff7800"/>'
        + emblem_paths()
        + "</svg>"
    )
    inner = f"""
{big}
<div style="position: absolute; left: 72px; top: 0; bottom: 0; width: 640px; display: flex; flex-direction: column; justify-content: center; z-index: 3;">
  <div style="font-family: {MONO}; font-feature-settings: normal; font-size: 13px; font-weight: 700; letter-spacing: 0.12em; color: rgba(255,255,255,.70); margin-bottom: 18px;">XMEMLAUNCHER</div>
  {h1(TITLE, 88, "#ffffff", 800, "-0.04em")}
  {p("Launch, configure and maintain it from one app", 27, "#ffffff", 600, "margin-top: 18px; letter-spacing: -0.01em;")}
  {p("A GNOME app in a Flatpak, for Linux and AMD cards", 18, "rgba(255,255,255,.72)", 450, "margin-top: 10px;")}
</div>"""
    bg = (
        "radial-gradient(70% 120% at 100% 0%, rgba(255,120,0,.40) 0%, rgba(255,120,0,0) 55%), "
        "linear-gradient(120deg, #a51d2d 0%, #8a1a2b 38%, #4d1b2c 72%, #2b1a2c 100%)"
    )
    return root(bg, inner, edge="rgba(255,255,255,.14)")


# --------------------------------------------------------------------------------------------------------------
# 6 · Blueprint: a line drawing of the card and RAM, with a title block
# --------------------------------------------------------------------------------------------------------------
def b06():
    L = 'stroke="#ffffff" stroke-width="1.6" fill="none"'
    T = 'font-family="JetBrains Mono, monospace" fill="#ffffff"'
    svg = '<svg aria-hidden="true" width="1280" height="400" viewBox="0 0 1280 400" style="position: absolute; inset: 0; font-feature-settings: normal; z-index: 1;">'
    # graphics card, seen from the side
    gx, gy = 640, 100
    svg += f'<rect x="{gx}" y="{gy}" width="340" height="140" rx="10" {L}/>'
    svg += f'<rect x="{gx-18}" y="{gy-8}" width="18" height="176" rx="3" {L}/>'  # bracket
    for fx in (gx + 98, gx + 242):
        svg += f'<circle cx="{fx}" cy="{gy+70}" r="54" {L}/>'
        svg += f'<circle cx="{fx}" cy="{gy+70}" r="15" {L}/>'
        for k in range(7):
            a = k * 2 * math.pi / 7
            x1, y1 = fx + 15 * math.cos(a), gy + 70 + 15 * math.sin(a)
            x2, y2 = fx + 48 * math.cos(a + 0.7), gy + 70 + 48 * math.sin(a + 0.7)
            svg += f'<path d="M{x1:.1f},{y1:.1f} Q{fx + 37*math.cos(a+0.15):.1f},{gy+70 + 37*math.sin(a+0.15):.1f} {x2:.1f},{y2:.1f}" stroke="#ffffff" stroke-opacity=".7" stroke-width="1.2" fill="none"/>'
    # PCIe edge connector
    svg += f'<path d="M{gx+50},{gy+140} v16 h140 v-16 M{gx+200},{gy+140} v16 h56 v-16" {L}/>'
    for k in range(18):
        x = gx + 56 + k * 8
        if x < gx + 186:
            svg += f'<path d="M{x},{gy+144} v10" stroke="#ffffff" stroke-opacity=".55" stroke-width="1.2"/>'
    # RAM stick
    rx, ry = 1098, 140
    svg += f'<rect x="{rx}" y="{ry}" width="140" height="56" rx="4" {L}/>'
    for k in range(5):
        svg += f'<rect x="{rx+8+k*26.5:.1f}" y="{ry+12}" width="20" height="24" rx="2" stroke="#ffffff" stroke-opacity=".75" stroke-width="1.2" fill="none"/>'
    svg += f'<path d="M{rx+8},{ry+56} v8 h124 v-8" {L}/>'
    # bus between them
    by_ = ry + 28
    svg += f'<path d="M{gx+340},{by_} H{rx}" stroke="#8fd3ff" stroke-width="2" stroke-dasharray="7 6" fill="none"/>'
    svg += f'<path d="M{rx},{by_} l-9,-5 v10 z M{gx+340},{by_} l9,-5 v10 z" fill="#8fd3ff"/>'
    svg += f'<text x="{(gx+340+rx)/2}" y="{by_-12}" text-anchor="middle" {T} font-size="10.5" letter-spacing="0.1em">SHARED PAGES</text>'
    # dimension lines and callouts
    svg += f'<path d="M{gx},{gy-26} H{gx+340} M{gx},{gy-32} v12 M{gx+340},{gy-32} v12" stroke="#ffffff" stroke-opacity=".6" stroke-width="1"/>'
    svg += f'<text x="{gx+170}" y="{gy-34}" text-anchor="middle" {T} font-size="11" letter-spacing="0.1em" fill-opacity=".8">RADV · MESA 26.3.1</text>'
    svg += f'<path d="M{gx+98},{gy+124} L{gx+60},{gy+214} H{gx-6}" stroke="#ffffff" stroke-opacity=".6" stroke-width="1" fill="none"/>'
    svg += f'<text x="{gx-10}" y="{gy+218}" text-anchor="end" {T} font-size="11" letter-spacing="0.1em" fill-opacity=".8">VRAM</text>'
    svg += f'<path d="M{rx+75},{ry+64} V{ry+110}" stroke="#ffffff" stroke-opacity=".6" stroke-width="1"/>'
    svg += f'<text x="{rx+75}" y="{ry+126}" text-anchor="middle" {T} font-size="11" letter-spacing="0.1em" fill-opacity=".8">RAM</text>'
    svg += f'<text x="{(gx+340+rx)/2}" y="{by_+22}" text-anchor="middle" {T} font-size="10" letter-spacing="0.08em" fill-opacity=".65">RESIZABLE BAR</text>'
    # title block, bottom right
    bx, by, bw, bh = 870, 300, 380, 76
    svg += f'<rect x="{bx}" y="{by}" width="{bw}" height="{bh}" {L}/>'
    svg += f'<path d="M{bx},{by+38} H{bx+bw} M{bx+230},{by} V{by+bh}" stroke="#ffffff" stroke-width="1.2"/>'
    svg += f'<text x="{bx+12}" y="{by+16}" {T} font-size="9" fill-opacity=".6" letter-spacing="0.12em">PROJECT</text>'
    svg += f'<text x="{bx+12}" y="{by+32}" {T} font-size="13" font-weight="700">VIctory xmem</text>'
    svg += f'<text x="{bx+242}" y="{by+16}" {T} font-size="9" fill-opacity=".6" letter-spacing="0.12em">CARDS</text>'
    svg += f'<text x="{bx+242}" y="{by+32}" {T} font-size="13" font-weight="700">RDNA 2 · 3 · 4</text>'
    svg += f'<text x="{bx+12}" y="{by+54}" {T} font-size="9" fill-opacity=".6" letter-spacing="0.12em">LAUNCHER</text>'
    svg += f'<text x="{bx+12}" y="{by+70}" {T} font-size="13" font-weight="700">Xmemlauncher · Flatpak</text>'
    svg += f'<text x="{bx+242}" y="{by+54}" {T} font-size="9" fill-opacity=".6" letter-spacing="0.12em">LICENCE</text>'
    svg += f'<text x="{bx+242}" y="{by+70}" {T} font-size="13" font-weight="700">GPL-3.0+</text>'
    svg += "</svg>"

    grid = (
        '<div aria-hidden="true" style="position: absolute; inset: 0; z-index: 0; '
        "background-image: linear-gradient(rgba(255,255,255,.14) 1px, transparent 1px), linear-gradient(90deg, rgba(255,255,255,.14) 1px, transparent 1px), "
        "linear-gradient(rgba(255,255,255,.05) 1px, transparent 1px), linear-gradient(90deg, rgba(255,255,255,.05) 1px, transparent 1px); "
        'background-size: 100px 100px, 100px 100px, 20px 20px, 20px 20px; background-position: -1px -1px;"></div>'
    )
    text = f"""
<div style="position: absolute; left: 72px; top: 0; bottom: 0; width: 520px; display: flex; flex-direction: column; justify-content: center; z-index: 3;">
  <div style="font-family: {MONO}; font-feature-settings: normal; font-size: 13px; font-weight: 700; letter-spacing: 0.12em; color: #8fd3ff; margin-bottom: 18px;">FIG. 1 · HOW THE MEMORY IS SHARED</div>
  {h1(TITLE, 78, "#ffffff", 700)}
  {p("Console-style memory on your AMD card", 24, "#ffffff", 600, "margin-top: 16px; letter-spacing: -0.01em;")}
  {p("A patched RADV shows the game's pages to the card, which saves copying them every frame.", 17, "rgba(255,255,255,.78)", 450, "margin-top: 12px; max-width: 430px;")}
</div>"""
    bg = "radial-gradient(80% 120% at 30% 50%, #1a5bb5 0%, #13469a 55%, #0e3478 100%)"
    return root(bg, grid + svg + text, edge="rgba(255,255,255,.22)")


# --------------------------------------------------------------------------------------------------------------
# 7 · Frame time: a performance trace around the 33.3 ms line
# --------------------------------------------------------------------------------------------------------------
def b07():
    x0, x1, base = 560, 1240, 300
    ms_to_y = lambda ms: base - ms * 4.2  # 0 ms at the base, 50 ms near the top
    import random

    rnd = random.Random(7)
    pts = []
    n = 170
    v = 34.0
    for i in range(n):
        x = x0 + (x1 - x0) * i / (n - 1)
        v += (33.8 - v) * 0.18 + rnd.gauss(0, 0.9)
        spike = 0
        if i in (38, 96, 141):
            spike = rnd.uniform(4.5, 6.5)
        pts.append((x, ms_to_y(v + spike)))
    path = "M" + " L".join(f"{x:.1f},{y:.1f}" for x, y in pts)
    area = path + f" L{x1},{base} L{x0},{base} Z"

    svg = '<svg aria-hidden="true" width="1280" height="400" viewBox="0 0 1280 400" style="position: absolute; inset: 0; font-feature-settings: normal; z-index: 1;">'
    svg += (
        "<defs><linearGradient id='fa' x1='0' y1='0' x2='0' y2='1'>"
        "<stop offset='0' stop-color='#8ff0a4' stop-opacity='.28'/><stop offset='1' stop-color='#8ff0a4' stop-opacity='0'/></linearGradient>"
        "<linearGradient id='fl' x1='0' y1='0' x2='1' y2='0'>"
        "<stop offset='0' stop-color='#8ff0a4' stop-opacity='0'/><stop offset='.12' stop-color='#8ff0a4'/><stop offset='1' stop-color='#57e389'/></linearGradient></defs>"
    )
    for ms in (0, 10, 20, 30, 40, 50):
        y = ms_to_y(ms)
        svg += f'<path d="M{x0},{y:.1f} H{x1}" stroke="rgba(255,255,255,.07)" stroke-width="1"/>'
        svg += f'<text x="{x1+6}" y="{y+4:.1f}" font-family="JetBrains Mono, monospace" font-size="11" fill="rgba(255,255,255,.5)">{ms}</text>'
    for i in range(0, 13):
        x = x0 + (x1 - x0) * i / 12
        svg += f'<path d="M{x:.1f},{ms_to_y(50):.1f} V{base}" stroke="rgba(255,255,255,.04)" stroke-width="1"/>'
    svg += f'<path d="{area}" fill="url(#fa)"/>'
    svg += f'<path d="{path}" fill="none" stroke="url(#fl)" stroke-width="2.4" stroke-linejoin="round"/>'
    y33 = ms_to_y(33.3)
    svg += f'<path d="M{x0},{y33:.1f} H{x1}" stroke="#f8e45c" stroke-width="1.5" stroke-dasharray="6 6"/>'
    svg += f'<rect x="{x0+8}" y="{y33+14:.1f}" width="170" height="24" rx="12" fill="rgba(248,228,92,.14)"/>'
    svg += f'<text x="{x0+93}" y="{y33+30.5:.1f}" text-anchor="middle" font-family="JetBrains Mono, monospace" font-size="12" font-weight="700" fill="#f8e45c">33.3 ms · 30 fps</text>'
    svg += f'<text x="{x0}" y="{base+26}" font-family="JetBrains Mono, monospace" font-size="12" fill="rgba(255,255,255,.55)">frame time (ms)</text>'
    svg += f'<text x="{x1}" y="{base+26}" text-anchor="end" font-family="JetBrains Mono, monospace" font-size="12" fill="rgba(255,255,255,.55)">VICTORY_FRAME_INTERVAL_MS=33</text>'
    svg += "</svg>"

    text = f"""
<div style="position: absolute; left: 72px; top: 0; bottom: 0; width: 450px; display: flex; flex-direction: column; justify-content: center; z-index: 3;">
  <div style="display: flex; align-items: center; gap: 12px; margin-bottom: 22px;">{icon(40)}<span style="font-family: {MONO}; font-feature-settings: normal; font-size: 13px; font-weight: 600; letter-spacing: 0.08em; color: #8ff0a4;">MEASURED ON AN RX 7900 XT</span></div>
  {h1(TITLE, 74, "#ffffff")}
  {p("Measured, one run at a time", 25, "#8ff0a4", 600, "margin-top: 16px; letter-spacing: -0.01em;")}
  {p("A change stays only after a measured run shows that it helps. The ones that did not are kept in docs/tried/.", 17, "rgba(255,255,255,.66)", 450, "margin-top: 12px; max-width: 420px;")}
</div>"""
    bg = (
        "radial-gradient(55% 90% at 85% 60%, rgba(87,227,137,.10) 0%, rgba(87,227,137,0) 65%), "
        "linear-gradient(135deg, #14171c 0%, #0e1014 60%, #0a0b0e 100%)"
    )
    return root(bg, svg + text, edge="rgba(255,255,255,.10)")


# --------------------------------------------------------------------------------------------------------------
# 8 · Steps (light): the readiness checklist as a rail, ending at Play
# --------------------------------------------------------------------------------------------------------------
def b08():
    steps = ["Game folder", "Drivers", "FSR 4", "Build", "Shaders", "Pipelines"]
    x0, gapx, cy = 96, 156, 268
    rail = f'<div aria-hidden="true" style="position: absolute; left: {x0+22}px; top: {cy-2}px; width: {gapx*6}px; height: 4px; border-radius: 2px; background: linear-gradient(90deg, #2ec27e 0%, #2ec27e 82%, #3584e4 100%); z-index: 1;"></div>'
    nodes = ""
    for i, s in enumerate(steps):
        x = x0 + i * gapx
        nodes += (
            f'<div style="position: absolute; left: {x}px; top: {cy-22}px; width: 44px; height: 44px; border-radius: 22px; background: #2ec27e; '
            f'box-shadow: 0 0 0 6px #ffffff, 0 6px 14px rgba(46,194,126,.35); display: flex; align-items: center; justify-content: center; z-index: 2;">'
            f'<svg aria-hidden="true" viewBox="0 0 16 16" width="20" height="20"><path d="M3.8 8.4l2.7 2.7 5.7-6" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>'
            f"</div>"
            f'<div style="position: absolute; left: {x-38}px; top: {cy+34}px; width: 120px; text-align: center; font-size: 15px; font-weight: 600; color: #3d3846; z-index: 2;">{s}</div>'
            f'<div style="position: absolute; left: {x-38}px; top: {cy+56}px; width: 120px; text-align: center; font-family: {MONO}; font-feature-settings: normal; font-size: 11px; color: #77767b; z-index: 2;">{i+1:02d}</div>'
        )
    px = x0 + 6 * gapx
    nodes += (
        f'<div style="position: absolute; left: {px}px; top: {cy-32}px; height: 64px; padding: 0 34px 0 28px; border-radius: 32px; background: #3584e4; '
        f'box-shadow: 0 0 0 6px #ffffff, 0 12px 28px rgba(53,132,228,.40); display: flex; align-items: center; gap: 12px; font-size: 24px; font-weight: 700; color: #ffffff; z-index: 2;">'
        f'<svg aria-hidden="true" viewBox="0 0 16 16" width="22" height="22"><path d="M4 2.5v11l9-5.5z" fill="#ffffff"/></svg>Play</div>'
    )
    text = f"""
<div style="position: absolute; left: 96px; top: 58px; display: flex; align-items: center; gap: 26px; z-index: 3;">
  {icon(92, "filter: drop-shadow(0 10px 16px rgba(36,31,49,.25));")}
  <div style="display: flex; flex-direction: column;">
    {h1(TITLE, 68, "#241f31", 800, "-0.04em")}
    {p("From a fresh clone to Play, checked step by step in Xmemlauncher", 21, "#5e5c64", 500, "margin-top: 12px;")}
  </div>
</div>"""
    bg = (
        "radial-gradient(60% 90% at 100% 0%, rgba(53,132,228,.16) 0%, rgba(53,132,228,0) 60%), "
        "radial-gradient(50% 80% at 0% 100%, rgba(46,194,126,.10) 0%, rgba(46,194,126,0) 60%), "
        "linear-gradient(180deg, #ffffff 0%, #f6f5f4 100%)"
    )
    return root(bg, text + rail + nodes, color="#241f31", edge="rgba(36,31,49,.12)")


# --------------------------------------------------------------------------------------------------------------
# 9 · Centred (light): icon, name and the facts as tags
# --------------------------------------------------------------------------------------------------------------
def b09():
    tags = [
        ("Linux", "#3584e4"),
        ("AMD RADV", "#e01b24"),
        ("RDNA 2 · 3 · 4", "#ff7800"),
        ("Flatpak", "#2190a4"),
        ("GNOME 51", "#4a86cf"),
        ("GPL-3.0+", "#9141ac"),
    ]
    tag_html = "".join(
        f'<span style="display: inline-flex; align-items: center; gap: 8px; height: 34px; padding: 0 16px 0 13px; border-radius: 17px; background: #ffffff; '
        f'border: 1px solid #deddda; box-shadow: 0 1px 2px rgba(36,31,49,.06); font-size: 14.5px; font-weight: 600; color: #3d3846;">'
        f'<span style="width: 9px; height: 9px; border-radius: 5px; background: {c};"></span>{t}</span>'
        for t, c in tags
    )
    pattern = (
        '<svg aria-hidden="true" width="1280" height="400" viewBox="0 0 1280 400" style="position: absolute; inset: 0; font-feature-settings: normal; z-index: 0;">'
        + "".join(
            f'<g transform="translate({x},{y}) scale(0.5)" opacity="0.06">{emblem_paths("#241f31", "#241f31")}</g>'
            for x in range(-20, 1300, 96)
            for y in (-20 + (x // 96 % 2) * 48 + k * 96 for k in range(0, 5))
        )
        + "</svg>"
    )
    fade = (
        '<div aria-hidden="true" style="position: absolute; inset: 0; z-index: 0; '
        'background: radial-gradient(48% 70% at 50% 50%, rgba(250,250,251,1) 30%, rgba(250,250,251,.92) 55%, rgba(250,250,251,0) 100%);"></div>'
    )
    inner = f"""
{pattern}
{fade}
<div style="position: absolute; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center; z-index: 3;">
  {icon(88, "margin-bottom: 18px; filter: drop-shadow(0 10px 16px rgba(36,31,49,.28));")}
  {h1(TITLE, 70, "#241f31", 800, "-0.04em")}
  {p("VIctory on Linux, with the game's memory shared with your AMD card", 21, "#5e5c64", 500, "margin-top: 14px;")}
  <div style="display: flex; flex-wrap: wrap; justify-content: center; gap: 10px; margin-top: 26px;">{tag_html}</div>
</div>"""
    bg = "linear-gradient(180deg, #fafafb 0%, #f2f1f0 100%)"
    return root(bg, inner, color="#241f31", edge="rgba(36,31,49,.12)")


# --------------------------------------------------------------------------------------------------------------
# 10 · Isometric: a field of pages, the ones the card reads lifted onto it
# --------------------------------------------------------------------------------------------------------------
def b10():
    s = 30  # half-width of a tile's top face
    hgt = 14

    def iso(cx, cy, top, left, right, lift=0, stroke="rgba(255,255,255,.10)"):
        y = cy - lift
        t = f"M{cx},{y-s/2} L{cx+s},{y} L{cx},{y+s/2} L{cx-s},{y} Z"
        lpath = f"M{cx-s},{y} L{cx},{y+s/2} L{cx},{y+s/2+hgt} L{cx-s},{y+hgt} Z"
        rpath = f"M{cx+s},{y} L{cx},{y+s/2} L{cx},{y+s/2+hgt} L{cx+s},{y+hgt} Z"
        return (
            f'<path d="{lpath}" fill="{left}"/><path d="{rpath}" fill="{right}"/>'
            f'<path d="{t}" fill="{top}" stroke="{stroke}" stroke-width="1"/>'
        )

    ox, oy = 905, 120
    lifted = {(1, 2): 64, (2, 4): 92, (4, 1): 54, (3, 3): 78, (5, 4): 48, (0, 5): 70, (4, 5): 100}
    cells = []
    for gx in range(7):
        for gy in range(7):
            cx = ox + (gx - gy) * s
            cy = oy + (gx + gy) * s / 2
            cells.append((gx + gy, gx, gy, cx, cy))
    cells.sort()
    body = ""
    shadows = ""
    for _, gx, gy, cx, cy in cells:
        lift = lifted.get((gx, gy), 0)
        if lift:
            shadows += f'<ellipse cx="{cx}" cy="{cy+6}" rx="{s*0.9}" ry="{s*0.42}" fill="rgba(255,120,0,.28)" filter="url(#b10)"/>'
            # the page keeps its place in RAM; its copy floats above it, on the card
            body += iso(cx, cy, "#4a3a52", "#221c31", "#2c2440", stroke="rgba(255,163,72,.85)")
            body += (
                f'<path d="M{cx},{cy} V{cy-lift+s/2+hgt}" stroke="#ffa348" stroke-opacity=".55" '
                f'stroke-width="1.4" stroke-dasharray="3 4"/>'
            )
            body += iso(cx, cy, "#ffa348", "#c64600", "#e66100", lift, stroke="rgba(255,220,180,.7)")
        else:
            body += iso(cx, cy, "#3a3150", "#221c31", "#2c2440")
    svg = (
        '<svg aria-hidden="true" width="1280" height="400" viewBox="0 0 1280 400" style="position: absolute; inset: 0; font-feature-settings: normal; z-index: 1;">'
        "<defs><filter id='b10' x='-50%' y='-50%' width='200%' height='200%'><feGaussianBlur stdDeviation='7'/></filter></defs>"
        + shadows
        + body
        + "</svg>"
    )
    text = f"""
<div style="position: absolute; left: 72px; top: 0; bottom: 0; width: 520px; display: flex; flex-direction: column; justify-content: center; z-index: 3;">
  <div style="display: flex; align-items: center; gap: 12px; margin-bottom: 22px;">{icon(40)}<span style="font-family: {MONO}; font-feature-settings: normal; font-size: 13px; font-weight: 600; letter-spacing: 0.08em; color: #ffbe6f;">FOR AMD CARDS ON LINUX</span></div>
  {h1(TITLE, 78, "#ffffff")}
  {p("Pages go to the card when it reads them", 26, "#ffbe6f", 600, "margin-top: 16px; letter-spacing: -0.01em;")}
  {p("A page the card reads gets a copy in VRAM and keeps its place in RAM.", 17, "rgba(240,235,255,.68)", 450, "margin-top: 12px; max-width: 440px;")}
</div>"""
    bg = (
        "radial-gradient(55% 90% at 75% 55%, rgba(145,65,172,.30) 0%, rgba(145,65,172,0) 65%), "
        "linear-gradient(135deg, #221a33 0%, #171224 55%, #0f0b18 100%)"
    )
    return root(bg, svg + text, edge="rgba(255,255,255,.10)")


BANNERS = [
    ("01-launcher", "Launcher window", b01),
    ("02-shared-pages", "Shared pages", b02),
    ("03-terminal", "Terminal", b03),
    ("04-minimal", "Minimal", b04),
    ("05-emblem", "Emblem", b05),
    ("06-blueprint", "Blueprint", b06),
    ("07-frame-time", "Frame time", b07),
    ("08-steps", "Steps to Play", b08),
    ("09-tags", "Name and tags", b09),
    ("10-isometric", "Isometric pages", b10),
]

if __name__ == "__main__":
    for slug, _title, fn in BANNERS:
        (OUT / f"{slug}.html").write_text(fn(), encoding="utf-8")
        print(slug)
    (OUT.parent.parent / "readme-banner.svg").write_text(b04(), encoding="utf-8")
    print("../readme-banner.svg")
