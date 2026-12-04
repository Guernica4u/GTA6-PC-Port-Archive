# The build container

A devcontainer that provides everything `setup.sh` and `build.sh` ask for in
`docs/BUILD.md`, in the versions the patches need, without installing anything
on the host. It builds; it does not play.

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
| `deps/vkd3d/build` | vkd3d-proton (`setup.sh vkd3d`) |
| `target/x86_64-pc-windows-msvc/release/victory.exe` | the program (`setup.sh victory`) |

Play on the host, as `docs/BUILD.md` describes: `./run.sh play`. The host needs
`wine` or a Proton (`PROTON`, or the one `env.sh` finds), the card, the display,
and the kernel's GPU settings, none of which a container can supply.

## What it cannot do, and why

- **Playing.** No display, no `wine` (Proton on the host plays), and the driver
  is loaded by the host's Vulkan loader, not the container's.
- **`setup.sh wine`, `prefix`, `fsr4`.** These build a patched wineserver and
  make the prefix the host plays with, and `fsr4` copies Proton's
  `amdxc64.dll`; they belong where the playing happens.
- **The memory cap.** `build.sh` runs cargo under `systemd-run --user --scope`
  to cap its memory. A container has no user systemd, so
  `.devcontainer/standins/systemd-run` drops the scope's properties and runs the
  command: same build, same order, no cap.

`.devcontainer/standins/wine` answers `setup.sh`'s `command -v wine` check and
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
