//! Privileged/desktop actions, safe cache clearing, D3D12 Agility SDK download & verification,
//! and process launching for `larp-launcher`.
//!
//! Copyright (C) 2026 Larp contributors (GPL-3.0-or-later).
//! NuGet Microsoft.Direct3D.D3D12 fetch + Authenticode verification workflow
//! inspired by Foxhound (`readmet3xt-lab/foxhound`, GPL-3.0-or-later).

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Child, Command};

use anyhow::{Context, Result, bail};

use crate::config::{BudgetSelection, ConsoleSelection};
use crate::detect::{GpuInfo, recommend_profile};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const AGILITY_VERSION: &str = "1.620.2";
const AGILITY_URL: &str = "https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12/1.620.2/microsoft.direct3d.d3d12.1.620.2.nupkg";
const CACHE_SUBDIRS: [&str; 3] = ["shaders", "images", "dstorage"];
const PIPELINES_SUBDIR: &str = "pipelines";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheUsage {
    pub clearable_bytes: u64,
    pub pipelines_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

const NVIDIA_DLSS_FILES: [(&str, &str, u64); 2] = [
    (
        "nvngx_dlss.dll",
        "https://raw.githubusercontent.com/NVIDIA/DLSS/main/lib/Windows_x86_64/rel/nvngx_dlss.dll",
        58_962_000,
    ),
    (
        "nvngx_dlssg.dll",
        "https://raw.githubusercontent.com/NVIDIA/DLSS/main/lib/Windows_x86_64/rel/nvngx_dlssg.dll",
        7_510_000,
    ),
];

const AMD_FSR_FILES: [(&str, &str, u64); 3] = [
    (
        "amd_fidelityfx_loader_dx12.dll",
        "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/main/Kits/FidelityFX/signedbin/amd_fidelityfx_loader_dx12.dll",
        42_000,
    ),
    (
        "amd_fidelityfx_upscaler_dx12.dll",
        "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/main/Kits/FidelityFX/signedbin/amd_fidelityfx_upscaler_dx12.dll",
        57_660_000,
    ),
    (
        "amd_fidelityfx_framegeneration_dx12.dll",
        "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/main/Kits/FidelityFX/signedbin/amd_fidelityfx_framegeneration_dx12.dll",
        29_670_000,
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationOutcome {
    Success,
    Cancelled,
}

/// Opens the native Windows folder picker (`IFileOpenDialog`).
pub fn pick_folder(initial: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::PCWSTR;

    unsafe {
        let co_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let initialized = co_hr.is_ok();

        let result = (|| -> Option<PathBuf> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            let opts = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM)
                .ok()?;

            if let Some(dir) = initial.filter(|d| d.is_dir()) {
                let wide = to_wide(dir.as_os_str());
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None) {
                    let _ = dialog.SetFolder(&item);
                }
            }

            if dialog.Show(None).is_err() {
                return None;
            }
            let item = dialog.GetResult().ok()?;
            let raw_path = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = PathBuf::from(raw_path.to_string().ok()?);
            CoTaskMemFree(Some(raw_path.0.cast()));
            Some(path)
        })();

        if initialized {
            CoUninitialize();
        }
        result
    }
}

pub fn open_folder(path: &Path) -> Result<()> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{PCWSTR, w};

    if !path.exists() {
        fs::create_dir_all(path).with_context(|| format!("creating {}", path.display()))?;
    }
    let wide = to_wide(path.as_os_str());
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        bail!("failed to open folder {}", path.display());
    }
    Ok(())
}

/// Counts byte sizes of the clearable derived cache subfolders
/// (`shaders`, `images`, `dstorage`) and the preserved `pipelines` folder
/// separately, without following symlinks or junctions.
pub fn measure_cache_usage(cache_dir: &Path) -> CacheUsage {
    let mut clearable_bytes = 0u64;
    for sub in CACHE_SUBDIRS {
        clearable_bytes = clearable_bytes.saturating_add(dir_size_recursive(&cache_dir.join(sub)));
    }
    let pipelines_bytes = dir_size_recursive(&cache_dir.join(PIPELINES_SUBDIR));
    CacheUsage { clearable_bytes, pipelines_bytes }
}

/// Counts total byte size of the clearable derived cache subfolders (`shaders`, `images`, `dstorage`).
#[allow(dead_code)]
pub fn measure_cache_bytes(cache_dir: &Path) -> u64 {
    measure_cache_usage(cache_dir).clearable_bytes
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn dir_size_recursive(dir: &Path) -> u64 {
    let Ok(root_meta) = fs::symlink_metadata(dir) else {
        return 0;
    };
    if is_reparse_or_symlink(&root_meta) || !root_meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_or_symlink(&meta) {
            continue;
        }
        if meta.is_dir() {
            total = total.saturating_add(dir_size_recursive(&path));
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

fn format_prefix(prefix: Prefix<'_>) -> String {
    match prefix {
        Prefix::VerbatimDisk(d) | Prefix::Disk(d) => {
            format!("disk:{}", (d as char).to_ascii_lowercase())
        }
        Prefix::VerbatimUNC(srv, share) | Prefix::UNC(srv, share) => {
            format!(
                "unc:{}:{}",
                srv.to_string_lossy().to_lowercase(),
                share.to_string_lossy().to_lowercase()
            )
        }
        Prefix::Verbatim(s) => format!("verbatim:{}", s.to_string_lossy().to_lowercase()),
        Prefix::DeviceNS(s) => format!("dev:{}", s.to_string_lossy().to_lowercase()),
    }
}

fn push_components_into(parts: &mut Vec<String>, path: &Path, min_len: usize) -> Result<()> {
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                if parts.is_empty() {
                    parts.push(format_prefix(p.kind()));
                }
            }
            Component::RootDir => {
                if parts.is_empty() {
                    parts.push("/".to_owned());
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.len() <= min_len {
                    bail!("path escapes its root: {}", path.display());
                }
                parts.pop();
            }
            Component::Normal(seg) => {
                let s = seg.to_string_lossy().to_lowercase();
                #[cfg(windows)]
                let s = s.trim_end_matches(['.', ' ']).to_owned();
                parts.push(s);
            }
        }
    }
    Ok(())
}

fn normalize_path_components(path: &Path) -> Result<Vec<String>> {
    if path.as_os_str().is_empty() {
        bail!("path is empty");
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("reading current working directory")?
            .join(path)
    };
    let mut parts = Vec::new();
    push_components_into(&mut parts, &abs, 1)?;
    if parts.is_empty() {
        bail!("path has no components: {}", path.display());
    }
    Ok(parts)
}

fn resolve_path_components(path: &Path, label: &str) -> Result<Vec<String>> {
    if path.as_os_str().is_empty() {
        bail!("{label} path is empty");
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .with_context(|| format!("resolving {label}"))?
            .join(path)
    };

    let mut cur = abs.clone();
    let mut tail: Vec<PathBuf> = Vec::new();
    loop {
        match fs::symlink_metadata(&cur) {
            Ok(_) => {
                let canon = fs::canonicalize(&cur).with_context(|| {
                    format!("refusing to clear cache: {label} contains an unresolvable or broken link/junction ({})", cur.display())
                })?;
                let mut parts = Vec::new();
                push_components_into(&mut parts, &canon, 1)?;
                let anchor_len = parts.len().min(1);
                for seg in tail.into_iter().rev() {
                    push_components_into(&mut parts, &seg, anchor_len)?;
                }
                return Ok(parts);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let Some(name) = cur.file_name() else {
                    break;
                };
                tail.push(PathBuf::from(name));
                let Some(parent) = cur.parent() else {
                    break;
                };
                cur = parent.to_path_buf();
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("refusing to clear cache: failed to inspect {label} ({})", cur.display())
                });
            }
        }
    }

    normalize_path_components(&abs)
}

