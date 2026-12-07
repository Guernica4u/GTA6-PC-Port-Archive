//! `larp doctor`: checks the local runtime layout, the cache/data/logs
//! folders, the game folder and the settings files, and prints PASS/WARN/FAIL
//! with a one-line fix. Without `--fix` no user file is changed: the only
//! write is an empty probe file, removed at once, to see whether a folder is
//! writable. `--fix` creates missing cache, data, logs and pipeline-cache
//! folders under the same policy; it never overwrites a file.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::ziplogs::decode_text;

/// The size of a complete `ttdb_graphics.ttpf` (`docs/setup-and-quickstart.md`).
const TTPF_SIZE: u64 = 34_411_776;

/// The `.rpf` archives a complete game folder has beside its executable.
const COMMON_RPF: [&str; 3] = ["appdata0.rpf", "common.rpf", "levels.rpf"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    Pass,
    Warn,
    Fail,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Pass => "PASS",
            Level::Warn => "WARN",
            Level::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Check {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
    pub fix: Option<String>,
}

impl Check {
    fn pass(name: &'static str, detail: impl Into<String>) -> Self {
        Check {
            name,
            level: Level::Pass,
            detail: detail.into(),
            fix: None,
        }
    }

    fn warn(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Check {
            name,
            level: Level::Warn,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }

    fn fail(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Check {
            name,
            level: Level::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

/// A repair `--fix` made, in the order it was made.
#[derive(Debug, Clone)]
pub(crate) struct Action {
    pub check: &'static str,
    pub action: String,
}

impl Action {
    pub fn line(&self) -> String {
        format!("FIXED {}: {}", self.check, self.action)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub checks: Vec<Check>,
    pub actions: Vec<Action>,
}

impl Report {
    fn push(&mut self, check: Check) {
        self.checks.push(check);
    }

    fn counts(&self) -> (usize, usize, usize) {
        let count = |level| self.checks.iter().filter(|c| c.level == level).count();
        (count(Level::Pass), count(Level::Warn), count(Level::Fail))
    }

    fn failed(&self) -> bool {
        self.checks.iter().any(|c| c.level == Level::Fail)
    }

    pub fn exit_code(&self) -> i32 {
        i32::from(self.failed())
    }

    pub fn print(&self) {
        for check in &self.checks {
            println!(
                "{:<5} {:<26} {}",
                check.level.as_str(),
                check.name,
                check.detail
            );
            if let Some(fix) = &check.fix {
                println!("      fix: {fix}");
            }
        }
        for action in &self.actions {
            println!("{}", action.line());
        }
        if !self.actions.is_empty() {
            println!();
        }
        let (pass, warn, fail) = self.counts();
        println!(
            "{pass} passed, {warn} warnings, {fail} failed, {} fixed",
            self.actions.len()
        );
    }

    pub fn json(&self) -> String {
        let checks: Vec<String> = self
            .checks
            .iter()
            .map(|c| {
                let fix = c
                    .fix
                    .as_ref()
                    .map_or_else(|| "null".to_owned(), |f| format!("\"{}\"", json_escape(f)));
                format!(
                    "{{\"name\":\"{}\",\"status\":\"{}\",\"detail\":\"{}\",\"fix\":{}}}",
                    json_escape(c.name),
                    c.level.as_str().to_ascii_lowercase(),
                    json_escape(&c.detail),
                    fix
                )
            })
            .collect();
        let actions: Vec<String> = self
            .actions
            .iter()
            .map(|a| {
                format!(
                    "{{\"check\":\"{}\",\"action\":\"{}\"}}",
                    json_escape(a.check),
                    json_escape(&a.action)
                )
            })
            .collect();
        let (pass, warn, fail) = self.counts();
        format!(
            "{{\"ok\":{},\"pass\":{pass},\"warn\":{warn},\"fail\":{fail},\"fixed\":{},\"actions\":[{}],\"checks\":[{}]}}",
            !self.failed(),
            self.actions.len(),
            actions.join(","),
            checks.join(",")
        )
    }
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Everything a check reads, gathered from the environment once.
#[derive(Debug)]
pub(crate) struct Layout {
    pub exe: PathBuf,
    pub bin: PathBuf,
    pub root: PathBuf,
    pub game_dir: Option<PathBuf>,
    pub game_from_cli: bool,
    pub cache_dir: PathBuf,
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub cache_from_env: bool,
    pub data_from_env: bool,
    pub controls_env: Option<PathBuf>,
    pub shader_replace_env: Option<PathBuf>,
    pub pipeline_env: Option<PathBuf>,
    pub dlss_env: Option<PathBuf>,
    pub fsr_env: Option<PathBuf>,
    pub sdl_env: Option<PathBuf>,
}

impl Layout {
    fn new(exe: PathBuf, cli_game: Option<PathBuf>, cfg: larp_core::Config) -> Self {
        let exe = std::path::absolute(&exe).unwrap_or(exe);
        let bin = exe
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let root = bin
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| bin.clone(), Path::to_path_buf);
        let env_path = |key: &str| {
            std::env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let cli_game = cli_game.filter(|p| !p.as_os_str().is_empty());
        let game_from_cli = cli_game.is_some();
        let game_dir = cli_game.or(cfg.game_dir);
        let shader_replace_env = env_path("LARP_SHADER_REPLACE").filter(|p| {
            !matches!(
                p.to_string_lossy().trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "none"
            )
        });
        let logs_dir = root.join("logs");
        Layout {
            exe,
            bin,
            root,
            game_dir,
            game_from_cli,
            cache_dir: cfg.cache_dir,
            data_dir: cfg.data_dir,
            logs_dir,
            cache_from_env: std::env::var_os("LARP_CACHE_DIR").is_some_and(|v| !v.is_empty()),
            data_from_env: std::env::var_os("LARP_DATA_DIR").is_some_and(|v| !v.is_empty()),
            controls_env: env_path("LARP_CONTROLS_INI"),
            shader_replace_env,
            pipeline_env: env_path("LARP_PIPELINE_CACHE_DIR"),
            dlss_env: env_path("LARP_DLSS_PATH"),
            fsr_env: env_path("LARP_FSR_PATH"),
            sdl_env: env_path("LARP_SDL_PATH"),
        }
    }
}

pub fn run(game_dir: Option<PathBuf>, json: bool, fix: bool) -> Result<i32> {
    let exe = std::env::current_exe().context("locating larp.exe")?;
    let cfg = larp_core::Config::load()?;
    let layout = Layout::new(exe, game_dir, cfg);
    let mut report = inspect(&layout);
    if fix {
        let actions = apply_fixes(&layout);
        if !actions.is_empty() {
            report = inspect(&layout);
        }
        report.actions = actions;
    }
    if json {
        println!("{}", report.json());
    } else {
        report.print();
    }
    Ok(report.exit_code())
}

fn inspect(layout: &Layout) -> Report {
    let mut report = Report::default();
    report.push(check_exe_location(layout));
    report.push(check_shader_replace(layout));
    report.push(check_d3d12(layout));
    report.push(check_dlss(layout));
    report.push(check_fsr(layout));
    report.push(check_sdl(layout));
    report.push(check_cache(layout));
    report.push(check_data(layout));
    report.push(check_logs(layout));
    report.push(check_separate(layout));

    let (settings_checks, pipeline_setting) = check_settings_files(layout);
    for check in settings_checks {
        report.push(check);
    }
    report.push(check_pipeline(layout, pipeline_setting.as_deref()));

    check_game(layout, &mut report);
    report
}

fn check_exe_location(layout: &Layout) -> Check {
    let in_bin = layout
        .bin
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"));
    if in_bin {
        Check::pass(
            "larp.exe location",
            format!(
                "{} (Larp root: {})",
                layout.exe.display(),
                layout.root.display()
            ),
        )
    } else {
        Check::fail(
            "larp.exe location",
            format!(
                "larp.exe is in {}, not in a bin\\ folder under the Larp root",
                layout.bin.display()
            ),
            "Copy larp.exe into Larp\\bin\\ beside shader-replace\\, dlss\\ and fsr\\.",
        )
    }
}

fn check_shader_replace(layout: &Layout) -> Check {
    let (dir, source) = match &layout.shader_replace_env {
        Some(dir) => (dir.clone(), "LARP_SHADER_REPLACE"),
        None => (layout.bin.join("shader-replace"), "bin\\shader-replace"),
    };
    if !dir.is_dir() {
        return Check::fail(
            "shader-replace",
            format!("{source} is not a folder: {}", dir.display()),
            "Extract the FULL release so shader-replace\\ sits in Larp\\bin\\ (or point LARP_SHADER_REPLACE at it).",
        );
    }
    let (usable, refused) = count_dxil(&dir);
    let detail = format!(
        "{usable} usable .dxil replacement(s) in {}{}",
        dir.display(),
        if refused == 0 {
            String::new()
        } else {
            format!(" ({refused} empty or not a DXBC container)")
        }
    );
    if usable == 0 {
        return Check::fail(
            "shader-replace",
            detail,
            "Extract the FULL release's shader-replace\\ tree; a source build needs its target\\shader-replace\\ folder.",
        );
    }
    if refused > 0 {
        Check::warn(
            "shader-replace",
            detail,
            "Remove the invalid .dxil files or re-extract shader-replace\\ from the FULL release.",
        )
    } else {
        Check::pass("shader-replace", detail)
    }
}

fn count_dxil(dir: &Path) -> (usize, usize) {
    let mut usable = 0;
    let mut refused = 0;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file()
                || !path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("dxil"))
            {
                continue;
            }
            match fs::read(&path) {
                Ok(bytes) if bytes.starts_with(b"DXBC") => usable += 1,
                _ => refused += 1,
            }
        }
    }
    (usable, refused)
}

fn check_d3d12(layout: &Layout) -> Check {
    let path = layout.bin.join("D3D12").join("D3D12Core.dll");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return Check::fail(
                "D3D12Core.dll",
                format!("{}: {e}", path.display()),
                "Copy D3D12Core.dll (Agility SDK 1.620.2) into Larp\\bin\\D3D12\\ or re-extract the FULL release.",
            );
        }
    };
    match crate::agility::agility_version(&bytes) {
        Some(version) if (600..=699).contains(&version) => Check::pass(
            "D3D12Core.dll",
            format!("Agility SDK 1.{version} at {}", path.display()),
        ),
        Some(version) => Check::warn(
            "D3D12Core.dll",
            format!(
                "Agility SDK 1.{version} at {}; larp is built for 1.620 and byte-offset buffer views need 1.6xx",
                path.display()
            ),
            "Replace it with the Agility SDK 1.620.2 D3D12Core.dll from the FULL release.",
        ),
        None => Check::warn(
            "D3D12Core.dll",
            format!(
                "{} is not an Agility SDK runtime; larp will fall back to Windows' D3D12 (no byte-offset buffer views)",
                path.display()
            ),
            "Replace it with the Agility SDK 1.620.2 D3D12Core.dll from the FULL release.",
        ),
    }
}

fn check_dlss(layout: &Layout) -> Check {
    let (dir, source) = match &layout.dlss_env {
        Some(dir) => (dir.clone(), "LARP_DLSS_PATH"),
        None => (layout.bin.join("dlss"), "bin\\dlss"),
    };
    let file = dir.join("nvngx_dlss.dll");
    if file.is_file() {
        Check::pass("DLSS", format!("{source}: {}", file.display()))
    } else {
        Check::warn(
            "DLSS",
            format!("no nvngx_dlss.dll in {source} ({})", dir.display()),
            "Copy dlss\\ from the FULL release into Larp\\bin\\ (or set LARP_DLSS_PATH).",
        )
    }
}

fn check_fsr(layout: &Layout) -> Check {
    let (dir, source) = match &layout.fsr_env {
        Some(dir) => (dir.clone(), "LARP_FSR_PATH"),
        None => (layout.bin.join("fsr"), "bin\\fsr"),
    };
    if !dir.is_dir() {
        return Check::warn(
            "FSR",
            format!("{source} is not a folder: {}", dir.display()),
            "Copy fsr\\ from the FULL release into Larp\\bin\\ (or set LARP_FSR_PATH); FSR stays unavailable.",
        );
    }
    let has_dll = ["amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_dx12.dll"]
        .iter()
        .any(|name| dir.join(name).is_file());
    if has_dll {
        Check::pass("FSR", format!("{source}: {}", dir.display()))
    } else {
        Check::warn(
            "FSR",
            format!(
                "{source} has no amd_fidelityfx_*_dx12.dll: {}",
                dir.display()
            ),
            "Re-extract fsr\\ from the FULL release (or set LARP_FSR_PATH); FSR stays unavailable.",
        )
    }
}

fn check_sdl(layout: &Layout) -> Check {
    let (dir, source) = match &layout.sdl_env {
        Some(dir) => (dir.clone(), "LARP_SDL_PATH"),
        None => (layout.bin.clone(), "bin"),
    };
    let file = dir.join("SDL3.dll");
    if file.is_file() {
        Check::pass("SDL3.dll", format!("{source}: {}", file.display()))
    } else {
        Check::warn(
            "SDL3.dll",
            format!("not found at {source} ({})", file.display()),
            "Copy SDL3.dll into Larp\\bin\\ (or set LARP_SDL_PATH) for DualSense/DS4 pads, or keep using XInput.",
        )
    }
}

#[derive(Debug)]
enum Writable {
    /// The folder exists and a probe file could be written and removed.
    Yes,
    /// The folder does not exist yet, but its nearest existing parent is writable.
    NotYet,
    /// It exists but no probe file could be written, or no parent is writable.
    No(String),
}

fn probe_writable(path: &Path) -> Writable {
    if path.exists() {
        if !path.is_dir() {
            return Writable::No("it exists but is not a folder".to_owned());
        }
        return match probe_file(path) {
            Ok(()) => Writable::Yes,
            Err(e) => Writable::No(e.to_string()),
        };
    }
    let mut ancestor = path.parent();
    while let Some(parent) = ancestor {
        if parent.as_os_str().is_empty() {
            break;
        }
        if parent.exists() {
            return match probe_file(parent) {
                Ok(()) => Writable::NotYet,
                Err(e) => Writable::No(format!("parent {} is not writable: {e}", parent.display())),
            };
        }
        ancestor = parent.parent();
    }
    Writable::No("no existing parent folder to test".to_owned())
}

fn probe_file(dir: &Path) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        ".larp-doctor-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let file = dir.join(name);
    let mut created = fs::File::create(&file)?;
    use std::io::Write as _;
    created.write_all(b"larp doctor")?;
    drop(created);
    let _ = fs::remove_file(&file);
    Ok(())
}

fn check_cache(layout: &Layout) -> Check {
    check_data_folder(
        "cache directory",
        &layout.cache_dir,
        layout.cache_from_env,
        "LARP_CACHE_DIR",
        "%LOCALAPPDATA%\\larp\\cache",
    )
}

fn check_data(layout: &Layout) -> Check {
    check_data_folder(
        "data directory",
        &layout.data_dir,
        layout.data_from_env,
        "LARP_DATA_DIR",
        "%LOCALAPPDATA%\\larp\\data",
    )
}

fn check_logs(layout: &Layout) -> Check {
    let dir = &layout.logs_dir;
    let mut problems = Vec::new();
    if let Err(e) = larp_core::ensure_outside_repo(dir) {
        problems.push(e.to_string());
    }
    let mut note = String::new();
    match probe_writable(dir) {
        Writable::Yes => {}
        Writable::NotYet => note = " (not created yet; its parent is writable)".to_owned(),
        Writable::No(e) => problems.push(format!("not writable: {e}")),
    }
    let detail = format!("{}{note}", dir.display());
    if problems.is_empty() {
        Check::pass("logs directory", detail)
    } else {
        Check::fail(
            "logs directory",
            format!("{detail}: {}", problems.join("; ")),
            "Keep logs\\ in the Larp root beside bin\\; choose a writable Larp folder.",
        )
    }
}

fn check_data_folder(
    name: &'static str,
    dir: &Path,
    from_env: bool,
    env_name: &str,
    default_hint: &str,
) -> Check {
    let source = if from_env { env_name } else { "default" };
    let mut problems = Vec::new();
    let mut fixes = Vec::new();
    if let Err(e) = larp_core::ensure_outside_repo(dir) {
        problems.push(e.to_string());
        fixes.push(format!("Move {env_name} outside the larp source tree."));
    }
    let mut note = String::new();
    match probe_writable(dir) {
        Writable::Yes => {}
        Writable::NotYet => note = " (not created yet; its parent is writable)".to_owned(),
        Writable::No(e) => {
            problems.push(format!("not writable: {e}"));
            fixes.push(format!(
                "Point {env_name} at a writable folder such as {default_hint}."
            ));
        }
    }
    let detail = format!("{} ({source}){note}", dir.display());
    if problems.is_empty() {
        Check::pass(name, detail)
    } else {
        Check::fail(
            name,
            format!("{detail}: {}", problems.join("; ")),
            fixes.join(" "),
        )
    }
}

fn check_separate(layout: &Layout) -> Check {
    let cache = &layout.cache_dir;
    let data = &layout.data_dir;
    let (problem, fix) = if same_path(cache, data) {
        (
            Some("cache and data are the same folder; deleting the cache would delete saves"),
            "Set LARP_DATA_DIR to a different folder from LARP_CACHE_DIR.",
        )
    } else if below(cache, data) {
        (
            Some(
                "the data folder is inside the cache folder; deleting the cache would delete saves",
            ),
            "Set LARP_DATA_DIR to a folder outside LARP_CACHE_DIR.",
        )
    } else if below(data, cache) {
        (
            Some("the cache folder is inside the data folder; keep derived data apart from saves"),
            "Set LARP_CACHE_DIR to a folder outside LARP_DATA_DIR.",
        )
    } else {
        (None, "")
    };
    match problem {
        Some(problem) => Check::fail(
            "cache/data separation",
            format!(
                "cache {}; data {}: {problem}",
                cache.display(),
                data.display()
            ),
            fix,
        ),
        None => Check::pass(
            "cache/data separation",
            format!("{} and {} are separate", cache.display(), data.display()),
        ),
    }
}

fn check_pipeline(layout: &Layout, setting: Option<&str>) -> Check {
    let env = layout.pipeline_env.as_ref().map(|p| p.as_os_str());
    let Some((dir, from)) = larp_core::config::pipelines_override(env, setting) else {
        return Check::pass(
            "pipeline cache",
            format!("default: {}", layout.cache_dir.join("pipelines").display()),
        );
    };
    let source = match from {
        larp_core::config::PipelinesFrom::Env => "LARP_PIPELINE_CACHE_DIR".to_owned(),
        larp_core::config::PipelinesFrom::Settings => {
            "pipeline_cache_dir in settings.ini".to_owned()
        }
    };
    if let Err(e) = larp_core::ensure_outside_repo(&dir) {
        return Check::fail(
            "pipeline cache",
            format!("{source}: {}: {e}", dir.display()),
            "Move the pipeline cache outside the larp source tree (or remove pipeline_cache_dir).",
        );
    }
    match probe_writable(&dir) {
        Writable::Yes => Check::pass("pipeline cache", format!("{source}: {}", dir.display())),
        Writable::NotYet => Check::warn(
            "pipeline cache",
            format!("{source}: {} does not exist yet", dir.display()),
            "Create the folder, or copy the old pipeline cache there before the first start.",
        ),
        Writable::No(e) => Check::fail(
            "pipeline cache",
            format!("{source}: {}: {e}", dir.display()),
            "Point it at a writable folder, or remove it to use <cache>\\pipelines.",
        ),
    }
}

/// The pipeline folder asked for, from `LARP_PIPELINE_CACHE_DIR` or the
/// title's `settings.ini`, if any.
fn pipeline_target(layout: &Layout) -> Option<(PathBuf, larp_core::config::PipelinesFrom)> {
    let setting = settings_files(layout).iter().find_map(|path| {
        let bytes = fs::read(path).ok()?;
        last_value(&ini_entries(&decode_text(&bytes)), "pipeline_cache_dir").map(str::to_owned)
    });
    let env = layout.pipeline_env.as_ref().map(|p| p.as_os_str());
    larp_core::config::pipelines_override(env, setting.as_deref())
}

fn cache_data_overlap(layout: &Layout) -> bool {
    let cache = &layout.cache_dir;
    let data = &layout.data_dir;
    same_path(cache, data) || below(cache, data) || below(data, cache)
}

/// Creates the folders `--fix` may repair: cache, data, logs and the
/// pipeline cache named by the environment or `settings.ini`. A missing
/// folder is made only when the nearest existing parent is writable and
/// `ensure_outside_repo` accepts it; cache and data are left alone when they
/// overlap, because that cannot be fixed by creating one of them.
fn apply_fixes(layout: &Layout) -> Vec<Action> {
    let overlap = cache_data_overlap(layout);
    let mut targets = vec![
        ("cache directory", layout.cache_dir.clone(), !overlap),
        ("data directory", layout.data_dir.clone(), !overlap),
        ("logs directory", layout.logs_dir.clone(), true),
    ];
    match pipeline_target(layout) {
        Some((dir, _)) => targets.push(("pipeline cache", dir, true)),
        // The default lives under the cache: make it only when the cache and
        // data folders themselves are a layout `--fix` may repair.
        None => targets.push((
            "pipeline cache",
            layout.cache_dir.join("pipelines"),
            !overlap,
        )),
    }
    let mut actions = Vec::new();
    for (check, dir, allowed) in targets {
        if !allowed || dir.exists() {
            continue;
        }
        if larp_core::ensure_outside_repo(&dir).is_err() {
            continue;
        }
        if matches!(probe_writable(&dir), Writable::No(_)) {
            continue;
        }
        if fs::create_dir_all(&dir).is_ok() {
            actions.push(Action {
                check,
                action: format!("created {}", dir.display()),
            });
        }
    }
    actions
}

fn check_game(layout: &Layout, report: &mut Report) {
    let Some(game) = &layout.game_dir else {
        report.push(Check::fail(
            "game directory",
            "LARP_GAME_DIR is not set and --game-dir was not given",
            "Run configure.cmd, set LARP_GAME_DIR, or pass --game-dir <folder>.",
        ));
        return;
    };
    let source = if layout.game_from_cli {
        "--game-dir"
    } else {
        "LARP_GAME_DIR"
    };
    if !game.is_dir() {
        report.push(Check::fail(
            "game directory",
            format!("{} ({source}) is not a folder", game.display()),
            "Point it at the unpacked game folder containing game_scarlett_master.exe.",
        ));
        return;
    }
    report.push(Check::pass(
        "game directory",
        format!("{} ({source})", game.display()),
    ));

    let exe = game.join("game_scarlett_master.exe");
    if exe.is_file() {
        report.push(Check::pass("game executable", format!("{}", exe.display())));
    } else {
        report.push(Check::fail(
            "game executable",
            format!("game_scarlett_master.exe not found in {}", game.display()),
            "Point LARP_GAME_DIR/--game-dir at the folder holding game_scarlett_master.exe and the .rpf files.",
        ));
    }

    let ttp = game
        .join("data")
        .join("ttdb")
        .join("graphics")
        .join("ttdb_graphics.ttpf");
    match fs::metadata(&ttp) {
        Ok(meta) if meta.len() == TTPF_SIZE => report.push(Check::pass(
            "ttdb_graphics.ttpf",
            format!("{} ({TTPF_SIZE} bytes)", ttp.display()),
        )),
        Ok(meta) => report.push(Check::warn(
            "ttdb_graphics.ttpf",
            format!(
                "{} is {} bytes, expected {TTPF_SIZE}; the title may crash with 0x80000003",
                ttp.display(),
                meta.len()
            ),
            "Restore a complete data\\ttdb\\graphics\\ttdb_graphics.ttpf from the game package.",
        )),
        Err(e) => report.push(Check::fail(
            "ttdb_graphics.ttpf",
            format!("{}: {e}", ttp.display()),
            "Restore data\\ttdb\\graphics\\ttdb_graphics.ttpf from a complete game dump.",
        )),
    }

    let manifest = game.join("MicrosoftGame.config");
    if manifest.is_file() {
        report.push(Check::pass(
            "MicrosoftGame.config",
            format!("{}", manifest.display()),
        ));
    } else {
        report.push(Check::warn(
            "MicrosoftGame.config",
            format!("not found in {}", game.display()),
            "Copy the title's MicrosoftGame.config beside game_scarlett_master.exe; saves fall back to title id 0.",
        ));
    }

    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir(game) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("rpf"))
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                names.push(name.to_ascii_lowercase());
            }
        }
    }
    let missing: Vec<&str> = COMMON_RPF
        .iter()
        .copied()
        .filter(|name| !names.iter().any(|n| n == name))
        .collect();
    let detail = format!(
        "{} .rpf archive(s) in {}{}",
        names.len(),
        game.display(),
        if missing.is_empty() {
            String::new()
        } else {
            format!("; missing {}", missing.join(", "))
        }
    );
    if missing.is_empty() {
        report.push(Check::pass(".rpf archives", detail));
    } else {
        report.push(Check::warn(
            ".rpf archives",
            detail,
            "Keep appdata0.rpf, common.rpf and levels.rpf beside game_scarlett_master.exe.",
        ));
    }
}

