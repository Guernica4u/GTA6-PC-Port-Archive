//! Open VIctory Overlay Mod Bridge v1 & runtime mod census.
//!
//! - Runtime census: `apps/victory/src/mods.rs` records every loaded, host-delegated,
//!   or failed `.dll`/`.asi` plus VISE bootstrap status so the QAM Mods Hub displays live
//!   process reality.
//! - Declarative Mod Bridge v1: any C++, Rust, or VISE Luau mod can write a bounded JSON
//!   manifest to `$VICTORY_OVERLAY_DIR/mods/<mod_id>.json` and poll
//!   `$VICTORY_OVERLAY_DIR/mods/<mod_id>.cmd.json` for toggle/choice/slider/action events
//!   without rolling its own D3D11/D3D12 hook or colliding on hotkeys.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::json::{JsonValue, MAX_JSON_BYTES, parse_json};

pub const MOD_BRIDGE_SCHEMA_V1: u32 = 1;
const MAX_CONTROLS_PER_MOD: usize = 64;
const MAX_BRIDGE_MODS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeModState {
    Loaded,
    HostDelegated,
    ViseCore,
    Failed(u32),
}

impl RuntimeModState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Loaded => "loaded",
            Self::HostDelegated => "via host",
            Self::ViseCore => "VISE active",
            Self::Failed(_) => "failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeModStatus {
    pub name: String,
    pub path: String,
    pub state: RuntimeModState,
    pub detail: String,
}

static RUNTIME_MODS: OnceLock<Mutex<Vec<RuntimeModStatus>>> = OnceLock::new();

fn runtime_mods_store() -> &'static Mutex<Vec<RuntimeModStatus>> {
    RUNTIME_MODS.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn record_runtime_mod(status: RuntimeModStatus) {
    let mut guard = runtime_mods_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard
        .iter_mut()
        .find(|m| m.name.eq_ignore_ascii_case(&status.name))
    {
        *existing = status;
    } else {
        guard.push(status);
    }
}

