# Shared helpers for larp Linux build, setup, and launch scripts.
# Sourced by linux/build.sh, linux/setup.sh, and linux/run.sh.

larp_repo_root() {
  local script_dir
  script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
  (cd "$script_dir/.." && pwd -P)
}

larp_abspath() {
  local p="$1"
  if command -v realpath >/dev/null 2>&1; then
    realpath -m "$p"
  elif command -v readlink >/dev/null 2>&1; then
    readlink -f "$p" 2>/dev/null || printf '%s\n' "$p"
  else
    printf '%s\n' "$p"
  fi
}

larp_is_inside_repo() {
  local candidate repo
  candidate="$(larp_abspath "$1")"
  repo="$(larp_abspath "$2")"
  [[ "$candidate" == "$repo" || "$candidate" == "$repo/"* ]]
}

larp_toolchain_channel() {
  local repo_root="$1"
  local file="$repo_root/rust-toolchain.toml"
  local channel=""
  if [[ -f "$file" ]]; then
    channel="$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$file" | head -n 1)"
  fi
  printf '%s\n' "${channel:-1.98.1}"
}

larp_to_wine_path() {
  local abs
  abs="$(larp_abspath "$1")"
  printf 'Z:%s\n' "${abs//\//\\}"
}

# Sources linux.env (variables already set in the environment keep their
# values), then sets LARP_LINUX_DATA and LARP_LINUX_CACHE where they are still
# unset. One function, so that a `declare` in linux.env reaches the defaults.
larp_load_dirs() {
  local cfg="${LARP_LINUX_CONFIG:-${XDG_CONFIG_HOME:-$HOME/.config}/larp/linux.env}"
  local -a saved_names=()
  local -A saved_vals=()
  local var

  # Preserve caller-provided environment overrides when sourcing linux.env defaults.
  while IFS= read -r var; do
    [[ -n "$var" ]] || continue
    if [[ -n "${!var+x}" ]]; then
      saved_names+=("$var")
      saved_vals["$var"]="${!var}"
    fi
  done < <(compgen -e LARP_ || true; printf '%s\n' WINEPREFIX PROTONPATH GAMEID VKD3D_CONFIG RADV_EXPERIMENTAL)

  if [[ -f "$cfg" && "$cfg" != "/dev/null" ]]; then
    local allexport_was=0
    [[ $- == *a* ]] && allexport_was=1
    set -a
    # shellcheck source=/dev/null
    source "$cfg"
    if [[ "$allexport_was" -eq 0 ]]; then
      set +a
    fi
  fi

  for var in "${saved_names[@]}"; do
    export "$var=${saved_vals[$var]}"
  done

  if [[ -n "${LARP_HOME:-}" ]]; then
    LARP_LINUX_DATA="${LARP_LINUX_DATA:-$LARP_HOME}"
    LARP_LINUX_CACHE="${LARP_LINUX_CACHE:-$LARP_HOME/cache}"
  else
    LARP_LINUX_DATA="${LARP_LINUX_DATA:-${XDG_DATA_HOME:-$HOME/.local/share}/larp}"
    LARP_LINUX_CACHE="${LARP_LINUX_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/larp}"
  fi
}

larp_load_config() {
  local repo_root="$1"
  larp_load_dirs

  if larp_is_inside_repo "$LARP_LINUX_DATA" "$repo_root"; then
    printf 'error: LARP_LINUX_DATA (%s) must be outside the larp repo (%s) because of .larp-root.\n' "$LARP_LINUX_DATA" "$repo_root" >&2
    return 1
  fi
  if larp_is_inside_repo "$LARP_LINUX_CACHE" "$repo_root"; then
    printf 'error: LARP_LINUX_CACHE (%s) must be outside the larp repo (%s) because of .larp-root.\n' "$LARP_LINUX_CACHE" "$repo_root" >&2
    return 1
  fi

  export WINEPREFIX="${WINEPREFIX:-$LARP_LINUX_DATA/pfx}"
  if larp_is_inside_repo "$WINEPREFIX" "$repo_root"; then
    printf 'error: WINEPREFIX (%s) must be outside the larp repo (%s) because of .larp-root.\n' "$WINEPREFIX" "$repo_root" >&2
    return 1
  fi

  export LARP_LINUX_DATA
  export LARP_LINUX_CACHE
  export LARP_LINUX_DLSS_DIR="${LARP_LINUX_DLSS_DIR:-$LARP_LINUX_DATA/dlss}"
  export LARP_LINUX_LOG="${LARP_LINUX_LOG:-$LARP_LINUX_DATA/play.log}"
}

