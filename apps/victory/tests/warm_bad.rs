#![cfg(windows)]

use std::fs;
use std::path::Path;
use std::process::Command;

fn run_warm(root: &Path, cache: &Path, extra_env: &[(&str, &str)], args: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_victory"));
    command
        .current_dir(root)
        .env_remove("VICTORY_CONFIG")
        .env_remove("VICTORY_WARM_BAD")
        .env_remove("VICTORY_WAVE_WIDE")
        .env("VICTORY_CACHE_DIR", cache)
        .env("VICTORY_DATA_DIR", root.join("data"))
        .env_remove("VICTORY_D3D12_ADAPTER")
        .env("VICTORY_D3D12_WARP", "0")
        .args(["warm", "--jobs", "1"])
        .args(args);
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The label `warm` prints in parentheses: the fingerprint, and the `/kept`
/// mark that `warm-done.txt` keeps beside it (warm.rs, `KEPT`).
fn parse_label(stdout: &str) -> String {
    let (_, after) = stdout
        .split_once("made before (")
        .unwrap_or_else(|| panic!("missing fingerprint prefix in:\n{stdout}"));
    let (label, _) = after
        .split_once(')')
        .unwrap_or_else(|| panic!("missing fingerprint suffix in:\n{stdout}"));
    let fp = fingerprint_of(label);
    assert_eq!(fp.len(), 16, "unexpected fingerprint {label:?} in:\n{stdout}");
    assert!(
        fp.bytes().all(|b| b.is_ascii_hexdigit()),
        "non-hex fingerprint {label:?}"
    );
    label.to_owned()
}

/// The fingerprint alone, out of [`parse_label`]'s label (the part before the
/// `/kept` mark): what `warm-bad.txt` entries are tagged with.
fn fingerprint_of(label: &str) -> &str {
    label.split_once('/').map_or(label, |(fp, _)| fp)
}

#[test]
fn warm_bad_fingerprint_override_again_and_help() {
    let help = Command::new(env!("CARGO_BIN_EXE_victory"))
        .args(["warm", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success(), "{help:?}");
    let help_stdout = String::from_utf8_lossy(&help.stdout);
    assert!(help_stdout.contains("VICTORY_WARM_BAD=0"), "{help_stdout}");
    assert!(help_stdout.contains("warm-bad.txt"), "{help_stdout}");

    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let pipelines = cache.join("pipelines");
    fs::create_dir_all(&pipelines).unwrap();

    let ids = [0x11u8, 0x22, 0x33, 0x44];
    let [k_fp_bad, k_legacy_bad, k_fresh, k_other] = ids.map(|id| format!("{id:02x}").repeat(16));
    let mut book = Vec::new();
    for id in ids {
        // Minimal 16-byte record so known::keys reads the key while workers safely skip compilation.
        book.extend(16u32.to_le_bytes());
        book.extend([id; 16]);
    }
    fs::write(pipelines.join("known-pipelines.bin"), book).unwrap();
    fs::write(pipelines.join("known-shaders.bin"), b"").unwrap();
    fs::write(pipelines.join("early-pipelines.txt"), format!("{k_fp_bad}\n{k_fresh}\n")).unwrap();

    let probe = run_warm(root.path(), &cache, &[], &["--limit", "0"]);
    let label_base = parse_label(&probe);
    let fp_base = fingerprint_of(&label_base).to_owned();

    let fp_entry = format!("{k_fp_bad} fp={fp_base} exit code: 0xc0000005");
    assert_eq!(fp_entry.split(' ').next(), Some(k_fp_bad.as_str()));
    fs::write(
        pipelines.join("warm-bad.txt"),
        format!("\n# comment line\n   # indented comment\n{fp_entry}\n\t{k_legacy_bad}\tlegacy crash\n"),
    )
    .unwrap();

    let out_default = run_warm(root.path(), &cache, &[], &[]);
    assert!(
        out_default.contains(&format!("4 pipelines known, 0 made before ({label_base}), 2 bad; 2 to make")),
        "{out_default}"
    );

    let out_repeat = run_warm(root.path(), &cache, &[], &[]);
    assert!(
        out_repeat.contains(&format!("4 pipelines known, 2 made before ({label_base}), 2 bad; 0 to make")),
        "{out_repeat}"
    );

    let out_override = run_warm(root.path(), &cache, &[("VICTORY_WARM_BAD", "0")], &[]);
    assert!(
        out_override.contains(&format!("4 pipelines known, 2 made before ({label_base}), 0 bad; 2 to make")),
        "{out_override}"
    );

    let out_again = run_warm(root.path(), &cache, &[], &["--again", "--used"]);
    assert!(
        out_again.contains(&format!("4 pipelines known, 4 made before ({label_base}), 2 bad; 2 to make")),
        "{out_again}"
    );

    // Changing a translator switch rotates the fingerprint, expiring fp-tagged entries automatically.
    let out_new_fp = run_warm(root.path(), &cache, &[("VICTORY_WAVE_WIDE", "0")], &[]);
    let label_new = parse_label(&out_new_fp);
    assert_ne!(label_new, label_base);
    assert!(
        out_new_fp.contains(&format!("4 pipelines known, 0 made before ({label_new}), 1 bad; 3 to make")),
        "{out_new_fp}"
    );

    let done = fs::read_to_string(pipelines.join("warm-done.txt")).unwrap();
    let new_fp_keys: Vec<_> = done
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(fp, _)| *fp == label_new)
        .map(|(_, key)| key)
        .collect();
    assert_eq!(
        new_fp_keys,
        [k_fp_bad.as_str(), k_fresh.as_str(), k_other.as_str()]
    );
}

fn make_synthetic_compute_dxil() -> Vec<u8> {
    let mut dxil = Vec::new();
    let ver = (5u32 << 16) | 0x0066; // Compute, SM 6.6
    dxil.extend(ver.to_le_bytes());
    dxil.extend(7u32.to_le_bytes());
    dxil.extend(b"DXIL");
    dxil.extend(0x0001_0006u32.to_le_bytes());
    dxil.extend(16u32.to_le_bytes());
    dxil.extend(4u32.to_le_bytes());
    dxil.extend(b"BC\xc0\xde");

    let mut psv = Vec::new();
    psv.extend(24u32.to_le_bytes());
    psv.extend([0u8; 24]);
    psv.extend(0u32.to_le_bytes()); // 0 bindings

    let parts: &[(&[u8; 4], &[u8])] = &[(b"DXIL", &dxil), (b"PSV0", &psv)];
    let mut out = Vec::new();
    out.extend(b"DXBC");
    out.extend([0u8; 16]); // zero digest (populated automatically by shader_replace)
    out.extend(1u32.to_le_bytes());
    out.extend(0u32.to_le_bytes()); // size placeholder
    out.extend((parts.len() as u32).to_le_bytes());
    let mut offset = 32 + parts.len() * 4;
    for (_, data) in parts {
        out.extend((offset as u32).to_le_bytes());
        offset += 8 + data.len();
    }
    for (fourcc, data) in parts {
        out.extend(*fourcc);
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(*data);
    }
    let len = out.len() as u32;
    out[24..28].copy_from_slice(&len.to_le_bytes());
    out
}

#[test]
fn warm_used_and_check_detect_shader_replace_override() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let pipelines = cache.join("pipelines");
    let replace_dir = root.path().join("shader-replace");
    fs::create_dir_all(&pipelines).unwrap();
    fs::create_dir_all(&replace_dir).unwrap();

    // Build a compute pipeline book row with shader short hash `123456789abcdef0`.
    let mut sh = [0u8; 32];
    sh[..8].copy_from_slice(&[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0]);
    let short_hash = "123456789abcdef0";
    // Canonical title_key = blake3("compute" || short_hash)[..32 hex].
    let mut entry = vec![0xabu8; 16]; // intentionally legacy/non-canonical stored prefix
    entry.push(1); // 1 shader
    entry.push(5); // compute
    entry.extend_from_slice(&sh);
    entry.push(0); // no graphics state

    let mut book = Vec::new();
    book.extend((entry.len() as u32).to_le_bytes());
    book.extend(&entry);
    fs::write(pipelines.join("known-pipelines.bin"), &book).unwrap();
    fs::write(pipelines.join("known-shaders.bin"), b"").unwrap();

    // Discover the canonical base key written by warming without shader-replace.
    let warm_base = run_warm(root.path(), &cache, &[("VICTORY_SHADER_REPLACE", "")], &[]);
    let label_base = parse_label(&warm_base);
    let done_text = fs::read_to_string(pipelines.join("warm-done.txt")).unwrap();
    let base_title_key = done_text
        .lines()
        .find_map(|l| l.split_once(' '))
        .map(|(_, k)| k.to_owned())
        .expect("base warm-done key");
    assert_ne!(base_title_key, "ab".repeat(16), "canonical title_key must replace legacy prefix");

    // Record base title_key in early-pipelines.txt (prior un-replaced launch).
    fs::write(pipelines.join("early-pipelines.txt"), format!("{base_title_key}\n")).unwrap();

    // Without override: used_total=1 used_missing=0.
    let check_plain = run_warm(root.path(), &cache, &[("VICTORY_SHADER_REPLACE", "")], &["--check"]);
    assert!(check_plain.contains("used_total=1 used_missing=0"), "{check_plain}");

    // Activate valid shader-replace override for `123456789abcdef0.compute.dxil`.
    fs::write(
        replace_dir.join(format!("{short_hash}.compute.dxil")),
        make_synthetic_compute_dxil(),
    )
    .unwrap();
    let rep_env = replace_dir.to_string_lossy().into_owned();

    // With override active: --check MUST report used_total=1 used_missing=1 (NOT skip it!).
    let check_rep = run_warm(root.path(), &cache, &[("VICTORY_SHADER_REPLACE", &rep_env)], &["--check"]);
    assert!(check_rep.contains("used_total=1 used_missing=1"), "{check_rep}");

    // `warm --used` MUST select 1 pipeline to make (parity with --check).
    let warm_rep = run_warm(root.path(), &cache, &[("VICTORY_SHADER_REPLACE", &rep_env)], &["--used"]);
    assert!(
        warm_rep.contains(&format!("1 pipelines known, 1 made before ({label_base}), 0 bad; 1 to make")),
        "{warm_rep}"
    );

    // After warming with override, --check reports used_missing=0.
    let check_after = run_warm(root.path(), &cache, &[("VICTORY_SHADER_REPLACE", &rep_env)], &["--check"]);
    assert!(check_after.contains("used_total=1 used_missing=0"), "{check_after}");
}
