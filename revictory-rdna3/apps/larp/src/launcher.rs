//! The launcher: what `ReVictory-RDNA3.exe` shows when started without arguments
//! (from Explorer). It chooses what a run gets ([`choices`]) and starts the game
//! as this same program's `run <game> --execute`,
//! with the choices as larp's settings (`LARP_*`), as larp's own
//! `launch.ps1` does. larp builds its pipelines from its own library as the
//! game runs, so there is nothing to translate or warm beforehand.

mod agility;
mod choices;
mod controls;
mod i18n;
mod pagefile;
mod profile_dialog;
mod setup;
mod update;
mod window;

use std::collections::BTreeMap;

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result};
use choices::Choices;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
#[cfg(test)]
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetExitCodeProcess, INFINITE,
    PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, FindWindowW, GetWindowThreadProcessId, IsIconic,
    SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
};

const TITLE: &str = "game_scarlett_master.exe";
pub(super) const LAUNCHER_CLASS: &str = "ReVIctoryLauncher";
const SINGLE_INSTANCE_MUTEX: &str = "Local\\ReVIctoryLauncherSingleInstance";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CANCELLED_CODE: u32 = 0xC000_013A;
/// The code of a Play job the restart guard stopped ([`QUICK_RESTARTS`]):
/// the window says so, where an error showed "Not started.". (Not a code
/// a process ends with: a customer bit set, facility 0x5EB.)
const RESTARTS_STOPPED_CODE: u32 = 0xE5EB_0001;
static BUSY: AtomicBool = AtomicBool::new(false);
static CANCELLED: AtomicBool = AtomicBool::new(false);
static PROBE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CacheCounts {
    shaders_fresh: bool,
    shaders_any: bool,
    shaders_count: usize,
    used_total: usize,
    used_missing: usize,
    known_total: usize,
    known_missing: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CacheHealth {
    Checking,
    Cold,
    // (The window still shows this state; larp needs no translating or warming,
    // so `probe_cache` never reports it.)
    #[allow(dead_code)]
    NeedsWork(CacheCounts),
    Warm(CacheCounts),
}

impl CacheHealth {
    fn needs_shaders(self) -> bool {
        match self {
            Self::Cold => true,
            Self::NeedsWork(c) => !c.shaders_fresh,
            Self::Checking | Self::Warm(_) => false,
        }
    }

    fn needs_warm(self) -> bool {
        match self {
            Self::NeedsWork(c) => c.used_missing > 0,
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

/// Stops a run of jobs before its next one starts.
fn cancel() {
    CANCELLED.store(true, Ordering::Release);
}

/// Checks shader & pipeline cache freshness asynchronously for `c`'s settings.
fn probe_cache(window: HWND, c: Choices) {
    let seq = PROBE_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let target = window as usize;
    std::thread::spawn(move || {
        let health = probe_cache_sync(&c).unwrap_or(CacheHealth::Cold);
        if PROBE_SEQ.load(Ordering::Acquire) == seq {
            window::cache_updated(target as HWND, health);
        }
    });
}

fn probe_cache_sync(_c: &Choices) -> Result<CacheHealth> {
    // larp keeps its cache itself (`LARP_CACHE_DIR`, else
    // `%LOCALAPPDATA%\larp\cache`) and translates shaders as the game runs:
    // always ready to start. What it holds is counted for the Game & Cache
    // page: the translated shaders (`shaders\`) and the pipelines kept made
    // at the start (`pipelines\drawn-pipelines.txt`, one a line).
    let cache = std::env::var_os("LARP_CACHE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("larp").join("cache")));
    let (mut shaders, mut used) = (0usize, 0usize);
    if let Some(cache) = cache {
        let mut stack = vec![cache.join("shaders")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                match entry.file_type() {
                    Result::Ok(t) if t.is_dir() => stack.push(entry.path()),
                    Result::Ok(t) if t.is_file() => shaders += 1,
                    _ => {}
                }
            }
        }
        // larp's list of them, else ours of before v3.7 (`<key>\t<run>` a line).
        let pipelines = cache.join("pipelines");
        let text = std::fs::read_to_string(pipelines.join("drawn-pipelines.txt"))
            .or_else(|_| std::fs::read_to_string(pipelines.join("used-pipelines.txt")));
        if let Result::Ok(text) = text {
            used = text
                .lines()
                .filter_map(|l| l.split('\t').next())
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<std::collections::HashSet<_>>()
                .len();
        }
    }
    Ok(CacheHealth::Warm(CacheCounts {
        shaders_fresh: true,
        shaders_any: shaders > 0,
        shaders_count: shaders,
        used_total: used,
        ..CacheCounts::default()
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Shaders,
    Warm,
    WarmAll,
    Play,
}

impl Job {
    fn name(self) -> &'static str {
        match self {
            Job::Shaders => "Translating shaders",
            Job::Warm => "Building pipelines",
            Job::WarmAll => "Warming every known pipeline",
            Job::Play => "The game",
        }
    }

    fn arguments(self) -> &'static [&'static str] {
        match self {
            Job::Shaders => &["shaders"],
            Job::Warm => &["run"],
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
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

fn read(name: &str) -> String {
    home()
        .ok()
        .and_then(|h| std::fs::read_to_string(h.join(name)).ok())
        .unwrap_or_default()
}

/// This program: its `run` command plays the game.
fn larp() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| here().join("ReVictory-RDNA3.exe"))
}

/// Where larp keeps the title's data (saves, its `settings.ini`): the folder
/// chosen in the launcher (Profiles → Saves folder, its `data_dir` line), else
/// ReVictory's data folder, so ReVictory's saves carry over. `LARP_DATA_DIR`
/// set outside wins over both.
fn data_dir() -> Result<PathBuf> {
    if let Some(v) = std::env::var_os("LARP_DATA_DIR").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(v));
    }
    let chosen = choices::lines(&read("launcher.txt")).get("data_dir").map(|v| v.trim().to_owned());
    Ok(match chosen.filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => default_data_dir()?,
    })
}

/// The data folder when none is chosen.
fn default_data_dir() -> Result<PathBuf> {
    Ok(home()?.join("data"))
}

/// Whether a run takes [`own_fidelityfx`]: FSR 4 chosen (not DLSS).
fn own_fsr_wanted(c: &Choices) -> bool {
    c.fsr4 && !(c.nvidia && c.dlss)
}

/// The user's own FidelityFX build (FSR 4 Lite, ...): `<game folder>\fidelityfx`
/// when FidelityFX's loader is in it.
pub(super) fn own_fidelityfx(game_dir: &Path) -> Option<PathBuf> {
    let dir = game_dir.join("fidelityfx");
    dir.join("amd_fidelityfx_loader_dx12.dll").is_file().then_some(dir)
}

/// Environment for a run: the parent's, less every `LARP_*` but the folders,
/// then larp's folders beside us and the chosen settings.
fn job_env(
    job: Job,
    c: &Choices,
    dir: &Path,
    _home: &Path,
    here: &Path,
    _stamp: u64,
) -> Result<BTreeMap<String, (String, String)>> {
    const PATHS: [&str; 4] = [
        "LARP_CACHE_DIR",
        "LARP_DATA_DIR",
        "LARP_FSR_PATH",
        "LARP_DLSS_PATH",
    ];
    let mut env = BTreeMap::new();
    for (k, v) in std::env::vars_os() {
        let name = k.to_string_lossy().into_owned();
        let upper = name.to_uppercase();
        if (upper.starts_with("LARP_") || upper.starts_with("VICTORY_"))
            && !PATHS.contains(&upper.as_str())
        {
            continue;
        }
        env.insert(upper, (name, v.to_string_lossy().into_owned()));
    }
    let mut put = |k: &str, v: String| {
        env.insert(k.to_uppercase(), (k.to_owned(), v));
    };
    put("LARP_GAME_DIR", dir.to_string_lossy().into_owned());
    let data = data_dir()?;
    put("LARP_DATA_DIR", data.to_string_lossy().into_owned());
    // FSR 4 Lite and other FidelityFX builds of the user's own (none is
    // shipped): a `fidelityfx` folder in the game's folder with FidelityFX's
    // loader in it is used in place of the bundled `fsr\`, as ReVictory v2
    // did. Copy the bundled files there, replace amd_fidelityfx_upscaler_dx12.dll
    // with the build's, choose FSR 4; delete the folder to go back. Only
    // with FSR 4 chosen: with FSR 3.1 its older FSR 3.1 (3.1.5 where the
    // bundled one is 3.1.6) went over the bundled one, unsaid.
    let own_fsr = own_fidelityfx(dir).filter(|_| own_fsr_wanted(c));
    if std::env::var_os("LARP_FSR_PATH").is_none()
        && let Some(own) = &own_fsr
    {
        put("LARP_FSR_PATH", own.to_string_lossy().into_owned());
    }
    for (var, sub) in [("LARP_FSR_PATH", "fsr"), ("LARP_DLSS_PATH", "dlss")] {
        if var == "LARP_FSR_PATH" && own_fsr.is_some() {
            continue;
        }
        if std::env::var_os(var).is_none() && here.join(sub).is_dir() {
            put(var, here.join(sub).to_string_lossy().into_owned());
        }
    }
    for (k, v) in c.settings(false) {
        put(&k, v);
    }
    // Mouse & keyboard: the launcher's controls.ini, written before the run so
    // the game finds what was chosen; the game's F10 Controls page saves to it.
    if let Some(path) = controls::path() {
        let _ = controls::save(&c.mouse);
        put("LARP_CONTROLS_INI", path.to_string_lossy().into_owned());
    }
    // "Build pipelines": larp's preload run (`one`).
    if job == Job::Warm {
        put("LARP_PRELOAD", "1".to_owned());
    }
    // A save profile's own folder.
    if job == Job::Play
        && !crate::support::profiles::is_default_name(&c.save_profile)
        && let Some(title) =
            crate::support::profiles::resolve_title_data_dir(&data, Some(Path::new(&c.exe)))
    {
        let saves = crate::support::profiles::saves_dir_for(&title, &c.save_profile);
        put("LARP_SAVES_DIR", saves.to_string_lossy().into_owned());
    }
    Ok(env)
}

/// Resolves the title's data folder (`<data_dir>/<TitleId:08X>`) and lists all
/// save profiles (with `"Default"` always first, backed by legacy `saves/`).
pub(super) fn load_save_profiles(
    exe: &str,
) -> (Option<PathBuf>, Vec<crate::support::profiles::ProfileInfo>) {
    let Ok(data_dir) = data_dir() else {
        return (None, Vec::new());
    };
    let game_exe = (!exe.trim().is_empty()).then(|| Path::new(exe.trim()));
    let title_dir = crate::support::profiles::resolve_title_data_dir(&data_dir, game_exe);
    let profiles = match &title_dir {
        Some(dir) => crate::support::profiles::list(dir),
        None => vec![crate::support::profiles::ProfileInfo {
            name: crate::support::profiles::DEFAULT_NAME.to_owned(),
            gamertag: crate::support::profiles::DEFAULT_GAMERTAG.to_owned(),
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
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"'))
    {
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

    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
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

/// `run <game> --execute` of this program, with what is chosen.
fn play_command(
    c: &Choices,
    game: &Path,
    env: &BTreeMap<String, (String, String)>,
    here: &Path,
) -> Result<Command> {
    let mut cmd = Command::new(larp());
    cmd.args(Job::Play.arguments()).arg(game).arg("--execute");
    cmd.args(c.run_arguments());
    cmd.env_clear();
    for (k, v) in env.values() {
        cmd.env(k, v);
    }
    if !here.as_os_str().is_empty() {
        cmd.current_dir(here);
    }
    Ok(cmd)
}

/// Does `jobs` one after the other, up to the first that fails.
fn start(window: HWND, jobs: Vec<Job>, c: Choices) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    CANCELLED.store(false, Ordering::Release);
    let target = window as usize;
    let prep_steps = jobs.iter().filter(|j| **j != Job::Play).count();
    std::thread::spawn(move || {
        let (mut code, mut last) = (0u32, Job::Play);
        let mut prep_idx = 0usize;
        let mut error = None;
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
                    error = Some(format!("{e:#}"));
                    break;
                }
            }
        }
        window::progress(target as HWND, None);
        BUSY.store(false, Ordering::Release);
        window::done(target as HWND, code, last);
        // After the launcher is back and no longer busy: shown before, it
        // held both until the box was closed (behind a hidden window, for a
        // game that would not start).
        if let Some(error) = error {
            window::say(target as HWND, &error);
        }
    });
}

/// Restarts within 20 s of their start, in a row, before the launcher stops
/// starting the game again.
const QUICK_RESTARTS: u32 = 3;

/// Whether a finished run asked to start again (`crate::support::restart::AGAIN`).
fn starts_again(code: u32) -> bool {
    code == crate::support::restart::AGAIN as u32
}

/// How many earlier outputs [`keep_previous`] keeps beside the current one.
const KEPT_OUTPUTS: usize = 5;

/// Before `path` (`launcher-output.txt`) is started anew: the output there
/// moves to `launcher-output.1.txt`, which moves to `.2`, and so on up to
/// [`KEPT_OUTPUTS`], the oldest dropped. So a run that ended in an error keeps
/// its output when the launcher starts its next job (a shader translation
/// after a switch changed, a run again). An empty output is not kept.
fn keep_previous(path: &Path) {
    if std::fs::metadata(path).map_or(true, |m| m.len() == 0) {
        return;
    }
    let numbered = |n: usize| {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("launcher-output");
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("txt");
        path.with_file_name(format!("{stem}.{n}.{ext}"))
    };
    let _ = std::fs::remove_file(numbered(KEPT_OUTPUTS));
    for n in (1..KEPT_OUTPUTS).rev() {
        let _ = std::fs::rename(numbered(n), numbered(n + 1));
    }
    let _ = std::fs::rename(path, numbered(1));
}

fn one(job: Job, step: usize, steps: usize, c: &Choices, window: HWND) -> Result<u32> {
    let game = Path::new(&c.exe);
    let dir = game
        .parent()
        .filter(|p| p.is_dir())
        .context("The game's executable was not found.")?;
    let home = home()?;
    std::fs::create_dir_all(home.join("logs"))?;
    let here = here();
    let log_path = home.join("logs").join("launcher-output.txt");
    if job == Job::Play {
        window::hide(window);
        // A run asked to start again is a new run: a new stamp (its own play
        // log) and the settings the game's menu saved meanwhile (`overlay.txt`)
        // read again, so restarting keeps neither the old log nor the old ones.
        let mut next: Option<Choices> = None;
        // Restarts that came within seconds of their start, in a row: a run
        // that asks again at once (broken settings, say) would loop for ever.
        let mut quick = 0u32;
        loop {
            let began = std::time::Instant::now();
            let c = next.as_ref().unwrap_or(c);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            let env = job_env(job, c, dir, &home, &here, stamp)?;
            let mut cmd = play_command(c, game, &env, &here)?;
            keep_previous(&log_path);
            let out = std::fs::File::create(&log_path)?;
            cmd.stdin(Stdio::null())
                .stdout(out.try_clone()?)
                .stderr(out)
                .creation_flags(CREATE_NO_WINDOW);
            let mut child = cmd
                .spawn()
                .with_context(|| format!("{} could not be started", job.name()))?;
            let code = child.wait()?.code().unwrap_or(-1) as u32;
            // The in-game menu's "Restart game" leaves this code: start again.
            if !starts_again(code) {
                return Ok(code);
            }
            quick = if began.elapsed() < std::time::Duration::from_secs(20) { quick + 1 } else { 0 };
            if quick >= QUICK_RESTARTS {
                // The window says why when it is back (`window.rs`, `DONE`).
                return Ok(RESTARTS_STOPPED_CODE);
            }
            next = Some(kept());
        }
    } else if job == Job::Warm {
        // larp's preload (`LARP_PRELOAD=1`): the game starts, every pipeline
        // the list of earlier runs names is made (and kept on disk), and it
        // leaves before any input; the next start then finds them all.
        let _ = (step, steps);
        window::hide(window);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let env = job_env(job, c, dir, &home, &here, stamp)?;
        let mut cmd = play_command(c, game, &env, &here)?;
        keep_previous(&log_path);
        let out = std::fs::File::create(&log_path)?;
        cmd.stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out)
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("{} could not be started", job.name()))?;
        Ok(child.wait()?.code().unwrap_or(-1) as u32)
    } else {
        // larp translates shaders as it goes: there is nothing else to do
        // beforehand.
        let _ = (step, steps, window);
        Ok(0)
    }
}

/// Keeps what the window shows. (What the game's menu saved meanwhile is read
/// again when a run is over, before the window can be used.)
fn keep(c: &Choices) -> Result<()> {
    let home = home()?;
    std::fs::create_dir_all(&home)?;
    std::fs::write(home.join("launcher.txt"), c.own())?;
    std::fs::write(home.join("overlay.txt"), c.menu(&read("overlay.txt")))?;
    controls::save(&c.mouse)?;
    Ok(())
}

/// Cached list of all unique hardware GPUs detected via DXGI (sorted by VRAM
/// descending, so discrete GPUs appear ahead of integrated graphics).
pub(super) fn detected_gpus() -> &'static [crate::support::adapters::AdapterInfo] {
    static GPUS: std::sync::OnceLock<Vec<crate::support::adapters::AdapterInfo>> =
        std::sync::OnceLock::new();
    GPUS.get_or_init(crate::support::adapters::probe_all_adapters)
}

/// Cached preferred hardware GPU adapter probed via DXGI (used for auto-enabling
/// NVIDIA compatibility mode and displaying the AMD/NVIDIA badge in the launcher).
pub(super) fn detected_gpu() -> Option<&'static crate::support::adapters::AdapterInfo> {
    static GPU: std::sync::OnceLock<Option<crate::support::adapters::AdapterInfo>> =
        std::sync::OnceLock::new();
    GPU.get_or_init(crate::support::adapters::probe_preferred_adapter)
        .as_ref()
}

