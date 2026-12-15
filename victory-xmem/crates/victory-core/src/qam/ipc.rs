//! Local file-IPC bridge between `victory.exe` (inside Wine + `unshare -cnm`) and host
//! XmemLauncher (`overlay_ipc.py`), rooted at `$VICTORY_OVERLAY_DIR` (default
//! `$VICTORY_MENU_STATE/overlay`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use super::json::{JsonValue, MAX_JSON_BYTES, parse_json};
use super::mod_bridge::RuntimeModStatus;

pub const IPC_SCHEMA_V1: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioHostState {
    pub available: bool,
    pub volume_pct: u8,
    pub muted: bool,
    pub active_sink: String,
    pub sinks: Vec<(String, String)>,
    pub media_status: String,
    pub media_artist: String,
    pub media_title: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavesHostState {
    pub active_profile: String,
    pub slot_count: u32,
    pub backup_count: u32,
    pub last_backup: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditableModConfig {
    pub mod_id: String,
    pub mod_name: String,
    pub rel_path: String,
    pub section: String,
    pub key: String,
    pub label: String,
    pub value: String,
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModsHostState {
    pub active_profile: String,
    pub profiles: Vec<String>,
    pub catalog_hotkeys: Vec<(String, String)>,
    pub configs: Vec<EditableModConfig>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MangoAppHostState {
    pub available: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SteamOverlayHostState {
    pub mode: String,
    pub wayland_layer: bool,
    pub preload_active: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeybindsHostState {
    pub file_exists: bool,
    pub override_count: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostState {
    pub daemon_alive: bool,
    pub audio: AudioHostState,
    pub saves: SavesHostState,
    pub mods: ModsHostState,
    pub mangoapp: MangoAppHostState,
    pub steam_overlay: SteamOverlayHostState,
    pub keybinds: KeybindsHostState,
}

#[derive(Clone, Debug, Default)]
pub struct GameTelemetry {
    pub fps: f64,
    pub ms: f64,
    pub low_1pct_fps: f64,
    pub vram_used_mb: u64,
    pub vram_budget_mb: u64,
    pub draws: u64,
    pub hud_mode: String,
    pub fps_cap_label: String,
    pub fsr_sharpness: f32,
    pub controller_connected: bool,
    pub qam_open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpcResponse {
    pub seq: u64,
    pub ok: bool,
    pub message: String,
}

static IPC_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

/// Resolves the overlay IPC directory from `VICTORY_OVERLAY_DIR`, falling back to
/// `<VICTORY_MENU_STATE>/overlay`.
pub fn overlay_dir_from_env() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("VICTORY_OVERLAY_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    crate::menu::state_dir().map(|s| s.join("overlay"))
}

pub struct OverlayIpc {
    dir: PathBuf,
    last_host_mtime: Option<SystemTime>,
    cached_host: HostState,
}

impl OverlayIpc {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            last_host_mtime: None,
            cached_host: HostState::default(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Reads `host_state.json` if its mtime changed, returning the cached snapshot.
    pub fn poll_host_state(&mut self) -> &HostState {
        let path = self.dir.join("host_state.json");
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            self.cached_host.daemon_alive = false;
            return &self.cached_host;
        };
        if !meta.file_type().is_file() || meta.len() as usize > MAX_JSON_BYTES {
            return &self.cached_host;
        }
        let mtime = meta.modified().ok();
        if mtime.is_some() && mtime == self.last_host_mtime {
            return &self.cached_host;
        }
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(parsed) = parse_host_state(&raw)
        {
            self.cached_host = parsed;
            self.last_host_mtime = mtime;
        }
        &self.cached_host
    }

    /// Atomically publishes live game telemetry and runtime loaded mods to `game_state.json`.
    pub fn write_game_state(
        &self,
        telemetry: &GameTelemetry,
        mods: &[RuntimeModStatus],
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mod_entries: Vec<JsonValue> = mods
            .iter()
            .map(|m| {
                JsonValue::Object(vec![
                    ("name".into(), JsonValue::String(m.name.clone())),
                    ("state".into(), JsonValue::String(m.state.label().into())),
                    ("detail".into(), JsonValue::String(m.detail.clone())),
                ])
            })
            .collect();
        let doc = JsonValue::Object(vec![
            ("schema".into(), JsonValue::Number(f64::from(IPC_SCHEMA_V1))),
            ("fps".into(), JsonValue::Number((telemetry.fps * 10.0).round() / 10.0)),
            ("ms".into(), JsonValue::Number((telemetry.ms * 10.0).round() / 10.0)),
            (
                "low_1pct_fps".into(),
                JsonValue::Number((telemetry.low_1pct_fps * 10.0).round() / 10.0),
            ),
            ("vram_used_mb".into(), JsonValue::Number(telemetry.vram_used_mb as f64)),
            ("vram_budget_mb".into(), JsonValue::Number(telemetry.vram_budget_mb as f64)),
            ("draws".into(), JsonValue::Number(telemetry.draws as f64)),
            ("hud_mode".into(), JsonValue::String(telemetry.hud_mode.clone())),
            ("fps_cap".into(), JsonValue::String(telemetry.fps_cap_label.clone())),
            (
                "fsr_sharpness".into(),
                JsonValue::Number((f64::from(telemetry.fsr_sharpness) * 100.0).round() / 100.0),
            ),
            (
                "controller_connected".into(),
                JsonValue::Bool(telemetry.controller_connected),
            ),
            ("qam_open".into(), JsonValue::Bool(telemetry.qam_open)),
            ("loaded_mods".into(), JsonValue::Array(mod_entries)),
        ])
        .to_json_string();
        let target = self.dir.join("game_state.json");
        let tmp = self.dir.join(".game_state.json.tmp");
        std::fs::write(&tmp, doc)?;
        std::fs::rename(&tmp, &target)
    }

    /// Enqueues an atomic request file in `<dir>/requests/<seq>-<kind>.json`.
    pub fn send_request(
        &self,
        kind: &str,
        extra: Vec<(String, JsonValue)>,
    ) -> std::io::Result<u64> {
        let req_dir = self.dir.join("requests");
        std::fs::create_dir_all(&req_dir)?;
        let seq = IPC_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut fields = vec![
            ("schema".into(), JsonValue::Number(f64::from(IPC_SCHEMA_V1))),
            ("seq".into(), JsonValue::Number(seq as f64)),
            ("kind".into(), JsonValue::String(kind.to_owned())),
        ];
        fields.extend(extra);
        let payload = JsonValue::Object(fields).to_json_string();
        let safe_kind: String = kind
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let target = req_dir.join(format!("{seq:08}-{safe_kind}.json"));
        let tmp = req_dir.join(format!(".{seq:08}-{safe_kind}.json.tmp"));
        std::fs::write(&tmp, payload)?;
        std::fs::rename(&tmp, &target)?;
        Ok(seq)
    }

    /// Collects and deletes completed responses in `<dir>/responses/*.json`.
    pub fn poll_responses(&self) -> Vec<IpcResponse> {
        let resp_dir = self.dir.join("responses");
        let Ok(entries) = std::fs::read_dir(&resp_dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|ft| ft.is_file()))
            .map(|e| e.path())
            .filter(|p| {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                name.ends_with(".json") && !name.starts_with('.')
            })
            .collect();
        files.sort();
        let mut out = Vec::new();
        for path in files {
            if let Ok(raw) = std::fs::read_to_string(&path)
                && let Ok(val) = parse_json(&raw)
            {
                let seq = val.get("seq").and_then(JsonValue::as_u64).unwrap_or(0);
                let ok = val.get("ok").and_then(JsonValue::as_bool).unwrap_or(false);
                let message = val
                    .get("message")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned();
                out.push(IpcResponse { seq, ok, message });
            }
            let _ = std::fs::remove_file(&path);
        }
        out
    }
}

pub fn parse_host_state(raw: &str) -> Result<HostState, String> {
    let root = parse_json(raw)?;
    let mut state = HostState {
        daemon_alive: true,
        ..HostState::default()
    };

    if let Some(a) = root.get("audio") {
        state.audio.available = a.get("available").and_then(JsonValue::as_bool).unwrap_or(false);
        state.audio.volume_pct = a
            .get("volume_pct")
            .and_then(JsonValue::as_u64)
            .unwrap_or(100)
            .min(150) as u8;
        state.audio.muted = a.get("muted").and_then(JsonValue::as_bool).unwrap_or(false);
        state.audio.active_sink = str_field(a, "active_sink");
        state.audio.media_status = str_field(a, "media_status");
        state.audio.media_artist = str_field(a, "media_artist");
        state.audio.media_title = str_field(a, "media_title");
        if let Some(sinks) = a.get("sinks").and_then(JsonValue::as_array) {
            for s in sinks {
                let id = str_field(s, "name");
                let label = str_field(s, "label");
                if !id.is_empty() {
                    state.audio.sinks.push((id.clone(), if label.is_empty() { id } else { label }));
                }
            }
        }
    }

    if let Some(s) = root.get("saves") {
        state.saves.active_profile = str_field(s, "active_profile");
        state.saves.slot_count = s.get("slot_count").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        state.saves.backup_count =
            s.get("backup_count").and_then(JsonValue::as_u64).unwrap_or(0) as u32;
        state.saves.last_backup = str_field(s, "last_backup");
    }

    if let Some(m) = root.get("mods") {
        state.mods.active_profile = str_field(m, "active_profile");
        if let Some(profs) = m.get("profiles").and_then(JsonValue::as_array) {
            state.mods.profiles = profs
                .iter()
                .filter_map(JsonValue::as_str)
                .map(ToOwned::to_owned)
                .collect();
        }
        if let Some(hks) = m.get("catalog_hotkeys").and_then(JsonValue::as_array) {
            for hk in hks {
                let name = str_field(hk, "name");
                let key = str_field(hk, "hotkey");
                if !name.is_empty() && !key.is_empty() {
                    state.mods.catalog_hotkeys.push((name, key));
                }
            }
        }
        if let Some(cfgs) = m.get("configs").and_then(JsonValue::as_array) {
            for c in cfgs {
                let rel_path = str_field(c, "rel_path");
                let key = str_field(c, "key");
                if rel_path.is_empty() || key.is_empty() {
                    continue;
                }
                let choices = c
                    .get("choices")
                    .and_then(JsonValue::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(JsonValue::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                state.mods.configs.push(EditableModConfig {
                    mod_id: str_field(c, "mod_id"),
                    mod_name: str_field(c, "mod_name"),
                    rel_path,
                    section: str_field(c, "section"),
                    key: key.clone(),
                    label: {
                        let l = str_field(c, "label");
                        if l.is_empty() { key } else { l }
                    },
                    value: str_field(c, "value"),
                    choices,
                });
            }
        }
    }

    if let Some(ma) = root.get("mangoapp") {
        state.mangoapp.available = ma.get("available").and_then(JsonValue::as_bool).unwrap_or(false);
        state.mangoapp.enabled = ma.get("enabled").and_then(JsonValue::as_bool).unwrap_or(false);
    }

    if let Some(so) = root.get("steam_overlay") {
        state.steam_overlay.mode = str_field(so, "mode");
        state.steam_overlay.wayland_layer = so
            .get("wayland_layer")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        state.steam_overlay.preload_active = so
            .get("preload_active")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
    }

    if let Some(kb) = root.get("keybinds") {
        state.keybinds.file_exists = kb
            .get("file_exists")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        state.keybinds.override_count = kb
            .get("override_count")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0) as u32;
    }

    Ok(state)
}

fn str_field(obj: &JsonValue, key: &str) -> String {
    obj.get(key)
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qam::mod_bridge::RuntimeModState;

    #[test]
    fn roundtrips_host_state_game_state_and_requests() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ipc = OverlayIpc::new(tmp.path().to_path_buf());

        std::fs::write(
            tmp.path().join("host_state.json"),
            r#"{
              "schema": 1,
              "audio": {
                "available": true,
                "volume_pct": 75,
                "muted": false,
                "active_sink": "alsa_output.hdmi",
                "sinks": [{"name": "alsa_output.hdmi", "label": "HDMI Audio"}],
                "media_status": "Playing",
                "media_artist": "Kavinsky",
                "media_title": "Nightcall"
              },
              "saves": {"active_profile": "Story", "slot_count": 3, "backup_count": 5, "last_backup": "2m ago"},
              "mods": {"active_profile": "Vanilla", "profiles": ["Vanilla", "RP"], "catalog_hotkeys": [{"name": "VISE Menu", "hotkey": "F4"}], "configs": []},
              "mangoapp": {"available": true, "enabled": false},
              "steam_overlay": {"mode": "wayland-ge", "wayland_layer": true, "preload_active": true},
              "keybinds": {"file_exists": true, "override_count": 12}
            }"#,
        )
        .unwrap();

        let host = ipc.poll_host_state();
        assert!(host.daemon_alive);
        assert_eq!(host.audio.volume_pct, 75);
        assert_eq!(host.audio.media_title, "Nightcall");
        assert_eq!(host.saves.backup_count, 5);
        assert!(host.steam_overlay.wayland_layer);

        ipc.write_game_state(
            &GameTelemetry {
                fps: 49.4,
                ms: 20.2,
                low_1pct_fps: 34.1,
                vram_used_mb: 14500,
                vram_budget_mb: 19600,
                draws: 6420,
                hud_mode: "compact".into(),
                fps_cap_label: "60 fps".into(),
                fsr_sharpness: 0.4,
                controller_connected: true,
                qam_open: true,
            },
            &[RuntimeModStatus {
                name: "vise_core".into(),
                path: "local/mods/vise/vise_core.dll".into(),
                state: RuntimeModState::ViseCore,
                detail: "bootstrapped".into(),
            }],
        )
        .unwrap();
        let gs = parse_json(&std::fs::read_to_string(tmp.path().join("game_state.json")).unwrap())
            .unwrap();
        assert_eq!(gs.get("hud_mode").and_then(JsonValue::as_str), Some("compact"));

        let seq = ipc
            .send_request("quick_backup", vec![("reason".into(), JsonValue::String("qam".into()))])
            .unwrap();
        std::fs::create_dir_all(tmp.path().join("responses")).unwrap();
        std::fs::write(
            tmp.path().join("responses").join(format!("{seq:08}.json")),
            format!(r#"{{"seq":{seq},"ok":true,"message":"Saved backup"}}"#),
        )
        .unwrap();
        let responses = ipc.poll_responses();
        assert_eq!(responses.len(), 1);
        assert!(responses[0].ok);
        assert_eq!(responses[0].message, "Saved backup");
        assert!(ipc.poll_responses().is_empty());
    }
}
