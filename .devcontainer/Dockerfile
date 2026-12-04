# syntax=docker/dockerfile:1
#
# VIctory-xmem's build container (and optional play runtime via play.sh).
#
# `docs/BUILD.md` lists the tools `setup.sh` and `build.sh` need, and most of
# them are packages a distribution does not ship in the versions the patch
# wants (clang-cl, lld-link and llvm-lib are not in Ubuntu's clang package;
# libdrm 2.4.133 and wayland-protocols 1.49 are newer than 24.04's). This
# image provides all of them, so a checkout clones and builds on any machine
# that can run a container, without touching the host's toolchains.
#
# It produces, in the checkout (through the bind mount):
#
#   deps/msvc            the Windows SDK and MSVC libraries (setup.sh sdk)
#   deps/mesa-inst       the patched RADV driver (setup.sh mesa)
#   deps/vkd3d/build     vkd3d-proton (setup.sh vkd3d)
#   target/*/release/victory.exe   the program (setup.sh victory -> build.sh)
#
# The driver is loaded by the HOST at play time, so the image's C library has to
# be no newer than the host's: Ubuntu 24.04 (glibc 2.39) is older than the
# Fedora 44 / Bazzite 44 systems this was set up on (glibc 2.42), and a library
# built against an older glibc keeps working on a newer one.

FROM ubuntu:24.04

ARG DEBIAN_FRONTEND=noninteractive

# The MSVC standard library refuses compilers older than Clang 19 (STL1000 in
# yvals_core.h) and Ubuntu 24.04 ships clang 18. apt.llvm.org also publishes the
# clang-cl and lld-link launchers the MSVC target needs, which Ubuntu's own
# clang package leaves out.
ARG LLVM_VERSION=21

ARG USERNAME=dev
ARG USER_UID=1000
ARG USER_GID=1000

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