pub fn runtime_mods() -> Vec<RuntimeModStatus> {
    runtime_mods_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn clear_runtime_mods() {
    runtime_mods_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[derive(Clone, Debug, PartialEq)]
pub enum ModControlKind {
    Toggle(bool),
    Choice {
        value: String,
        choices: Vec<String>,
    },
    Slider {
        value: f64,
        min: f64,
        max: f64,
        step: f64,
    },
    Action,
    Badge(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModControl {
    pub id: String,
    pub label: String,
    pub kind: ModControlKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModBridgeManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub hotkey: String,
    pub controls: Vec<ModControl>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeyConflict {
    pub hotkey: String,
    pub mods: Vec<String>,
}

/// Validates a safe mod/control identifier (`[A-Za-z0-9_-]`, 1..=64 chars).
pub fn is_safe_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Parses a Mod Bridge v1 JSON manifest string, failing closed on bad schema/types.
pub fn parse_manifest(raw: &str) -> Result<ModBridgeManifest, String> {
    let root = parse_json(raw)?;
    let schema = root
        .get("schema")
        .and_then(JsonValue::as_u64)
        .ok_or("missing integer schema")?;
    if schema != u64::from(MOD_BRIDGE_SCHEMA_V1) {
        return Err(format!("unsupported mod bridge schema {schema}"));
    }
    let id = root
        .get("id")
        .and_then(JsonValue::as_str)
        .filter(|s| is_safe_id(s))
        .ok_or("missing or invalid mod id")?
        .to_owned();
    let name = root
        .get("name")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&id)
        .to_owned();
    let version = root
        .get("version")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let hotkey = root
        .get("hotkey")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();

    let mut controls = Vec::new();
    if let Some(items) = root.get("controls").and_then(JsonValue::as_array) {
        for item in items.iter().take(MAX_CONTROLS_PER_MOD) {
            let Some(cid) = item
                .get("id")
                .and_then(JsonValue::as_str)
                .filter(|s| is_safe_id(s))
            else {
                continue;
            };
            let label = item
                .get("label")
                .and_then(JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(cid)
                .to_owned();
            let kind_str = item
                .get("kind")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .trim();
            let kind = match kind_str {
                "toggle" => ModControlKind::Toggle(
                    item.get("value").and_then(JsonValue::as_bool).unwrap_or(false),
                ),
                "choice" => {
                    let choices: Vec<String> = item
                        .get("choices")
                        .and_then(JsonValue::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(JsonValue::as_str)
                                .map(ToOwned::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    if choices.is_empty() {
                        continue;
                    }
                    let val = item
                        .get("value")
                        .and_then(JsonValue::as_str)
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| choices[0].clone());
                    ModControlKind::Choice {
                        value: val,
                        choices,
                    }
                }
                "slider" => {
                    let min = item.get("min").and_then(JsonValue::as_f64).unwrap_or(0.0);
                    let max = item.get("max").and_then(JsonValue::as_f64).unwrap_or(1.0);
                    if max <= min {
                        continue;
                    }
                    let step = item
                        .get("step")
                        .and_then(JsonValue::as_f64)
                        .filter(|s| *s > 0.0)
                        .unwrap_or(((max - min) / 10.0).max(0.01));
                    let value = item
                        .get("value")
                        .and_then(JsonValue::as_f64)
                        .unwrap_or(min)
                        .clamp(min, max);
                    ModControlKind::Slider {
                        value,
                        min,
                        max,
                        step,
                    }
                }
                "action" => ModControlKind::Action,
                "badge" => {
                    let text = match item.get("value") {
                        Some(JsonValue::String(s)) => s.clone(),
                        Some(JsonValue::Bool(b)) => b.to_string(),
                        Some(JsonValue::Number(n)) => format!("{n}"),
                        _ => String::new(),
                    };
                    ModControlKind::Badge(text)
                }
                _ => continue,
            };
            controls.push(ModControl {
                id: cid.to_owned(),
                label,
                kind,
            });
        }
    }

    Ok(ModBridgeManifest {
        id,
        name,
        version,
        hotkey,
        controls,
    })
}

/// Reads all valid Mod Bridge v1 manifests in `<overlay_dir>/mods/*.json`,
/// skipping `*.cmd.json`, symlinks, and oversized files.
pub fn load_bridge_manifests(overlay_dir: &Path) -> Vec<ModBridgeManifest> {
    let dir = overlay_dir.join("mods");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|ft| ft.is_file()))
        .map(|e| e.path())
        .filter(|p| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            name.ends_with(".json") && !name.ends_with(".cmd.json") && !name.starts_with('.')
        })
        .collect();
    files.sort();
    let mut out = Vec::new();
    for path in files.into_iter().take(MAX_BRIDGE_MODS) {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() || meta.len() as usize > MAX_JSON_BYTES {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(manifest) = parse_manifest(&raw) {
            out.push(manifest);
        }
    }
    out
}

static BRIDGE_CMD_SEQ: AtomicU64 = AtomicU64::new(1);

/// Atomically dispatches a control update/action to `<overlay_dir>/mods/<mod_id>.cmd.json`.
pub fn dispatch_bridge_command(
    overlay_dir: &Path,
    mod_id: &str,
    control_id: &str,
    value: JsonValue,
) -> std::io::Result<u64> {
    if !is_safe_id(mod_id) || !is_safe_id(control_id) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid mod_id or control_id",
        ));
    }
    let dir = overlay_dir.join("mods");
    std::fs::create_dir_all(&dir)?;
    let seq = BRIDGE_CMD_SEQ.fetch_add(1, Ordering::Relaxed);
    let payload = JsonValue::Object(vec![
        ("schema".into(), JsonValue::Number(f64::from(MOD_BRIDGE_SCHEMA_V1))),
        ("seq".into(), JsonValue::Number(seq as f64)),
        ("mod_id".into(), JsonValue::String(mod_id.to_owned())),
        ("control_id".into(), JsonValue::String(control_id.to_owned())),
        ("value".into(), value),
    ])
    .to_json_string();
    let target = dir.join(format!("{mod_id}.cmd.json"));
    let tmp = dir.join(format!(".{mod_id}.cmd.json.tmp"));
    std::fs::write(&tmp, payload)?;
    std::fs::rename(&tmp, &target)?;
    Ok(seq)
}

/// Detects duplicate hotkey bindings across `(mod_name, hotkey)` pairs.
pub fn detect_hotkey_conflicts(bindings: &[(String, String)]) -> Vec<HotkeyConflict> {
    let mut by_key: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (mod_name, raw_key) in bindings {
        let key = raw_key.trim().to_ascii_uppercase();
        if key.is_empty() || key == "AUTO" || key == "PHONE" {
            continue;
        }
        let list = by_key.entry(key).or_default();
        if !list.iter().any(|existing| existing == mod_name) {
            list.push(mod_name.clone());
        }
    }
    by_key
        .into_iter()
        .filter(|(_, mods)| mods.len() > 1)
        .map(|(hotkey, mods)| HotkeyConflict { hotkey, mods })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_and_dispatches_atomic_command() {
        let tmp = tempfile::tempdir().unwrap();
        let mods_dir = tmp.path().join("mods");
        std::fs::create_dir_all(&mods_dir).unwrap();
        std::fs::write(
            mods_dir.join("gps-hud.json"),
            r#"{
              "schema": 1,
              "id": "gps-hud",
              "name": "GPS HUD",
              "version": "1.2.0",
              "hotkey": "F7",
              "controls": [
                {"id": "enabled", "kind": "toggle", "label": "Road Arrows", "value": true},
                {"id": "style", "kind": "choice", "label": "Style", "value": "glow", "choices": ["glow", "flat"]},
                {"id": "opacity", "kind": "slider", "label": "Opacity", "value": 0.8, "min": 0.1, "max": 1.0, "step": 0.1},
                {"id": "recalc", "kind": "action", "label": "Recalculate"},
                {"id": "dist", "kind": "badge", "label": "Route", "value": "1.2 km"}
              ]
            }"#,
        )
        .unwrap();

        let manifests = load_bridge_manifests(tmp.path());
        assert_eq!(manifests.len(), 1);
        assert_eq!(manifests[0].id, "gps-hud");
        assert_eq!(manifests[0].controls.len(), 5);

        let seq = dispatch_bridge_command(
            tmp.path(),
            "gps-hud",
            "style",
            JsonValue::String("flat".into()),
        )
        .unwrap();
        assert!(seq >= 1);
        let cmd_text = std::fs::read_to_string(mods_dir.join("gps-hud.cmd.json")).unwrap();
        let cmd = parse_json(&cmd_text).unwrap();
        assert_eq!(cmd.get("control_id").and_then(JsonValue::as_str), Some("style"));
        assert_eq!(cmd.get("value").and_then(JsonValue::as_str), Some("flat"));
    }

    #[test]
    fn rejects_traversal_ids_and_detects_hotkey_conflicts() {
        assert!(!is_safe_id("../escape"));
        assert!(dispatch_bridge_command(Path::new("/tmp"), "../bad", "k", JsonValue::Null).is_err());

        let conflicts = detect_hotkey_conflicts(&[
            ("VISE Menu".into(), "F4".into()),
            ("LarpFPV".into(), "f4".into()),
            ("Kerosene".into(), "F7".into()),
            ("GPS HUD".into(), "F7".into()),
            ("DriveLab".into(), "Delete".into()),
        ]);
        assert_eq!(conflicts.len(), 2);
        assert_eq!(conflicts[0].hotkey, "F4");
        assert_eq!(conflicts[0].mods, vec!["VISE Menu", "LarpFPV"]);
        assert_eq!(conflicts[1].hotkey, "F7");
    }
}