/// Resolves the active GPU adapter from a saved/selected adapter name (or
/// `VICTORY_D3D12_ADAPTER`), falling back to `detected_gpu()`.
pub(super) fn selected_gpu(adapter: &str) -> Option<crate::support::adapters::AdapterInfo> {
    let want = adapter.trim();
    if !want.is_empty() {
        let gpus = detected_gpus();
        if let Some(found) = gpus.iter().find(|g| g.name.eq_ignore_ascii_case(want)) {
            return Some(found.clone());
        }
        let lower = want.to_ascii_lowercase();
        if let Some(found) = gpus
            .iter()
            .find(|g| g.name.to_ascii_lowercase().contains(&lower))
        {
            return Some(found.clone());
        }
    }
    detected_gpu()
        .cloned()
        .or_else(|| detected_gpus().first().cloned())
}

/// larp's `settings.ini` (the newest under the data folder's title folders),
/// if it was written after the launcher's own file.
fn newer_game_settings() -> Option<String> {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let ours = modified(&home().ok()?.join("launcher.txt"));
    let newest = std::fs::read_dir(data_dir().ok()?)
        .ok()?
        .flatten()
        .map(|e| e.path().join("settings.ini"))
        .filter_map(|p| modified(&p).map(|t| (t, p)))
        .max_by_key(|(t, _)| *t)?;
    if ours.is_some_and(|o| o >= newest.0) {
        return None;
    }
    std::fs::read_to_string(newest.1).ok()
}