fn check_settings_files(layout: &Layout) -> (Vec<Check>, Option<String>) {
    let mut checks = Vec::new();
    let mut pipeline_setting = None;

    let options = layout.root.join("options.ini");
    if options.is_file() {
        let (check, _) = ini_check("options.ini", &options);
        checks.push(check);
    } else {
        checks.push(Check::warn(
            "options.ini",
            format!("not found at {}", options.display()),
            "Extract the FULL release so options.ini sits beside bin\\, or create it with stream_budget/resolution.",
        ));
    }

    match controls_file(layout) {
        Some(path) => {
            let (check, _) = ini_check("controls.ini", &path);
            checks.push(check);
        }
        None => checks.push(Check::pass(
            "controls.ini",
            "not present; the default keybinds are used",
        )),
    }

    let files = settings_files(layout);
    if files.is_empty() {
        checks.push(Check::pass(
            "settings.ini",
            "not created yet; larp writes its defaults on the first start",
        ));
    }
    for path in files {
        let (check, pipeline) = ini_check("settings.ini", &path);
        if pipeline_setting.is_none() {
            pipeline_setting = pipeline;
        }
        checks.push(check);
    }

    (checks, pipeline_setting)
}

fn ini_check(name: &'static str, path: &Path) -> (Check, Option<String>) {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return (
                Check::warn(
                    name,
                    format!("{}: cannot read: {e}", path.display()),
                    "Check the file's permissions or re-extract it from the FULL release.",
                ),
                None,
            );
        }
    };
    let entries = ini_entries(&decode_text(&bytes));
    let pipeline = entries
        .iter()
        .rev()
        .find(|(key, _)| key.eq_ignore_ascii_case("pipeline_cache_dir"))
        .map(|(_, value)| value.clone());
    let issues = value_issues(&entries);
    let (level, detail, fix) = if issues.is_empty() {
        (
            Level::Pass,
            format!("{}: {}", path.display(), values_summary(&entries)),
            None,
        )
    } else {
        (
            Level::Warn,
            format!("{}: {}", path.display(), issues.join("; ")),
            Some(format!(
                "Edit {} and correct the values; doctor never rewrites the file.",
                path.display()
            )),
        )
    };
    (
        Check {
            name,
            level,
            detail,
            fix,
        },
        pipeline,
    )
}

