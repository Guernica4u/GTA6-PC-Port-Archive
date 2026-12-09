//! D3D12 Agility SDK check and one-click installer.
//!
//! This program (larp's `agility.rs`) exports `D3D12SDKVersion` = 620 and makes no device without
//! `D3D12\D3D12Core.dll` of that version beside it (on Windows 10 and 11
//! alike: the exports name that folder). The launcher sits in the same
//! folder, so it checks there and offers to fetch the runtime from
//! Microsoft's NuGet package when it is missing.

use std::fs::File;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDNO, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, MB_YESNOCANCEL,
    MessageBoxW,
};

use super::{here, wide};

/// Agility SDK NuGet package version matching `support::agility::SDK_VERSION` (620).
pub(super) const SDK_VERSION: &str = "1.620.2";
const NUGET_URL: &str = "https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12/1.620.2/microsoft.direct3d.d3d12.1.620.2.nupkg";
const NUGET_PAGE: &str = "https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2";
const REQUIRED_DLL: &str = "D3D12Core.dll";
/// BLAKE3 of the package's two x64 runtime files (Microsoft-signed, file
/// version 1.620.2.0): what is downloaded is used only if it is these bytes.
const PINNED: [(&str, &str); 2] = [
    ("D3D12Core.dll", "24c02622c03c1b81ac1507d6eadfc09324adcf37fbde53f2d46ea6c9598e521f"),
    ("d3d12SDKLayers.dll", "16abfb9c1bf8cfc2274664bf9ca1e28a023fbbc4257bf084d9b838149a04d64a"),
];

/// Windows PowerShell by its full path (a `powershell.exe` found through the
/// search path could be any program of that name).
fn windows_powershell() -> PathBuf {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// Whether `bytes` are the pinned file `name`.
fn pinned_ok(name: &str, bytes: &[u8]) -> bool {
    PINNED
        .iter()
        .any(|(n, hash)| n.eq_ignore_ascii_case(name) && blake3::hash(bytes).to_hex().as_str() == *hash)
}
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Target `D3D12` folder beside this program.
pub(super) fn dll_dir() -> PathBuf {
    here().join("D3D12")
}

/// True when `D3D12\D3D12Core.dll` is beside this program AND is of the SDK
/// version larp asks for. A DLL of another version makes the runtime refuse
/// to create any device (`0x887E0003`), so it counts as not installed.
pub(super) fn local_dll_installed() -> bool {
    is_valid_pe_dll(&dll_dir().join(REQUIRED_DLL))
        && crate::support::agility::local() == crate::support::agility::Local::Enabled
}

/// A sentence about a local `D3D12Core.dll` of the wrong version, for the
/// prompts; empty when there is none.
fn mismatch_note() -> String {
    match crate::support::agility::local() {
        crate::support::agility::Local::Mismatch(found) => format!(
            "The D3D12Core.dll already in that folder is {}, not {SDK_VERSION}, so D3D12 refuses it; \
             it will be replaced.\n\n",
            found.map_or_else(
                || "of an unknown version".to_owned(),
                |(maj, min)| format!("version {maj}.{min}"),
            ),
        ),
        _ => String::new(),
    }
}

/// True when no `D3D12\D3D12Core.dll` of the right version is beside
/// this program yet: larp needs it on every Windows.
pub(super) fn needs_install() -> bool {
    !local_dll_installed()
}

/// Action chosen by the user when prompted about a missing Agility SDK.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PromptChoice {
    Install,
    SkipAndLaunch,
    Cancel,
}

/// Startup prompt: asks whether to download and install Agility SDK 1.620.2 now.
pub(super) fn prompt_on_startup(owner: HWND) -> bool {
    let dir = dll_dir();
    let title = wide("D3D12 Agility SDK Required");
    let body = wide(&format!(
        "larp needs the Microsoft D3D12 Agility SDK ({SDK_VERSION}) in a D3D12 folder beside \
         ReVictory-RDNA3.exe; without it no graphics device is made and the game does not start.\n\n\
         Would you like ReVIctory to automatically download (~34 MB from Microsoft NuGet) \
         and install D3D12Core.dll into:\n{}\n\n\
         {}Click Yes to install automatically, or No to skip for now.",
        dir.display(),
        mismatch_note()
    ));
    // SAFETY: modal Win32 message box owned by our launcher window.
    unsafe {
        MessageBoxW(
            owner,
            body.as_ptr(),
            title.as_ptr(),
            MB_YESNO | MB_ICONWARNING,
        ) == IDYES
    }
}