fn paths_overlap(a: &[String], b: &[String]) -> bool {
    !a.is_empty() && !b.is_empty() && (a.starts_with(b) || b.starts_with(a))
}

fn ensure_no_reparse_in_tree(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir)
        .with_context(|| format!("inspecting {}", dir.display()))?;
    if is_reparse_or_symlink(&meta) {
        bail!("refusing to traverse or remove link/junction {}", dir.display());
    }
    if !meta.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(dir)
        .with_context(|| format!("reading directory {}", dir.display()))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("reading entry in {}", dir.display()))?;
        let child = entry.path();
        let child_meta = fs::symlink_metadata(&child)
            .with_context(|| format!("inspecting {}", child.display()))?;
        if is_reparse_or_symlink(&child_meta) {
            bail!("refusing to remove cache folder containing link/junction {}", child.display());
        }
        if child_meta.is_dir() {
            ensure_no_reparse_in_tree(&child)?;
        }
    }
    Ok(())
}

/// Safely removes only `shaders`, `images`, and `dstorage` under `cache_dir`.
/// Validates every deletion target against `data_dir` and `game_dir` (and rejects
/// symlinks/junctions or ambiguous links) before deleting anything.
pub fn clear_cache(cache_dir: &Path, data_dir: &Path, game_dir: Option<&Path>) -> Result<u64> {
    if cache_dir.as_os_str().is_empty() || cache_dir.parent().is_none() {
        bail!("refusing to clear an empty or root directory");
    }

    let cache_lex = normalize_path_components(cache_dir)?;
    let cache_res = resolve_path_components(cache_dir, "cache folder")?;
    if cache_lex.len() <= 1 || cache_res.len() <= 1 {
        bail!("refusing to clear a root directory");
    }

    let mut protected: Vec<(&str, Vec<String>, Vec<String>)> = vec![(
        "save/data folder",
        normalize_path_components(data_dir)?,
        resolve_path_components(data_dir, "save/data folder")?,
    )];
    if let Some(game) = game_dir {
        protected.push((
            "game folder",
            normalize_path_components(game)?,
            resolve_path_components(game, "game folder")?,
        ));
    }

    // Refuse if `cache_dir` itself equals or is inside a protected tree.
    for (label, prot_lex, prot_res) in &protected {
        if cache_lex.starts_with(prot_lex) || cache_res.starts_with(prot_res) {
            bail!("cache folder cannot be equal to or inside the {label}");
        }
    }

    // Phase 1: Validate every candidate target completely before removing anything.
    let mut targets: Vec<PathBuf> = Vec::new();
    for sub in CACHE_SUBDIRS {
        let target = cache_dir.join(sub);
        let meta = match fs::symlink_metadata(&target) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("inspecting {}", target.display()));
            }
        };
        if is_reparse_or_symlink(&meta) {
            bail!("refusing to remove cache link/junction {}", target.display());
        }
        if !meta.is_dir() {
            continue;
        }

        ensure_no_reparse_in_tree(&target)?;

        let target_lex = normalize_path_components(&target)?;
        let target_res = resolve_path_components(&target, &format!("cache target {sub}"))?;
        for (label, prot_lex, prot_res) in &protected {
            if paths_overlap(&target_lex, prot_lex) || paths_overlap(&target_res, prot_res) {
                bail!(
                    "refusing to clear cache: target {} overlaps protected {label}",
                    target.display()
                );
            }
        }

        targets.push(target);
    }

    // Phase 2: All targets passed validation; remove recursively without following links.
    let mut freed = 0u64;
    for target in &targets {
        freed = freed.saturating_add(remove_dir_no_follow(target)?);
    }
    Ok(freed)
}

fn remove_dir_no_follow(dir: &Path) -> Result<u64> {
    let meta = fs::symlink_metadata(dir)
        .with_context(|| format!("inspecting {}", dir.display()))?;
    if is_reparse_or_symlink(&meta) {
        bail!("refusing to remove link/junction {}", dir.display());
    }
    let mut freed = 0u64;
    for entry in fs::read_dir(dir).with_context(|| format!("reading directory {}", dir.display()))? {
        let entry = entry.with_context(|| format!("reading entry in {}", dir.display()))?;
        let path = entry.path();
        let child_meta = fs::symlink_metadata(&path)
            .with_context(|| format!("inspecting {}", path.display()))?;
        if is_reparse_or_symlink(&child_meta) {
            bail!("refusing to traverse or remove link/junction {}", path.display());
        }
        if child_meta.is_dir() {
            freed = freed.saturating_add(remove_dir_no_follow(&path)?);
        } else {
            freed = freed.saturating_add(child_meta.len());
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    fs::remove_dir(dir).with_context(|| format!("removing {}", dir.display()))?;
    Ok(freed)
}

pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * MIB;
    if (bytes as f64) >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB)
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvProfileAction {
    SetMb(u32),
    Remove,
}

/// Runs `larp.exe nv-profile --mb <mb>` or `nv-profile --remove` with UAC elevation (`runas`).
pub fn run_nv_profile_elevated(larp_exe: &Path, action: NvProfileAction) -> Result<ElevationOutcome> {
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{PCWSTR, w};

    let exe_w = to_wide(larp_exe.as_os_str());
    let params = match action {
        NvProfileAction::SetMb(1024 | 2048) => {
            let NvProfileAction::SetMb(mb) = action else { unreachable!() };
            format!("nv-profile --mb {mb}")
        }
        NvProfileAction::SetMb(other) => bail!("unsupported NVIDIA shader heap size: {other} MiB"),
        NvProfileAction::Remove => "nv-profile --remove".to_owned(),
    };
    let params_w: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
    let dir_w = larp_exe.parent().map(|d| to_wide(d.as_os_str()));

    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: Default::default(),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        lpDirectory: dir_w
            .as_ref()
            .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        nShow: SW_HIDE.0,
        hInstApp: Default::default(),
        lpIDList: std::ptr::null_mut(),
        lpClass: PCWSTR::null(),
        hkeyClass: Default::default(),
        dwHotKey: 0,
        Anonymous: unsafe { std::mem::zeroed() },
        hProcess: Default::default(),
    };

    let ok = unsafe { ShellExecuteExW(&mut info) };
    if let Err(err) = ok {
        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED || err.code() == ERROR_CANCELLED.to_hresult() {
            return Ok(ElevationOutcome::Cancelled);
        }
        return Err(err).context("ShellExecuteExW runas failed");
    }

    if !info.hProcess.is_invalid() {
        let wait = unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
        let mut exit_code = 1u32;
        if wait == WAIT_OBJECT_0 {
            let _ = unsafe { GetExitCodeProcess(info.hProcess, &mut exit_code) };
        }
        let _ = unsafe { CloseHandle(info.hProcess) };
        if exit_code != 0 {
            bail!("elevated `larp {params}` exited with code {exit_code}");
        }
    }
    Ok(ElevationOutcome::Success)
}

