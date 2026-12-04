#!/bin/sh
# devcontainer stand-in: Wine is not in the build container.
#
# setup.sh asks for `wine` on PATH and build.sh hands it to the target runner,
# but both are about PLAYING: setup.sh wine builds a patched wineserver, prefix
# makes the prefix, fsr4 copies Proton's bridge. In a build container those are
# the host's job, so this answers `command -v wine` and stops, loudly, if a step
# that really needs Wine is asked for here.
echo "wine: not in the build container." >&2
echo "      Build here (sdk dlls mesa vkd3d victory), play on the host;" >&2
echo "      or set PROTON_DIR=/path/to/proton to skip setup.sh wine/prefix." >&2
exit 1