/// What was kept; the game next to us where none was chosen or it is gone.
fn kept() -> Choices {
    let own = read("launcher.txt");
    // larp makes its device on the system's default GPU and takes no choice of
    // one: an adapter picked in earlier launchers (and its vendor's defaults)
    // never reached the game, so it is dropped.
    let active_gpu = selected_gpu("");
    let vendor = active_gpu.as_ref().map(|g| g.vendor);
    let mut c = Choices::read_for(&own, &read("overlay.txt"), vendor);
    c.adapter.clear();
    c.mouse = controls::load();
    i18n::set_chinese(c.chinese);
    // What the game's menus (F1, F10) changed since the launcher last kept its
    // choices: larp's settings.ini, when newer than launcher.txt.
    c.settle_then_take(&own, newer_game_settings().as_deref());
    let beside = here().join(TITLE);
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
    let Some(instance) = acquire_single_instance(SINGLE_INSTANCE_MUTEX) else {
        focus_existing_launcher();
        return Ok(());
    };
    // What an update replaced, if one did at the last start.
    update::clean_up();
    // The very first start (no launcher settings yet): the setup wizard first.
    if first_start(home().ok().as_deref()) {
        return if start_from_setup(instance)? { window::run() } else { Ok(()) };
    }
    // A release build: a newer release offered (a build of the source is not asked).
    if update::current() != "dev"
        && let Ok(release) = update::latest(4)
        && release.is_other()
        && ask_update(&release)
        && setup::run_update(release)
    {
        return Ok(());
    }
    window::run()
}