/// Pre-launch gate prompt if the user skipped installation at startup and then
/// clicks Launch or Warm.
pub(super) fn prompt_before_launch(owner: HWND) -> PromptChoice {
    let dir = dll_dir();
    let title = wide("D3D12 Agility SDK Missing");
    let body = wide(&format!(
        "larp makes no graphics device without the Microsoft D3D12 Agility SDK \
         ({SDK_VERSION}) beside ReVictory-RDNA3.exe.\n\n\
         Download and install D3D12Core.dll into:\n{}\n\n\
         {}Yes = Download & install automatically (~34 MB)\n\
         No = Continue anyway\n\
         Cancel = Go back",
        dir.display(),
        mismatch_note()
    ));
    // SAFETY: modal Win32 message box owned by our launcher window.
    let ans = unsafe {
        MessageBoxW(
            owner,
            body.as_ptr(),
            title.as_ptr(),
            MB_YESNOCANCEL | MB_ICONWARNING,
        )
    };
    match ans {
        IDYES => PromptChoice::Install,
        IDNO => PromptChoice::SkipAndLaunch,
        _ => PromptChoice::Cancel,
    }
}

/// Shows the completion dialog after a background install finishes.
pub(super) fn notify_result(owner: HWND, result: &Result<PathBuf, String>) {
    match result {
        Ok(dir) => {
            let title = wide("D3D12 Agility SDK Installed");
            let body = wide(&format!(
                "Microsoft D3D12 Agility SDK {SDK_VERSION} has been installed to:\n{}\n\n\
                 You're ready to warm shaders and launch the game.",
                dir.display()
            ));
            // SAFETY: modal Win32 message box owned by our launcher window.
            unsafe {
                MessageBoxW(
                    owner,
                    body.as_ptr(),
                    title.as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                )
            };
        }
        Err(err) => {
            let title = wide("D3D12 Agility SDK Install Failed");
            let body = wide(&format!(
                "Could not install the D3D12 Agility SDK automatically:\n{err}\n\n\
                 Manual fix:\n\
                 1. Download Microsoft.Direct3D.D3D12 {SDK_VERSION} from:\n\
                    {NUGET_PAGE}\n\
                 2. Rename the .nupkg file to .zip and open it.\n\
                 3. Copy build\\native\\bin\\x64\\D3D12Core.dll and d3d12SDKLayers.dll into:\n\
                    {}",
                dll_dir().display()
            ));
            // SAFETY: modal Win32 message box owned by our launcher window.
            unsafe { MessageBoxW(owner, body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
        }
    }
}

/// Downloads Microsoft.Direct3D.D3D12 `1.620.2` from NuGet and extracts the x64
/// `D3D12Core.dll` and `d3d12SDKLayers.dll` into `<exe_dir>\D3D12\`.
pub(super) fn download_and_install() -> Result<PathBuf, String> {
    let target = dll_dir();
    std::fs::create_dir_all(&target).map_err(|e| {
        format!(
            "Could not create {} ({e}). Move ReVictory-RDNA3.exe to a writable folder or run as administrator.",
            target.display()
        )
    })?;

    // Quick write-permission check before spending bandwidth on a 34 MB download.
    let probe = target.join(".write-test.tmp");
    std::fs::write(&probe, b"").map_err(|e| {
        format!(
            "Folder {} is not writable ({e}). Move ReVictory-RDNA3.exe to a writable folder or run as administrator.",
            target.display()
        )
    })?;
    let _ = std::fs::remove_file(&probe);

    // Unpacked here first; moved beside the program only once checked.
    let staging = target.join(".download");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("Could not create {} ({e}).", staging.display()))?;

    let temp_zip = std::env::temp_dir().join(format!(
        "revictory-agility-{SDK_VERSION}-{}.nupkg",
        std::process::id()
    ));

    let script = format!(
        "$ErrorActionPreference = 'Stop'; \
         [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
         $url = {url}; \
         $zipPath = {zip}; \
         $dest = {dest}; \
         try {{ \
             Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zipPath; \
             Add-Type -AssemblyName System.IO.Compression.FileSystem; \
             $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath); \
             try {{ \
                 foreach ($name in @('D3D12Core.dll', 'd3d12SDKLayers.dll')) {{ \
                     $entryPath = 'build/native/bin/x64/' + $name; \
                     $entry = $zip.Entries | Where-Object {{ $_.FullName -ieq $entryPath }} | Select-Object -First 1; \
                     if (-not $entry) {{ \
                         if ($name -eq 'D3D12Core.dll') {{ throw ('Missing ' + $entryPath + ' in NuGet package') }} \
                         continue \
                     }} \
                     [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $dest $name), $true); \
                 }} \
             }} finally {{ $zip.Dispose() }} \
         }} finally {{ Remove-Item -Force -ErrorAction SilentlyContinue -Path $zipPath }}",
        url = ps_quote(NUGET_URL),
        zip = ps_quote(&temp_zip.to_string_lossy()),
        dest = ps_quote(&staging.to_string_lossy()),
    );

    let out = Command::new(windows_powershell())
        // (Windows PowerShell started from PowerShell 7 inherits its module path and then
        // finds none of its own cmdlets; the Agility SDK script loads .NET assemblies and
        // should not depend on which shell the launcher was started from.)
        .env_remove("PSModulePath")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to start PowerShell: {e}"))?;

    let _ = std::fs::remove_file(&temp_zip);
    let result = if out.status.success() { take_staged(&staging, &target) } else { Ok(()) };
    let _ = std::fs::remove_dir_all(&staging);
    result?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("PowerShell exited with {}", out.status)
        };
        return Err(detail);
    }

    let core = target.join(REQUIRED_DLL);
    if !is_valid_pe_dll(&core) {
        return Err(format!(
            "{} was not found or is not a valid Windows DLL after extraction.",
            core.display()
        ));
    }
    match crate::support::agility::dll_file_version(&core) {
        Some((1, minor)) if u32::from(minor) == crate::support::agility::SDK_VERSION => {}
        found => {
            return Err(format!(
                "{} was extracted but reports version {}, not {SDK_VERSION}.",
                core.display(),
                found.map_or_else(|| "unknown".to_owned(), |(maj, min)| format!("{maj}.{min}"))
            ));
        }
    }
    Ok(target)
}

