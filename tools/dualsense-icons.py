#!/usr/bin/env python3
"""Build the PlayStation button prompts for VICTORY_DUALSENSE_ICONS_PATH.

The Xbox build reads two assets: the Scaleform movie
`platform_xbsx.input_icons` inside its data archive (button glyphs) and
`data/ttdb/ui/platform.ttpf` (the controller picture).  The PS5 build has
`platform_ps5.input_icons` and a PS5 `platform.ttpf`.  This turns your own
copies into the folder the setting expects:

    platform_ps5.input_icons.gfx    PS5 glyphs in the Xbox movie
    platform.ttpf                   the DualSense picture in an Xbox RDS5 pool

Point it at the copy of the game:

    ./tools/dualsense-icons.py --ps5-dump /games/ps5-copy

The Xbox copy defaults to `GAME` in `run.conf`; pass `--xbox-dump` when it
lives elsewhere.  Both icon movies are located inside the archives
automatically, whether they are stored raw or zlib-compressed.  The two
`.ttpf` pools are ordinary files under `data/ttdb/ui/`.

The Xbox UI asks Scaleform for `platform_xbsx.input_icons...` from two
places: the executable's format string and the UI movie's own platform path.
So the output is the PS5 movie (its glyph shapes, and sprites renumbered) with
the Xbox movie's own export table, symbol classes, ActionScript and frame
label.  Every Xbox lookup name, class and hold prompt therefore still finds
the glyph, and the glyph itself comes from the PS5 movie.  The texture pool is
built from the Xbox file's header and ETPF metadata (so it matches the title
exactly), with the PS5 BC7 data untiled and retiled for the Xbox's 64 KiB
swizzle.  Neither source file is modified.

Use only copies you lawfully own; the repository ships no game assets.
"""

from __future__ import annotations

import argparse
import mmap
import os
import struct
import sys
import zlib
from pathlib import Path

GFX_MAGIC = b"GFX*"
PS5_MOVIE = b"platform_ps5.input_icons"
XBOX_MOVIE = b"platform_xbsx.input_icons"
PS5_TEX_PATTERN = "yyxxyxyxyxyx"  # PS5 64 KiB standard swizzle, 16-byte blocks
XBOX_TEX_PATTERN = "xyxyyxyxyxyx"  # Xbox 64 KiB display swizzle, 16-byte blocks
MAX_MOVIE = 16 << 20
SCAN_MAX_BYTES = 6 << 30
ZLIB_SIGNATURES = tuple(bytes((0x78, flag)) for flag in (0x01, 0x5E, 0x9C, 0xDA))
PS5_ARCHIVES = (
    "data_concat.rpf",
    "data.rpf",
    "common.rpf",
    "packs_concat.rpf",
    "packs.rpf",
)
XBOX_ARCHIVES = (
    "data.rpf",
    "packs.rpf",
    "common.rpf",
    "data_concat.rpf",
    "packs_concat.rpf",
)


def die(message: str) -> None:
    print(f"dualsense-icons: {message}", file=sys.stderr)
    raise SystemExit(1)


# --------------------------------------------------------------------------
# Scaleform GFX: the two movies have the same exports, classes and timeline;
# only the button artwork differs.  Keep the Xbox movie (so the Xbox UI's names
# and classes work everywhere, including its own hold prompts) and replace the
# glyph shapes of each `Main_Button_N` with the PS5 movie's shapes.  New shape
# IDs keep the Xbox movie's own definitions intact.


def read_tags(source: bytes):
    """The (code, payload) tags after the GFX header."""
    at = 0x16
    tags = []
    while at + 2 <= len(source):
        word = struct.unpack_from("<H", source, at)[0]
        at += 2
        code, size = word >> 6, word & 0x3F
        if size == 0x3F:
            size = struct.unpack_from("<I", source, at)[0]
            at += 4
        if at + size > len(source):
            die(f"the GFX tag at {at - 2:#x} runs past the file")
        tags.append((code, source[at : at + size]))
        at += size
        if code == 0:
            break
    return tags