# 1. LLVM first (its key and repository), with the launchers on PATH: build.sh
#    and the MSVC target both expect clang-cl, lld-link and llvm-lib by name.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl gnupg \
 && curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key -o /etc/apt/trusted.gpg.d/llvm.asc \
 && echo "deb https://apt.llvm.org/noble/ llvm-toolchain-noble-${LLVM_VERSION} main" \
      > /etc/apt/sources.list.d/llvm.list \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      clang-${LLVM_VERSION} \
      lld-${LLVM_VERSION} \
      llvm-${LLVM_VERSION} \
 && for tool in clang clang++ clang-cl lld-link llvm-lib llvm-ar llvm-mc llvm-objdump; do \
      src=/usr/lib/llvm-${LLVM_VERSION}/bin/${tool}; \
      [ -x "$src" ] && ln -sf "$src" /usr/local/bin/${tool} || true; \
    done \
 && clang-cl --version | head -1 \
 && lld-link --version \
 && rm -rf /var/lib/apt/lists/*

# 2. Everything setup.sh and build.sh need.
#
#    Mesa's RADV build: meson (setup.sh installs its own into deps/venv, so
#    python3-venv is what matters), ninja, flex, bison, glslangValidator, and
#    the headers `-Dplatforms=x11,wayland -Dvulkan-drivers=amd` asks for: libdrm
#    with its amdgpu part, zlib, zstd, libelf, expat, libudev, Wayland and
#    X11/XCB.
#
#    vkd3d-proton is cross-built with mingw-w64, and setup.sh checks for the
#    whole set by name, widl included (the link below gives it that name).
#
#    Vulkan's loader and vulkaninfo are here so the driver can be proven to
#    find the card where the container can see it; sudo is for the entrypoint's
#    user setup only, no step asks for it.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      autoconf \
      automake \
      binutils-mingw-w64-x86-64 \
      bison \
      build-essential \
      ca-certificates \
      flex \
      g++-mingw-w64-x86-64 \
      gcc-mingw-w64-x86-64 \
      git \
      glslang-tools \
      libdrm-dev \
      libelf-dev \
      libexpat1-dev \
      libtool \
      libudev-dev \
      libvulkan-dev \
      libvulkan1 \
      libwayland-bin \
      libwayland-dev \
      libx11-dev \
      libx11-xcb-dev \
      libxcb-dri3-dev \
      libxcb-keysyms1-dev \
      libxcb-present-dev \
      libxcb-randr0-dev \
      libxcb-shm0-dev \
      libxcb-sync-dev \
      libxcb-util-dev \
      libxcb-xfixes0-dev \
      libxcb1-dev \
      libxrandr-dev \
      libxshmfence-dev \
      libzstd-dev \
      m4 \
      meson \
      mingw-w64-tools \
      ninja-build \
      pkg-config \
      python3 \
      python3-pip \
      python3-venv \
      spirv-tools \
      sudo \
      tar \
      unzip \
      vulkan-tools \
      wayland-protocols \
      xz-utils \
      zlib1g-dev \
 && rm -rf /var/lib/apt/lists/*

# Ubuntu's mingw-w64-tools installs widl only under its target name
# (x86_64-w64-mingw32-widl); setup.sh asks for it as `widl`, so give it that name.
RUN ln -sf /usr/bin/x86_64-w64-mingw32-widl /usr/bin/widl \
 && test -x /usr/bin/widl

# mingw-w64's headers, newer than Ubuntu's: vkd3d-proton's
# libs/vkd3d-common/platform.c:302 passes PATHCCH_NONE to PathCchCombineEx, and
# mingw-w64 11 (24.04's) has no such constant, so `setup.sh vkd3d` stops with
# "'PATHCCH_NONE' undeclared". The headers are the mingw-w64 project's own; the
# compiler and its import libraries stay the distribution's, which is what the
# cross file names.
ARG MINGW_W64_VERSION=13.0.0
RUN curl -fsSL -o /tmp/mingw.tar.gz \
      "https://github.com/mingw-w64/mingw-w64/archive/refs/tags/v${MINGW_W64_VERSION}.tar.gz" \
 && tar -xzf /tmp/mingw.tar.gz -C /tmp \
 && cd "/tmp/mingw-w64-${MINGW_W64_VERSION}/mingw-w64-headers" \
 && ./configure --prefix=/usr/x86_64-w64-mingw32 --host=x86_64-w64-mingw32 \
      --with-default-msvcrt=msvcrt \
 && make install \
 && rm -rf /tmp/mingw.tar.gz "/tmp/mingw-w64-${MINGW_W64_VERSION}" \
 && grep -q PATHCCH_NONE /usr/x86_64-w64-mingw32/include/pathcch.h

# 3. libdrm 2.4.133: Mesa 26.3's RADV build wants libdrm >= 2.4.133 (its amdgpu
#    part), and Ubuntu 24.04 has 2.4.125, which stops `setup.sh mesa` at meson
#    setup with "Dependency lookup for libdrm ... failed: Invalid version".
#    Built from Mesa's own tree, amdgpu and radeon only, into /usr/local (which
#    pkg-config and the loader look in before /usr, through the PKG_CONFIG_PATH
#    below and Ubuntu's ld.so.conf). A host with 2.4.133 or newer runs what is
#    linked here.
ARG LIBDRM_VERSION=2.4.133
RUN git clone -q --depth 1 --branch libdrm-${LIBDRM_VERSION} https://gitlab.freedesktop.org/mesa/drm.git /tmp/drm \
 && cd /tmp/drm \
 && meson setup build --libdir=lib -Dprefix=/usr/local -Dbuildtype=release \
      -Damdgpu=enabled -Dradeon=enabled -Dintel=disabled -Dnouveau=disabled \
      -Dvmwgfx=disabled -Dtests=false -Dman-pages=disabled \
 && ninja -C build \
 && ninja -C build install \
 && ldconfig \
 && rm -rf /tmp/drm

# 4. wayland-protocols 1.49: Mesa 26.3 asks for >= 1.49 whenever the Wayland
#    platform is built (meson.build: dep_wl_protocols), and Ubuntu 24.04 has
#    1.34. It is a set of XML files and its own meson project, so it installs
#    into /usr/local/share next to libdrm's files.
ARG WAYLAND_PROTOCOLS_VERSION=1.49
RUN git clone -q --depth 1 --branch ${WAYLAND_PROTOCOLS_VERSION} https://gitlab.freedesktop.org/wayland/wayland-protocols.git /tmp/wp \
 && cd /tmp/wp \
 && meson setup build --prefix=/usr/local -Dtests=false \
 && ninja -C build install \
 && rm -rf /tmp/wp

ENV PKG_CONFIG_PATH=/usr/local/lib/pkgconfig:/usr/local/share/pkgconfig
RUN pkg-config --atleast-version=${LIBDRM_VERSION} libdrm \
 && pkg-config --atleast-version=${WAYLAND_PROTOCOLS_VERSION} wayland-protocols \
 && printf 'libdrm %s, wayland-protocols %s\n' \
      "$(pkg-config --modversion libdrm)" "$(pkg-config --modversion wayland-protocols)"

# 5. Two of the tools setup.sh and build.sh touch describe RUNNING the game, and
#    a container has neither: `systemd-run --user` (no user systemd to ask) and
#    `wine` (the Wine that plays, and the one a patched wineserver is built
#    from). .devcontainer/standins holds a marked stand-in for each: the first
#    drops the scope's options and runs the command it was given, the second
#    answers the check and says what to do instead if a step that needs Wine is
#    asked for inside this container. Neither build nor checkout is changed.
#    The stand-ins are named .sh for the repository's own reason (an asset
#    policy that allows listed extensions): the sweep picks them up by name and
#    the image gives each its real one back.
COPY standins/systemd-run.sh /usr/local/bin/systemd-run
COPY standins/wine.sh /usr/local/bin/wine
RUN chmod 0755 /usr/local/bin/systemd-run /usr/local/bin/wine \
 && systemd-run --user --scope --collect -q -p MemoryMax=1G -- true \
 && head -1 /usr/local/bin/systemd-run

# 6. sccache: a compilation cache, because the checkout is big and a dozen
#    worktrees may build it at once. It is keyed on the compiler's arguments, so
#    the Windows target's objects are shared between containers; it is a
#    wrapper, not a dependency, and `RUSTC_WRAPPER=` empties it again.
ARG SCCACHE_VERSION=0.20.1
ARG SCCACHE_SHA256=c9f6c5a3ae84d9da0956b28c357a365827bda33f3383647fc0b67484c74a5ea9
RUN curl -fsSL -o /tmp/sccache.tar.gz \
      "https://github.com/mozilla/sccache/releases/download/v${SCCACHE_VERSION}/sccache-v${SCCACHE_VERSION}-x86_64-unknown-linux-musl.tar.gz" \
 && echo "${SCCACHE_SHA256}  /tmp/sccache.tar.gz" | sha256sum -c --status \
 && tar -xzf /tmp/sccache.tar.gz -C /tmp \
 && install -m 0755 "/tmp/sccache-v${SCCACHE_VERSION}-x86_64-unknown-linux-musl/sccache" /usr/local/bin/sccache \
 && rm -rf /tmp/sccache.tar.gz "/tmp/sccache-v${SCCACHE_VERSION}-x86_64-unknown-linux-musl" \
 && sccache --version

# 7. Non-root user: setup.sh refuses to run as root (it says why), and the
#    devcontainer CLI maps this uid onto the host user, which keeps the
#    bind-mounted checkout writable and the build's files the host user's.
RUN userdel -r ubuntu 2>/dev/null || true \
 && groupdel ubuntu 2>/dev/null || true \
 && groupadd --gid ${USER_GID} ${USERNAME} \
 && useradd --uid ${USER_UID} --gid ${USER_GID} --create-home --shell /bin/bash ${USERNAME} \
 && groupadd -f render \
 && usermod -aG video,render ${USERNAME} \
 && echo "${USERNAME} ALL=(ALL) NOPASSWD:ALL" > /etc/sudoers.d/${USERNAME} \
 && chmod 0440 /etc/sudoers.d/${USERNAME} \
 && sudo -u ${USERNAME} bash -lc 'id'

# 8. What playing needs, which is not what building needs. Building talks to the
#    MSVC toolchain; playing runs a Wine from the host's Proton against this
#    container's Wayland socket, and for that the Steam Linux Runtime would
#    normally supply the client libraries: xkbcommon for the Wayland driver's
#    keymap, PulseAudio for mmdevapi, ALSA, freetype and fontconfig for text,
#    gnutls for the network. They appear in no build and cost little, so they are
#    one layer; an image built only for building could drop it.
#
#    The i386 half is for Proton's 32-bit side: without it wine stops with
#    `/lib/ld-linux.so.2: could not open` before it prints its own banner.
#
#    The Vulkan driver is Mesa's RADV, from the distribution rather than from
#    this checkout: an image with no ICD has `vkCreateInstance: Found no
#    drivers!`, and the title then never creates its device, so it hangs at
#    "title pipelines known" with no error of its own. The patched Mesa that
#    `./setup.sh mesa` builds is for testing; playing needs a working fallback
#    driver for both architectures.
RUN dpkg --add-architecture i386 \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      libasound2t64 \
      libc6:i386 \
      libdbus-1-3 \
      libfontconfig1 \
      libfreetype6 \
      libgnutls30 \
      libpulse0 \
      libstdc++6:i386 \
      libvulkan1:i386 \
      libx11-6 \
      libxcb1 \
      libxcursor1 \
      libxext6 \
      libxfixes3 \
      libxi6 \
      libxinerama1 \
      libxkbfile1 \
      libxkbcommon0 \
      libxrandr2 \
      mesa-vulkan-drivers \
      mesa-vulkan-drivers:i386 \
      weston \
 && rm -rf /var/lib/apt/lists/* \
 && for lib in libpulse.so.0 libxkbcommon.so.0 libfreetype.so.6 libasound.so.2 libfontconfig.so.1 libX11.so.6 libXi.so.6 libXcursor.so.1 libXfixes.so.3 libXinerama.so.1 libXrandr.so.2; do \
      ldconfig -p | grep -q "${lib}" || { echo "play runtime: no ${lib}" >&2; exit 1; }; \
    done \
 && ldconfig -p | grep -q 'ld-linux.so.2' \
 && ls /usr/share/vulkan/icd.d/radeon_icd*.json >/dev/null \
 && command -v weston >/dev/null || { echo "play runtime: no weston (headless fallback)" >&2; exit 1; } \
 && echo "play runtime: $(ldconfig -p | grep -c 'libpulse\.so') pulse, $(ldconfig -p | grep -c 'libxkbcommon\.so') xkbcommon, X client libs, 32-bit loader, $(ls /usr/share/vulkan/icd.d/*icd*.json | wc -l) ICD(s), weston"
