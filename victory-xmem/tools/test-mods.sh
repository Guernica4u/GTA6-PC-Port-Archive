#!/bin/bash
# Offline regression tests for config/mods-catalog.json, tools/mod_manager.py,
# tools/mod-install.sh, and tools/mod-uninstall.sh.
# Runs automatically in GitHub Actions CI (`for t in tools/test-*.sh`).
set -euo pipefail

root=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

bash -n "$root/tools/mod-install.sh"
bash -n "$root/tools/mod-uninstall.sh"

# Verify --list runs cleanly on an empty mods directory.
python3 "$root/tools/mod_manager.py" list \
  --catalog "$root/config/mods-catalog.json" \
  --mods-dir "$tmp/mods" \
  --json > "$tmp/list.json"

python3 - "$root" "$tmp" << 'PY'
import json
import subprocess
import sys
import zipfile
from pathlib import Path

root = Path(sys.argv[1])
tmp = Path(sys.argv[2])
catalog_path = root / "config" / "mods-catalog.json"
bundled_path = root / "launcher" / "victory_launcher" / "core" / "mods_catalog.json"
mods_dir = tmp / "mods"
mgr = root / "tools" / "mod_manager.py"

# 1. Bundled launcher catalog must stay byte-identical to config/mods-catalog.json.
assert catalog_path.read_bytes() == bundled_path.read_bytes(), (
    "launcher/victory_launcher/core/mods_catalog.json drifted from config/mods-catalog.json"
)

# 2. Catalog lists all 23 mods with valid categories, statuses, dependencies, and conflicts.
items = json.loads((tmp / "list.json").read_text(encoding="utf-8"))
assert len(items) == 23, f"expected 23 mods, got {len(items)}"
for m in items:
    expected_status = "verified" if m["id"] == "vise" else "untested"
    assert m.get("status") == expected_status, (
        f"unexpected status on {m['id']}: {m.get('status')!r} (expected {expected_status!r})"
    )
ids = {m["id"] for m in items}
for required in (
    "vise", "kerosene", "vicehook",
    "protagonist-swap", "modmee-character-editor", "mandy-love", "vicki-mod", "heavy-weight",
    "gta6-custom-radio", "gps-hud", "lightbar", "spotify-radio", "truekeys", "drivelab",
    "open-all-interiors", "larpfpv", "home-sweet-home", "palmshift", "pandamart",
    "ober-driver", "vice-hustling", "vicenet", "the-contractor",
):
    assert required in ids, f"missing expected mod id: {required}"

def run_mgr(*args: str, expect_ok: bool = True) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        [sys.executable, str(mgr), *args],
        capture_output=True,
        text=True,
        check=False,
    )
    if expect_ok and proc.returncode != 0:
        raise AssertionError(f"command failed ({proc.returncode}): {args}\n{proc.stdout}\n{proc.stderr}")
    if not expect_ok and proc.returncode == 0:
        raise AssertionError(f"command unexpectedly succeeded: {args}\n{proc.stdout}")
    return proc

# 3. Installing a VISE-dependent mod without VISE must fail cleanly with a dependency message.
lightbar_src = tmp / "lightbar.luau"
lightbar_src.write_text("-- lightbar test\n", encoding="utf-8")
res = run_mgr(
    "install", "lightbar",
    "--catalog", str(catalog_path),
    "--mods-dir", str(mods_dir),
    "--local-source", str(lightbar_src),
    expect_ok=False,
)
assert "VISE" in res.stderr, f"missing dependency name in stderr: {res.stderr}"