/// Moves the files unpacked into `staging` to `target`, each only if it is
/// the pinned file of that name; `D3D12Core.dll` must be there.
fn take_staged(staging: &Path, target: &Path) -> Result<(), String> {
    let mut checked = Vec::new();
    for (name, _) in PINNED {
        let from = staging.join(name);
        let Ok(bytes) = std::fs::read(&from) else {
            if name == REQUIRED_DLL {
                return Err(format!("{name} was not in the downloaded package."));
            }
            continue;
        };
        if !pinned_ok(name, &bytes) {
            return Err(format!(
                "The downloaded {name} is not the file expected from Microsoft's package {SDK_VERSION}; nothing was installed."
            ));
        }
        checked.push(name);
    }
    for name in checked {
        std::fs::rename(staging.join(name), target.join(name)).or_else(|_| {
            std::fs::copy(staging.join(name), target.join(name)).map(|_| ())
        }).map_err(|e| format!("Could not put {name} into {} ({e}).", target.display()))?;
    }
    Ok(())
}

/// Checks that `path` exists, is at least 64 KiB, and starts with a PE `"MZ"` header.
fn is_valid_pe_dll(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 64 * 1024 {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic).is_ok() && magic == *b"MZ"
}

/// Wraps a string in a PowerShell single-quoted literal (`'` escaped as `''`).
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pinned_bytes_pass() {
        assert!(!pinned_ok("D3D12Core.dll", b"MZ not the runtime"));
        assert!(!pinned_ok("other.dll", b""));
        let dir = std::env::temp_dir().join(format!("rv-agility-test-{}", std::process::id()));
        let (staging, target) = (dir.join("s"), dir.join("t"));
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(staging.join(REQUIRED_DLL), b"MZ swapped").unwrap();
        assert!(take_staged(&staging, &target).is_err());
        assert!(!target.join(REQUIRED_DLL).exists());
        std::fs::remove_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&staging).unwrap();
        assert!(take_staged(&staging, &target).is_err(), "missing D3D12Core.dll");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ps_quote_escapes_single_quotes() {
        assert_eq!(
            ps_quote(r"C:\Games\Bob's PC\D3D12"),
            r"'C:\Games\Bob''s PC\D3D12'"
        );
        assert_eq!(ps_quote("plain"), "'plain'");
    }

    #[test]
    fn valid_pe_dll_checks_magic_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.dll");
        std::fs::write(&small, b"MZ\x90\x00").unwrap();
        assert!(!is_valid_pe_dll(&small));

        let bad_magic = dir.path().join("bad.dll");
        std::fs::write(&bad_magic, vec![0u8; 128 * 1024]).unwrap();
        assert!(!is_valid_pe_dll(&bad_magic));

        let ok = dir.path().join("ok.dll");
        let mut bytes = vec![0u8; 128 * 1024];
        bytes[0] = b'M';
        bytes[1] = b'Z';
        std::fs::write(&ok, bytes).unwrap();
        assert!(is_valid_pe_dll(&ok));
    }

    #[test]
    fn sdk_version_needs_a_version_resource() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("D3D12Core.dll");
        let mut bytes = vec![0u8; 128 * 1024];
        bytes[0] = b'M';
        bytes[1] = b'Z';
        std::fs::write(&fake, bytes).unwrap();
        assert_eq!(crate::support::agility::dll_file_version(&fake), None);
        assert_eq!(
            crate::support::agility::dll_file_version(&dir.path().join("missing.dll")),
            None
        );
        // Real system DLL should report a valid (major, minor) tuple (e.g. 10.0 on Win10/11).
        let sys_dll = Path::new(r"C:\Windows\System32\kernel32.dll");
        if sys_dll.is_file() {
            let (maj, _) =
                crate::support::agility::dll_file_version(sys_dll).expect("kernel32 version");
            assert!(maj >= 6, "unexpected kernel32 major version {maj}");
        }
    }
}
