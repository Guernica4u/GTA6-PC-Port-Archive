# Patches for vkd3d-proton and Proton's Wine (Linux, NVIDIA)

Patches written while running the game under Proton's Wine on Linux with an
NVIDIA card (RTX 4090). Each `.patch` is a `git format-patch` file; its
header says what it changes, why, what was measured, whether it is on by
default, and the exact base. They are not needed to build the game itself.

## vkd3d-proton (base: 71cae091b)

| Patch | Switch | Default |
|---|---|---|
| `vkd3d-proton/0001-...VKD3D_UBO_TAIL...` | `VKD3D_UBO_TAIL=1`: constant buffer descriptors at the end of a descriptor heap slot, a workaround for a GPU fault (Xid 31) on NVIDIA's descriptor heap path | off |
| `vkd3d-proton/0002-...VKD3D_STAGGER_DEPTH...` | `VKD3D_STAGGER_DEPTH=D`: keep D staggered submission groups in flight instead of one (D = 3 measured) | off |

0002 also applies on 71cae091b alone; both were measured together.

```sh
git clone https://github.com/HansKristian-Work/vkd3d-proton.git
cd vkd3d-proton
git checkout 71cae091b
git submodule update --init --recursive
git am /path/to/patches/vkd3d-proton/*.patch
# 64-bit Windows build with mingw-w64 (gcc), meson, ninja and glslang:
meson setup --cross-file build-win64.txt --buildtype release -Denable_tests=false build64
ninja -C build64
# -> build64/libs/d3d12/d3d12.dll and build64/libs/d3d12core/d3d12core.dll
```

`./package-release.sh` from the vkd3d-proton tree works too. Put the two DLLs
next to the game's executable (Wine looks there before the prefix's
`system32`), or in the prefix's `system32`, then set the variables. The
INFO lines (`VKD3D_DEBUG=info`) say whether a switch is on:
`VKD3D_UBO_TAIL: UBO descriptors at byte ...` and `VKD3D_STAGGER_DEPTH=...`.

`VKD3D_UBO_TAIL` changes the pipeline cache key: the first start after
switching it rebuilds the pipelines.

## Wine (base: ValveSoftware/wine e60892cc2398b0a83c332a2078c7b85e47bdb42b)

That commit is the `wine` submodule of Proton tag `proton-11.0-2e`, which
UMU-Proton-11.0-2e is built from.

| Patch | What changes | Default |
|---|---|---|
| `wine/0001-server-Store-per-process-memory-views-in-an-rbtree` | backport of upstream Wine 3217449b1f (Alexandre Julliard): memory views in a tree in the wineserver. The largest measured gain of these patches (see its header) | on (replace `wineserver`) |
| `wine/0002-ntdll-Take-the-queue-lock-...RtlWaitOnAddress` | fixes a use-after-return race between a timed-out `RtlWaitOnAddress()` and a waker (crash) | on (replace `ntdll.dll`) |
| `wine/0003-ntdll-Optionally-answer-NtGetWriteWatch-...` | experimental: write watches on shared section views behind `WINE_VIEW_WRITE_WATCH=1` and a private flag. No caller in the game's code; kept as a reference | off |

The three patches are independent of each other. 0001 changes no server
request, so the patched `wineserver` speaks the stock protocol (931) and can
replace the one of an installed UMU-Proton-11.0-2e: copy the whole Proton
folder first and change only the copy.

```sh
git clone https://github.com/ValveSoftware/wine.git proton-wine
cd proton-wine
git checkout e60892cc2398b0a83c332a2078c7b85e47bdb42b
git am /path/to/patches/wine/0001-*.patch /path/to/patches/wine/0002-*.patch
# What Proton's build does before configure:
autoreconf -fi
tools/make_specfiles
tools/make_requests            # regenerates server_protocol.h (protocol 931)
mkdir ../build64 && cd ../build64
../proton-wine/configure --enable-win64 --disable-tests --with-mingw=clang \
    --without-x --without-freetype --without-wayland --without-vulkan \
    --without-gstreamer --without-ffmpeg \
    CFLAGS='-O2 -fwrapv -fno-strict-aliasing -ffunction-sections -fdata-sections -fno-omit-frame-pointer'
make server/wineserver                          # 0001
make dlls/ntdll/x86_64-windows/ntdll.dll        # 0002 (needs a mingw cross compiler)
make dlls/ntdll/ntdll.so                        # 0003 only
```

On this Proton commit the makefiles may ask for Vulkan files that
`--without-vulkan` does not produce; creating them empty before `configure`
is enough for the targets above (`include/wine/vulkan.h`, the `loader_thunks.*` and
`vulkan_thunks.*` files and `winevulkan.spec`/`.json` of
`dlls/winevulkan`, `dlls/vulkan-1/vulkan-1.spec`).

Then, in a copy of the Proton folder: `files/bin/wineserver` (0001),
`files/lib/wine/x86_64-windows/ntdll.dll` (0002),
`files/lib/wine/x86_64-unix/ntdll.so` (0003). Check that the protocol
number in `include/wine/server_protocol.h` equals the stock server's before
using a rebuilt `wineserver`. For 0003 add `--without-unwind` (UMU's
`ntdll.so` links only libgcc_s and libc). An `ntdll.dll` or `ntdll.so`
built this way lacks the downstream changes that UMU makes to ntdll, if
any; carrying 0002 into a full Proton build is the clean way.

## Licence

vkd3d-proton and Wine are licensed under the GNU LGPL (2.1 or later). These
are patches to those projects, distributed on their own under the same
licence; no vkd3d-proton or Wine binary is distributed here. 0001 for Wine
is upstream Wine code by its author, re-fitted to Proton's tree.