/// Downloads Microsoft.Direct3D.D3D12 1.620.2 from NuGet, verifies Microsoft Authenticode
/// signatures on `D3D12Core.dll` and `d3d12SDKLayers.dll`, and installs them into `<root>\D3D12\`.
pub fn install_agility_sdk(
    runtime_root: &Path,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<()> {
    let nupkg = download_url_with_progress(AGILITY_URL, &mut on_progress)?;
    let entries = extract_zip_entries(
        &nupkg,
        &[
            "build/native/bin/x64/d3d12core.dll",
            "build/native/bin/x64/d3d12sdklayers.dll",
        ],
    )?;

    let core_bytes = entries
        .get("build/native/bin/x64/d3d12core.dll")
        .context("D3D12Core.dll missing inside NuGet package")?;
    let layers_bytes = entries
        .get("build/native/bin/x64/d3d12sdklayers.dll")
        .context("d3d12SDKLayers.dll missing inside NuGet package")?;

    let files = [
        ("D3D12Core.dll", core_bytes.as_slice()),
        ("d3d12SDKLayers.dll", layers_bytes.as_slice()),
    ];
    stage_verify_and_install(
        runtime_root,
        "D3D12",
        &files,
        &["Microsoft Corporation"],
    )
}

/// Downloads official NVIDIA DLSS & Frame Generation DLLs from `NVIDIA/DLSS` on GitHub,
/// verifies NVIDIA Authenticode signatures, and installs them into `<root>\dlss\`.
pub fn install_nvidia_dlss(
    runtime_root: &Path,
    on_progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf> {
    download_signed_bundle(
        runtime_root,
        "dlss",
        &NVIDIA_DLSS_FILES,
        &["NVIDIA Corporation"],
        on_progress,
    )?;
    Ok(runtime_root.join("dlss"))
}

/// Downloads official AMD FidelityFX SDK DX12 DLLs from `GPUOpen-LibrariesAndSDKs/FidelityFX-SDK`,
/// verifies AMD Authenticode signatures, and installs them into `<root>\fsr\`.
pub fn install_amd_fsr(
    runtime_root: &Path,
    on_progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf> {
    download_signed_bundle(
        runtime_root,
        "fsr",
        &AMD_FSR_FILES,
        &["Advanced Micro Devices"],
        on_progress,
    )?;
    Ok(runtime_root.join("fsr"))
}

fn download_signed_bundle(
    runtime_root: &Path,
    folder_name: &str,
    specs: &[(&str, &str, u64)],
    expected_signers: &[&str],
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<()> {
    let mut est_totals: Vec<u64> = specs.iter().map(|(_, _, est)| *est).collect();
    let mut completed_bytes = 0u64;
    let mut downloaded: Vec<(&str, Vec<u8>)> = Vec::with_capacity(specs.len());

    for (idx, &(file_name, url, _)) in specs.iter().enumerate() {
        let bytes = download_url_with_progress(url, &mut |p| {
            if let Some(real_total) = p.total_bytes {
                est_totals[idx] = real_total;
            }
            let overall_total: u64 = est_totals.iter().sum();
            on_progress(DownloadProgress {
                downloaded_bytes: completed_bytes.saturating_add(p.downloaded_bytes),
                total_bytes: Some(overall_total),
            });
        })
        .with_context(|| format!("downloading {file_name}"))?;

        est_totals[idx] = bytes.len() as u64;
        completed_bytes = completed_bytes.saturating_add(bytes.len() as u64);
        downloaded.push((file_name, bytes));
    }

    let refs: Vec<(&str, &[u8])> = downloaded
        .iter()
        .map(|(name, buf)| (*name, buf.as_slice()))
        .collect();
    stage_verify_and_install(runtime_root, folder_name, &refs, expected_signers)
}

fn stage_verify_and_install(
    runtime_root: &Path,
    folder_name: &str,
    files: &[(&str, &[u8])],
    expected_signers: &[&str],
) -> Result<()> {
    let staging = runtime_root.join(format!("{folder_name}.staging.{}", std::process::id()));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging).with_context(|| format!("creating {}", staging.display()))?;

    let verify_result = (|| -> Result<()> {
        let mut staged_paths = Vec::with_capacity(files.len());
        for &(name, bytes) in files {
            let p = staging.join(name);
            fs::write(&p, bytes).with_context(|| format!("writing {}", p.display()))?;
            verify_authenticode_signer(&p, expected_signers)?;
            staged_paths.push((name, p));
        }

        let final_dir = runtime_root.join(folder_name);
        fs::create_dir_all(&final_dir)
            .with_context(|| format!("creating {}", final_dir.display()))?;
        for (name, src) in staged_paths {
            copy_atomic(&src, &final_dir.join(name))?;
        }
        Ok(())
    })();

    let _ = fs::remove_dir_all(&staging);
    verify_result
}

fn copy_atomic(src: &Path, dst: &Path) -> Result<()> {
    let part = dst.with_extension("dll.part");
    fs::copy(src, &part).with_context(|| format!("copying {}", dst.display()))?;
    fs::rename(&part, dst).with_context(|| format!("renaming {}", dst.display()))?;
    Ok(())
}

pub fn parse_https_url(url: &str) -> Result<(&str, &str)> {
    let rest = url
        .strip_prefix("https://")
        .context("only HTTPS URLs are allowed")?;
    let (host, _) = rest.split_once('/').context("URL missing path component")?;
    if host.is_empty() {
        bail!("URL host is empty");
    }
    Ok((host, rest[host.len()..].trim()))
}

fn download_url_with_progress(
    url: &str,
    on_progress: &mut dyn FnMut(DownloadProgress),
) -> Result<Vec<u8>> {
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
    };

    let (host, path) = parse_https_url(url)?;
    let first = download_winhttp(host, path, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, on_progress);
    match first {
        Ok(bytes) => Ok(bytes),
        Err(first_err) => {
            download_winhttp(host, path, WINHTTP_ACCESS_TYPE_NO_PROXY, on_progress).with_context(
                || format!("automatic proxy failed ({first_err:#}); direct fallback failed"),
            )
        }
    }
}

fn download_winhttp(
    host: &str,
    path: &str,
    access: windows::Win32::Networking::WinHttp::WINHTTP_ACCESS_TYPE,
    on_progress: &mut dyn FnMut(DownloadProgress),
) -> Result<Vec<u8>> {
    use std::time::{Duration, Instant};
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
        WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    };
    use windows::core::{PCWSTR, w};

    struct HandleGuard(*mut core::ffi::c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    let agent: Vec<u16> = format!("larp-launcher/{AGILITY_VERSION}\0")
        .encode_utf16()
        .collect();
    let host_w: Vec<u16> = host.encode_utf16().chain(std::iter::once(0)).collect();
    let path_w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let session = HandleGuard(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            access,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            bail!("WinHttpOpen failed");
        }

        let conn = HandleGuard(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), 443, 0));
        if conn.0.is_null() {
            bail!("WinHttpConnect({host}) failed");
        }

        let req = HandleGuard(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            bail!("WinHttpOpenRequest failed");
        }

        let _ = WinHttpSetOption(
            Some(req.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS.to_ne_bytes()),
        );

        WinHttpSendRequest(req.0, None, None, 0, 0, 0).context("WinHttpSendRequest failed")?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).context("WinHttpReceiveResponse failed")?;

        let status_code: u32 = query_winhttp_header_u64(req.0, WINHTTP_QUERY_STATUS_CODE)
            .context("reading HTTP status code")? as u32;
        if status_code != 200 {
            bail!("HTTP {status_code} downloading from {host}");
        }

        let total_bytes = query_winhttp_header_u64(req.0, WINHTTP_QUERY_CONTENT_LENGTH);
        on_progress(DownloadProgress {
            downloaded_bytes: 0,
            total_bytes,
        });

        let initial_cap = total_bytes
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n <= 128 * 1024 * 1024)
            .unwrap_or(1024 * 1024);
        let mut body = Vec::with_capacity(initial_cap);
        let mut last_emit = Instant::now();

        loop {
            let mut avail = 0u32;
            WinHttpQueryDataAvailable(req.0, &mut avail)
                .context("WinHttpQueryDataAvailable failed")?;
            if avail == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + avail as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(req.0, body[start..].as_mut_ptr().cast(), avail, &mut read)
                .context("WinHttpReadData failed")?;
            body.truncate(start + read as usize);
            if read == 0 {
                break;
            }
            if last_emit.elapsed() >= Duration::from_millis(75) {
                on_progress(DownloadProgress {
                    downloaded_bytes: body.len() as u64,
                    total_bytes,
                });
                last_emit = Instant::now();
            }
        }
        on_progress(DownloadProgress {
            downloaded_bytes: body.len() as u64,
            total_bytes: total_bytes.or(Some(body.len() as u64)),
        });
        Ok(body)
    }
}