fn settings_files(layout: &Layout) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut add = |path: PathBuf| {
        if path.is_file() && !files.contains(&path) {
            files.push(path);
        }
    };
    if let Some(id) = title_id(layout) {
        add(layout
            .data_dir
            .join(format!("{id:08X}"))
            .join("settings.ini"));
    }
    if let Ok(entries) = fs::read_dir(&layout.data_dir) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            add(dir.join("settings.ini"));
        }
    }
    files
}

fn title_id(layout: &Layout) -> Option<u32> {
    let text = fs::read_to_string(layout.game_dir.as_ref()?.join("MicrosoftGame.config")).ok()?;
    let title = larp_hle::runtime::Title::from_manifest(&text);
    (title.id != 0).then_some(title.id)
}

fn controls_file(layout: &Layout) -> Option<PathBuf> {
    let mut places = Vec::new();
    if let Some(path) = &layout.controls_env {
        places.push(path.clone());
    }
    places.push(layout.root.join("controls.ini"));
    if let Some(id) = title_id(layout) {
        places.push(
            layout
                .root
                .join("data")
                .join(format!("{id:08X}"))
                .join("controls.ini"),
        );
    }
    places.push(layout.bin.join("controls.ini"));
    if let Ok(cwd) = std::env::current_dir() {
        places.push(cwd.join("controls.ini"));
    }
    places.into_iter().find(|path| path.is_file())
}