def write_tag(code: int, payload: bytes) -> bytes:
    if len(payload) < 0x3F:
        header = struct.pack("<H", (code << 6) | len(payload))
    else:
        header = struct.pack("<H", (code << 6) | 0x3F) + struct.pack("<I", len(payload))
    return header + payload


def read_names(payload: bytes):
    """The `(id, name)` pairs of an ExportAssets or SymbolClass tag."""
    pairs = {}
    at = 2
    for _ in range(struct.unpack_from("<H", payload, 0)[0]):
        ident = struct.unpack_from("<H", payload, at)[0]
        at += 2
        end = payload.index(0, at)
        pairs[payload[at:end].decode("latin1")] = ident
        at = end + 1
    return pairs


def sprite_payloads(tags):
    return {
        struct.unpack_from("<H", payload, 0)[0]: payload
        for code, payload in tags
        if code == 39
    }


def shape_payloads(tags):
    return {
        struct.unpack_from("<H", payload, 0)[0]: payload
        for code, payload in tags
        if code == 32
    }


def placed_shapes(payload: bytes):
    """The shape IDs a DefineSprite payload places, in order."""
    ids = []
    at = 4
    while at + 2 <= len(payload):
        word = struct.unpack_from("<H", payload, at)[0]
        at += 2
        code, size = word >> 6, word & 0x3F
        if size == 0x3F:
            size = struct.unpack_from("<I", payload, at)[0]
            at += 4
        body = payload[at : at + size]
        at += size
        if code == 0:
            break
        if code in (26, 70) and body and body[0] & 2:
            ids.append(struct.unpack_from("<H", body, 3 if code == 26 else 1)[0])
    return ids


def rewrite_sprite(payload: bytes, sprite_id: int, shapes: dict[int, int]) -> bytes:
    """Point a sprite at the remapped shapes, keeping its placements."""
    out = bytearray(struct.pack("<HH", sprite_id, struct.unpack_from("<H", payload, 2)[0]))
    at = 4
    while at + 2 <= len(payload):
        word = struct.unpack_from("<H", payload, at)[0]
        at += 2
        code, size = word >> 6, word & 0x3F
        if size == 0x3F:
            size = struct.unpack_from("<I", payload, at)[0]
            at += 4
        body = bytearray(payload[at : at + size])
        at += size
        if code == 0:
            out += write_tag(0, b"")
            break
        if code in (26, 70) and body and body[0] & 2:
            field = 3 if code == 26 else 1
            ident = struct.unpack_from("<H", body, field)[0]
            if ident not in shapes:
                die(f"the PlayStation sprite places unknown character {ident}")
            struct.pack_into("<H", body, field, shapes[ident])
        out += write_tag(code, bytes(body))
    return bytes(out)


def export_names(tags, which: str):
    payload = next((payload for code, payload in tags if code == 56), None)
    if payload is None:
        die(f"the {which} movie has no export table")
    return read_names(payload)