larp_find_proton() {
  if [[ -n "${PROTONPATH:-}" ]]; then
    if [[ -f "$PROTONPATH/proton" ]]; then
      printf '%s\n' "$PROTONPATH"
      return 0
    fi
    return 1
  fi

  local steam_roots=(
    "$HOME/.local/share/Steam"
    "$HOME/.steam/root"
    "$HOME/.steam/steam"
    "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam"
  )
  # Also discover secondary Steam library folders from libraryfolders.vdf (#720).
  local -a library_roots=()
  local -A seen_roots=()
  local root vdf lib cand
  for root in "${steam_roots[@]}"; do
    [[ -d "$root" ]] || continue
    if [[ -z "${seen_roots[$root]:-}" ]]; then
      seen_roots["$root"]=1
      library_roots+=("$root")
    fi
    for vdf in "$root/steamapps/libraryfolders.vdf" "$root/config/libraryfolders.vdf"; do
      [[ -r "$vdf" ]] || continue
      while IFS= read -r lib; do
        [[ -n "$lib" && -d "$lib" ]] || continue
        if [[ -z "${seen_roots[$lib]:-}" ]]; then
          seen_roots["$lib"]=1
          library_roots+=("$lib")
        fi
      done < <(sed -n 's/^[[:space:]]*"path"[[:space:]]*"\([^"]*\)".*/\1/p' "$vdf" | sed 's/\\\\/\//g')
    done
  done

  for root in "${library_roots[@]}"; do
    cand="$root/steamapps/common/Proton - Experimental"
    if [[ -f "$cand/proton" ]]; then
      printf '%s\n' "$cand"
      return 0
    fi
  done

  for root in "${library_roots[@]}"; do
    while IFS= read -r cand; do
      if [[ -f "$cand/proton" ]]; then
        printf '%s\n' "$cand"
        return 0
      fi
    done < <(compgen -G "$root/steamapps/common/Proton *" 2>/dev/null | sort -r)

    while IFS= read -r cand; do
      if [[ -f "$cand/proton" ]]; then
        printf '%s\n' "$cand"
        return 0
      fi
    done < <(compgen -G "$root/compatibilitytools.d/GE-Proton*" "$root/compatibilitytools.d/proton-cachyos*" 2>/dev/null | sort -r)
  done

  while IFS= read -r cand; do
    if [[ -f "$cand/proton" ]]; then
      printf '%s\n' "$cand"
      return 0
    fi
  done < <(compgen -G "/usr/share/steam/compatibilitytools.d/proton-*" "/usr/share/steam/compatibilitytools.d/GE-Proton*" 2>/dev/null | sort -r)

  return 1
}

larp_detect_gpu() {
  local override="${LARP_LINUX_GPU:-auto}"
  override="${override,,}"
  case "$override" in
    nvidia|amd)
      printf '%s\n' "$override"
      return 0
      ;;
  esac

  local vendor_file vendor has_nvidia=0 has_amd=0
  for vendor_file in /sys/class/drm/card*/device/vendor; do
    [[ -r "$vendor_file" ]] || continue
    vendor="$(<"$vendor_file")"
    vendor="${vendor,,}"
    case "$vendor" in
      0x10de) has_nvidia=1 ;;
      0x1002) has_amd=1 ;;
    esac
  done

  if [[ "$has_nvidia" -eq 1 ]]; then
    printf 'nvidia\n'
  elif [[ "$has_amd" -eq 1 ]]; then
    printf 'amd\n'
  else
    printf 'unknown\n'
  fi
}

larp_wine_system32_dir() {
  printf '%s/pfx/drive_c/windows/system32\n' "$WINEPREFIX"
}

larp_has_native_d3dcompiler() {
  local dll size
  dll="$(larp_wine_system32_dir)/d3dcompiler_47.dll"
  [[ -f "$dll" ]] || return 1
  if command -v stat >/dev/null 2>&1; then
    size="$(stat -c '%s' "$dll" 2>/dev/null || echo 0)"
  else
    size="$(wc -c < "$dll" 2>/dev/null || echo 0)"
  fi
  [[ "$size" -ge 1000000 ]]
}
larp_has_old_d3dcompiler() {
  local dll
  dll="$(larp_wine_system32_dir)/d3dcompiler_47.dll"
  [[ -f "$dll" ]] && [[ "$(sha256sum "$dll" | cut -d ' ' -f 1)" == "e994847e01a6f1e4cbdc5a864616ac262f67ee4f14db194984661a8d927ab7f4" ]]
}