/// The `key = value` lines of a settings file: `;` and `#` comments and
/// section headers skipped, a value cut at its inline comment.
fn ini_entries(text: &str) -> Vec<(String, String)> {
    text.trim_start_matches('\u{FEFF}')
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with([';', '#', '[']) {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            let value = value.split([';', '#']).next().unwrap_or("").trim();
            Some((key.trim().to_owned(), value.to_owned()))
        })
        .collect()
}

fn last_value<'a>(entries: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.as_str())
}

fn values_summary(entries: &[(String, String)]) -> String {
    let found: Vec<String> = [
        "stream_budget",
        "resolution",
        "upscaler",
        "pipeline_cache_dir",
    ]
    .iter()
    .filter_map(|key| last_value(entries, key).map(|value| format!("{key} = {value}")))
    .collect();
    if found.is_empty() {
        "no stream_budget/resolution/upscaler/pipeline_cache_dir values to check".to_owned()
    } else {
        found.join(", ")
    }
}

fn value_issues(entries: &[(String, String)]) -> Vec<String> {
    let mut issues = Vec::new();
    if let Some(value) = last_value(entries, "stream_budget")
        && let Some(issue) = stream_budget_issue(value)
    {
        issues.push(format!("stream_budget = {value}: {issue}"));
    }
    if let Some(value) = last_value(entries, "resolution")
        && let Some(issue) = resolution_issue(value)
    {
        issues.push(format!("resolution = {value}: {issue}"));
    }
    if let Some(value) = last_value(entries, "upscaler")
        && let Some(issue) = upscaler_issue(value)
    {
        issues.push(format!("upscaler = {value}: {issue}"));
    }
    if let Some(value) = last_value(entries, "pipeline_cache_dir")
        && let Some(issue) = pipeline_dir_issue(value)
    {
        issues.push(format!("pipeline_cache_dir = {value}: {issue}"));
    }
    issues
}