def graft_gfx(xbox: bytes, ps5: bytes) -> bytes:
    if not xbox.startswith(GFX_MAGIC) or not ps5.startswith(GFX_MAGIC):
        die("the controller prompts are not Scaleform GFX movies")

    xbox_tags = read_tags(xbox)
    ps5_tags = read_tags(ps5)
    xbox_exports = export_names(xbox_tags, "Xbox")
    ps5_exports = export_names(ps5_tags, "PlayStation")
    suffix = ".input_icons.Main_Button_"
    xbox_buttons = {
        int(name.rsplit("_", 1)[1]): ident
        for name, ident in xbox_exports.items()
        if suffix in name
    }
    ps5_buttons = {
        int(name.rsplit("_", 1)[1]): ident
        for name, ident in ps5_exports.items()
        if suffix in name
    }
    if len(xbox_buttons) != len(ps5_buttons):
        die("the two movies export different button sets")

    xbox_sprites = sprite_payloads(xbox_tags)
    ps5_sprites = sprite_payloads(ps5_tags)
    ps5_shapes = shape_payloads(ps5_tags)
    if set(xbox_buttons.values()) - set(xbox_sprites):
        die("the Xbox movie has a button export without a sprite")
    if set(ps5_buttons.values()) - set(ps5_sprites):
        die("the PS5 movie has a button export without a sprite")

    # The Xbox UI's own tables keep every lookup name and class intact.
    metadata = {
        code: payload for code, payload in xbox_tags if code in (43, 56, 76, 82)
    }
    if len(metadata) != 4:
        die("the Xbox movie is missing its export or class tables")

    # Place every PS5 glyph shape above the Xbox sprite IDs used by those
    # tables, so the shared character-ID namespace has no collisions.
    shape_ids = {shape: 256 + index for index, shape in enumerate(sorted(ps5_shapes))}
    sprite_ids = {
        ps5_buttons[number]: xbox_buttons[number] for number in ps5_buttons
    }
    sprite_ids.setdefault(0, 0)  # the root timeline

    out = bytearray(ps5[:0x16])
    for code, payload in ps5_tags:
        if code in metadata:
            payload = metadata[code]
        elif code == 39:
            ident = struct.unpack_from("<H", payload, 0)[0]
            if ident not in sprite_ids:
                die(f"the PS5 movie has an unexpected sprite {ident}")
            payload = rewrite_sprite(payload, sprite_ids[ident], shape_ids)
        elif code == 32:
            ident = struct.unpack_from("<H", payload, 0)[0]
            if ident not in shape_ids:
                die(f"the PS5 movie has an unexpected shape {ident}")
            new = bytearray(payload)
            struct.pack_into("<H", new, 0, shape_ids[ident])
            payload = bytes(new)
        out += write_tag(code, payload)
    struct.pack_into("<I", out, 4, len(out))
    if len(out) > len(xbox):
        die(
            f"the converted movie is {len(out):,} bytes but the Xbox one "
            f"holds {len(xbox):,}"
        )
    print(
        f"  icons: {len(ps5):,} byte PS5 movie with the Xbox names -> "
        f"{len(out):,} bytes"
    )
    return bytes(out)


# --------------------------------------------------------------------------
# TTPF: PS5 standalone ETPF -> Xbox RDS5 with a zlib-compressed chunk.


def read_etpf(data: bytes, at: int = 0):
    if data[at : at + 4] != b"ETPF":
        die(f"no ETPF header at {at:#x}")
    version, count, area = struct.unpack_from("<III", data, at + 4)
    if 16 + area > len(data):
        die("ETPF table runs past the file")
    records = []
    for index in range(count):
        record = data[at + 16 + index * 16 : at + 32 + index * 16]
        a, b, c, d = struct.unpack("<IIII", record)
        width = (a & 0x3FFF) + 1
        height = ((a >> 14) & 0x3FFF) + 1
        dxgi = (b >> 3) & 127
        mode = (b >> 24) & 15
        start = (c & 0x1F_FFFF) << 12
        records.append(
            {
                "record": record,
                "version": version,
                "width": width,
                "height": height,
                "dxgi": dxgi,
                "mode": mode,
                "start": start,
            }
        )
    return records


