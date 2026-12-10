//! The launcher: what `victory.exe` shows when it is started without
//! arguments (from Explorer, next to the game). It chooses what a run gets
//! ([`choices`]), translates shaders and warms pipelines, and starts the game;
//! each of these is this same executable with the arguments
//! `scripts/play.ps1` gives it.

mod achievements;
mod agility;
mod choices;
mod last_run;
mod overrides;
mod pagefile;
mod profile_dialog;
mod resume;
mod shader_pack;
mod support;
mod window;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write as _};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result};
use choices::Choices;
use resume::{CacheManifest, Record};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
#[cfg(test)]
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetExitCodeProcess, INFINITE,
    PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, FindWindowW, GetWindowThreadProcessId, IsIconic, PostMessageW,
    SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow, WM_APP,
};

const TITLE: &str = "game_scarlett_master.exe";
pub(super) const LAUNCHER_CLASS: &str = "ReVIctoryLauncher";
const SINGLE_INSTANCE_MUTEX: &str = "Local\\ReVIctoryLauncherSingleInstance";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CANCELLED_CODE: u32 = 0xC000_013A;
static BUSY: AtomicBool = AtomicBool::new(false);
static CANCELLED: AtomicBool = AtomicBool::new(false);
static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);
static ACTIVE_JOB: Mutex<Option<usize>> = Mutex::new(None);
/// A quick resume's cache probe is done: the resume continues (`window.rs`).
pub(super) const RESUME_READY: u32 = WM_APP + 9;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CacheCounts {
    shaders_fresh: bool,
    shaders_any: bool,
    shaders_count: usize,
    known_total: usize,
    known_missing: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CacheHealth {
    Checking,
    Cold,
    NeedsWork(CacheCounts),
    Warm(CacheCounts),
}

impl CacheHealth {
    fn from_counts(c: CacheCounts) -> Self {
        if !c.shaders_any && c.known_total == 0 {
            Self::Cold
        } else if !c.shaders_fresh || c.known_missing > 0 {
            Self::NeedsWork(c)
        } else {
            Self::Warm(c)
        }
    }

    fn needs_shaders(self) -> bool {
        match self {
            Self::Cold => true,
            Self::NeedsWork(c) => !c.shaders_fresh,
            Self::Checking | Self::Warm(_) => false,
        }
    }

    fn needs_warm(self) -> bool {
        match self {
            Self::NeedsWork(c) => c.known_missing > 0,
            Self::Checking | Self::Cold | Self::Warm(_) => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Progress {
    step: usize,
    steps: usize,
    title: String,
    done: usize,
    total: usize,
    detail: String,
}

fn fmt_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        let left = s.len() - i;
        if i > 0 && left.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn fmt_elapsed(secs: u64) -> String {
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn parse_cache_status(line: &str) -> Option<CacheHealth> {
    let rest = line.strip_prefix("CACHE_STATUS ")?;
    let mut c = CacheCounts::default();
    for pair in rest.split_whitespace() {
        let Some((k, v)) = pair.split_once('=') else { continue };
        match k {
            "shaders_fresh" => c.shaders_fresh = v == "1",
            "shaders_any" => c.shaders_any = v == "1",
            "shaders_count" => c.shaders_count = v.parse().unwrap_or(0),
            "known_total" => c.known_total = v.parse().unwrap_or(0),
            "known_missing" => c.known_missing = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    Some(CacheHealth::from_counts(c))
}

fn parse_progress(line: &str, job: Job, step: usize, steps: usize) -> Option<Progress> {
    let parts: Vec<&str> = line.strip_prefix("PROGRESS ")?.split_whitespace().collect();
    match parts.as_slice() {
        ["shaders", files_done, files_total, shaders_done, elapsed] => {
            let files_done: usize = files_done.parse().ok()?;
            let files_total: usize = files_total.parse().ok()?;
            let shaders_done: usize = shaders_done.parse().ok()?;
            let elapsed: u64 = elapsed.parse().ok()?;
            let detail = if files_total == 0 {
                "Scanning game files...".to_owned()
            } else {
                format!(
                    "{} shaders cached  \u{00b7}  {} / {} files  \u{00b7}  {}",
                    fmt_num(shaders_done),
                    fmt_num(files_done),
                    fmt_num(files_total),
                    fmt_elapsed(elapsed)
                )
            };
            Some(Progress {
                step,
                steps,
                title: job.name().to_owned(),
                done: files_done,
                total: files_total,
                detail,
            })
        }
        ["warm", done, total, cached, compiled, elapsed] => {
            let done: usize = done.parse().ok()?;
            let total: usize = total.parse().ok()?;
            let cached: usize = cached.parse().ok()?;
            let compiled: usize = compiled.parse().ok()?;
            let elapsed: u64 = elapsed.parse().ok()?;
            let detail = if total == 0 {
                "All pipelines already up to date".to_owned()
            } else {
                format!(
                    "{} / {}  \u{00b7}  {} cached, {} compiled  \u{00b7}  {}",
                    fmt_num(done),
                    fmt_num(total),
                    fmt_num(cached),
                    fmt_num(compiled),
                    fmt_elapsed(elapsed)
                )
            };
            Some(Progress {
                step,
                steps,
                title: job.name().to_owned(),
                done,
                total,
                detail,
            })
        }
        _ => None,
    }
}

/// Terminates the active headless build/warm job tree (if any).
fn cancel() {
    CANCELLED.store(true, Ordering::Release);
    if let Ok(guard) = ACTIVE_JOB.lock()
        && let Some(raw) = *guard
    {
        // SAFETY: valid Job Object handle owned while the child runs.
        unsafe { TerminateJobObject(raw as HANDLE, CANCELLED_CODE) };
    }
}

/// Checks shader & pipeline cache freshness asynchronously for `c`'s settings.
fn probe_cache(window: HWND, c: Choices) {
    probe_cache_after(window, c, false);
}

/// As [`probe_cache`]; with `resume`, the window is told when the result is in
/// (`RESUME_READY`) so a quick resume can go on with the probed cache state.
fn probe_cache_after(window: HWND, c: Choices, resume: bool) {
    let seq = PROBE_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let target = window as usize;
    std::thread::spawn(move || {
        let health = probe_cache_sync(&c).unwrap_or(CacheHealth::Cold);
        if PROBE_SEQ.load(Ordering::Acquire) == seq {
            window::cache_updated(target as HWND, health);
            if resume {
                // SAFETY: a message to our own launcher window (gone: not delivered).
                unsafe { PostMessageW(target as HWND, RESUME_READY, 0, 0) };
            }
        }
    });
}

/// Probes the cache for the settings a quick resume has just applied; when the
/// probe's result is in, `RESUME_READY` lets the window start the run with it
/// (the same warm-first decision as the PLAY button).
fn probe_for_resume(window: HWND, c: Choices) {
    probe_cache_after(window, c, true);
}

/// The shader/pipeline cache manifest quick-resume records keep refs to (the
/// two files `warm --check` reads; missing ones are an empty manifest).
fn cache_manifest() -> CacheManifest {
    let Ok(cfg) = victory_core::Config::load() else {
        return CacheManifest::default();
    };
    let Ok(shaders) = cfg.cache_subdir("shaders") else {
        return CacheManifest::default();
    };
    CacheManifest::read(&shaders, &shaders.with_file_name("pipelines"))
}

fn probe_cache_sync(c: &Choices) -> Result<CacheHealth> {
    let here = here();
    let dir = Path::new(&c.exe).parent().filter(|p| p.is_dir()).unwrap_or(&here);
    let home = home()?;
    let env = job_env(Job::WarmAll, c, dir, &home, &here, 0)?;
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(&exe);
    cmd.args(["warm", "--check"]);
    cmd.env_clear();
    for (k, v) in env.values() {
        cmd.env(k, v);
    }
    if !here.as_os_str().is_empty() {
        cmd.current_dir(&here);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let output = cmd.output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find_map(parse_cache_status)
        .context("no CACHE_STATUS line")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Shaders,
    WarmAll,
    Play,
}

impl Job {
    fn name(self) -> &'static str {
        match self {
            Job::Shaders => "Translating shaders",
            Job::WarmAll => "Warming every known pipeline",
            Job::Play => "The game",
        }
    }

    fn arguments(self) -> &'static [&'static str] {
        match self {
            Job::Shaders => &["shaders"],
            Job::WarmAll => &["warm"],
            Job::Play => &["run"],
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The folder settings and logs are kept in.
fn home() -> Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").context("no LOCALAPPDATA")?;
    Ok(PathBuf::from(local).join("revictory"))
}

/// The folder this executable is in.
fn here() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

/// `name` in `home`, or `""` when it is not there.
fn read_in(home: &Path, name: &str) -> String {
    std::fs::read_to_string(home.join(name)).unwrap_or_default()
}

// AMD's FidelityFX DLLs (MIT licence, `bin/fidelityfx-2.4.0`) and NVIDIA's
// Streamline / DLSS DLLs (`bin/streamline`), zlib-compressed at build time in
// `build.rs` so the standalone executable stays compact while working out of
// the box on both AMD and NVIDIA GPUs.
include!(concat!(env!("OUT_DIR"), "/bundled_dlls.rs"));

fn decompress_bundled(file: &BundledFile) -> Result<Vec<u8>> {
    let mut state = zlib_rs::Inflate::new(true, 15);
    let mut out = vec![0u8; file.raw_len];
    let mut in_pos = 0usize;
    let mut out_pos = 0usize;
    loop {
        let status = state
            .decompress(
                &file.compressed[in_pos..],
                &mut out[out_pos..],
                zlib_rs::InflateFlush::NoFlush,
            )
            .map_err(|rc| anyhow::anyhow!("zlib error {rc:?} decompressing {}", file.name))?;
        let next_in = state.total_in() as usize;
        let next_out = state.total_out() as usize;
        match status {
            zlib_rs::Status::StreamEnd => {
                anyhow::ensure!(
                    next_out == file.raw_len,
                    "size mismatch decompressing {}: got {next_out}, expected {}",
                    file.name,
                    file.raw_len
                );
                break;
            }
            zlib_rs::Status::Ok if next_in != in_pos || next_out != out_pos => {
                in_pos = next_in;
                out_pos = next_out;
            }
            other => {
                anyhow::bail!("unexpected zlib status {other:?} decompressing {}", file.name);
            }
        }
    }
    anyhow::ensure!(
        *blake3::hash(&out).as_bytes() == file.hash,
        "checksum mismatch after decompressing {}",
        file.name
    );
    Ok(out)
}

fn extract_bundled(own: &Path, files: &[BundledFile]) -> Result<()> {
    std::fs::create_dir_all(own)?;
    for file in files {
        let path = own.join(file.name);
        let up_to_date = std::fs::metadata(&path)
            .is_ok_and(|m| m.len() == file.raw_len as u64)
            && std::fs::read(&path).is_ok_and(|there| *blake3::hash(&there).as_bytes() == file.hash);
        if up_to_date {
            continue;
        }
        let bytes = decompress_bundled(file)?;
        let fresh = own.join(format!("{}.new", file.name));
        std::fs::write(&fresh, &bytes).with_context(|| format!("writing {}", fresh.display()))?;
        std::fs::rename(&fresh, &path).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// The folder of AMD's DLLs: one named in the environment, a `fidelityfx`
/// folder next to us, or our own copies, written out where they are not yet.
fn fidelityfx(home: &Path) -> Result<PathBuf> {
    if let Some(named) = std::env::var_os("VICTORY_FIDELITYFX_DIR").filter(|v| !v.is_empty()) {
        return Ok(named.into());
    }
    let beside = here().join("fidelityfx");
    if beside.join(FIDELITYFX[2].name).is_file() {
        return Ok(beside);
    }
    let own = home.join("fidelityfx-2.4.0");
    extract_bundled(&own, &FIDELITYFX)?;
    Ok(own)
}

/// The folder of NVIDIA's Streamline DLLs: one named in the environment,
/// `streamline/` next to `victory.exe`, `bin/streamline` in a repo checkout,
/// or our own copies written to `%LOCALAPPDATA%\revictory\streamline`.
fn streamline(home: &Path) -> Result<PathBuf> {
    if let Some(named) = std::env::var_os("VICTORY_STREAMLINE_DIR").filter(|v| !v.is_empty()) {
        return Ok(named.into());
    }
    let beside = here().join("streamline");
    if beside.join(STREAMLINE[0].name).is_file() {
        return Ok(beside);
    }
    let repo = PathBuf::from("bin").join("streamline");
    if repo.join(STREAMLINE[0].name).is_file() {
        return Ok(std::path::absolute(&repo).unwrap_or(repo));
    }
    let own = home.join("streamline");
    extract_bundled(&own, &STREAMLINE)?;
    Ok(own)
}

/// Whether a `victory.toml` in `dir` names the FidelityFX folder (it is left
/// to it then).
fn toml_names_fidelityfx(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("victory.toml"))
        .is_ok_and(|text| text.lines().any(|l| l.trim_start().starts_with("fidelityfx_dir")))
}

/// Whether a `victory.toml` in `dir` names the Streamline folder.
fn toml_names_streamline(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("victory.toml"))
        .is_ok_and(|text| text.lines().any(|l| l.trim_start().starts_with("streamline_dir")))
}

/// Environment for a child job: inherits non-`VICTORY_*` variables plus path
/// variables, then applies the chosen launch settings.
fn job_env(job: Job, c: &Choices, dir: &Path, home: &Path, here: &Path, stamp: u64) -> Result<BTreeMap<String, (String, String)>> {
    const PATHS: [&str; 6] = [
        "VICTORY_CONFIG",
        "VICTORY_CACHE_DIR",
        "VICTORY_DATA_DIR",
        "VICTORY_FIDELITYFX_DIR",
        "VICTORY_STREAMLINE_DIR",
        "VICTORY_D3D12_ADAPTER",
    ];
    let mut env = BTreeMap::new();
    for (k, v) in std::env::vars_os() {
        let name = k.to_string_lossy().into_owned();
        let upper = name.to_uppercase();
        if upper.starts_with("VICTORY_") && !PATHS.contains(&upper.as_str()) {
            continue;
        }
        env.insert(upper, (name, v.to_string_lossy().into_owned()));
    }
    let mut put = |k: &str, v: String| {
        env.insert(k.to_uppercase(), (k.to_owned(), v));
    };
    put("VICTORY_GAME_DIR", dir.to_string_lossy().into_owned());
    for (k, v) in c.settings(cfg!(feature = "diagnostics")) {
        put(&k, v);
    }
    if !toml_names_fidelityfx(here) {
        put("VICTORY_FIDELITYFX_DIR", fidelityfx(home)?.to_string_lossy().into_owned());
    }
    if !toml_names_streamline(here) {
        put("VICTORY_STREAMLINE_DIR", streamline(home)?.to_string_lossy().into_owned());
    }
    // Headless shader translation and pipeline warming never present frames or
    // run DLSS; disabling Streamline/NGX init avoids 3+ seconds of wasted DLL
    // loading per worker and prevents Streamline internal samplers from
    // perturbing NVIDIA's static sampler ordering.
    if job != Job::Play {
        put("VICTORY_DLSS", "0".to_owned());
        put("VICTORY_DLSS_FRAMEGEN", "0".to_owned());
    }
    if c.log && job == Job::Play {
        put("VICTORY_LOG_FILE", home.join("logs").join(format!("play-{stamp}.log")).to_string_lossy().into_owned());
    }
    if !c.ray_tracing && !env.contains_key("VICTORY_HW_RT") {
        let has_dxr11 = {
            let adapter = env
                .get("VICTORY_D3D12_ADAPTER")
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            dxr11_supported(adapter)
        };
        apply_dxr11_standby(&mut env, c, has_dxr11);
    }
    if job != Job::Play {
        env.remove("VICTORY_SAVE_PROFILE");
        env.remove("VICTORY_OUTPUT");
        env.remove("VICTORY_ULTRAWIDE");
    }
    Ok(env)
}

/// Resolves the title's data folder (`<data_dir>/<TitleId:08X>`) and lists all
/// save profiles (with `"Default"` always first, backed by legacy `saves/`).
pub(super) fn load_save_profiles(exe: &str) -> (Option<PathBuf>, Vec<victory_hle::profiles::ProfileInfo>) {
    let data_dir = victory_core::Config::load()
        .map(|cfg| cfg.data_dir)
        .or_else(|_| home().map(|h| h.join("data")));
    let Ok(data_dir) = data_dir else {
        return (None, Vec::new());
    };
    let game_exe = (!exe.trim().is_empty()).then(|| Path::new(exe.trim()));
    let title_dir = victory_hle::profiles::resolve_title_data_dir(&data_dir, game_exe);
    let profiles = match &title_dir {
        Some(dir) => victory_hle::profiles::list(dir),
        None => vec![victory_hle::profiles::ProfileInfo {
            name: victory_hle::profiles::DEFAULT_NAME.to_owned(),
            gamertag: victory_hle::profiles::DEFAULT_GAMERTAG.to_owned(),
            is_default: true,
            saves_dir: data_dir.join("saves"),
            bytes: 0,
            files: 0,
            modified_secs: None,
        }],
    };
    (title_dir, profiles)
}

/// Quotes one Windows command-line argument per `CommandLineToArgvW` rules.
#[cfg(test)]
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"')) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                for _ in 0..(slashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                slashes = 0;
            }
            _ => {
                for _ in 0..slashes {
                    out.push('\\');
                }
                slashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(slashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Builds a sorted UTF-16 `KEY=VALUE\0...\0\0` block for `CreateProcessW`
/// with `CREATE_UNICODE_ENVIRONMENT`.
#[cfg(test)]
fn env_block(env: &BTreeMap<String, (String, String)>) -> Vec<u16> {
    let mut out = Vec::new();
    for (k, v) in env.values() {
        out.extend(k.encode_utf16());
        out.push(b'=' as u16);
        out.extend(v.encode_utf16());
        out.push(0);
    }
    if out.is_empty() {
        out.push(0);
    }
    out.push(0);
    out
}

/// Spawns `exe` with `args` in a brand-new visible console window without
/// inheriting the parent's (possibly detached or ConPTY) standard handles,
/// which avoids `ERROR_NOT_SUPPORTED (os error 50)` from `CreateProcessW`.
#[cfg(test)]
fn run_in_new_console(
    exe: &Path,
    args: &[&str],
    env: &BTreeMap<String, (String, String)>,
    cwd: &Path,
) -> std::io::Result<u32> {
    let exe_str = exe.to_string_lossy();
    let app = wide(&exe_str);
    let mut cmdline_str = quote_arg(&exe_str);
    for arg in args {
        cmdline_str.push(' ');
        cmdline_str.push_str(&quote_arg(arg));
    }
    let mut cmdline = wide(&cmdline_str);
    let mut env_buf = env_block(env);
    let cwd_buf = (!cwd.as_os_str().is_empty()).then(|| wide(&cwd.to_string_lossy()));
    let cwd_ptr = cwd_buf.as_ref().map_or(null(), |v| v.as_ptr());

    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: valid NUL-terminated UTF-16 buffers, `bInheritHandles = 0`, and
    // `dwFlags = 0` so Windows gives the child fresh console stdio handles.
    let ok = unsafe {
        CreateProcessW(
            app.as_ptr(),
            cmdline.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            env_buf.as_mut_ptr().cast(),
            cwd_ptr,
            &startup,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: valid process and thread handles returned by `CreateProcessW`.
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = u32::MAX;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
        Ok(code)
    }
}

/// This executable, to do `Job::Play` with what is chosen.
fn play_command(c: &Choices, game: &Path, env: &BTreeMap<String, (String, String)>, here: &Path) -> Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(Job::Play.arguments()).arg(game).arg("--execute");
    if c.series_s {
        cmd.args(["--console", "series-s"]);
    }
    cmd.env_clear();
    for (k, v) in env.values() {
        cmd.env(k, v);
    }
    if !here.as_os_str().is_empty() {
        cmd.current_dir(here);
    }
    Ok(cmd)
}

/// Guard that binds a spawned child to a kill-on-close Job Object and exposes
/// it in [`ACTIVE_JOB`] so [`cancel`] kills the entire process tree.
struct JobGuard(HANDLE);

impl JobGuard {
    fn attach(process: HANDLE) -> Option<Self> {
        // SAFETY: standard Win32 Job Object creation and assignment.
        unsafe {
            let h = CreateJobObjectW(null(), null());
            if h.is_null() {
                return None;
            }
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            let _ = AssignProcessToJobObject(h, process);
            if let Ok(mut slot) = ACTIVE_JOB.lock() {
                *slot = Some(h as usize);
            }
            Some(Self(h))
        }
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = ACTIVE_JOB.lock()
            && *slot == Some(self.0 as usize)
        {
            *slot = None;
        }
        // SAFETY: owned handle returned by `CreateJobObjectW`.
        unsafe { CloseHandle(self.0) };
    }
}

/// Runs a headless shader-translation or pipeline-warming child process with
/// piped output, streaming live `PROGRESS` lines into the launcher UI while
/// mirroring normal output into `launcher-output.txt`.
#[allow(clippy::too_many_arguments)] // the job's own settings, passed as they came
fn run_with_progress(
    job: Job,
    step: usize,
    steps: usize,
    exe: &Path,
    env: &BTreeMap<String, (String, String)>,
    here: &Path,
    log_path: &Path,
    append_log: bool,
    window: HWND,
) -> Result<u32> {
    let mut cmd = Command::new(exe);
    cmd.args(job.arguments()).arg("--progress");
    cmd.env_clear();
    for (k, v) in env.values() {
        cmd.env(k, v);
    }
    if !here.as_os_str().is_empty() {
        cmd.current_dir(here);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().with_context(|| format!("{} could not be started", job.name()))?;
    let _job_guard = JobGuard::attach(child.as_raw_handle() as HANDLE);
    if CANCELLED.load(Ordering::Acquire) {
        cancel();
    }

    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append_log)
        .truncate(!append_log)
        .open(log_path)?;
    let log = std::sync::Arc::new(Mutex::new(log_file));
    if let Ok(mut f) = log.lock() {
        let _ = writeln!(f, "=== {} ===", job.name());
    }

    // Drain stderr on a helper thread so the pipe can never deadlock.
    let stderr_handle = child.stderr.take().map(|err| {
        let log = std::sync::Arc::clone(&log);
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if let Ok(mut f) = log.lock() {
                    let _ = writeln!(f, "{line}");
                }
            }
        })
    });

    window::progress(
        window,
        Some(Progress {
            step,
            steps,
            title: job.name().to_owned(),
            done: 0,
            total: 0,
            detail: "Starting...".to_owned(),
        }),
    );

    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(p) = parse_progress(&line, job, step, steps) {
                window::progress(window, Some(p));
            } else if let Ok(mut f) = log.lock() {
                let _ = writeln!(f, "{line}");
            }
        }
    }
    if let Some(h) = stderr_handle {
        let _ = h.join();
    }
    let code = child.wait()?.code().unwrap_or(-1) as u32;
    Ok(if CANCELLED.load(Ordering::Acquire) { CANCELLED_CODE } else { code })
}

/// Does `jobs` one after the other, up to the first that fails.
fn start(window: HWND, jobs: Vec<Job>, c: Choices) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    // The adapter the run will use, as the top bar reports it: a card this
    // build cannot drive is named before anything is built or started, where
    // the game would otherwise die at its first pipeline with nothing said.
    if let Some(refused) = support::unsupported(selected_gpu(&c.adapter).as_ref()) {
        BUSY.store(false, Ordering::Release);
        let message = refused.message();
        tracing::warn!("{message}");
        eprintln!("{message}");
        window::status(window, &message);
        window::say(window, &message);
        return;
    }
    CANCELLED.store(false, Ordering::Release);
    let target = window as usize;
    let prep_steps = jobs.iter().filter(|j| **j != Job::Play).count();
    std::thread::spawn(move || {
        let (mut code, mut last) = (0u32, Job::Play);
        let mut prep_idx = 0usize;
        for job in jobs {
            if CANCELLED.load(Ordering::Acquire) {
                code = CANCELLED_CODE;
                break;
            }
            last = job;
            if job != Job::Play {
                prep_idx += 1;
            } else {
                window::progress(target as HWND, None);
            }
            window::status(target as HWND, &format!("{} ...", job.name()));
            match one(job, prep_idx, prep_steps, &c, target as HWND) {
                Ok(0) => {}
                Ok(failed) => {
                    code = failed;
                    break;
                }
                Err(e) => {
                    code = u32::MAX;
                    window::say(target as HWND, &format!("{e:#}"));
                    break;
                }
            }
        }
        window::progress(target as HWND, None);
        BUSY.store(false, Ordering::Release);
        window::done(target as HWND, code, last);
    });
}

/// Whether a finished run asked to start again (`victory_core::restart::AGAIN`).
fn starts_again(code: u32) -> bool {
    code == victory_core::restart::AGAIN as u32
}

/// One run derived from exactly one set of [`Choices`]: the title executable
/// and the environment built for it, checked together before anything is
/// spawned. A restart builds a new plan from its own choices, so the child it
/// starts - and the quick-resume record of that run - always name the same
/// executable.
struct RunPlan {
    /// The title executable, from the same choices as [`Self::env`].
    game: PathBuf,
    /// The `Job::Play` environment `job_env` builds for [`Self::game`]'s
    /// folder.
    env: BTreeMap<String, (String, String)>,
}

impl RunPlan {
    /// `c`'s title executable and the folder it is in, checked.
    fn game_of(c: &Choices) -> Result<(PathBuf, PathBuf)> {
        let exe = c.exe.trim();
        if exe.is_empty() {
            anyhow::bail!("the game's executable is not chosen; locate it in the launcher first");
        }
        let game = PathBuf::from(exe);
        if !game.is_file() {
            anyhow::bail!("the game's executable was not found ({exe}); locate it in the launcher first");
        }
        let dir = game
            .parent()
            .filter(|p| p.is_dir())
            .with_context(|| format!("the game's executable folder was not found ({exe})"))?
            .to_path_buf();
        Ok((game, dir))
    }

    /// The plan of a run of `c`: [`Self::game_of`] plus the `Job::Play`
    /// environment for that executable's folder and `stamp`.
    fn for_choices(c: &Choices, home: &Path, here: &Path, stamp: u64) -> Result<Self> {
        let (game, dir) = Self::game_of(c)?;
        let env = job_env(Job::Play, c, &dir, home, here, stamp)?;
        Ok(Self { game, env })
    }

    /// The launcher's `victory run <game> --execute` command for this plan.
    fn command(&self, c: &Choices, here: &Path) -> Result<Command> {
        play_command(c, &self.game, &self.env, here)
    }
}

/// Runs the game, and starts it again every time it asks to come back (the
/// in-game menu's "Restart game"): the launcher's PLAY and `victory resume`
/// share this loop. Every iteration derives and validates the executable, its
/// folder and the environment from that iteration's choices - a restart reads
/// the settings kept on disk, so a changed executable starts the new one -
/// and writes the quick-resume record of the run it has just spawned.
/// `write_record` is the `VICTORY_QUICK_RESUME` switch. `spawn` builds the
/// platform command (window or inherited stdio) and starts the child.
fn run_loop(
    first: Choices,
    home: &Path,
    here: &Path,
    write_record: bool,
    mut spawn: impl FnMut(&Choices, &RunPlan) -> Result<std::process::Child>,
) -> Result<u32> {
    let mut c = first;
    loop {
        let plan = RunPlan::for_choices(&c, home, here, resume::unix_now())?;
        let mut child = spawn(&c, &plan)?;
        // The run was spawned: its record describes exactly the run the child
        // got (a record means spawned, not successfully started; `resume`).
        note_launch_record(&c, home, write_record, resume::unix_now(), &cache_manifest());
        let code = child.wait()?.code().unwrap_or(-1) as u32;
        // The in-game menu's "Restart game" leaves this code: start again.
        if !starts_again(code) {
            return Ok(code);
        }
        c = kept_in(home, here);
    }
}

fn one(job: Job, step: usize, steps: usize, c: &Choices, window: HWND) -> Result<u32> {
    let home = home()?;
    std::fs::create_dir_all(home.join("logs"))?;
    let here = here();
    let log_path = home.join("logs").join("launcher-output.txt");
    if job == Job::Play {
        // First-play action: cache official achievement names & icons into
        // `%LOCALAPPDATA%\revictory` once before hiding the launcher (non-fatal
        // when offline; instant no-op on every subsequent launch).
        achievements::sync_if_needed(&home, &log_path, window);
        if CANCELLED.load(Ordering::Acquire) {
            return Ok(CANCELLED_CODE);
        }
        window::hide(window);
        // A run asked to start again is a new run: the loop reads the settings
        // the game's menu saved meanwhile (`overlay.txt`) and derives the new
        // executable, folder and environment from them, so restarting keeps
        // neither the old run's settings nor its executable.
        return run_loop(c.clone(), &home, &here, resume::enabled_now(), |c, plan| {
            let out = std::fs::File::create(&log_path)?;
            let mut cmd = plan.command(c, &here)?;
            cmd.stdin(Stdio::null())
                .stdout(out.try_clone()?)
                .stderr(out)
                .creation_flags(CREATE_NO_WINDOW);
            cmd.spawn().with_context(|| format!("{} could not be started", job.name()))
        });
    }
    let game = Path::new(&c.exe);
    let dir = game.parent().filter(|p| p.is_dir()).context("The game's executable was not found.")?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let env = job_env(job, c, dir, &home, &here, stamp)?;
    let exe = std::env::current_exe()?;
    run_with_progress(job, step, steps, &exe, &env, &here, &log_path, step > 1, window)
}

/// Keeps what the window shows. (What the game's menu saved meanwhile is read
/// again when a run is over, before the window can be used.)
fn keep(c: &Choices) -> Result<()> {
    let home = home()?;
    keep_in(c, &home)
}

/// [`keep`] in an explicit launcher folder (the run loop and tests write the
/// settings they were given, not the process's).
fn keep_in(c: &Choices, home: &Path) -> Result<()> {
    std::fs::create_dir_all(home)?;
    std::fs::write(home.join("launcher.txt"), c.own())?;
    std::fs::write(home.join("overlay.txt"), c.menu(&read_in(home, "overlay.txt")))?;
    Ok(())
}

/// Writes the quick-resume record of a run the launcher has just spawned: the
/// choices it was started with and the cache files it is checked against. A
/// record means **spawned**: this is called once the child process exists,
/// before it has shown that it booted (see `resume`'s module docs). `write` is
/// the `VICTORY_QUICK_RESUME` switch: `false` writes nothing at all (the run is
/// exactly the run it was before quick resume existed). Returns the record's
/// path when one was written.
fn note_launch_record(
    c: &Choices,
    home: &Path,
    write: bool,
    now_unix: u64,
    cache: &CacheManifest,
) -> Option<std::path::PathBuf> {
    if !write {
        return None;
    }
    let record = Record::of(c, cache, now_unix);
    let path = resume::path_in(home);
    match resume::save(&path, &record) {
        Ok(()) => Some(path),
        Err(e) => {
            tracing::warn!(error = %e, "quick resume: the record could not be written");
            None
        }
    }
}

/// What a quick-resumed run gets: the record's choices with the current GPU
/// vendor, a recorded adapter that is no longer installed left out (as
/// [`kept`] does), and a save profile that no longer exists dropped to the
/// Default one.
fn resumed_choices(record: &Record) -> Choices {
    let saved_adapter = record.choices.adapter.clone();
    let active_gpu = selected_gpu(&saved_adapter);
    let mut c = record.apply(active_gpu.as_ref().map(|gpu| gpu.vendor));
    if !c.adapter.trim().is_empty()
        && !detected_gpus().iter().any(|gpu| gpu.name.eq_ignore_ascii_case(c.adapter.trim()))
    {
        c.adapter.clear();
        if let Some(gpu) = active_gpu {
            c.apply_vendor_defaults(gpu.vendor);
        }
    }
    let (_, profiles) = load_save_profiles(&c.exe);
    if !victory_hle::profiles::is_default_name(&c.save_profile)
        && !profiles.iter().any(|profile| profile.name.eq_ignore_ascii_case(&c.save_profile))
    {
        c.save_profile.clear();
    }
    c
}

/// The settings a run's preparation needs, exactly as the launcher's PLAY
/// decides them from the probed cache.
fn preparation_jobs(cache: CacheHealth, prepare: bool) -> Vec<Job> {
    match cache {
        CacheHealth::Checking => Vec::new(),
        CacheHealth::Cold | CacheHealth::NeedsWork(_) => window::warm_jobs_for(cache),
        CacheHealth::Warm(_) if prepare => vec![Job::Shaders, Job::WarmAll],
        CacheHealth::Warm(_) => Vec::new(),
    }
}

/// Runs one launcher preparation job (`shaders`/`warm`) with the run's own
/// environment, in this process tree, and waits for it.
fn run_cli_job(job: Job, c: &Choices, home: &Path, here: &Path) -> Result<()> {
    let game = Path::new(&c.exe);
    let dir = game.parent().filter(|p| p.is_dir()).context("The game's executable folder was not found.")?;
    let env = job_env(job, c, dir, home, here, resume::unix_now())?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(job.arguments());
    cmd.env_clear();
    for (k, v) in env.values() {
        cmd.env(k, v);
    }
    if !here.as_os_str().is_empty() {
        cmd.current_dir(here);
    }
    cmd.stdin(Stdio::null());
    let code = cmd.status()?.code().unwrap_or(-1) as u32;
    anyhow::ensure!(code == 0, "{} failed with {code:#010X}", job.name());
    Ok(())
}

/// `victory resume`: starts the last launcher run again from its quick-resume
/// record - its choices re-applied to the launcher settings, the same
/// environment and cache preparation a launcher PLAY uses, and the same game
/// command. `dry_run` prints what would be started and starts nothing.
/// `no_fallback` refuses a record that cannot be resumed instead of starting
/// with the current launcher settings (the launcher's own fallback).
pub(crate) fn resume_command(dry_run: bool, no_fallback: bool) -> Result<()> {
    let home = home()?;
    let here = here();
    if !resume::enabled_now() {
        anyhow::bail!("{}", resume::Why::Disabled);
    }
    let path = resume::path_in(&home);
    let record = resume::load(&path).and_then(|record| {
        if record.game_exists() {
            Ok(record)
        } else {
            Err(resume::Why::MissingGame(record.game))
        }
    });
    let record = match record {
        Ok(record) => record,
        Err(why) => {
            if dry_run || no_fallback {
                anyhow::bail!("quick resume is not possible: {why}");
            }
            eprintln!("Quick resume is not possible: {why}");
            eprintln!("Starting with the current launcher settings instead.");
            start_cli_run(None, &home, &here)?;
            return Ok(());
        }
    };
    if dry_run {
        println!("Quick resume: {}", record.summary(resume::unix_now()));
        println!("  record : {}", path.display());
        println!("  game   : {}", record.game);
        println!(
            "  profile: {}",
            victory_hle::profiles::display_name(&record.profile)
        );
        println!("  cache  : {}", record.cache.check(&cache_manifest()).line());
        println!("  would start `victory run` with the recorded settings.");
        return Ok(());
    }
    start_cli_run(Some(record), &home, &here)
}

/// Starts the run of `record` (or, with `None`, the current launcher settings
/// as the fallback): its settings re-applied, its cache prepared, then the
/// same `victory run` command the launcher's PLAY builds, through the same
/// restart loop. A restarted run (the in-game menu's "Restart game") is a new
/// run: its executable, folder and environment are derived from the settings
/// kept on disk, not from the run before it.
fn start_cli_run(record: Option<Record>, home: &Path, here: &Path) -> Result<()> {
    let c = match &record {
        Some(record) => {
            println!("Quick resume: {}", record.summary(resume::unix_now()));
            println!("  record : {}", resume::path_in(home).display());
            println!("  cache  : {}", record.cache.check(&cache_manifest()).line());
            resumed_choices(record)
        }
        None => kept_in(home, here),
    };
    // The run's executable and folder are checked before preparation starts,
    // from the same choices the run's command is built from; the loop checks
    // them again for every restarted run.
    let (game, _dir) = RunPlan::game_of(&c)?;
    if let Err(e) = keep_in(&c, home) {
        eprintln!("warning: the settings could not be saved: {e:#}");
    }
    let jobs = preparation_jobs(probe_cache_sync(&c).unwrap_or(CacheHealth::Cold), c.prepare);
    for job in jobs {
        println!("{} ...", job.name());
        run_cli_job(job, &c, home, here)?;
    }
    println!("Starting {} ...", game.display());
    let code = run_loop(c, home, here, resume::enabled_now(), |c, plan| {
        let mut cmd = plan.command(c, here)?;
        cmd.stdin(Stdio::null()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
        cmd.spawn().with_context(|| format!("{} could not be started", Job::Play.name()))
    })?;
    anyhow::ensure!(code == 0, "the game ended with {code:#010X}");
    Ok(())
}

/// Cached DXR 1.1 hardware ray-tracing capability probe per adapter name.
pub(super) fn dxr11_supported(adapter: &str) -> bool {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<BTreeMap<String, bool>>> =
        std::sync::OnceLock::new();
    let key = adapter.trim().to_ascii_lowercase();
    let map = CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    if let Ok(guard) = map.lock()
        && let Some(&cached) = guard.get(&key)
    {
        return cached;
    }
    let supported = victory_shader::emit::host::probe_dxr11(adapter);
    if let Ok(mut guard) = map.lock() {
        guard.insert(key, supported);
    }
    supported
}

/// Enables DXR 1.1 hardware RT in `standby` mode when launching with Ray Tracing
/// unchecked on a DXR 1.1 GPU, so live in-game RT toggling (`F5` / `F1 -> Graphics`)
/// works without restarting. Respects explicit `VICTORY_HW_RT` / `VICTORY_RT_PRESET`
/// overrides in `c.extra` and leaves non-DXR-1.1 GPUs on classic No-RT.
fn apply_dxr11_standby(env: &mut BTreeMap<String, (String, String)>, c: &Choices, has_dxr11: bool) {
    if !has_dxr11 || c.ray_tracing || env.contains_key("VICTORY_HW_RT") {
        return;
    }
    let user_extra = choices::extra(&c.extra);
    if user_extra.contains_key("VICTORY_HW_RT") {
        return;
    }
    env.insert(
        "VICTORY_HW_RT".to_owned(),
        ("VICTORY_HW_RT".to_owned(), "standby".to_owned()),
    );
    // Drop the automatic `VICTORY_RT_PRESET=nort` from GPU optimizations so
    // toggling RT on live in-game gets full RT shadows and far GI, while still
    // honoring an explicit `VICTORY_RT_PRESET` typed in Extra Settings.
    if !user_extra.contains_key("VICTORY_RT_PRESET") {
        env.remove("VICTORY_RT_PRESET");
    }
}

/// Cached list of all unique hardware GPUs detected via DXGI (sorted by VRAM
/// descending, so discrete GPUs appear ahead of integrated graphics).
pub(super) fn detected_gpus() -> &'static [victory_shader::emit::host::AdapterInfo] {
    static GPUS: std::sync::OnceLock<Vec<victory_shader::emit::host::AdapterInfo>> =
        std::sync::OnceLock::new();
    GPUS.get_or_init(victory_shader::emit::host::probe_all_adapters)
}

/// Cached preferred hardware GPU adapter probed via DXGI (used for auto-enabling
/// NVIDIA compatibility mode and displaying the AMD/NVIDIA badge in the launcher).
pub(super) fn detected_gpu() -> Option<&'static victory_shader::emit::host::AdapterInfo> {
    static GPU: std::sync::OnceLock<Option<victory_shader::emit::host::AdapterInfo>> =
        std::sync::OnceLock::new();
    GPU.get_or_init(victory_shader::emit::host::probe_preferred_adapter).as_ref()
}

/// Resolves the active GPU adapter from a saved/selected adapter name (or
/// `VICTORY_D3D12_ADAPTER`), falling back to `detected_gpu()`.
pub(super) fn selected_gpu(adapter: &str) -> Option<victory_shader::emit::host::AdapterInfo> {
    let want = adapter.trim();
    if !want.is_empty() {
        let gpus = detected_gpus();
        if let Some(found) = gpus.iter().find(|g| g.name.eq_ignore_ascii_case(want)) {
            return Some(found.clone());
        }
        let lower = want.to_ascii_lowercase();
        if let Some(found) = gpus.iter().find(|g| g.name.to_ascii_lowercase().contains(&lower)) {
            return Some(found.clone());
        }
    }
    detected_gpu().cloned().or_else(|| detected_gpus().first().cloned())
}

/// What was kept; the game next to us where none was chosen or it is gone.
fn kept() -> Choices {
    kept_in(&home().unwrap_or_default(), &here())
}

/// [`kept`] from an explicit launcher folder and executable folder: the run
/// loop (and its tests) read the settings they were given, not the process's,
/// so a restarted run is derived from the same files a launcher PLAY saves.
fn kept_in(home: &Path, here: &Path) -> Choices {
    let own = read_in(home, "launcher.txt");
    let saved_adapter = choices::lines(&own).get("adapter").cloned().unwrap_or_default();
    let active_gpu = selected_gpu(&saved_adapter);
    let vendor = active_gpu.as_ref().map(|g| g.vendor);
    let mut c = Choices::read_for(&own, &read_in(home, "overlay.txt"), vendor);
    // If the saved adapter is no longer installed (e.g. a second GPU was
    // removed), clear `c.adapter` so we never pass a stale VICTORY_D3D12_ADAPTER
    // that fails D3D12CreateDevice, and sync vendor-specific flags cleanly.
    if !c.adapter.trim().is_empty()
        && !detected_gpus().iter().any(|g| g.name.eq_ignore_ascii_case(c.adapter.trim()))
    {
        c.adapter.clear();
        if let Some(gpu) = active_gpu {
            c.apply_vendor_defaults(gpu.vendor);
        }
    }
    let beside = here.join(TITLE);
    if beside.is_file() {
        c.exe = beside.to_string_lossy().into_owned();
    } else if !Path::new(&c.exe).is_file() {
        c.exe = String::new();
    }
    c
}

/// Holds the per-session named mutex for the active launcher instance.
struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: mutex handle owned exclusively by this guard.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// Attempts to claim the named single-instance mutex.
/// Returns `Some(guard)` if this process is the primary launcher instance,
/// or `None` if another launcher instance already holds the mutex.
fn acquire_single_instance(mutex_name: &str) -> Option<SingleInstanceGuard> {
    let name = wide(mutex_name);
    // SAFETY: valid NUL-terminated UTF-16 mutex name; null security attributes.
    let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if handle.is_null() {
        // Fail open so a strange OS mutex error never prevents launching.
        return Some(SingleInstanceGuard(std::ptr::null_mut()));
    }
    // SAFETY: `GetLastError` immediately inspects the `CreateMutexW` result on this thread.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: duplicate handle returned by `CreateMutexW`; close before exiting.
        unsafe { CloseHandle(handle) };
        return None;
    }
    Some(SingleInstanceGuard(handle))
}

/// Finds the existing launcher window (retrying briefly if it is still starting)
/// and restores / brings it to the foreground.
fn focus_existing_launcher() {
    let class = wide(LAUNCHER_CLASS);
    let mut hwnd: HWND = std::ptr::null_mut();
    for _ in 0..20 {
        // SAFETY: valid NUL-terminated class name; null window title matches any title.
        hwnd = unsafe { FindWindowW(class.as_ptr(), null()) };
        if !hwnd.is_null() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    if hwnd.is_null() {
        return;
    }
    // SAFETY: `hwnd` is a top-level launcher window discovered by `FindWindowW`.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != 0 {
            AllowSetForegroundWindow(pid);
        }
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
    }
}