fn stream_budget_issue(value: &str) -> Option<&'static str> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("default") {
        return None;
    }
    match value.parse::<u64>() {
        Ok(0) => Some("0 MB is not a budget; use default or 1500-3000 MB"),
        Ok(mb) if mb < 1000 => Some("low; 1500-3000 MB is usual for 6-12 GB cards"),
        Ok(mb) if mb > 1_048_576 => Some("above the 1048576 MB maximum"),
        Ok(_) => None,
        Err(_) => Some("not a whole number of MB (or default)"),
    }
}

fn resolution_issue(value: &str) -> Option<&'static str> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("default") {
        return None;
    }
    let Some((width, height)) = value.split_once(['x', 'X']) else {
        return Some("expected WIDTHxHEIGHT, e.g. 2560x1440 (or default)");
    };
    let (Ok(width), Ok(height)) = (width.trim().parse::<u32>(), height.trim().parse::<u32>())
    else {
        return Some("expected WIDTHxHEIGHT, e.g. 2560x1440 (or default)");
    };
    if width < 640 || height < 480 {
        Some("too small; the minimum is 640x480")
    } else if width < 1280 || height < 720 {
        Some("low; below 1280x720")
    } else if width > 7680 || height > 4320 {
        Some("above 8K; the title does not support this size")
    } else {
        None
    }
}