larp_find_nvidia_wine_dir() {
  local dirs=(
    "/run/opengl-driver/lib/nvidia/wine"
    "/usr/lib/nvidia/wine"
    "/usr/lib64/nvidia/wine"
    "/usr/lib/x86_64-linux-gnu/nvidia/wine"
    "/usr/lib/x86_64-linux-gnu/GL/default/lib/nvidia/wine"
  )
  local d
  for d in "${dirs[@]}"; do
    if [[ -d "$d" ]]; then
      printf '%s\n' "$d"
      return 0
    fi
  done
  return 1
}

larp_collect_pv_paths() {
  local -a raw_paths=()
  local item existing target parent

  if [[ -n "${PRESSURE_VESSEL_FILESYSTEMS_RW:-}" ]]; then
    IFS=':' read -r -a existing <<< "$PRESSURE_VESSEL_FILESYSTEMS_RW"
    raw_paths+=("${existing[@]}")
  fi

  for item in "$@"; do
    [[ -n "$item" ]] || continue
    if [[ -e "$item" ]]; then
      if [[ -L "$item" ]]; then
        target="$(realpath -e "$item" 2>/dev/null || true)"
        if [[ -n "$target" ]]; then
          parent="$target"
          [[ -f "$parent" ]] && parent="$(dirname "$parent")"
          raw_paths+=("$parent")
        fi
      fi
      parent="$(larp_abspath "$item")"
      [[ -f "$parent" ]] && parent="$(dirname "$parent")"
      raw_paths+=("$parent")
    else
      raw_paths+=("$(larp_abspath "$item")")
    fi
  done

  local -A seen=()
  local -a filtered=()
  local p
  for p in "${raw_paths[@]}"; do
    [[ -n "$p" && "$p" != *:* ]] || continue
    case "$p" in
      /|/home|/home/*|/tmp|/tmp/*|/usr|/usr/*|/var|/var/*|/etc|/etc/*|/run|/run/*|/dev|/dev/*|/proc|/proc/*|/sys|/sys/*|/nix|/nix/*)
        continue
        ;;
    esac
    if [[ -z "${seen[$p]:-}" ]]; then
      seen["$p"]=1
      filtered+=("$p")
    fi
  done

  local IFS=':'
  printf '%s\n' "${filtered[*]:-}"
}

# The cache directory larp_load_config settles on, without its checks. A script
# that has not loaded the configuration (build.sh) gets it from a subshell, so
# that nothing from linux.env reaches its environment.
larp_cache_dir() {
  if [[ -n "${LARP_LINUX_CACHE:-}" ]]; then
    printf '%s\n' "$LARP_LINUX_CACHE"
  else
    (larp_load_dirs >/dev/null && printf '%s\n' "$LARP_LINUX_CACHE")
  fi
}

# Every file of the checkout that flake.nix reads, itself included. All of
# them sit in the root of the checkout.
LARP_NIX_FLAKE_FILES=(flake.nix flake.lock)

# Percent-encodes a path for use in a `path:` flake reference, which is a URL:
# a space, `#`, `?` or `%` in it would otherwise be misread or rejected.
larp_url_encode_path() {
  local LC_ALL=C s="$1" out="" c i
  for ((i = 0; i < ${#s}; i++)); do
    c="${s:i:1}"
    case "$c" in
      [A-Za-z0-9/._~-]) out+="$c" ;;
      *)
        printf -v c '%%%02X' "'$c"
        out+="$c"
        ;;
    esac
  done
  printf '%s\n' "$out"
}

# Re-runs the calling script inside the flake's dev shell. Returns 1 when that
# cannot be done, so that the caller reports the missing tools itself.
#
# Nix copies the whole directory of a `path:` flake into the store, one copy
# per state of the tree: target/, .git and anything untracked, so each change
# leaves a new copy behind. So the dev shell is evaluated from a copy of
# LARP_NIX_FLAKE_FILES alone, in <cache dir>/nix-flake/<hash of those files>.
#
# A copy is filled in a staging.* directory beside it and renamed into place,
# and the scripts do not write to it again, so those started together or from
# checkouts with other flakes never see a half-written or foreign one. Nix
# does write to it once when the checkout has no flake.lock: the lock it
# resolves goes into the copy, not the checkout. Copies of earlier flakes, and
# the staging.* directory of a run killed while filling one, are left behind
# (about 2 KiB each).
larp_reexec_in_nix() {
  local repo_root="$1"
  local script_path="$2"
  shift 2
  if [[ "${LARP_NO_NIX_AUTO:-0}" == "1" || "${LARP_IN_NIX_SHELL:-0}" == "1" ]]; then
    return 1
  fi
  if ! command -v nix >/dev/null 2>&1; then
    return 1
  fi
  # Release folders ship the scripts without the flake.
  if [[ ! -f "$repo_root/flake.nix" ]]; then
    return 1
  fi

  local base sums key flake_dir staging file
  local -a files=()
  for file in "${LARP_NIX_FLAKE_FILES[@]}"; do
    if [[ -f "$repo_root/$file" ]]; then
      files+=("$file")
    fi
  done
  if [[ "${#files[@]}" -eq 0 ]] || ! sums="$(cd "$repo_root" && sha256sum "${files[@]}")"; then
    printf 'warning: cannot hash the flake files in %s; not entering nix develop.\n' "$repo_root" >&2
    return 1
  fi
  key="$(sha256sum <<< "$sums")" || return 1
  key="${key:0:16}"
  [[ "${#key}" -eq 16 ]] || return 1

  base="$(larp_cache_dir "$repo_root")/nix-flake" || return 1
  mkdir -p "$base" || return 1
  # Nix refuses a flake directory that is a symlink.
  base="$(cd "$base" && pwd -P)" || return 1
  flake_dir="$base/$key"
  if [[ ! -d "$flake_dir" ]]; then
    staging="$(mktemp -d "$base/staging.XXXXXX")" || return 1
    for file in "${files[@]}"; do
      if ! cp "$repo_root/$file" "$staging/$file"; then
        rm -rf "$staging"
        return 1
      fi
    done
    # Fails when another script got there first; its copy is the same.
    mv -T "$staging" "$flake_dir" 2>/dev/null || rm -rf "$staging"
    [[ -d "$flake_dir" ]] || return 1
  fi

  export LARP_IN_NIX_SHELL=1
  exec nix develop "path:$(larp_url_encode_path "$flake_dir")" -c "$script_path" "$@"
}

# Keeping the screen awake while the game runs. The game reads gamepads
# through Wine, which the display server does not count as user activity, and
# Wine's power-request calls (SetThreadExecutionState, PowerSetRequest) are
# stubs, so nothing else stops the screensaver or DPMS from blanking the
# screen mid-game. LARP_LINUX_INHIBIT_IDLE=0 turns this off.
#
# Two mechanisms, each one a no-op where it does not apply:
#   * GNOME and KDE sessions (Wayland or X11): a session-bus inhibitor, held
#     by gnome-session-inhibit / kde-inhibit. Such an inhibitor lasts only as
#     long as the D-Bus connection that asked for it, so a one-shot `gdbus
#     call` would release it at once; the tool stays up around a watchdog
#     command that ends when this script does.
#   * X11 sessions without a running session inhibitor: the X server's own
#     screensaver and DPMS are switched off and put back to what `xset q`
#     reported, for desktops without an inhibitor service (tiling window
#     managers). Not under gamescope (Steam Deck Game Mode): xset there
#     reaches only its nested Xwayland. The old settings are also saved to
#     $XDG_RUNTIME_DIR, one file per display, so the next launch on that
#     display restores them after a SIGKILL, whether or not it changes them
#     again.
LARP_IDLE_HOLDER_PID=""
LARP_IDLE_XSET_TIMEOUT=""
LARP_IDLE_XSET_CYCLE=""
LARP_IDLE_XSET_DPMS=0
LARP_IDLE_XSET_SAVED=""

larp_inhibit_idle_enabled() {
  local value="${LARP_LINUX_INHIBIT_IDLE:-1}"
  value="${value,,}"
  [[ "$value" != "0" && "$value" != "off" && "$value" != "false" && "$value" != "no" ]]
}

# Prints "<screensaver timeout> <cycle> <dpms: on|off|none>" from `xset q`;
# fails when the X server does not answer.
larp_xset_idle_state() {
  local line timeout="" cycle="" dpms="none"
  while IFS= read -r line; do
    if [[ "$line" =~ timeout:[[:space:]]*([0-9]+)[[:space:]]+cycle:[[:space:]]*([0-9]+) ]]; then
      timeout="${BASH_REMATCH[1]}"
      cycle="${BASH_REMATCH[2]}"
    elif [[ "$line" == *"DPMS is Enabled"* ]]; then
      dpms="on"
    elif [[ "$line" == *"DPMS is Disabled"* ]]; then
      dpms="off"
    fi
  done < <(xset q 2>/dev/null)
  [[ -n "$timeout" ]] || return 1
  printf '%s %s %s\n' "$timeout" "$cycle" "$dpms"
}

# Succeeds while the inhibitor started by larp_inhibit_idle_start is still a
# running child of this shell; a PID that has exited may belong to another
# process by now.
larp_idle_holder_running() {
  [[ -n "$LARP_IDLE_HOLDER_PID" ]] || return 1
  local running
  running=" $(jobs -pr) "
  running="${running//$'\n'/ }"
  [[ "$running" == *" $LARP_IDLE_HOLDER_PID "* ]]
}

# Succeeds when the X server's screensaver and DPMS are the ones that blank
# this screen and xset is there to change them.
larp_xset_applies() {
  local desktop=":${XDG_CURRENT_DESKTOP:-}:"
  desktop="${desktop^^}"
  [[ -n "${DISPLAY:-}" && -z "${WAYLAND_DISPLAY:-}" && "${XDG_SESSION_TYPE:-x11}" != "wayland" ]] \
    && [[ -z "${GAMESCOPE_WAYLAND_DISPLAY:-}" && "$desktop" != *:GAMESCOPE:* ]] \
    && command -v xset >/dev/null 2>&1
}

# Prints the file that holds the settings to put back on this display; fails
# without $XDG_RUNTIME_DIR or $DISPLAY.
larp_xset_saved_file() {
  [[ -n "${XDG_RUNTIME_DIR:-}" && -n "${DISPLAY:-}" ]] || return 1
  printf '%s/larp-xset-idle-%s\n' "$XDG_RUNTIME_DIR" "${DISPLAY//[^A-Za-z0-9._-]/_}"
}

# Prints the start time of process <pid> (field 22 of /proc/<pid>/stat, in
# clock ticks since boot); fails without /proc or that process.
larp_proc_start_time() {
  local stat
  local -a fields
  { read -r stat < "/proc/$1/stat"; } 2>/dev/null || return 1
  # The command name (field 2) is in parentheses and may hold spaces.
  read -r -a fields <<< "${stat##*) }"
  [[ "${fields[19]:-}" =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "${fields[19]}"
}

# Puts back the settings a launcher that was killed (SIGKILL) left in <file>:
# "<pid> <start time or -> <display> <timeout or -> <cycle or ->
# <dpms: 1 if switched off>". Fails while that launcher is still running; the
# settings are its to restore.
larp_xset_restore_saved() {
  local file="$1" pid="" start="" display="" timeout="" cycle="" dpms="" now
  [[ -f "$file" ]] || return 0
  read -r pid start display timeout cycle dpms < "$file" || true
  if [[ "$pid" =~ ^[0-9]+$ ]] && kill -0 "$pid" 2>/dev/null; then
    # Another process may have the dead launcher's PID by now; the start time
    # tells them apart. Without /proc, the PID alone has to do.
    now="$(larp_proc_start_time "$pid")" || now="-"
    [[ "$start" != "-" && "$now" != "-" && "$start" != "$now" ]] || return 1
  fi
  if [[ "$display" == "$DISPLAY" ]]; then
    [[ "$timeout" == "-" ]] || xset s "$timeout" "$cycle" 2>/dev/null || true
    [[ "$dpms" != "1" ]] || xset +dpms 2>/dev/null || true
  fi
  rm -f "$file"
  return 0
}

# Switches the X server's screensaver and DPMS off, recording the old settings
# in <saved file> (none if empty).
larp_xset_idle_start() {
  local saved="$1" state timeout cycle dpms start
  state="$(larp_xset_idle_state)" || return 0
  read -r timeout cycle dpms <<< "$state"

  # What will be changed is recorded first, so that a signal arriving while
  # xset runs still finds it to put back.
  [[ "$timeout" -eq 0 ]] || { LARP_IDLE_XSET_TIMEOUT="$timeout"; LARP_IDLE_XSET_CYCLE="$cycle"; }
  [[ "$dpms" != "on" ]] || LARP_IDLE_XSET_DPMS=1
  [[ -n "$LARP_IDLE_XSET_TIMEOUT" || "$LARP_IDLE_XSET_DPMS" -eq 1 ]] || return 0
  start="$(larp_proc_start_time "$$")" || start="-"
  if [[ -n "$saved" ]] && printf '%s %s %s %s %s %s\n' "$$" "$start" "$DISPLAY" \
    "${LARP_IDLE_XSET_TIMEOUT:--}" "${LARP_IDLE_XSET_CYCLE:--}" "$LARP_IDLE_XSET_DPMS" \
    > "$saved" 2>/dev/null; then
    LARP_IDLE_XSET_SAVED="$saved"
  fi

  if [[ -n "$LARP_IDLE_XSET_TIMEOUT" ]] && ! xset s off 2>/dev/null; then
    LARP_IDLE_XSET_TIMEOUT=""
  fi
  if [[ "$LARP_IDLE_XSET_DPMS" -eq 1 ]] && ! xset -dpms 2>/dev/null; then
    LARP_IDLE_XSET_DPMS=0
  fi
  if [[ -n "$LARP_IDLE_XSET_TIMEOUT" || "$LARP_IDLE_XSET_DPMS" -eq 1 ]]; then
    printf 'info: keeping the screen awake while the game runs (xset; restored on exit).\n' >&2
  fi
}

# Call as `larp_inhibit_idle_start || true`: a failure here (a closed standard
# error, say) must not stop the game from starting.
larp_inhibit_idle_start() {
  # Settings a killed launcher left changed are put back first, also when
  # this launch will not change them (turned off, or an inhibitor is held).
  local saved="" saved_owned=0
  if saved="$(larp_xset_saved_file)"; then
    larp_xset_restore_saved "$saved" || saved_owned=1
  fi
  larp_inhibit_idle_enabled || return 0

  local desktop=":${XDG_CURRENT_DESKTOP:-}:" tool=""
  desktop="${desktop^^}"
  local -a inhibitor=()
  case "$desktop" in
    *:GNOME:*)
      tool="gnome-session-inhibit"
      inhibitor=(gnome-session-inhibit --inhibit idle --reason "larp is running")
      ;;
    *:KDE:*)
      tool="kde-inhibit"
      inhibitor=(kde-inhibit --power --screenSaver)
      ;;
  esac
  if [[ -n "$tool" ]] && command -v "$tool" >/dev/null 2>&1; then
    # shellcheck disable=SC2016 # expanded by the inner bash
    "${inhibitor[@]}" bash -c 'while kill -0 "$1" 2>/dev/null; do sleep 1; done' _ "$$" \
      >/dev/null 2>&1 &
    LARP_IDLE_HOLDER_PID=$!
    # Without a session bus the tool fails at once.
    sleep 0.5
    if larp_idle_holder_running; then
      printf 'info: keeping the screen awake while the game runs (%s).\n' "$tool" >&2
    else
      LARP_IDLE_HOLDER_PID=""
      printf 'info: %s exited at once, so it is not keeping the screen awake.\n' "$tool" >&2
    fi
  elif [[ -n "$tool" ]]; then
    printf 'info: %s is not installed, so the desktop may blank the screen mid-game (gamepad input is not idle input).\n' "$tool" >&2
  fi

  # A desktop that holds an inhibitor manages the X server's settings itself;
  # a launcher still running on this display has already changed them.
  if [[ -z "$LARP_IDLE_HOLDER_PID" && "$saved_owned" -eq 0 ]] && larp_xset_applies; then
    larp_xset_idle_start "$saved"
  fi
  return 0
}

# Undoes larp_inhibit_idle_start; safe to call more than once.
larp_inhibit_idle_stop() {
  if larp_idle_holder_running; then
    # Not waited for: an inhibitor that ignored SIGTERM must not keep the
    # launcher from exiting; its watchdog ends within a second of that.
    kill "$LARP_IDLE_HOLDER_PID" 2>/dev/null || true
  fi
  LARP_IDLE_HOLDER_PID=""
  if [[ -n "$LARP_IDLE_XSET_TIMEOUT" ]]; then
    xset s "$LARP_IDLE_XSET_TIMEOUT" "$LARP_IDLE_XSET_CYCLE" 2>/dev/null || true
    LARP_IDLE_XSET_TIMEOUT=""
  fi
  if [[ "$LARP_IDLE_XSET_DPMS" -eq 1 ]]; then
    xset +dpms 2>/dev/null || true
    LARP_IDLE_XSET_DPMS=0
  fi
  if [[ -n "$LARP_IDLE_XSET_SAVED" ]]; then
    rm -f "$LARP_IDLE_XSET_SAVED"
    LARP_IDLE_XSET_SAVED=""
  fi
  return 0
}
