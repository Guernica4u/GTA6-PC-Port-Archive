# The build container

A devcontainer that provides everything `setup.sh` and `build.sh` ask for in
`docs/BUILD.md`, in the versions the patches need, without installing anything
on the host. It builds; it can also play, over the host's Wayland socket, if you
ask it to (see [Playing inside it](#playing-inside-it-over-wayland)).

## What it is for

`docs/BUILD.md` wants clang-cl, lld-link, llvm-lib, mingw-w64, ninja, glslang,
flex, bison, `unshare`, libdrm 2.4.133 and wayland-protocols 1.49. On a
distribution that ships none of the newer ones, every step of setup.sh is a
package manager away, and each of them may want root: `apt install`, `dnf
install`, `pacman -S`, and a reboot for the driver's kernel parameters.

Here the only thing the host needs is a container runtime, **podman or docker**,
run as your own user, plus about 6 GB of disk. No `sudo`, no host packages, no
root-owned files in the checkout, nothing changed outside it.

## Using it

With VS Code (Dev Containers) or the CLI:

```sh
podman machine init 2>/dev/null || true          # macOS / Windows only
devcontainer up --workspace-folder .              # builds the image, then runs
devcontainer exec --workspace-folder . bash       # a shell inside it
```

Then, inside the container, the same commands `docs/BUILD.md` gives:

```sh
./setup.sh sdk dlls mesa vkd3d victory
```

Everything they produce is in the checkout, through the bind mount, so the host
has it as soon as the container is done:

| | |
|---|---|
| `deps/msvc` | the Windows SDK and MSVC libraries (`setup.sh sdk`) |
| `deps/dxgi.dll`, `deps/d3dcompiler_47.dll`, `deps/dxc` | the DLLs (`setup.sh dlls`) |
| `deps/mesa-inst` | the patched RADV driver, the one `env.sh` points `VK_DRIVER_FILES` at (`setup.sh mesa`) |
| `deps/mesa-inst`, mounted where `env.sh` names it | the ICD JSON points at the driver by absolute path, so the container needs the same path, not `/w/deps/...` |
| `deps/vkd3d/build` | vkd3d-proton (`setup.sh vkd3d`) |
| `target/x86_64-pc-windows-msvc/release/victory.exe` | the program (`setup.sh victory`) |

Play on the host, as `docs/BUILD.md` describes: `./run.sh play`. The host needs
`wine` or a Proton (`PROTON`, or the one `env.sh` finds), the card, the display,
and the kernel's GPU settings; the container can supply the first and reach the
rest through a socket when asked to.

## The Windows target, in one line

`cargo` inside the container leaves `CARGO_BUILD_TARGET` unset by default so
host-target commands (`cargo xtask policy`, `.githooks/pre-commit`, host tests)
keep working directly. Building for `x86_64-pc-windows-msvc` needs the target,
a linker (`lld-link`), an archiver (`llvm-lib`), a C compiler (`clang-cl`), and
the MSVC libraries from `deps/msvc` (`./setup.sh sdk` puts them there). The
tool overrides are in `containerEnv`; the target and checkout-relative sysroot
live in one script:

```sh
./.devcontainer/env.sh cargo check -p victory-gpu --tests
./.devcontainer/env.sh cargo clippy -p victory-loader --all-targets
./.devcontainer/env.sh bash          # a shell that already has it
```

Skipping it is how a build fails ten minutes in, from a crate's build script,
with `failed to find tool "ml64.exe"`: clang-cl found no MSVC headers, so cc-rs
looked for the 64-bit assembler next to a linker it did not have either.

## The caches

Three named volumes outlive the container and are shared by every container built
from this directory: the cargo registry, cargo's git checkouts, and `sccache`'s
directory. `target/` stays in the bind-mounted checkout so `./setup.sh victory`
and `./build.sh` write `target/x86_64-pc-windows-msvc/release/victory.exe`
directly where `./run.sh play` and `play.sh` look for it, while `sccache`
shares compiled crates across worktrees and container rebuilds.
`RUSTC_WRAPPER=sccache` is in `containerEnv`; `RUSTC_WRAPPER= cargo build`
chooses to ignore the cache, and `sccache --show-stats` says what it saved.
`podman volume rm victory-sccache` (or `docker volume rm`) empties one.

## What it cannot do, and why

- **`setup.sh wine`, `prefix`, `fsr4`.** These build a patched wineserver and
  make the prefix the host plays with, and `fsr4` copies Proton's
  `amdxc64.dll`; they belong where the playing happens.
- **The memory cap.** `build.sh` runs cargo under `systemd-run --user --scope`
  to cap its memory. A container has no user systemd, so
  `.devcontainer/standins/systemd-run.sh` drops the scope's properties and runs
  the command: same build, same order, no cap. For a play run, `play.sh` puts
  the cap back where it can be enforced: `--memory` on the container itself.

## Playing inside it, over Wayland

`./.devcontainer/play.sh` runs `./run.sh play` in a container built from this
Dockerfile, with the host's Wayland socket, `/dev/dri`, `/dev/input` (pads),
PipeWire's PulseAudio socket and a read-only Proton tree handed to it. The
driver, the DLLs and the program are the container's; the card, the compositor
and the input devices are the host's.

Measured on a Wayland session (RX 7900 XTX + RX 6700 XT, Mesa 26.3.1 RADV built
by `setup.sh mesa`, Proton 11.0 from Steam):

- `vulkaninfo --summary` inside the container enumerates both cards through
  `deps/mesa-inst`'s `radeon_icd.x86_64.json`;
- `VK_KHR_wayland_surface` is present and a surface of that type is created on
  the host's compositor (`Surface type = VK_KHR_wayland_surface`);
- `Proton 11.0/files/bin/wine --version` answers `wine-11.0` in the container,
  against this image's glibc, with no Steam Linux Runtime around it.

What that leaves to watch: the memory cap (`PLAY_MEMORY`, default 14 GiB) is the
container's, not `run.sh`'s `MemoryMax`; sound needs the pulse socket and the
`libpulse0` this image carries; a controller that is unplugged and replugged goes
through `/dev/input` because `SDL_JOYSTICK_DISABLE_UDEV=1` is set; and HDR needs
the compositor's colour management to cross the same socket, which is the part
least exercised here. Playing on the host stays the supported path — this is the
same build, with the container in place of a host toolchain.

### Which display it uses

One rule, so a checkout behaves the same on every desktop:

| the host has | the guest gets | what you see |
|---|---|---|
| `DISPLAY` and `/tmp/.X11-unix` | X through Xwayland, cookie included | a window Wine's X11 driver holds the cursor in |
| only `WAYLAND_DISPLAY` | the compositor's own socket | a Wayland-native window; no X round trip |
| neither | `weston --backend=headless` inside the container | frames render, nothing to watch |

`PLAY_DISPLAY=x11|wayland|both|headless` overrides the choice; `auto` is the
default. The cookie is taken from `XAUTHORITY`, else from mutter's
`.mutter-Xwaylandauth.*` under `$XDG_RUNTIME_DIR`, else `~/.Xauthority`, because
the host session keeps it outside `$HOME`.

## Podman, and the render node

Both engines work. Docker's daemon must be up; with rootless podman, `play.sh`
adds `--userns=keep-id:uid=1000,gid=1000` so files in the checkout stay yours
and map to `dev` even when your host UID differs, and the devcontainer CLI is
told which one to use with `PI_DEVCONTAINER_ENGINE=podman` (or
`devcontainer up --docker-path podman`).

`mounts` binds `/dev/dri`; the `renderD*` nodes are mode 0666 on a stock setup,
so no group mapping is needed. If they are not, the failure is
`vulkaninfo`/`mesa` saying there is no device: add the container user to the
host's `render` group, or pass `--group-add keep-groups` to podman. On an
SELinux host both `devcontainer.json` and `play.sh` use
`--security-opt=label=disable` so the container can access `/dev/dri`, host
display/audio sockets, and external game dumps without `:z` relabeling host
files.

`.devcontainer/standins/wine.sh` answers `setup.sh`'s `command -v wine` check and
says the above if a step that really needs Wine is asked for here. Both stand-ins
name themselves `devcontainer stand-in` on their first line, so it is always
visible which one answered.

## The names the asset policy has to know

The repository's asset policy (`xtask/src/policy.rs`, run on every commit as
`cargo xtask policy --staged`) allows a file by name or by extension: `rs toml md
txt lock yml yaml json hlsl hlsli ps1 cmd sh patch`, plus a few bare names.

`Dockerfile` has no extension and no entry there, so this change adds the one
line that names it: a container recipe is a build tool like the others already
named, and giving it an invented extension (`.txt`) would be a lie a reader has
to decode.

The two stand-ins are `standins/systemd-run.sh` and `standins/wine.sh` — `.sh` is
allowed as it is — and the image copies each into place under the name its caller
looks for, so nothing in the repository pretends to be a tool it is not.

## Version pins

The image pins what `docs/BUILD.md` pins (LLVM 21, Mesa 26.3.1's libdrm and
wayland-protocols floors, mingw-w64 headers 13) in `ARG`s, so a container rebuilt
months later matches. Mesa and vkd3d-proton themselves are fetched by `setup.sh`
from `setup.sh`'s own pins, in `deps/`, and are not part of the image.

One consequence of building the driver in a container: the host loads it, so the
host's C library has to be no older than the image's. Ubuntu 24.04's is glibc
2.39, which is why the image is that distribution and not a newer one: a host
older than 2.39 cannot load the driver it builds. The library it links against
is in the checkout (`deps/mesa-inst`), not installed on either side.