/// Whether this is the very first start: no launcher settings yet in `home`.
fn first_start(home: Option<&Path>) -> bool {
    home.is_some_and(|h| !h.join("launcher.txt").exists())
}

/// Asks whether to update to `release` now.
fn ask_update(release: &update::Release) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONINFORMATION, MB_YESNO, MessageBoxW};
    let text = if i18n::chinese() {
        format!("ReVictory {} 已发布（当前 {}）。\n\n现在更新吗？只替换程序本身，存档和设置都会保留。", release.tag, update::current())
    } else {
        format!("ReVictory {} is out (this is {}).\n\nUpdate now? Only the program is replaced; saves and settings stay.", release.tag, update::current())
    };
    // SAFETY: NUL-terminated strings; no owner window yet.
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(&text).as_ptr(), wide("ReVictory-RDNA3").as_ptr(), MB_YESNO | MB_ICONINFORMATION) == IDYES }
}

/// `ReVictory-RDNA3.exe setup`: the setup wizard, then the launcher if it
/// was asked for.
pub(crate) fn run_setup() -> Result<()> {
    let Some(instance) = acquire_single_instance(SINGLE_INSTANCE_MUTEX) else {
        focus_existing_launcher();
        return Ok(());
    };
    if start_from_setup(instance)? { window::run() } else { Ok(()) }
}