/// Shows the launcher until it is closed. If another launcher instance is
/// already open, brings that window to the front and exits.
pub(crate) fn run() -> Result<()> {
    let Some(_instance) = acquire_single_instance(SINGLE_INSTANCE_MUTEX) else {
        focus_existing_launcher();
        return Ok(());
    };
    window::run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_restart_code_starts_the_game_again() {
        assert!(starts_again(victory_core::restart::AGAIN as u32));
        assert!(!starts_again(0));
        assert!(!starts_again(u32::MAX));
    }

    #[test]
    fn quotes_windows_arguments_and_builds_env_block() {
        assert_eq!(quote_arg("warm"), "warm");
        assert_eq!(quote_arg("--used"), "--used");
        assert_eq!(quote_arg(r"C:\My Games\victory.exe"), r#""C:\My Games\victory.exe""#);
        assert_eq!(quote_arg(r#"a "b" c\"#), r#""a \"b\" c\\""#);

        let mut env = BTreeMap::new();
        env.insert("B".into(), ("B".into(), "2".into()));
        env.insert("A".into(), ("a".into(), "1".into()));
        let block = env_block(&env);
        let decoded = String::from_utf16(&block).unwrap();
        assert_eq!(decoded, "a=1\0B=2\0\0");
    }

    #[test]
    fn spawns_child_in_new_console_without_os_error_50() {
        let mut env = BTreeMap::new();
        for (k, v) in std::env::vars_os() {
            let name = k.to_string_lossy().into_owned();
            env.insert(name.to_uppercase(), (name, v.to_string_lossy().into_owned()));
        }
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let code = run_in_new_console(Path::new(&comspec), &["/c", "exit", "0"], &env, Path::new(""))
            .expect("CreateProcessW with CREATE_NEW_CONSOLE should not fail with os error 50");
        assert_eq!(code, 0);
    }

    #[test]
    fn parses_cache_status_and_progress_lines() {
        assert_eq!(
            parse_cache_status("CACHE_STATUS shaders_fresh=0 shaders_any=0 shaders_count=0 used_total=0 used_missing=0 known_total=0 known_missing=0 fp=abc"),
            Some(CacheHealth::Cold)
        );
        let stale = parse_cache_status(
            "CACHE_STATUS shaders_fresh=0 shaders_any=1 shaders_count=0 used_total=2100 used_missing=1842 known_total=84000 known_missing=84000 fp=abc",
        )
        .unwrap();
        assert!(matches!(stale, CacheHealth::NeedsWork(_)));
        assert!(stale.needs_shaders() && stale.needs_warm());

        let warm = parse_cache_status(
            "CACHE_STATUS shaders_fresh=1 shaders_any=1 shaders_count=15000 used_total=2100 used_missing=0 known_total=84000 known_missing=0 fp=abc",
        )
        .unwrap();
        assert!(matches!(warm, CacheHealth::Warm(_)));
        assert!(!warm.needs_shaders() && !warm.needs_warm());

        let partial = parse_cache_status(
            "CACHE_STATUS shaders_fresh=1 shaders_any=1 shaders_count=15000 used_total=2100 used_missing=0 known_total=84000 known_missing=81900 fp=abc",
        )
        .unwrap();
        assert!(matches!(partial, CacheHealth::NeedsWork(_)));
        assert!(!partial.needs_shaders() && partial.needs_warm());

        let p = parse_progress("PROGRESS shaders 18 42 14200 12", Job::Shaders, 1, 2).unwrap();
        assert_eq!((p.step, p.steps, p.done, p.total), (1, 2, 18, 42));
        assert!(p.detail.contains("14,200") && p.detail.contains("18 / 42") && p.detail.contains("12s"));

        let w = parse_progress("PROGRESS warm 1280 2000 420 860 75", Job::WarmAll, 2, 2).unwrap();
        assert_eq!((w.done, w.total), (1280, 2000));
        assert!(w.detail.contains("1,280 / 2,000") && w.detail.contains("420 cached") && w.detail.contains("1m 15s"));
    }

    #[test]
    fn bundled_dlls_decompress_and_match_checksums() {
        let mut raw_total = 0usize;
        let mut comp_total = 0usize;
        for f in FIDELITYFX.iter().chain(STREAMLINE.iter()) {
            let out = decompress_bundled(f).expect("decompress bundled DLL");
            assert_eq!(out.len(), f.raw_len, "{}", f.name);
            assert_eq!(*blake3::hash(&out).as_bytes(), f.hash, "{}", f.name);
            raw_total += f.raw_len;
            comp_total += f.compressed.len();
        }
        assert!(comp_total < raw_total, "expected zlib compression savings: {comp_total} vs {raw_total}");
        let dir = tempfile::tempdir().unwrap();
        extract_bundled(dir.path(), &FIDELITYFX[..1]).unwrap();
        // Second call hits the size+hash fast-path without re-extracting.
        extract_bundled(dir.path(), &FIDELITYFX[..1]).unwrap();
        assert_eq!(
            std::fs::metadata(dir.path().join(FIDELITYFX[0].name)).unwrap().len(),
            FIDELITYFX[0].raw_len as u64
        );
    }

    #[test]
    fn single_instance_mutex_blocks_second_holder_and_releases_on_drop() {
        let name = format!("Local\\ReVIctoryLauncherTest_{}", std::process::id());
        let first = acquire_single_instance(&name);
        assert!(first.is_some(), "first acquisition should succeed");
        assert!(acquire_single_instance(&name).is_none(), "second acquisition while held must fail");
        drop(first);
        assert!(acquire_single_instance(&name).is_some(), "acquisition should succeed after drop");
    }

    #[test]
    fn dxr11_standby_injects_on_capable_gpu_and_respects_overrides() {
        let env_from = |c: &Choices| -> BTreeMap<String, (String, String)> {
            c.settings(false)
                .into_iter()
                .map(|(k, v)| (k.to_uppercase(), (k, v)))
                .collect()
        };

        // 1. Default choices (ray_tracing=false, gpu_opt=true) on DXR 1.1 GPU -> standby + drops automatic nort.
        let c = Choices::default();
        let mut env = env_from(&c);
        assert_eq!(env.get("VICTORY_RT_PRESET").map(|(_, v)| v.as_str()), Some("nort"));
        apply_dxr11_standby(&mut env, &c, true);
        assert_eq!(env.get("VICTORY_HW_RT").map(|(_, v)| v.as_str()), Some("standby"));
        assert!(!env.contains_key("VICTORY_RT_PRESET"));

        // 2. Same choices on non-DXR-1.1 GPU -> stays on classic No-RT.
        let mut env_no_dxr = env_from(&c);
        apply_dxr11_standby(&mut env_no_dxr, &c, false);
        assert!(!env_no_dxr.contains_key("VICTORY_HW_RT"));
        assert_eq!(env_no_dxr.get("VICTORY_RT_PRESET").map(|(_, v)| v.as_str()), Some("nort"));

        // 3. Explicit VICTORY_HW_RT=0 in extra -> respected, no standby injection.
        let c_off = Choices { extra: "VICTORY_HW_RT=0".into(), ..Choices::default() };
        let mut env_off = env_from(&c_off);
        apply_dxr11_standby(&mut env_off, &c_off, true);
        assert_eq!(env_off.get("VICTORY_HW_RT").map(|(_, v)| v.as_str()), Some("0"));
        assert_eq!(env_off.get("VICTORY_RT_PRESET").map(|(_, v)| v.as_str()), Some("nort"));

        // 4. Explicit VICTORY_RT_PRESET=low in extra -> standby injected, explicit preset preserved.
        let c_preset = Choices { extra: "VICTORY_RT_PRESET=low".into(), ..Choices::default() };
        let mut env_preset = env_from(&c_preset);
        apply_dxr11_standby(&mut env_preset, &c_preset, true);
        assert_eq!(env_preset.get("VICTORY_HW_RT").map(|(_, v)| v.as_str()), Some("standby"));
        assert_eq!(env_preset.get("VICTORY_RT_PRESET").map(|(_, v)| v.as_str()), Some("low"));

        // 5. Ray Tracing checked -> keeps VICTORY_HW_RT=1 untouched.
        let c_on = Choices { ray_tracing: true, ..Choices::default() };
        let mut env_on = env_from(&c_on);
        apply_dxr11_standby(&mut env_on, &c_on, true);
        assert_eq!(env_on.get("VICTORY_HW_RT").map(|(_, v)| v.as_str()), Some("1"));
    }

    fn run_manifest() -> CacheManifest {
        CacheManifest {
            shader_build: "0123456789abcdef".to_owned(),
            shader_count: "15000".to_owned(),
            warm_heads: vec!["4e5f6a7b8c9d0e1f/kept".to_owned()],
            warm_last: "4e5f6a7b8c9d0e1f/kept".to_owned(),
        }
    }

    #[test]
    fn the_launch_record_is_the_run_and_nothing_is_written_when_off() {
        let home = tempfile::tempdir().unwrap();
        let c = Choices {
            exe: r"C:\Games\GTA VI\game_scarlett_master.exe".into(),
            output: "3440x1440".into(),
            save_profile: "Testing".into(),
            extra: "VICTORY_A=1".into(),
            ..Choices::default()
        };
        // Switched off: not a file, not a directory entry.
        assert_eq!(note_launch_record(&c, home.path(), false, 42, &run_manifest()), None);
        assert!(!home.path().join(resume::FILE).exists(), "the off path writes nothing");
        // Switched on: the record is the run, with its cache refs.
        let path = note_launch_record(&c, home.path(), true, 42, &run_manifest()).expect("record written");
        let record = resume::load(&path).expect("the record reads back");
        assert_eq!(record.choices, c);
        assert_eq!(record.saved_unix, 42);
        assert_eq!(record.game, c.exe);
        assert_eq!(record.profile, "Testing");
        assert_eq!(record.cache.shader_build, "0123456789abcdef");
        assert_eq!(record.cache.warm_head, "4e5f6a7b8c9d0e1f/kept");
    }

    #[test]
    fn a_record_on_disk_does_not_change_what_the_run_gets() {
        // The quick-resume record is written beside the launch files, never
        // read by a launch: with one present, a Play run's environment is the
        // one it was before quick resume existed.
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join(TITLE);
        std::fs::write(&game, b"MZ").unwrap();
        let home = tempfile::tempdir().unwrap();
        let here = here();
        let c = Choices {
            exe: game.to_string_lossy().into_owned(),
            ray_tracing: true,
            ..Choices::default()
        };
        let dir_of_game = game.parent().unwrap();
        let before = job_env(Job::Play, &c, dir_of_game, home.path(), &here, 7).unwrap();
        note_launch_record(&c, home.path(), true, 42, &run_manifest()).unwrap();
        assert!(home.path().join(resume::FILE).is_file());
        let after = job_env(Job::Play, &c, dir_of_game, home.path(), &here, 7).unwrap();
        assert_eq!(before, after, "quick resume never touches a run's environment");
    }

    #[test]
    fn preparation_is_the_play_buttons_warm_first_rule() {
        let warm = CacheHealth::Warm(CacheCounts {
            shaders_fresh: true,
            shaders_any: true,
            shaders_count: 1,
            known_total: 1,
            known_missing: 0,
        });
        assert_eq!(preparation_jobs(warm, false), Vec::new());
        assert_eq!(preparation_jobs(warm, true), vec![Job::Shaders, Job::WarmAll]);
        assert_eq!(preparation_jobs(CacheHealth::Cold, false), vec![Job::Shaders, Job::WarmAll]);
        let stale = CacheHealth::NeedsWork(CacheCounts {
            shaders_fresh: false,
            shaders_any: true,
            shaders_count: 1,
            known_total: 2,
            known_missing: 1,
        });
        assert_eq!(preparation_jobs(stale, false), vec![Job::Shaders, Job::WarmAll]);
        assert_eq!(preparation_jobs(CacheHealth::Checking, true), Vec::new());
    }

    /// A launcher folder (`home`) and executable folder (`here`) for the
    /// restart-loop tests.
    fn restart_folders(work: &Path) -> (PathBuf, PathBuf) {
        let home = work.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let here = work.join("here");
        std::fs::create_dir_all(&here).unwrap();
        (home, here)
    }

    /// A game folder with a real executable stub: a copy of `cmd.exe` named like
    /// the title, so a plan's executable can be started without the title ever
    /// running.
    fn stub_game(work: &Path, folder: &str) -> PathBuf {
        let dir = work.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let game = dir.join(TITLE);
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        std::fs::copy(&comspec, &game).expect("a copy of cmd.exe as a stub child");
        game
    }

    /// The `VICTORY_GAME_DIR` in a stub child's marker dump.
    fn stub_game_dir(marker: &Path) -> String {
        let text = std::fs::read_to_string(marker).expect("the stub child's environment dump");
        text.lines()
            .find_map(|line| line.strip_prefix("VICTORY_GAME_DIR="))
            .map(str::to_owned)
            .unwrap_or_else(|| panic!("no VICTORY_GAME_DIR in {marker:?}"))
    }

    /// The restart-loop tests' stub child: each round starts the plan's own
    /// executable (a copy of `cmd.exe`) with the plan's environment; the child
    /// dumps that environment to `marker-<round>.txt` in `work` and leaves the
    /// round's code, so the loop sees the in-game menu's "Restart game" code
    /// without the title ever running.
    struct StubLauncher {
        home: PathBuf,
        work: PathBuf,
        /// The exit code of each round (a missing one is 0).
        codes: Vec<u32>,
        /// The settings kept on disk are replaced with these on the first
        /// round (an executable changed while the first run was live).
        next: Option<Choices>,
        /// The executable each round was asked to start, in order.
        launched: Vec<PathBuf>,
        round: usize,
    }

    impl StubLauncher {
        fn new(home: &Path, work: &Path, codes: &[u32]) -> Self {
            Self {
                home: home.to_path_buf(),
                work: work.to_path_buf(),
                codes: codes.to_vec(),
                next: None,
                launched: Vec::new(),
                round: 0,
            }
        }

        fn spawn(&mut self, _c: &Choices, plan: &RunPlan) -> Result<std::process::Child> {
            if self.round == 0
                && let Some(next) = &self.next
            {
                // The settings kept on disk name another executable now.
                std::fs::write(self.home.join("launcher.txt"), next.own())?;
            }
            if let Some(previous) = self.launched.last() {
                // The record of the run before was written before its child
                // left, and already names the executable that child ran.
                let record = resume::load(&resume::path_in(&self.home)).expect("the previous run's record");
                assert_eq!(
                    record.game,
                    previous.to_string_lossy().into_owned(),
                    "the record of the run before names the child that run spawned"
                );
            }
            let round = self.round;
            self.round += 1;
            self.launched.push(plan.game.clone());
            let code = self.codes.get(round).copied().unwrap_or(0);
            // The stub child dumps its environment (`set`) and leaves `code`;
            // `>>marker`/`exit` keep the command line free of spaces and paths.
            let mut cmd = Command::new(&plan.game);
            cmd.args(["/d", "/c", &format!("set>>marker-{round}.txt&exit /b {code}")]);
            cmd.env_clear();
            for (name, value) in plan.env.values() {
                cmd.env(name, value);
            }
            cmd.current_dir(&self.work);
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            Ok(cmd.spawn()?)
        }
    }

    #[test]
    fn a_run_plan_checks_the_executable_and_its_folder() {
        let work = tempfile::tempdir().unwrap();
        let missing = work.path().join("gone").join(TITLE);
        let c = Choices { exe: missing.to_string_lossy().into_owned(), ..Choices::default() };
        let err = RunPlan::game_of(&c).expect_err("a missing executable is refused");
        assert!(err.to_string().contains("was not found"), "{err:#}");
        let err = RunPlan::game_of(&Choices::default()).expect_err("no executable is refused");
        assert!(err.to_string().contains("not chosen"), "{err:#}");
        let game = stub_game(work.path(), "old");
        let c = Choices { exe: game.to_string_lossy().into_owned(), ..Choices::default() };
        assert_eq!(RunPlan::game_of(&c).unwrap(), (game.clone(), work.path().join("old")));
    }

    #[test]
    fn a_restart_with_the_same_executable_starts_it_again_and_records_the_run() {
        let work = tempfile::tempdir().unwrap();
        let (home, here) = restart_folders(work.path());
        let game = stub_game(work.path(), "old");
        let c = Choices { exe: game.to_string_lossy().into_owned(), ..Choices::default() };
        std::fs::write(home.join("launcher.txt"), c.own()).unwrap();

        let mut stub = StubLauncher::new(&home, work.path(), &[victory_core::restart::AGAIN as u32, 0]);
        let code = run_loop(c.clone(), &home, &here, true, |c, plan| stub.spawn(c, plan)).unwrap();

        assert_eq!(code, 0, "the second run's own code ends the loop");
        assert_eq!(stub.launched, vec![game.clone(), game.clone()]);
        for round in 0..stub.launched.len() {
            assert_eq!(
                stub_game_dir(&work.path().join(format!("marker-{round}.txt"))),
                game.parent().unwrap().to_string_lossy().into_owned(),
                "each child's environment is its own executable's folder"
            );
        }
        // A record means the run was spawned: the last one is the last child.
        let record = resume::load(&resume::path_in(&home)).unwrap();
        assert_eq!(record.game, c.exe);
        assert_eq!(record.choices, kept_in(&home, &here));
    }

    #[test]
    fn a_restart_with_a_changed_executable_starts_the_new_one_and_records_it() {
        let work = tempfile::tempdir().unwrap();
        let (home, here) = restart_folders(work.path());
        let old_game = stub_game(work.path(), "old");
        let new_game = stub_game(work.path(), "new");
        let old = Choices { exe: old_game.to_string_lossy().into_owned(), ..Choices::default() };
        let new = Choices { exe: new_game.to_string_lossy().into_owned(), ..old.clone() };
        std::fs::write(home.join("launcher.txt"), old.own()).unwrap();

        let mut stub = StubLauncher::new(&home, work.path(), &[victory_core::restart::AGAIN as u32, 0]);
        stub.next = Some(new.clone());
        let code = run_loop(old.clone(), &home, &here, true, |c, plan| stub.spawn(c, plan)).unwrap();

        assert_eq!(code, 0);
        assert_eq!(
            stub.launched,
            vec![old_game.clone(), new_game.clone()],
            "the restarted child is the changed executable, not the first one"
        );
        assert_eq!(
            stub_game_dir(&work.path().join("marker-0.txt")),
            old_game.parent().unwrap().to_string_lossy().into_owned()
        );
        assert_eq!(
            stub_game_dir(&work.path().join("marker-1.txt")),
            new_game.parent().unwrap().to_string_lossy().into_owned(),
            "the new child's environment is the new executable's folder"
        );
        // The record describes the run that was spawned - the new executable -
        // and not the first one.
        let record = resume::load(&resume::path_in(&home)).unwrap();
        assert_eq!(record.game, new.exe);
        assert_eq!(record.choices.exe, new.exe);
        assert_eq!(record.choices, kept_in(&home, &here));
    }

    #[test]
    fn a_restart_refuses_an_executable_that_is_gone_instead_of_starting_the_old_one() {
        let work = tempfile::tempdir().unwrap();
        let (home, here) = restart_folders(work.path());
        let old_game = stub_game(work.path(), "old");
        let old = Choices { exe: old_game.to_string_lossy().into_owned(), ..Choices::default() };
        std::fs::write(home.join("launcher.txt"), old.own()).unwrap();
        let gone = Choices {
            exe: work.path().join("gone").join(TITLE).to_string_lossy().into_owned(),
            ..old.clone()
        };
        let mut stub = StubLauncher::new(&home, work.path(), &[victory_core::restart::AGAIN as u32, 0]);
        stub.next = Some(gone);
        let err = run_loop(old.clone(), &home, &here, true, |c, plan| stub.spawn(c, plan))
            .expect_err("the restarted run's executable is gone");
        assert!(err.to_string().contains("the game's executable"), "{err:#}");
        assert_eq!(stub.launched, vec![old_game], "the old executable is not started again");
        // The first run's record is untouched: nothing else was spawned.
        assert_eq!(resume::load(&resume::path_in(&home)).unwrap().game, old.exe);
    }

    #[test]
    fn a_run_that_was_not_spawned_writes_no_record() {
        // A record means "spawned": a failed spawn leaves no record (and no
        // half record a later resume could read).
        let work = tempfile::tempdir().unwrap();
        let (home, here) = restart_folders(work.path());
        let game = stub_game(work.path(), "old");
        let c = Choices { exe: game.to_string_lossy().into_owned(), ..Choices::default() };
        let err = run_loop(c, &home, &here, true, |_c, _plan| {
            anyhow::bail!("the stub could not be started")
        })
        .expect_err("the stub refuses to start");
        assert!(err.to_string().contains("could not be started"), "{err:#}");
        assert_eq!(resume::load(&resume::path_in(&home)), Err(resume::Why::Missing));
    }
}