fn upscaler_issue(value: &str) -> Option<&'static str> {
    let value = value.trim().to_ascii_lowercase();
    match value.as_str() {
        "" | "default" | "off" | "dlss" | "fsr" | "dittosr" | "0" | "1" | "2" | "3" => None,
        _ => Some("expected off, dlss, fsr or dittosr (or 0..3/default)"),
    }
}

fn pipeline_dir_issue(value: &str) -> Option<String> {
    let value = value.trim().trim_matches('"').trim();
    if value.is_empty() || value.eq_ignore_ascii_case("default") {
        return None;
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Some("relative path; use an absolute folder".to_owned());
    }
    if let Err(e) = larp_core::ensure_outside_repo(&path) {
        return Some(e.to_string());
    }
    match probe_writable(&path) {
        Writable::No(e) => Some(format!("not writable: {e}")),
        Writable::Yes | Writable::NotYet => None,
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

fn below(parent: &Path, child: &Path) -> bool {
    let parent = path_key(parent);
    let child = path_key(child);
    let prefix = if parent.ends_with('\\') {
        parent.clone()
    } else {
        format!("{parent}\\")
    };
    child == parent || child.starts_with(&prefix)
}

fn path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('/', "\\");
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.trim_end_matches('\\').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("larp-doctor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a scratch folder");
        dir
    }

    fn touch(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().expect("a parent")).expect("the parent folder");
        fs::write(path, bytes).expect("the file written");
    }

    fn sized(path: &Path, len: u64) {
        fs::create_dir_all(path.parent().expect("a parent")).expect("the parent folder");
        let file = fs::File::create(path).expect("the file created");
        file.set_len(len).expect("the file sized");
    }

    fn layout(root: &Path, exe: &Path) -> Layout {
        Layout {
            exe: exe.to_path_buf(),
            bin: exe.parent().expect("bin").to_path_buf(),
            root: root.to_path_buf(),
            game_dir: None,
            game_from_cli: false,
            cache_dir: root.join("cache"),
            data_dir: root.join("data"),
            logs_dir: root.join("logs"),
            cache_from_env: false,
            data_from_env: false,
            controls_env: None,
            shader_replace_env: None,
            pipeline_env: None,
            dlss_env: None,
            fsr_env: None,
            sdl_env: None,
        }
    }

    fn find<'a>(report: &'a Report, name: &str) -> &'a Check {
        report
            .checks
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no {name} check in {report:?}"))
    }

    /// A file version `1.<sdk>.2.0` as `D3D12Core.dll`'s `VS_FIXEDFILEINFO` holds it.
    fn d3d12_core(version: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 32];
        bytes.extend_from_slice(&0xFEEF_04BD_u32.to_le_bytes());
        bytes.extend_from_slice(&0x0001_0000_u32.to_le_bytes());
        bytes.extend_from_slice(&((1u32 << 16) | version).to_le_bytes());
        bytes.extend_from_slice(&0x0002_0000_u32.to_le_bytes());
        bytes
    }

    fn complete_runtime(root: &Path) -> Layout {
        let bin = root.join("bin");
        let exe = bin.join("larp.exe");
        touch(&exe, b"MZ");
        touch(
            &bin.join("shader-replace")
                .join("0123456789abcdef.compute.dxil"),
            b"DXBC fake",
        );
        touch(&bin.join("D3D12").join("D3D12Core.dll"), &d3d12_core(620));
        touch(&bin.join("dlss").join("nvngx_dlss.dll"), b"x");
        touch(&bin.join("fsr").join("amd_fidelityfx_dx12.dll"), b"x");
        touch(&bin.join("SDL3.dll"), b"x");
        fs::create_dir_all(root.join("cache")).expect("cache");
        fs::create_dir_all(root.join("data").join("7952987A")).expect("data");

        let game = root.join("game");
        touch(&game.join("game_scarlett_master.exe"), b"MZ");
        touch(
            &game.join("MicrosoftGame.config"),
            b"<Game><TitleId>7952987A</TitleId></Game>",
        );
        sized(
            &game
                .join("data")
                .join("ttdb")
                .join("graphics")
                .join("ttdb_graphics.ttpf"),
            TTPF_SIZE,
        );
        for name in COMMON_RPF {
            touch(&game.join(name), b"rpf");
        }
        touch(
            &root.join("options.ini"),
            b"stream_budget = 2500\nresolution = 2560x1440\nupscaler = dlss\n",
        );
        touch(
            &root.join("data").join("7952987A").join("settings.ini"),
            b"[picture]\nresolution = 2560x1440\nupscaler = off\n[layer]\npipeline_cache_dir = default\n",
        );
        let mut layout = layout(root, &exe);
        layout.game_dir = Some(game);
        layout.game_from_cli = true;
        layout
    }

    #[test]
    fn a_complete_layout_passes_the_packaging_checks() {
        let root = scratch("complete");
        let layout = complete_runtime(&root);
        let report = inspect(&layout);
        for name in [
            "larp.exe location",
            "shader-replace",
            "D3D12Core.dll",
            "DLSS",
            "FSR",
            "SDL3.dll",
            "cache directory",
            "data directory",
            "logs directory",
            "cache/data separation",
            "pipeline cache",
            "game directory",
            "game executable",
            "ttdb_graphics.ttpf",
            "MicrosoftGame.config",
            ".rpf archives",
            "options.ini",
            "settings.ini",
        ] {
            assert_eq!(find(&report, name).level, Level::Pass, "{name}: {report:?}");
        }
        assert!(!report.failed(), "{report:?}");
        assert_eq!(report.exit_code(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_packaging_files_fail_with_a_fix() {
        let root = scratch("missing");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        fs::create_dir_all(root.join("cache")).expect("cache");
        fs::create_dir_all(root.join("data")).expect("data");
        let layout = layout(&root, &exe);
        let report = inspect(&layout);
        for name in ["shader-replace", "D3D12Core.dll", "game directory"] {
            let check = find(&report, name);
            assert_eq!(check.level, Level::Fail, "{name}: {report:?}");
            assert!(check.fix.is_some(), "{name} has a fix");
        }
        assert_eq!(report.exit_code(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_wrong_ttpf_size_and_missing_archives_warn() {
        let root = scratch("warn");
        let mut layout = complete_runtime(&root);
        let game = layout.game_dir.clone().expect("game");
        sized(
            &game
                .join("data")
                .join("ttdb")
                .join("graphics")
                .join("ttdb_graphics.ttpf"),
            123,
        );
        fs::remove_file(game.join("levels.rpf")).expect("remove levels.rpf");
        layout.game_dir = Some(game);
        let report = inspect(&layout);
        assert_eq!(find(&report, "ttdb_graphics.ttpf").level, Level::Warn);
        let rpf = find(&report, ".rpf archives");
        assert_eq!(rpf.level, Level::Warn);
        assert!(rpf.detail.contains("levels.rpf"), "{}", rpf.detail);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_and_low_settings_warn_and_the_file_is_untouched() {
        let root = scratch("settings");
        let layout = complete_runtime(&root);
        let options = root.join("options.ini");
        let text = b"stream_budget = 512\nresolution = 320x200\nupscaler = banana\npipeline_cache_dir = relative\\pipes\n";
        touch(&options, text);
        let before = fs::read(&options).expect("the file");
        let report = inspect(&layout);
        let check = find(&report, "options.ini");
        assert_eq!(check.level, Level::Warn, "{check:?}");
        for needle in [
            "stream_budget = 512",
            "low",
            "320x200",
            "banana",
            "relative path",
        ] {
            assert!(check.detail.contains(needle), "{needle}: {}", check.detail);
        }
        assert_eq!(fs::read(&options).expect("the file"), before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_pipeline_folder_inside_the_source_tree_is_refused() {
        let root = scratch("pipeline");
        let mut layout = complete_runtime(&root);
        let source = root.join("source");
        fs::create_dir_all(&source).expect("source");
        touch(&source.join(".larp-root"), b"");
        let pipes = source.join("pipelines");
        fs::create_dir_all(&pipes).expect("pipelines");
        // The setting is read from the title's settings.ini, as larp does.
        let settings = root.join("data").join("7952987A").join("settings.ini");
        touch(
            &settings,
            format!("[layer]\npipeline_cache_dir = {}\n", pipes.display()).as_bytes(),
        );
        let report = inspect(&layout);
        let check = find(&report, "pipeline cache");
        assert_eq!(check.level, Level::Fail, "{check:?}");
        assert!(check.detail.contains("source tree"), "{}", check.detail);

        let env_pipes = source.join("env-pipelines");
        fs::create_dir_all(&env_pipes).expect("env pipelines");
        layout.pipeline_env = Some(env_pipes);
        let report = inspect(&layout);
        assert_eq!(find(&report, "pipeline cache").level, Level::Fail);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_and_data_that_overlap_fail() {
        let root = scratch("overlap");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        let mut layout = layout(&root, &exe);
        layout.data_dir = layout.cache_dir.clone();
        fs::create_dir_all(&layout.cache_dir).expect("cache");
        let report = inspect(&layout);
        let check = find(&report, "cache/data separation");
        assert_eq!(check.level, Level::Fail, "{check:?}");
        assert!(check.detail.contains("same folder"), "{}", check.detail);

        layout.cache_dir = root.join("cache");
        layout.data_dir = root.join("cache").join("data");
        fs::create_dir_all(&layout.cache_dir).expect("cache");
        fs::create_dir_all(&layout.data_dir).expect("data");
        let report = inspect(&layout);
        let check = find(&report, "cache/data separation");
        assert_eq!(check.level, Level::Fail, "{check:?}");
        assert!(
            check.detail.contains("inside the cache"),
            "{}",
            check.detail
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn json_is_one_line_and_escapes_quotes_and_backslashes() {
        let report = Report {
            checks: vec![Check::fail(
                "x",
                "a \"quote\" \\ path\nand a tab\t",
                "do \"it\"",
            )],
            actions: vec![Action {
                check: "logs directory",
                action: "created D:\\Larp\\logs".to_owned(),
            }],
        };
        let json = report.json();
        assert!(!json.contains('\n'), "{json}");
        assert!(json.contains("\"ok\":false"), "{json}");
        assert!(json.contains("\\\"quote\\\""), "{json}");
        assert!(json.contains("\\\\ path"), "{json}");
        assert!(json.contains("\\n"), "{json}");
        assert!(json.contains("\"fix\":\"do \\\"it\\\"\""), "{json}");
        assert!(json.contains("\"fixed\":1"), "{json}");
        assert!(
            json.contains(
                "\"actions\":[{\"check\":\"logs directory\",\"action\":\"created D:\\\\Larp\\\\logs\"}]"
            ),
            "{json}"
        );
    }

    #[test]
    fn ini_values_skip_comments_and_sections() {
        let entries = ini_entries(
            "\u{FEFF}; comment\n[picture]\nresolution = 2560x1440 ; mine\nupscaler = fsr # x\nstream_budget = 2500\n",
        );
        assert_eq!(last_value(&entries, "resolution"), Some("2560x1440"));
        assert_eq!(last_value(&entries, "upscaler"), Some("fsr"));
        assert_eq!(last_value(&entries, "stream_budget"), Some("2500"));
        assert_eq!(last_value(&entries, "pipeline_cache_dir"), None);
    }

    #[test]
    fn fix_creates_missing_cache_data_logs_and_pipeline_folders() {
        let root = scratch("fix-dirs");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        let mut layout = layout(&root, &exe);
        let pipes = root.join("pipelines");
        layout.pipeline_env = Some(pipes.clone());
        let before = inspect(&layout);
        assert_eq!(find(&before, "pipeline cache").level, Level::Warn);

        let actions = apply_fixes(&layout);
        assert_eq!(actions.len(), 4, "{actions:?}");
        for dir in [
            &layout.cache_dir,
            &layout.data_dir,
            &layout.logs_dir,
            &pipes,
        ] {
            assert!(dir.is_dir(), "{} was not created", dir.display());
        }
        let report = inspect(&layout);
        assert_eq!(find(&report, "logs directory").level, Level::Pass);
        assert_eq!(find(&report, "pipeline cache").level, Level::Pass);
        assert!(report.failed(), "the unrepairable packaging checks remain");
        assert_eq!(report.exit_code(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_creates_the_default_pipeline_folder_under_the_cache() {
        let root = scratch("fix-default-pipeline");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        let layout = layout(&root, &exe);
        let pipelines = layout.cache_dir.join("pipelines");
        assert!(!pipelines.exists());
        let actions = apply_fixes(&layout);
        assert!(
            pipelines.is_dir(),
            "{} was not created",
            pipelines.display()
        );
        assert!(
            actions
                .iter()
                .any(|a| a.check == "pipeline cache" && a.action.contains("pipelines")),
            "{actions:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_can_clear_the_fails_of_a_complete_layout() {
        let root = scratch("fix-pass");
        let mut layout = complete_runtime(&root);
        fs::remove_dir_all(&layout.cache_dir).expect("remove the cache folder");
        layout.pipeline_env = Some(root.join("extra-pipelines"));
        let actions = apply_fixes(&layout);
        for check in ["cache directory", "logs directory", "pipeline cache"] {
            assert!(
                actions.iter().any(|a| a.check == check),
                "{check}: {actions:?}"
            );
        }
        let mut report = inspect(&layout);
        report.actions = actions;
        assert!(!report.failed(), "{report:?}");
        assert_eq!(report.exit_code(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_refuses_paths_inside_a_larp_root_tree() {
        let root = scratch("fix-repo");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        let source = root.join("source");
        fs::create_dir_all(&source).expect("source");
        touch(&source.join(".larp-root"), b"");
        let mut layout = layout(&root, &exe);
        layout.cache_dir = source.join("cache");
        layout.data_dir = source.join("data");
        layout.logs_dir = source.join("logs");
        layout.pipeline_env = Some(source.join("pipelines"));

        let actions = apply_fixes(&layout);
        assert!(actions.is_empty(), "{actions:?}");
        for dir in [
            &layout.cache_dir,
            &layout.data_dir,
            &layout.logs_dir,
            layout.pipeline_env.as_ref().expect("pipeline env"),
        ] {
            assert!(!dir.exists(), "{} must not be created", dir.display());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_refuses_nested_cache_and_data() {
        let root = scratch("fix-nested");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        let mut layout = layout(&root, &exe);
        layout.cache_dir = root.join("cache");
        layout.data_dir = root.join("cache").join("data");

        let actions = apply_fixes(&layout);
        assert!(!layout.cache_dir.exists(), "cache must not be created");
        assert!(!layout.data_dir.exists(), "nested data must not be created");
        assert!(
            actions
                .iter()
                .all(|a| a.check != "cache directory" && a.check != "data directory"),
            "{actions:?}"
        );
        assert!(layout.logs_dir.is_dir(), "unrelated logs may still be made");
        let report = inspect(&layout);
        assert_eq!(find(&report, "cache/data separation").level, Level::Fail);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_never_overwrites_existing_files() {
        let root = scratch("fix-keep");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        let mut layout = layout(&root, &exe);
        let pipes = root.join("pipelines");
        for dir in [
            &layout.cache_dir,
            &layout.data_dir,
            &layout.logs_dir,
            &pipes,
        ] {
            fs::create_dir_all(dir).expect("an existing folder");
        }
        layout.pipeline_env = Some(pipes);
        let marker = layout.cache_dir.join("keep.txt");
        touch(&marker, b"keep");

        let actions = apply_fixes(&layout);
        assert!(actions.is_empty(), "{actions:?}");
        assert_eq!(fs::read(&marker).expect("the marker"), b"keep");

        // A file where a folder is expected is left alone too.
        let file = root.join("not-a-folder");
        touch(&file, b"still here");
        layout.logs_dir = file.clone();
        let actions = apply_fixes(&layout);
        assert!(actions.is_empty(), "{actions:?}");
        assert_eq!(fs::read(&file).expect("the file"), b"still here");
        assert_eq!(find(&inspect(&layout), "logs directory").level, Level::Fail);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fix_reports_unrepairable_items_with_instructions() {
        let root = scratch("fix-unrepairable");
        let exe = root.join("bin").join("larp.exe");
        touch(&exe, b"MZ");
        for dir in [
            root.join("cache"),
            root.join("cache").join("pipelines"),
            root.join("data"),
            root.join("logs"),
        ] {
            fs::create_dir_all(dir).expect("a folder");
        }
        let game = root.join("game");
        fs::create_dir_all(&game).expect("game");
        let mut layout = layout(&root, &exe);
        layout.game_dir = Some(game);

        let report = inspect(&layout);
        let actions = apply_fixes(&layout);
        assert!(actions.is_empty(), "{actions:?}");
        for (name, instruction) in [
            ("shader-replace", "FULL release"),
            ("D3D12Core.dll", "D3D12Core.dll"),
            ("DLSS", "dlss\\"),
            ("FSR", "fsr\\"),
            ("SDL3.dll", "SDL3.dll"),
            ("game executable", "game_scarlett_master.exe"),
            ("ttdb_graphics.ttpf", "ttdb_graphics.ttpf"),
            (".rpf archives", "appdata0.rpf"),
        ] {
            let check = find(&report, name);
            let fix = check
                .fix
                .as_ref()
                .unwrap_or_else(|| panic!("{name} has no fix"));
            assert!(fix.contains(instruction), "{name}: {fix}");
        }
        let _ = fs::remove_dir_all(&root);
    }
}