unsafe fn query_winhttp_header_u64(request: *mut core::ffi::c_void, query: u32) -> Option<u64> {
    use windows::Win32::Networking::WinHttp::WinHttpQueryHeaders;
    use windows::core::PCWSTR;

    let mut buf = [0u16; 32];
    let mut byte_len = (buf.len() * size_of::<u16>()) as u32;
    unsafe {
        WinHttpQueryHeaders(
            request,
            query,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast()),
            &mut byte_len,
            std::ptr::null_mut(),
        )
        .ok()?;
    }
    let chars = (byte_len as usize) / size_of::<u16>();
    String::from_utf16_lossy(&buf[..chars]).trim().parse::<u64>().ok()
}

const CERT_E_REVOKED: i32 = 0x800B_010C_u32 as i32;
const CERT_E_REVOCATION_FAILURE: i32 = 0x800B_010E_u32 as i32;
const CRYPT_E_NO_REVOCATION_CHECK: i32 = 0x8009_2012_u32 as i32;
const CRYPT_E_REVOCATION_OFFLINE: i32 = 0x8009_2013_u32 as i32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrustOutcome {
    Trusted,
    Revoked,
    RevocationUnavailable(i32),
    Failed(i32),
}

fn classify_trust_status(status: i32) -> TrustOutcome {
    match status {
        0 => TrustOutcome::Trusted,
        CERT_E_REVOKED => TrustOutcome::Revoked,
        CERT_E_REVOCATION_FAILURE | CRYPT_E_NO_REVOCATION_CHECK | CRYPT_E_REVOCATION_OFFLINE => {
            TrustOutcome::RevocationUnavailable(status)
        }
        other => TrustOutcome::Failed(other),
    }
}

unsafe fn run_wintrust_verify(wide_path: &[u16], cache_only: bool) -> i32 {
    use windows::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
        WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
        WinVerifyTrust,
    };
    use windows::core::PCWSTR;

    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide_path.as_ptr()),
        hFile: Default::default(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let prov_flags = if cache_only {
        WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT | WTD_CACHE_ONLY_URL_RETRIEVAL
    } else {
        WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        pPolicyCallbackData: std::ptr::null_mut(),
        pSIPClientData: std::ptr::null_mut(),
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        hWVTStateData: Default::default(),
        pwszURLReference: Default::default(),
        dwProvFlags: prov_flags,
        dwUIContext: Default::default(),
        pSignatureSettings: std::ptr::null_mut(),
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let trust_status = unsafe { WinVerifyTrust(Default::default(), &mut action, (&raw mut data).cast()) };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    let _ = unsafe { WinVerifyTrust(Default::default(), &mut action, (&raw mut data).cast()) };
    trust_status
}

fn signer_matches(name: &str, expected_signers: &[&str]) -> bool {
    let trimmed = name.trim();
    expected_signers.iter().any(|&expected| {
        trimmed.len() >= expected.len() && trimmed[..expected.len()].eq_ignore_ascii_case(expected)
    })
}

fn verify_authenticode_signer(file_path: &Path, expected_signers: &[&str]) -> Result<()> {
    use windows::Win32::Security::Cryptography::{
        CERT_FIND_SUBJECT_CERT, CERT_INFO, CERT_NAME_SIMPLE_DISPLAY_TYPE,
        CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED, CERT_QUERY_FORMAT_FLAG_BINARY,
        CERT_QUERY_OBJECT_FILE, CMSG_SIGNER_INFO, CMSG_SIGNER_INFO_PARAM, CertCloseStore,
        CertFindCertificateInStore, CertFreeCertificateContext, CertGetNameStringW, CryptMsgClose,
        CryptMsgGetParam, CryptQueryObject, HCERTSTORE, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
    };

    let wide = to_wide(file_path.as_os_str());
    unsafe {
        let initial = run_wintrust_verify(&wide, false);
        match classify_trust_status(initial) {
            TrustOutcome::Trusted => {}
            TrustOutcome::Revoked => {
                bail!(
                    "Authenticode verification failed for {}: signing certificate has been revoked ({CERT_E_REVOKED:#x})",
                    file_path.display()
                );
            }
            TrustOutcome::RevocationUnavailable(_) => {
                let cached = run_wintrust_verify(&wide, true);
                match classify_trust_status(cached) {
                    TrustOutcome::Trusted => {}
                    TrustOutcome::Revoked => {
                        bail!(
                            "Authenticode verification failed for {}: signing certificate has been revoked ({CERT_E_REVOKED:#x})",
                            file_path.display()
                        );
                    }
                    TrustOutcome::RevocationUnavailable(code) => {
                        bail!(
                            "Authenticode revocation check could not complete for {} (CRL/OCSP unavailable or offline, status {code:#x})",
                            file_path.display()
                        );
                    }
                    TrustOutcome::Failed(code) => {
                        bail!(
                            "Authenticode verification failed for {} (status {code:#x})",
                            file_path.display()
                        );
                    }
                }
            }
            TrustOutcome::Failed(code) => {
                bail!(
                    "Authenticode verification failed for {} (status {code:#x})",
                    file_path.display()
                );
            }
        }

        let mut store = HCERTSTORE::default();
        let mut msg: *mut core::ffi::c_void = std::ptr::null_mut();
        CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            wide.as_ptr().cast(),
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            None,
            None,
            None,
            Some(&mut store),
            Some(&mut msg),
            None,
        )
        .with_context(|| format!("reading embedded certificate of {}", file_path.display()))?;

        let check: Result<()> = (|| {
            let mut signer_len = 0u32;
            CryptMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, None, &mut signer_len)
                .with_context(|| format!("querying signer info size of {}", file_path.display()))?;
            let mut signer_buf = vec![0u8; signer_len as usize];
            CryptMsgGetParam(
                msg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                Some(signer_buf.as_mut_ptr().cast()),
                &mut signer_len,
            )
            .with_context(|| format!("reading signer info of {}", file_path.display()))?;
            if (signer_len as usize) < std::mem::size_of::<CMSG_SIGNER_INFO>() {
                bail!("truncated signer info for {}", file_path.display());
            }

            let signer_info = &*(signer_buf.as_ptr().cast::<CMSG_SIGNER_INFO>());
            let cert_info = CERT_INFO {
                Issuer: signer_info.Issuer,
                SerialNumber: signer_info.SerialNumber,
                ..Default::default()
            };
            let leaf = CertFindCertificateInStore(
                store,
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                0,
                CERT_FIND_SUBJECT_CERT,
                Some((&raw const cert_info).cast()),
                None,
            );
            if leaf.is_null() {
                bail!("leaf signing certificate not found in {}", file_path.display());
            }

            let mut name_buf = [0u16; 256];
            let written = CertGetNameStringW(
                leaf,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                None,
                Some(&mut name_buf),
            );
            let _ = CertFreeCertificateContext(Some(leaf));

            let matched_signer = written > 1 && {
                let name = String::from_utf16_lossy(&name_buf[..(written as usize - 1)]);
                signer_matches(&name, expected_signers)
            };
            if !matched_signer {
                bail!(
                    "{} is not signed by any expected publisher ({})",
                    file_path.display(),
                    expected_signers.join(", ")
                );
            }
            Ok(())
        })();

        let _ = CertCloseStore(Some(store), 0);
        if !msg.is_null() {
            let _ = CryptMsgClose(Some(msg));
        }
        check
    }
}

