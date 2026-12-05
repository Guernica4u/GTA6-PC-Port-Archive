# ReVIctory helper scripts

Two Windows batch helpers for building and launching ReVIctory. Copy the
`scripts/` folder over the repository's own `scripts/` folder, or drop the
files there directly.

## `scripts/install-rust.bat`

One-shot setup for building from source:

1. Installs Visual Studio 2022 Community with the `VC.Tools.x86.x64`
   component (the Desktop C++ build tools) through `winget`.
2. Installs `rustup`.
3. Installs and selects the stable toolchain.

The repository pins its own toolchain in `rust-toolchain.toml`, so rustup
switches to that automatically on the first `cargo build`.

Run it from an elevated prompt if `winget` asks for administrator rights,
then open a new terminal so the updated `PATH` takes effect.

## `scripts/open-launcher.bat`

Opens the local launcher page (`http://127.0.0.1:8791/` by default) in
Microsoft Edge. It calls `msedge.exe` by its installed path instead of relying
on `start "" "<url>"`, because the bare form fails when the browser entry is
not registered as the handler for the URL. If Edge is not installed it falls
back to the default browser.

Usage:

```bat
scripts\open-launcher.bat
scripts\open-launcher.bat http://127.0.0.1:9000/
```

The URL may also be supplied through the `URL` environment variable.

## License

These scripts are distributed under the same license as ReVIctory
(GPL-3.0-or-later).