def tile(linear: bytes, block: int, width: int, height: int, pattern: str) -> bytes:
    """Rearrange a linear `width` x `height` grid into `pattern`'s tile order."""
    count = len(linear) // block
    bits = pattern[: min(len(pattern), (count.bit_length() - 1) if count > 1 else 0)]
    tile_len = 1 << len(bits)
    x_bits = bits.count("x")
    tile_w, tile_h = 1 << x_bits, 1 << (len(bits) - x_bits)
    tiles_per_row = max(1, (width + tile_w - 1) // tile_w)
    out = bytearray(len(linear))
    for index in range(count):
        tile_index = index >> len(bits)
        x = (tile_index % tiles_per_row) * tile_w
        y = (tile_index // tiles_per_row) * tile_h
        within = index & (tile_len - 1)
        ox = oy = xi = yi = 0
        for bit, axis in enumerate(bits):
            value = (within >> bit) & 1
            if axis == "x":
                ox |= value << xi
                xi += 1
            else:
                oy |= value << yi
                yi += 1
        x += ox
        y += oy
        if x < width and y < height:
            source = (y * width + x) * block
            out[index * block : (index + 1) * block] = linear[
                source : source + block
            ]
    return bytes(out)


def untile(data: bytes, block: int, width: int, height: int, pattern: str) -> bytes:
    """The inverse of `tile`: tiled `data` to a linear `width` x `height` grid."""
    count = len(data) // block
    bits = pattern[: min(len(pattern), (count.bit_length() - 1) if count > 1 else 0)]
    tile_len = 1 << len(bits)
    x_bits = bits.count("x")
    tile_w, tile_h = 1 << x_bits, 1 << (len(bits) - x_bits)
    tiles_per_row = max(1, (width + tile_w - 1) // tile_w)
    out = bytearray(width * height * block)
    for index in range(count):
        tile_index = index >> len(bits)
        x = (tile_index % tiles_per_row) * tile_w
        y = (tile_index // tiles_per_row) * tile_h
        within = index & (tile_len - 1)
        ox = oy = xi = yi = 0
        for bit, axis in enumerate(bits):
            value = (within >> bit) & 1
            if axis == "x":
                ox |= value << xi
                xi += 1
            else:
                oy |= value << yi
                yi += 1
        x += ox
        y += oy
        if x < width and y < height:
            destination = (y * width + x) * block
            out[destination : destination + block] = data[
                index * block : (index + 1) * block
            ]
    return bytes(out)


def convert_ttpf(ps5: bytes, template: bytes) -> bytes:
    if not template.startswith(b"RDS5"):
        die("the Xbox template is not an RDS5 texture pool")
    records = read_etpf(ps5)
    controllers = [
        record
        for record in records
        if (record["width"], record["height"], record["dxgi"]) == (1024, 512, 98)
    ]
    if not controllers:
        die("the PS5 texture pool has no 1024x512 BC7 controller picture")
    controller = controllers[0]
    if controller["mode"] != 0:
        die(f"unexpected PS5 tile mode {controller['mode']}")
    blocks = 1024 * 512 // 16
    start = controller["start"]
    tiled = ps5[start : start + blocks * 16]
    if len(tiled) != blocks * 16:
        die("the PS5 controller picture is truncated")
    linear = untile(tiled, 16, 256, 128, PS5_TEX_PATTERN)
    xbox_tiled = tile(linear, 16, 256, 128, XBOX_TEX_PATTERN)
    # Replace only the compressed chunk in the Xbox file.  Every header,
    # chunk-table and ETPF byte stays exactly as the title expects; the new
    # compressed stream is padded to the original packed size.
    packed = zlib.compress(xbox_tiled, 9)
    entry = struct.unpack_from("<Q", template, 0x18)[0]
    next_entry = struct.unpack_from("<Q", template, 0x20)[0]
    source = (entry & 0x3F_FFFF) * 256
    padding = entry >> 52
    codec = (entry >> 26) & 0xF
    end = (next_entry & 0x3F_FFFF) * 256
    packed_size = end - source - padding
    if codec != 8:
        die(f"the Xbox template's texture chunk uses codec {codec}, not zlib")
    if len(packed) > packed_size:
        die(
            f"the converted picture compresses to {len(packed):,} bytes, "
            f"but the Xbox chunk holds {packed_size:,}"
        )
    if source + packed_size > len(template):
        die("the Xbox template's texture chunk lies past the file")
    out = bytearray(template)
    out[source : source + packed_size] = packed + b"\0" * (packed_size - len(packed))
    print(
        f"  texture: {len(xbox_tiled):,} bytes from the PS5 pool -> "
        f"zlib {len(packed):,}, padded to the Xbox chunk's {packed_size:,}"
    )
    return bytes(out)


# --------------------------------------------------------------------------
# Finding the two assets in a copy of the game.


def resolve_dump(path: Path) -> Path:
    """The folder that holds `data/ttdb/ui/platform.ttpf`."""
    path = path.expanduser()
    if (path / "data/ttdb/ui/platform.ttpf").is_file():
        return path
    for child in path.glob("*"):
        if child.is_dir() and (child / "data/ttdb/ui/platform.ttpf").is_file():
            return child
    for child in path.glob("*"):
        if child.is_dir():
            for grand in child.glob("*"):
                if (
                    grand.is_dir()
                    and (grand / "data/ttdb/ui/platform.ttpf").is_file()
                ):
                    return grand
    return path


def run_conf_game() -> Path | None:
    """`GAME=` from the repository's run.conf, if it has one."""
    conf = Path(__file__).resolve().parent.parent / "run.conf"
    try:
        lines = conf.read_text().splitlines()
    except OSError:
        return None
    for line in lines:
        key, separator, value = line.partition("=")
        if separator and key.strip() == "GAME":
            value = value.strip().strip("\"'")
            return Path(value).expanduser() if value else None
    return None


def find_xbox_root(given: Path | None) -> Path | None:
    if given is not None:
        return resolve_dump(given)
    for source in (os.environ.get("GAME"), run_conf_game()):
        if source:
            root = resolve_dump(Path(source))
            if (root / "data/ttdb/ui/platform.ttpf").is_file():
                return root
    return None


def looks_like_movie(blob: bytes, asset: bytes) -> bool:
    if len(blob) < 0x18 or not blob.startswith(GFX_MAGIC):
        return False
    size = struct.unpack_from("<I", blob, 4)[0]
    return 0x16 <= size == len(blob) and asset in blob and b"Main_Button_" in blob


def raw_movie(mm: mmap.mmap, asset: bytes) -> bytes | None:
    """A movie stored uncompressed, found from its asset name."""
    at = 0
    while True:
        name = mm.find(asset, at)
        if name < 0:
            return None
        at = name + 1
        start = mm.rfind(GFX_MAGIC, max(0, name - MAX_MOVIE), name + len(GFX_MAGIC))
        if start < 0:
            continue
        size = struct.unpack_from("<I", mm, start + 4)[0]
        if size < 0x16 or size > MAX_MOVIE or start + size > len(mm):
            continue
        blob = mm[start : start + size]
        if looks_like_movie(blob, asset):
            return blob
        at = start + size


def zlib_movie(mm: mmap.mmap, asset: bytes) -> bytes | None:
    """A movie stored as a zlib stream, as the archives normally do."""
    view = memoryview(mm)
    at = 0
    while True:
        best = -1
        for signature in ZLIB_SIGNATURES:
            found = mm.find(signature, at)
            if found >= 0 and (best < 0 or found < best):
                best = found
        if best < 0:
            return None
        at = best + 1
        try:
            out = zlib.decompressobj().decompress(
                view[best : best + (2 << 20)], MAX_MOVIE
            )
        except zlib.error:
            continue
        if looks_like_movie(out, asset):
            return out


def movie_from_archive(path: Path, asset: bytes) -> bytes | None:
    with open(path, "rb") as stream:
        with mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as mm:
            blob = raw_movie(mm, asset)
            if blob is None:
                blob = zlib_movie(mm, asset)
            return blob


def find_movie(
    root: Path | None, asset: bytes, order: tuple[str, ...]
) -> bytes | None:
    """Scan a copy of the game for a Scaleform movie with `asset` in its data."""
    if root is None:
        return None
    archives = []
    for name in order:
        path = root / name
        if path.is_file():
            archives.append(path)
    for path in sorted(root.glob("*.rpf"), key=lambda p: p.stat().st_size):
        if path not in archives:
            archives.append(path)

    scanned = 0
    for path in archives:
        size = path.stat().st_size
        if size > SCAN_MAX_BYTES:
            continue
        scanned += 1
        print(f"  looking for {asset.decode()} in {path.name}")
        blob = movie_from_archive(path, asset)
        if blob is not None:
            print(f"  found {asset.decode()}: {len(blob):,} bytes in {path.name}")
            return blob
    if scanned == 0:
        die(f"no data archives under {root}")
    return None


# --------------------------------------------------------------------------


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--ps5-dump", type=Path, help="PS5 copy (folder containing data/)"
    )
    parser.add_argument(
        "--xbox-dump",
        type=Path,
        help="Xbox copy (folder containing data/); defaults to GAME in run.conf",
    )
    parser.add_argument(
        "--out",
        type=Path,
        help="output folder (default: local/dualsense-icons)",
    )
    parser.add_argument(
        "--ps5-platform", type=Path, help="PS5 data/ttdb/ui/platform.ttpf"
    )
    parser.add_argument(
        "--ps5-icons", type=Path, help="PS5 platform_ps5.input_icons GFX"
    )
    parser.add_argument(
        "--xbox-platform", type=Path, help="Xbox data/ttdb/ui/platform.ttpf"
    )
    parser.add_argument(
        "--xbox-icons", type=Path, help="Xbox platform_xbsx.input_icons GFX"
    )
    args = parser.parse_args()

    ps5_root = resolve_dump(args.ps5_dump) if args.ps5_dump else None
    if ps5_root is None and (args.ps5_platform is None or args.ps5_icons is None):
        die("pass --ps5-dump (the PS5 copy) or both --ps5-platform and --ps5-icons")
    ps5_platform = args.ps5_platform or ps5_root / "data/ttdb/ui/platform.ttpf"
    if not ps5_platform.is_file():
        die(f"no PS5 texture pool at {ps5_platform}")

    if args.ps5_icons is not None:
        ps5_icons = args.ps5_icons.read_bytes()
    else:
        print(f"PS5 copy: {ps5_root}")
        ps5_icons = find_movie(ps5_root, PS5_MOVIE, PS5_ARCHIVES)
        if ps5_icons is None:
            die(
                f"could not find {PS5_MOVIE.decode()} under {ps5_root}; "
                "pass --ps5-icons with an exported GFX"
            )

    xbox_root = find_xbox_root(args.xbox_dump)
    if xbox_root is None and (
        args.xbox_platform is None or args.xbox_icons is None
    ):
        die(
            "pass --xbox-dump (the Xbox copy), or set GAME in run.conf; it "
            "supplies platform.ttpf and the Xbox movie metadata"
        )
    xbox_platform = args.xbox_platform or xbox_root / "data/ttdb/ui/platform.ttpf"
    if not xbox_platform.is_file():
        die(f"no Xbox texture pool at {xbox_platform}")

    if args.xbox_icons is not None:
        xbox_icons = args.xbox_icons.read_bytes()
    else:
        print(f"Xbox copy: {xbox_root}")
        xbox_icons = find_movie(xbox_root, XBOX_MOVIE, XBOX_ARCHIVES)
        if xbox_icons is None:
            die(
                f"could not find {XBOX_MOVIE.decode()} under {xbox_root}; "
                "pass --xbox-icons with an exported GFX"
            )

    out = (
        args.out
        or Path(__file__).resolve().parent.parent / "local/dualsense-icons"
    )
    try:
        gfx = graft_gfx(xbox_icons, ps5_icons)
        ttp = convert_ttpf(ps5_platform.read_bytes(), xbox_platform.read_bytes())
        out.mkdir(parents=True, exist_ok=True)
        (out / "platform_ps5.input_icons.gfx").write_bytes(gfx)
        (out / "platform.ttpf").write_bytes(ttp)
    except OSError as error:
        die(str(error))

    print(f"wrote {out / 'platform_ps5.input_icons.gfx'}")
    print(f"wrote {out / 'platform.ttpf'}")
    print("point VICTORY_DUALSENSE_ICONS_PATH at " + str(out))


if __name__ == "__main__":
    main()