const MAX_ZIP_ENTRY_BYTES: usize = 256 * 1024 * 1024;

/// Minimal pure-Rust ZIP extractor supporting Store (method 0) and Deflate (method 8 via `zlib-rs`)
/// for `.nupkg` archives. Paths in `wanted` are matched case-insensitively with `/` separators.
pub fn extract_zip_entries(zip_bytes: &[u8], wanted: &[&str]) -> Result<HashMap<String, Vec<u8>>> {
    let eocd_pos = find_eocd(zip_bytes).context("invalid ZIP archive (EOCD not found)")?;
    let total_entries = read_u16_le(zip_bytes, eocd_pos + 10)? as usize;
    let cd_offset = read_u32_le(zip_bytes, eocd_pos + 16)? as usize;

    let mut result = HashMap::new();
    let mut cursor = cd_offset;
    for _ in 0..total_entries {
        if read_u32_le(zip_bytes, cursor)? != 0x0201_4B50 {
            bail!("corrupt ZIP central directory entry");
        }
        let method = read_u16_le(zip_bytes, cursor + 10)?;
        let expected_crc = read_u32_le(zip_bytes, cursor + 16)?;
        let comp_size = read_u32_le(zip_bytes, cursor + 20)? as usize;
        let uncomp_size = read_u32_le(zip_bytes, cursor + 24)? as usize;
        let name_len = read_u16_le(zip_bytes, cursor + 28)? as usize;
        let extra_len = read_u16_le(zip_bytes, cursor + 30)? as usize;
        let comment_len = read_u16_le(zip_bytes, cursor + 32)? as usize;
        let local_offset = read_u32_le(zip_bytes, cursor + 42)? as usize;

        let name_start = cursor + 46;
        let name_bytes = zip_bytes
            .get(name_start..name_start + name_len)
            .context("truncated ZIP entry name")?;
        let norm_name = String::from_utf8_lossy(name_bytes)
            .replace('\\', "/")
            .to_ascii_lowercase();

        cursor = name_start + name_len + extra_len + comment_len;

        if !wanted.iter().any(|w| w.eq_ignore_ascii_case(&norm_name)) {
            continue;
        }

        if read_u32_le(zip_bytes, local_offset)? != 0x0403_4B50 {
            bail!("corrupt ZIP local file header for {norm_name}");
        }
        let l_name_len = read_u16_le(zip_bytes, local_offset + 26)? as usize;
        let l_extra_len = read_u16_le(zip_bytes, local_offset + 28)? as usize;
        let data_start = local_offset + 30 + l_name_len + l_extra_len;
        let comp_slice = zip_bytes
            .get(data_start..data_start + comp_size)
            .context("truncated ZIP entry data")?;

        if uncomp_size > MAX_ZIP_ENTRY_BYTES {
            bail!("ZIP entry {norm_name} exceeds maximum allowed size ({uncomp_size} > {MAX_ZIP_ENTRY_BYTES})");
        }
        let data = match method {
            0 => comp_slice.to_vec(),
            8 => inflate_raw(comp_slice, uncomp_size)
                .with_context(|| format!("decompressing {norm_name}"))?,
            other => bail!("unsupported ZIP compression method {other} for {norm_name}"),
        };
        if data.len() != uncomp_size {
            bail!("size mismatch extracting {norm_name}");
        }
        if crc32(&data) != expected_crc {
            bail!("CRC32 mismatch extracting {norm_name}");
        }
        result.insert(norm_name, data);
    }

    Ok(result)
}

fn find_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let min_pos = bytes.len().saturating_sub(22 + 65535);
    (min_pos..=bytes.len() - 22)
        .rev()
        .find(|&i| bytes[i..i + 4] == 0x0605_4B50u32.to_le_bytes())
}