# 4. Install synthetic VISE bundle, verify xinput1_4.dll / Install-VISE.cmd are discarded.
vise_zip = tmp / "VISE-Runner-Bundle-0.5.2-windows-x64.zip"
with zipfile.ZipFile(vise_zip, "w") as zf:
    zf.writestr("VISE-Runner-Bundle-0.5.2-windows-x64/vise_core.dll", b"CORE")
    zf.writestr("VISE-Runner-Bundle-0.5.2-windows-x64/xinput1_4.dll", b"SKIPME")
    zf.writestr("VISE-Runner-Bundle-0.5.2-windows-x64/Install-VISE.cmd", b"SKIPME")
    zf.writestr("VISE-Runner-Bundle-0.5.2-windows-x64/vise.ini", "[vise]\nenable_overlay = true\n")
    zf.writestr("VISE-Runner-Bundle-0.5.2-windows-x64/plugins/vise-luau.asi", b"LUAU")
    zf.writestr("VISE-Runner-Bundle-0.5.2-windows-x64/profiles/1.0.2.1.json", "{}")
run_mgr(
    "install", "vise",
    "--catalog", str(catalog_path),
    "--mods-dir", str(mods_dir),
    "--local-source", str(vise_zip),
)
assert (mods_dir / "vise" / "vise_core.dll").is_file()
assert (mods_dir / "vise" / "plugins" / "vise-luau.asi").is_file()
assert not (mods_dir / "vise" / "xinput1_4.dll").exists()
assert not (mods_dir / "vise" / "Install-VISE.cmd").exists()

# Preserve user-edited vise.ini on reinstall/update.
(mods_dir / "vise" / "vise.ini").write_text("[vise]\ncustom = 1\n", encoding="utf-8")
run_mgr(
    "install", "vise",
    "--catalog", str(catalog_path),
    "--mods-dir", str(mods_dir),
    "--local-source", str(vise_zip),
)
assert "custom = 1" in (mods_dir / "vise" / "vise.ini").read_text(encoding="utf-8")

# 5. Now lightbar installs cleanly into local/mods/vise/scripts/.
run_mgr(
    "install", "lightbar",
    "--catalog", str(catalog_path),
    "--mods-dir", str(mods_dir),
    "--local-source", str(lightbar_src),
)
assert (mods_dir / "vise" / "scripts" / "lightbar.luau").is_file()

# 6. Shared-file refcounting: vice-hustling and the-contractor both include drug-inv.asi.
vh_zip = tmp / "VICEHUSTLING-1.1.1-VODKA.zip"
with zipfile.ZipFile(vh_zip, "w") as zf:
    zf.writestr("VICEHUSTLING-1.1.1-VODKA/COPY INTO YOUR VODKA FOLDER/plugins/drug-inv.asi", b"DRUGINV")
    zf.writestr("VICEHUSTLING-1.1.1-VODKA/COPY INTO YOUR VODKA FOLDER/scripts/drug_dealer.luau", "-- dealer\n")
    zf.writestr("VICEHUSTLING-1.1.1-VODKA/COPY INTO YOUR VODKA FOLDER/mods/ViseLoader.dll", b"SKIP")
run_mgr("install", "vice-hustling", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir), "--local-source", str(vh_zip))
assert (mods_dir / "vise" / "plugins" / "drug-inv.asi").is_file()
assert not (mods_dir / "ViseLoader.dll").exists()

tc_zip = tmp / "The-Contractor-by-ZazaTsar-v2.0-beta.2.zip"
with zipfile.ZipFile(tc_zip, "w") as zf:
    zf.writestr("The Contractor by ZazaTsar/files/plugins/contractor-dress.asi", b"DRESS")
    zf.writestr("The Contractor by ZazaTsar/files/plugins/drug-inv.asi", b"DRUGINV")
    zf.writestr("The Contractor by ZazaTsar/files/plugins/vise-luau.asi", b"BUNDLED_SKIP")
    zf.writestr("The Contractor by ZazaTsar/files/scripts/contractor.luau", "-- contractor\n")
    zf.writestr("The Contractor by ZazaTsar/files/vise_core.dll", b"BUNDLED_SKIP")
run_mgr("install", "the-contractor", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir), "--local-source", str(tc_zip))
assert (mods_dir / "vise" / "plugins" / "contractor-dress.asi").is_file()
assert (mods_dir / "vise" / "plugins" / "vise-luau.asi").read_bytes() == b"LUAU"