/// Runs the setup wizard. Returns whether this program's launcher is to be
/// shown now; the copy installed elsewhere is started instead (this one's
/// single-instance hold let go first).
fn start_from_setup(instance: SingleInstanceGuard) -> Result<bool> {
    match setup::run() {
        // Closed without installing: the launcher, as before the wizard (the
        // program where it is; its settings are kept when it is closed).
        setup::Outcome::Closed => Ok(true),
        setup::Outcome::Restarted => Ok(false),
        setup::Outcome::Start(exe) => {
            let me = std::fs::canonicalize(larp()).ok();
            if std::fs::canonicalize(&exe).ok() == me {
                return Ok(true);
            }
            drop(instance);
            Command::new(&exe)
                .current_dir(exe.parent().unwrap_or(Path::new(".")))
                .spawn()
                .with_context(|| format!("{} could not be started", exe.display()))?;
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wizard_only_at_the_very_first_start() {
        let dir = std::env::temp_dir().join(format!("rv-first-start-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(first_start(Some(&dir)));
        std::fs::write(dir.join("launcher.txt"), "exe=x\n").unwrap();
        assert!(!first_start(Some(&dir)));
        assert!(!first_start(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_own_fidelityfx_folder_only_with_fsr_4() {
        let mut c = Choices { fsr4: false, dlss: false, nvidia: false, ..Choices::default() };
        assert!(!own_fsr_wanted(&c));
        c.fsr4 = true;
        assert!(own_fsr_wanted(&c));
        (c.nvidia, c.dlss) = (true, true);
        assert!(!own_fsr_wanted(&c));
    }

    #[test]
    fn only_the_restart_code_starts_the_game_again() {
        assert!(starts_again(crate::support::restart::AGAIN as u32));
        assert!(!starts_again(0));
        assert!(!starts_again(u32::MAX));
    }

    #[test]
    fn quotes_windows_arguments_and_builds_env_block() {
        assert_eq!(quote_arg("warm"), "warm");
        assert_eq!(quote_arg("--used"), "--used");
        assert_eq!(
            quote_arg(r"C:\My Games\victory.exe"),
            r#""C:\My Games\victory.exe""#
        );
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
            env.insert(
                name.to_uppercase(),
                (name, v.to_string_lossy().into_owned()),
            );
        }
        let comspec =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let code = run_in_new_console(
            Path::new(&comspec),
            &["/c", "exit", "0"],
            &env,
            Path::new(""),
        )
        .expect("CreateProcessW with CREATE_NEW_CONSOLE should not fail with os error 50");
        assert_eq!(code, 0);
    }

    #[test]
    fn single_instance_mutex_blocks_second_holder_and_releases_on_drop() {
        let name = format!("Local\\ReVIctoryLauncherTest_{}", std::process::id());
        let first = acquire_single_instance(&name);
        assert!(first.is_some(), "first acquisition should succeed");
        assert!(
            acquire_single_instance(&name).is_none(),
            "second acquisition while held must fail"
        );
        drop(first);
        assert!(
            acquire_single_instance(&name).is_some(),
            "acquisition should succeed after drop"
        );
    }
}