fn read_u16_le(bytes: &[u8], at: usize) -> Result<u16> {
    let slice = bytes.get(at..at + 2).context("unexpected EOF reading u16")?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], at: usize) -> Result<u32> {
    let slice = bytes.get(at..at + 4).context("unexpected EOF reading u32")?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn inflate_raw(packed: &[u8], expected_len: usize) -> Result<Vec<u8>> {
    if expected_len > MAX_ZIP_ENTRY_BYTES {
        bail!("ZIP entry exceeds maximum allowed size ({expected_len} > {MAX_ZIP_ENTRY_BYTES})");
    }
    let mut state = zlib_rs::Inflate::new(false, 15);
    let mut out = Vec::with_capacity(expected_len.min(64 * 1024));
    let mut chunk = vec![0u8; 64 * 1024];
    let mut in_pos = 0usize;
    loop {
        let prev_out = state.total_out() as usize;
        let status = state
            .decompress(
                &packed[in_pos..],
                &mut chunk,
                zlib_rs::InflateFlush::NoFlush,
            )
            .map_err(|e| anyhow::anyhow!("zlib inflate error: {e:?}"))?;
        let next_in = state.total_in() as usize;
        let next_out = state.total_out() as usize;
        let produced = next_out.saturating_sub(prev_out);
        if next_out > expected_len {
            bail!("ZIP entry decompressed output exceeds declared size ({next_out} > {expected_len})");
        }
        out.extend_from_slice(&chunk[..produced]);
        match status {
            zlib_rs::Status::StreamEnd => return Ok(out),
            zlib_rs::Status::Ok if next_in != in_pos || produced > 0 => in_pos = next_in,
            other => bail!("unexpected inflate status {other:?}"),
        }
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

pub fn effective_console(selected: ConsoleSelection, gpu: Option<&GpuInfo>) -> ConsoleSelection {
    match selected {
        ConsoleSelection::Auto => recommend_profile(gpu).console,
        other => other,
    }
}

pub fn effective_stream_budget(selected: BudgetSelection, gpu: Option<&GpuInfo>) -> Option<u64> {
    match selected {
        BudgetSelection::Auto => match recommend_profile(gpu).stream_budget {
            BudgetSelection::Mb(mb) => Some(mb),
            BudgetSelection::Auto | BudgetSelection::Default => None,
        },
        BudgetSelection::Default => None,
        BudgetSelection::Mb(mb) => Some(mb),
    }
}

pub struct LaunchParams<'a> {
    pub larp_exe: &'a Path,
    pub game_dir: &'a Path,
    pub game_exe: &'a Path,
    pub data_dir: &'a Path,
    pub cache_dir: &'a Path,
    pub dlss_dir: Option<&'a Path>,
    pub fsr_dir: Option<&'a Path>,
    pub shader_replace_dir: &'a Path,
    pub console: ConsoleSelection,
    pub stream_budget_mb: Option<u64>,
    pub language: &'a str,
    pub env_overrides: &'a std::collections::BTreeMap<String, String>,
}

pub fn build_larp_command(params: &LaunchParams<'_>) -> Command {
    let runtime_dir = params
        .larp_exe
        .parent()
        .unwrap_or_else(|| Path::new("."));

    let mut cmd = Command::new(params.larp_exe);
    cmd.current_dir(runtime_dir)
        .arg("run")
        .arg(params.game_exe)
        .arg("--execute")
        .arg("--console")
        .arg(match params.console {
            ConsoleSelection::SeriesS => "series-s",
            ConsoleSelection::Auto | ConsoleSelection::SeriesX => "series-x",
        });

    if let Some(mb) = params.stream_budget_mb {
        cmd.arg("--stream-budget").arg(mb.to_string());
    }

    cmd.env("LARP_GAME_DIR", params.game_dir)
        .env("LARP_DATA_DIR", params.data_dir)
        .env("LARP_CACHE_DIR", params.cache_dir)
        .env("LARP_SHADER_REPLACE", params.shader_replace_dir);

    if !params.language.is_empty() && !params.language.eq_ignore_ascii_case("auto") {
        cmd.env("LARP_LANGUAGE", params.language);
    }
    if let Some(dlss) = params.dlss_dir {
        cmd.env("LARP_DLSS_PATH", dlss);
    }
    if let Some(fsr) = params.fsr_dir {
        cmd.env("LARP_FSR_PATH", fsr);
    }
    for (key, val) in params.env_overrides {
        let trimmed = val.trim();
        if !trimmed.is_empty() && crate::options::is_allowed_env_key(key) {
            cmd.env(key, trimmed);
        }
    }

    cmd
}

pub fn spawn_larp(params: &LaunchParams<'_>) -> Result<Child> {
    fs::create_dir_all(params.data_dir)
        .with_context(|| format!("creating {}", params.data_dir.display()))?;
    fs::create_dir_all(params.cache_dir)
        .with_context(|| format!("creating {}", params.cache_dir.display()))?;

    build_larp_command(params)
        .spawn()
        .with_context(|| format!("launching {}", params.larp_exe.display()))
}

pub fn run_zip_logs(larp_exe: &Path, data_dir: &Path) -> Result<String> {
    let runtime_dir = larp_exe.parent().unwrap_or_else(|| Path::new("."));
    let out = Command::new(larp_exe)
        .current_dir(runtime_dir)
        .arg("zip-logs")
        .env("LARP_DATA_DIR", data_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("running larp.exe zip-logs")?;

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("{}", combined.trim());
    }

    for line in combined.lines() {
        let t = line.trim();
        if let Some(at) = t.to_ascii_lowercase().find("larp-logs-") {
            return Ok(t[at..].trim().to_owned());
        }
        if t.to_ascii_lowercase().ends_with(".zip") {
            return Ok(t.to_owned());
        }
    }

    let logs_dir = runtime_dir.join("logs");
    if let Ok(entries) = fs::read_dir(&logs_dir) {
        let mut zips: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")))
            .collect();
        zips.sort();
        if let Some(newest) = zips.pop() {
            return Ok(newest.display().to_string());
        }
    }
    Ok(logs_dir.display().to_string())
}

pub fn logs_folder_for(larp_exe: Option<&Path>, fallback_dir: &Path) -> PathBuf {
    let base = larp_exe
        .and_then(Path::parent)
        .unwrap_or(fallback_dir);
    base.join("logs")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitDiagnosis {
    Clean,
    DeviceRemoved,
    AccessViolation,
    WaterTarget,
    Breakpoint,
    Other,
}

pub fn classify_exit_code(code: i32) -> ExitDiagnosis {
    match code {
        0 => ExitDiagnosis::Clean,
        -2005270523 | -2005270522 => ExitDiagnosis::DeviceRemoved, // 0x887A0005 / 0x887A0006
        -1073741819 => ExitDiagnosis::AccessViolation,            // 0xC0000005
        -1073740791 => ExitDiagnosis::WaterTarget,                // 0xC0000409
        -2147483645 => ExitDiagnosis::Breakpoint,                 // 0x80000003
        _ => ExitDiagnosis::Other,
    }
}

pub fn format_exit_hex(code: i32) -> String {
    format!("0x{:08X}", code as u32)
}

fn to_wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Builds a tiny in-memory Store ZIP archive (used by unit tests).
#[cfg(test)]
fn make_store_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut offset = 0u32;
    for &(name, data) in entries {
        let nb = name.as_bytes();
        let c = crc32(data);
        let sz = data.len() as u32;

        let mut local = Vec::new();
        local.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        local.extend_from_slice(&20u16.to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(&0u32.to_le_bytes());
        local.extend_from_slice(&c.to_le_bytes());
        local.extend_from_slice(&sz.to_le_bytes());
        local.extend_from_slice(&sz.to_le_bytes());
        local.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(nb);

        out.write_all(&local).unwrap();
        out.write_all(data).unwrap();

        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&c.to_le_bytes());
        central.extend_from_slice(&sz.to_le_bytes());
        central.extend_from_slice(&sz.to_le_bytes());
        central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nb);

        offset += (local.len() + data.len()) as u32;
    }

    let cd_offset = offset;
    let cd_size = central.len() as u32;
    out.write_all(&central).unwrap();
    out.write_all(&0x0605_4B50u32.to_le_bytes()).unwrap();
    out.write_all(&0u32.to_le_bytes()).unwrap();
    out.write_all(&(entries.len() as u16).to_le_bytes()).unwrap();
    out.write_all(&(entries.len() as u16).to_le_bytes()).unwrap();
    out.write_all(&cd_size.to_le_bytes()).unwrap();
    out.write_all(&cd_offset.to_le_bytes()).unwrap();
    out.write_all(&0u16.to_le_bytes()).unwrap();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("larp_actions_test_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn clear_cache_only_removes_whitelisted_subdirs_and_protects_data() {
        let root = temp_dir("cache_safety");
        let cache = root.join("cache");
        let data = root.join("data");
        let game = root.join("game");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::create_dir_all(cache.join("images")).unwrap();
        fs::create_dir_all(cache.join("dstorage")).unwrap();
        fs::create_dir_all(cache.join("pipelines")).unwrap();
        fs::create_dir_all(cache.join("custom_keep")).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&game).unwrap();
        fs::write(cache.join("shaders").join("a.bin"), vec![1u8; 64]).unwrap();
        fs::write(cache.join("images").join("b.bin"), vec![2u8; 16]).unwrap();
        fs::write(cache.join("dstorage").join("c.bin"), vec![3u8; 20]).unwrap();
        fs::write(cache.join("pipelines").join("p.bin"), vec![4u8; 128]).unwrap();
        fs::write(cache.join("custom_keep").join("keep.txt"), b"ok").unwrap();
        fs::write(data.join("save.dat"), b"save").unwrap();
        fs::write(game.join("title.exe"), b"MZ").unwrap();

        assert_eq!(
            measure_cache_usage(&cache),
            CacheUsage { clearable_bytes: 100, pipelines_bytes: 128 }
        );

        assert!(clear_cache(&data, &data, Some(&game)).is_err());
        assert!(clear_cache(&game, &data, Some(&game)).is_err());
        assert!(clear_cache(Path::new(r"C:\"), &data, None).is_err());

        let freed = clear_cache(&cache, &data, Some(&game)).unwrap();
        assert_eq!(freed, 100);
        assert!(!cache.join("shaders").exists());
        assert!(!cache.join("images").exists());
        assert!(!cache.join("dstorage").exists());
        assert!(cache.join("pipelines").join("p.bin").is_file());
        assert!(cache.join("custom_keep").join("keep.txt").is_file());
        assert!(data.join("save.dat").is_file());
        assert!(game.join("title.exe").is_file());

        assert_eq!(
            measure_cache_usage(&cache),
            CacheUsage { clearable_bytes: 0, pipelines_bytes: 128 }
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_cache_refuses_all_overlap_cases_without_partial_deletion() {
        // 1. Data nested inside a deletion target (`cache/shaders/nested_data`)
        let root = temp_dir("overlap_nested_data");
        let cache = root.join("cache");
        let shaders_marker = cache.join("shaders").join("shader.marker");
        let data = cache.join("shaders").join("nested_data");
        let save_marker = data.join("save.marker");
        fs::create_dir_all(&data).unwrap();
        fs::write(&shaders_marker, b"s").unwrap();
        fs::write(&save_marker, b"save").unwrap();
        assert!(clear_cache(&cache, &data, None).is_err());
        assert!(shaders_marker.is_file());
        assert!(save_marker.is_file());
        let _ = fs::remove_dir_all(&root);

        // 2. Game equal to a deletion target (`cache/shaders == game`)
        let root = temp_dir("overlap_game_eq_target");
        let cache = root.join("cache");
        let data = root.join("data");
        let game = cache.join("shaders");
        let game_marker = game.join("title.marker");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&game).unwrap();
        fs::write(&game_marker, b"g").unwrap();
        assert!(clear_cache(&cache, &data, Some(&game)).is_err());
        assert!(game_marker.is_file());
        let _ = fs::remove_dir_all(&root);

        // 3. Game nested inside a later deletion target (`cache/images/nested_game`), earlier `shaders` must survive
        let root = temp_dir("overlap_nested_game");
        let cache = root.join("cache");
        let data = root.join("data");
        let shaders_marker = cache.join("shaders").join("earlier.marker");
        let images_marker = cache.join("images").join("img.marker");
        let game = cache.join("images").join("nested_game");
        let game_marker = game.join("title.marker");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&game).unwrap();
        fs::write(&shaders_marker, b"s").unwrap();
        fs::write(&images_marker, b"i").unwrap();
        fs::write(&game_marker, b"g").unwrap();
        assert!(clear_cache(&cache, &data, Some(&game)).is_err());
        assert!(shaders_marker.is_file());
        assert!(images_marker.is_file());
        assert!(game_marker.is_file());
        let _ = fs::remove_dir_all(&root);

        // 4. Data equal to the LAST deletion target (`cache/dstorage == data`), earlier `shaders` & `images` must survive
        let root = temp_dir("overlap_data_last_target");
        let cache = root.join("cache");
        let shaders_marker = cache.join("shaders").join("s.marker");
        let images_marker = cache.join("images").join("i.marker");
        let data = cache.join("dstorage");
        let save_marker = data.join("save.marker");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::create_dir_all(cache.join("images")).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(&shaders_marker, b"s").unwrap();
        fs::write(&images_marker, b"i").unwrap();
        fs::write(&save_marker, b"save").unwrap();
        assert!(clear_cache(&cache, &data, None).is_err());
        assert!(shaders_marker.is_file());
        assert!(images_marker.is_file());
        assert!(save_marker.is_file());
        let _ = fs::remove_dir_all(&root);

        // 5. Cache nested inside `data` or `game` (`data/sub_cache`)
        let root = temp_dir("overlap_cache_inside_data");
        let data = root.join("data");
        let cache = data.join("sub_cache");
        let shaders_marker = cache.join("shaders").join("s.marker");
        let save_marker = data.join("save.marker");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::write(&shaders_marker, b"s").unwrap();
        fs::write(&save_marker, b"save").unwrap();
        assert!(clear_cache(&cache, &data, None).is_err());
        assert!(shaders_marker.is_file());
        assert!(save_marker.is_file());
        let _ = fs::remove_dir_all(&root);

        // 6. Data points to a not-yet-created path under a deletion target
        let root = temp_dir("overlap_nonexistent_nested_data");
        let cache = root.join("cache");
        let shaders_marker = cache.join("shaders").join("s.marker");
        let data = cache.join("shaders").join("future").join("data");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::write(&shaders_marker, b"s").unwrap();
        assert!(clear_cache(&cache, &data, None).is_err());
        assert!(shaders_marker.is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn clear_cache_and_measure_reject_and_skip_junctions() {
        fn make_junction(link: &Path, target: &Path) -> bool {
            Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .is_ok_and(|o| o.status.success())
        }

        // 1. Target itself is a junction -> refuse all without partial deletion, and measure skips junction
        let root = temp_dir("junction_target");
        let cache = root.join("cache");
        let data = root.join("data");
        let outside = root.join("outside");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let shaders_marker = cache.join("shaders").join("s.marker");
        let outside_marker = outside.join("keep.bin");
        fs::write(&shaders_marker, vec![1u8; 32]).unwrap();
        fs::write(&outside_marker, vec![9u8; 4096]).unwrap();

        let junction_ds = cache.join("dstorage");
        assert!(make_junction(&junction_ds, &outside));

        // Size traversal must NOT follow the junction to count `outside_marker` (4096 bytes).
        assert_eq!(
            measure_cache_usage(&cache),
            CacheUsage { clearable_bytes: 32, pipelines_bytes: 0 }
        );

        assert!(clear_cache(&cache, &data, None).is_err());
        assert!(shaders_marker.is_file());
        assert!(outside_marker.is_file());
        let _ = fs::remove_dir(&junction_ds);
        let _ = fs::remove_dir_all(&root);

        // 2. Nested junction inside `cache/images/link_out` -> refuse all including earlier `shaders`
        let root = temp_dir("junction_nested");
        let cache = root.join("cache");
        let data = root.join("data");
        let outside = root.join("outside");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::create_dir_all(cache.join("images")).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let shaders_marker = cache.join("shaders").join("s.marker");
        let outside_marker = outside.join("keep.bin");
        fs::write(&shaders_marker, vec![1u8; 16]).unwrap();
        fs::write(&outside_marker, vec![9u8; 2048]).unwrap();
        let nested_link = cache.join("images").join("link_out");
        assert!(make_junction(&nested_link, &outside));

        assert_eq!(
            measure_cache_usage(&cache),
            CacheUsage { clearable_bytes: 16, pipelines_bytes: 0 }
        );
        assert!(clear_cache(&cache, &data, None).is_err());
        assert!(shaders_marker.is_file());
        assert!(outside_marker.is_file());
        let _ = fs::remove_dir(&nested_link);
        let _ = fs::remove_dir_all(&root);

        // 3. Protected `data_dir` is a junction pointing to `cache/dstorage` -> refuse without partial deletion
        let root = temp_dir("junction_protected_data");
        let cache = root.join("cache");
        fs::create_dir_all(cache.join("shaders")).unwrap();
        fs::create_dir_all(cache.join("dstorage")).unwrap();
        let shaders_marker = cache.join("shaders").join("s.marker");
        let ds_marker = cache.join("dstorage").join("save.dat");
        fs::write(&shaders_marker, b"s").unwrap();
        fs::write(&ds_marker, b"save").unwrap();
        let data_link = root.join("data_link");
        assert!(make_junction(&data_link, &cache.join("dstorage")));

        assert!(clear_cache(&cache, &data_link, None).is_err());
        assert!(shaders_marker.is_file());
        assert!(ds_marker.is_file());
        let _ = fs::remove_dir(&data_link);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_extractor_reads_selected_entries() {
        let zip = make_store_zip(&[
            ("build/native/bin/x64/D3D12Core.dll", b"core_bytes"),
            ("other/ignored.txt", b"nope"),
        ]);
        let extracted =
            extract_zip_entries(&zip, &["build/native/bin/x64/d3d12core.dll"]).unwrap();
        assert_eq!(
            extracted.get("build/native/bin/x64/d3d12core.dll").map(Vec::as_slice),
            Some(b"core_bytes".as_slice())
        );
        assert_eq!(extracted.len(), 1);
    }

    #[test]
    fn exit_code_classification_covers_known_crashes() {
        assert_eq!(classify_exit_code(0), ExitDiagnosis::Clean);
        assert_eq!(classify_exit_code(-2005270523), ExitDiagnosis::DeviceRemoved);
        assert_eq!(classify_exit_code(-1073741819), ExitDiagnosis::AccessViolation);
        assert_eq!(classify_exit_code(-1073740791), ExitDiagnosis::WaterTarget);
        assert_eq!(classify_exit_code(-2147483645), ExitDiagnosis::Breakpoint);
        assert_eq!(format_exit_hex(-2005270523), "0x887A0005");
    }

    #[test]
    fn https_url_parsing_handles_paths_and_rejects_non_https() {
        assert_eq!(
            parse_https_url("https://raw.githubusercontent.com/NVIDIA/DLSS/main/a.dll").unwrap(),
            ("raw.githubusercontent.com", "/NVIDIA/DLSS/main/a.dll")
        );
        assert!(parse_https_url("http://example.com/a.dll").is_err());
        assert!(parse_https_url("https:///missing-host").is_err());
    }

    #[test]
    fn trust_status_classification_enforces_revocation_policy() {
        assert_eq!(classify_trust_status(0), TrustOutcome::Trusted);
        assert_eq!(classify_trust_status(CERT_E_REVOKED), TrustOutcome::Revoked);
        assert_eq!(
            classify_trust_status(CERT_E_REVOCATION_FAILURE),
            TrustOutcome::RevocationUnavailable(CERT_E_REVOCATION_FAILURE)
        );
        assert_eq!(
            classify_trust_status(CRYPT_E_NO_REVOCATION_CHECK),
            TrustOutcome::RevocationUnavailable(CRYPT_E_NO_REVOCATION_CHECK)
        );
        assert_eq!(
            classify_trust_status(CRYPT_E_REVOCATION_OFFLINE),
            TrustOutcome::RevocationUnavailable(CRYPT_E_REVOCATION_OFFLINE)
        );
        let no_sig = 0x800B_0100_u32 as i32;
        assert_eq!(classify_trust_status(no_sig), TrustOutcome::Failed(no_sig));
    }

    #[test]
    fn build_larp_command_handles_spaces_cwd_and_inherited_env() {
        use std::collections::BTreeMap;
        use std::ffi::OsStr;

        let larp_exe = PathBuf::from(r"D:\Program Files\My Larp\bin\larp.exe");
        let game_exe = PathBuf::from(r"D:\My Games\Sample Title\Game Binary.exe");
        let game_dir = PathBuf::from(r"D:\My Games\Sample Title");
        let data_dir = PathBuf::from(r"D:\User Data\Larp Saves");
        let cache_dir = PathBuf::from(r"D:\Shader Cache\Main Cache");
        let shader_replace_dir = PathBuf::from(r"D:\Program Files\My Larp\bin\shader-replace");
        let dlss_dir = PathBuf::from(r"D:\NVIDIA SDK\Streamline Folder");
        let fsr_dir = PathBuf::from(r"D:\AMD SDK\FidelityFX Folder");
        let overrides = BTreeMap::from([
            ("LARP_PIPELINE_WAIT_MS".to_owned(), "8".to_owned()),
            ("LARP_SKIP_INTRO".to_owned(), "1".to_owned()),
            ("LARP_GAME_DIR".to_owned(), r"C:\BadOverride".to_owned()),
            ("LARP_CONTROLS".to_owned(), "mnk".to_owned()),
            ("PATH".to_owned(), r"C:\BadPath".to_owned()),
        ]);

        let cmd = build_larp_command(&LaunchParams {
            larp_exe: &larp_exe,
            game_exe: &game_exe,
            game_dir: &game_dir,
            data_dir: &data_dir,
            cache_dir: &cache_dir,
            shader_replace_dir: &shader_replace_dir,
            dlss_dir: Some(&dlss_dir),
            fsr_dir: Some(&fsr_dir),
            console: ConsoleSelection::SeriesS,
            stream_budget_mb: Some(2500),
            language: "zh-CN",
            env_overrides: &overrides,
        });

        assert_eq!(cmd.get_program(), larp_exe.as_os_str());
        assert_eq!(cmd.get_current_dir(), larp_exe.parent());

        let args: Vec<&OsStr> = cmd.get_args().collect();
        assert_eq!(
            args,
            vec![
                OsStr::new("run"),
                game_exe.as_os_str(),
                OsStr::new("--execute"),
                OsStr::new("--console"),
                OsStr::new("series-s"),
                OsStr::new("--stream-budget"),
                OsStr::new("2500"),
            ]
        );

        let envs: HashMap<&OsStr, Option<&OsStr>> = cmd.get_envs().collect();
        assert!(
            envs.values().all(Option::is_some),
            "command must inherit parent environment without clearing keys"
        );
        assert_eq!(envs.get(OsStr::new("LARP_GAME_DIR")).copied().flatten(), Some(game_dir.as_os_str()));
        assert_eq!(envs.get(OsStr::new("LARP_DATA_DIR")).copied().flatten(), Some(data_dir.as_os_str()));
        assert_eq!(envs.get(OsStr::new("LARP_CACHE_DIR")).copied().flatten(), Some(cache_dir.as_os_str()));
        assert_eq!(envs.get(OsStr::new("LARP_SHADER_REPLACE")).copied().flatten(), Some(shader_replace_dir.as_os_str()));
        assert_eq!(envs.get(OsStr::new("LARP_DLSS_PATH")).copied().flatten(), Some(dlss_dir.as_os_str()));
        assert_eq!(envs.get(OsStr::new("LARP_FSR_PATH")).copied().flatten(), Some(fsr_dir.as_os_str()));
        assert_eq!(envs.get(OsStr::new("LARP_LANGUAGE")).copied().flatten(), Some(OsStr::new("zh-CN")));
        assert_eq!(envs.get(OsStr::new("LARP_PIPELINE_WAIT_MS")).copied().flatten(), Some(OsStr::new("8")));
        assert_eq!(envs.get(OsStr::new("LARP_SKIP_INTRO")).copied().flatten(), Some(OsStr::new("1")));
        assert!(!envs.contains_key(OsStr::new("LARP_CONTROLS")));
        assert!(!envs.contains_key(OsStr::new("PATH")));
    }

    #[test]
    fn leaf_signer_match_checks_prefix_without_substring_spoofing() {
        assert!(signer_matches("Microsoft Corporation", &["Microsoft Corporation"]));
        assert!(signer_matches("NVIDIA Corporation", &["NVIDIA Corporation"]));
        assert!(signer_matches("Advanced Micro Devices, Inc.", &["Advanced Micro Devices"]));
        assert!(!signer_matches("Evil Microsoft Corporation", &["Microsoft Corporation"]));
        assert!(!signer_matches("Fake CA signed by NVIDIA", &["NVIDIA Corporation"]));
    }

    #[test]
    fn inflate_raw_rejects_oversized_declared_length() {
        assert!(inflate_raw(&[], MAX_ZIP_ENTRY_BYTES + 1).is_err());
    }
}