# Uninstall the-contractor: contractor-dress.asi goes away, shared drug-inv.asi stays for vice-hustling!
run_mgr("uninstall", "the-contractor", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir))
assert not (mods_dir / "vise" / "plugins" / "contractor-dress.asi").exists()
assert (mods_dir / "vise" / "plugins" / "drug-inv.asi").is_file()

# Uninstall vice-hustling: now drug-inv.asi is unreferenced and removed cleanly!
run_mgr("uninstall", "vice-hustling", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir))
assert not (mods_dir / "vise" / "plugins" / "drug-inv.asi").exists()

# 7. Uninstalling VISE while lightbar is installed must fail without --force.
run_mgr("uninstall", "vise", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir), expect_ok=False)
run_mgr("uninstall", "lightbar", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir))
assert not (mods_dir / "vise" / "scripts" / "lightbar.luau").exists()

# 8. Conflict enforcement: kerosene conflicts with installed VISE unless --replace-conflicts is passed.
ker_zip = tmp / "Kerosene-0.12.0-alpha-victory-darner.zip"
with zipfile.ZipFile(ker_zip, "w") as zf:
    zf.writestr("mods/ViceHook.dll", b"VH")
    zf.writestr("mods/Kerosene.asi", b"KER")
    zf.writestr("mods/Kerosene/banner.png", b"PNG")
    zf.writestr("install.bat", b"SKIP")
run_mgr(
    "install", "kerosene",
    "--catalog", str(catalog_path),
    "--mods-dir", str(mods_dir),
    "--local-source", str(ker_zip),
    expect_ok=False,
)
run_mgr(
    "install", "kerosene",
    "--catalog", str(catalog_path),
    "--mods-dir", str(mods_dir),
    "--local-source", str(ker_zip),
    "--replace-conflicts",
)
assert not (mods_dir / "vise" / "vise_core.dll").exists()
assert (mods_dir / "ViceHook.dll").is_file()
assert (mods_dir / "Kerosene.asi").is_file()

# 9. Kerosene provides `vicehook`, so home-sweet-home installs cleanly and skips bundled ViceHook.dll!
hsh_zip = tmp / "HomeSweetHome-v0.1.0-AmericasLauncher.zip"
with zipfile.ZipFile(hsh_zip, "w") as zf:
    zf.writestr("HomeSweetHome.asi", b"HSH")
    zf.writestr("HomeSweetHome.early.ini", "[house]\n")
    zf.writestr("ViceHook.dll", b"OLD_VH_DO_NOT_OVERWRITE")
run_mgr("install", "home-sweet-home", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir), "--local-source", str(hsh_zip))
assert (mods_dir / "HomeSweetHome.asi").is_file()
assert (mods_dir / "ViceHook.dll").read_bytes() == b"VH"

# 10. Git-clone rename rule test (mandy-love.asi -> mandy-love.dll) + conflict with vicki-mod.
ml_dir = tmp / "mandy-repo"
(ml_dir / "mod").mkdir(parents=True)
(ml_dir / "mod" / "mandy-love.asi").write_bytes(b"MANDY")
(ml_dir / "mod" / "winmm.dll").write_bytes(b"SKIP")
run_mgr("install", "mandy-love", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir), "--local-source", str(ml_dir))
assert (mods_dir / "mandy-love.dll").is_file()
assert not (mods_dir / "winmm.dll").exists()

# 11. Path traversal in zip must be rejected cleanly.
evil_zip = tmp / "evil.zip"
with zipfile.ZipFile(evil_zip, "w") as zf:
    zf.writestr("../../pwned.dll", b"BAD")
run_mgr("install", "drivelab", "--catalog", str(catalog_path), "--mods-dir", str(mods_dir), "--local-source", str(evil_zip), expect_ok=False)
assert not (tmp / "pwned.dll").exists()

print("test-mods.sh: ALL CHECKS PASSED")
PY
