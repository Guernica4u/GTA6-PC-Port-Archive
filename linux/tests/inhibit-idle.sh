#!/usr/bin/env bash
# Tests that linux/run.sh keeps the screen awake while the game runs and leaves
# the user's settings as they were (linux/common.sh: larp_inhibit_idle_*).
# Everything the launcher would talk to is a stand-in on a private PATH, and
# the launcher runs under `env -i`: no real xset, D-Bus session or X display is
# reachable from here.
#
#   ./linux/tests/inhibit-idle.sh
#
# LINUX_SRC=<dir with run.sh and common.sh> tests another copy of the scripts.
#
# No `set -e`: a failed assertion must not stop the ones after it.
set -uo pipefail

TESTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
LINUX_SRC="${LINUX_SRC:-$TESTS_DIR/..}"

WORK="$(cd "$(mktemp -d)" && pwd -P)"
cleanup() {
  [[ -z "${KEEP:-}" ]] || { echo "kept $WORK" >&2; return; }
  # A case that failed half-way may have left stand-ins running.
  pkill -f -- "$WORK/" 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT

FAILED=0

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  FAILED=1
}

assert_eq() {
  local what="$1" expected="$2" actual="$3"
  if [[ "$expected" == "$actual" ]]; then
    printf 'ok: %s\n' "$what"
  else
    fail "$what"
    printf '  expected: %s\n  actual:   %s\n' "$expected" "$actual" >&2
  fi
}

# --- the private PATH -------------------------------------------------------

BIN="$WORK/bin"
mkdir -p "$BIN"
for tool in bash env dirname basename mkdir mktemp rm sed tr realpath cat sleep \
  nproc tail head cut grep awk uname id ls date find sort seq touch pkill; do
  path="$(command -v "$tool" 2>/dev/null || true)"
  [[ "$path" == /* ]] && ln -s "$path" "$BIN/$tool"
done

# A model of the X server's screensaver and DPMS, kept in $XSET_STATE as
# "<timeout> <cycle> <dpms: on|off|none>". It reads and prints what `xset q`
# does, and records every call in $LOG/xset.calls.
cat > "$BIN/xset" <<'EOF'
#!/usr/bin/env bash
[[ -n "${XSET_NOLOG:-}" ]] || printf '%s\n' "$*" >> "$LOG/xset.calls"
[[ "${DISPLAY:-}" == ":fake" ]] || { echo "xset: unable to open display" >&2; exit 1; }
read -r timeout cycle dpms < "$XSET_STATE"
case "$*" in
  q)
    printf 'Keyboard Control:\n  auto repeat:  on    key click percent:  0    LED mask:  00000000\n'
    printf 'Screen Saver:\n  prefer blanking:  yes    allow exposures:  yes\n'
    printf '  timeout:  %s    cycle:  %s\nColors:\n  default colormap:  0x20    BlackPixel:  0x0    WhitePixel:  0xffffff\n' "$timeout" "$cycle"
    printf 'DPMS (Display Power Management Signaling):\n'
    case "$dpms" in
      none) printf '  Server does not have the DPMS Extension\n' ;;
      on) printf '  Standby: 600    Suspend: 600    Off: 600\n  DPMS is Enabled\n  Monitor is On\n' ;;
      off) printf '  Standby: 600    Suspend: 600    Off: 600\n  DPMS is Disabled\n' ;;
    esac
    exit 0
    ;;
esac
[[ -z "${XSET_FAIL:-}" ]] || exit 1
case "$*" in
  "s off") timeout=0 ;;
  "s "[0-9]*" "[0-9]*) set -- $*; timeout="$2"; cycle="$3" ;;
  "-dpms") [[ "$dpms" != none ]] || { echo "server does not have extension for -dpms option" >&2; exit 1; }; dpms=off ;;
  "+dpms") [[ "$dpms" != none ]] || exit 1; dpms=on ;;
  *) echo "xset stand-in: unexpected arguments: $*" >&2; exit 2 ;;
esac
printf '%s %s %s\n' "$timeout" "$cycle" "$dpms" > "$XSET_STATE"
EOF

# gnome-session-inhibit and kde-inhibit: record the arguments, run the command
# given after the options as a child (as the real tools do), and mark
# themselves alive until they are killed.
for tool in gnome-session-inhibit kde-inhibit; do
  cat > "$BIN/$tool" <<'EOF'
#!/usr/bin/env bash
name="$(basename "$0")"
printf '%s\n' "$*" > "$LOG/$name.args"
touch "$LOG/$name.alive"
trap 'rm -f "$LOG/$name.alive"; exit 143' TERM INT HUP
while [[ $# -gt 0 ]]; do
  case "$1" in
    --inhibit | --reason) shift 2 ;;
    --power | --screenSaver) shift ;;
    *) break ;;
  esac
done
"$@" &
printf '%s\n' "$!" > "$LOG/$name.child"
wait
rm -f "$LOG/$name.alive"
EOF
done

# umu-run: snapshots what the game would see, then returns $UMU_RC, or waits
# for a signal when $UMU_HOLD is set.
cat > "$BIN/umu-run" <<'EOF'
#!/usr/bin/env bash
if [[ -n "${EXPECT_TOOL:-}" ]]; then
  for _ in $(seq 1 30); do
    [[ -e "$LOG/$EXPECT_TOOL.alive" ]] && break
    sleep 0.1
  done
fi
printf 'started\n' > "$LOG/umu.started"
XSET_NOLOG=1 DISPLAY=:fake "$(dirname "$0")/xset" q > "$LOG/during.xset" 2>/dev/null || true
for tool in gnome-session-inhibit kde-inhibit; do
  [[ -e "$LOG/$tool.alive" ]] && echo "$tool" >> "$LOG/during.tools"
done
if [[ -n "${UMU_HOLD:-}" ]]; then
  sleep 30 &
  wait
fi
exit "${UMU_RC:-0}"
EOF
chmod +x "$BIN"/*

# --- a launcher checkout the scripts can run in ------------------------------

REL="$WORK/rel"
mkdir -p "$REL/linux" "$REL/bin" "$WORK/proton" "$WORK/game"
cp "$LINUX_SRC/run.sh" "$LINUX_SRC/common.sh" "$REL/linux/"
printf 'binary\n' > "$REL/bin/larp.exe"
printf 'proton\n' > "$WORK/proton/proton"
printf 'exe\n' > "$WORK/game/game_scarlett_master.exe"

# What `xset q` printed on a desktop with the screensaver and DPMS at 600 s.
INITIAL="600 600 on"

# run_case <name> [VAR=value ...] -- [run.sh args...]
# Runs run.sh under `env -i` with a fresh $LOG and $XSET_STATE; leaves its exit
# code in $RC and its standard error in $LOG/err.
run_case() {
  local name="$1"
  shift
  local -a envs=()
  while [[ $# -gt 0 && "$1" != "--" ]]; do
    envs+=("$1")
    shift
  done
  shift
  LOG="$WORK/log-$name"
  mkdir -p "$LOG"
  [[ -e "$LOG/state" ]] || printf '%s\n' "${INITIAL_STATE:-$INITIAL}" > "$LOG/state"
  env -i PATH="$BIN" HOME="$WORK/home" LARP_HOME="$WORK/home/larp" \
    LARP_LINUX_CONFIG=/dev/null LARP_NO_NIX_AUTO=1 LARP_LINUX_GPU=amd \
    PROTONPATH="$WORK/proton" LOG="$LOG" XSET_STATE="$LOG/state" \
    "${envs[@]}" \
    bash "$REL/linux/run.sh" --no-tail "$@" "$WORK/game" > "$LOG/out" 2> "$LOG/err"
  RC=$?
}

xset_during() { sed -n 's/^  timeout:  \([0-9]*\) .*/\1/p;s/^  DPMS is \(.*\)/\1/p' "$LOG/during.xset" | tr '\n' ' '; }
state_after() { cat "$LOG/state"; }
calls() { cat "$LOG/xset.calls" 2>/dev/null | tr '\n' '|'; }
tools_during() { cat "$LOG/during.tools" 2>/dev/null | tr '\n' ' '; }

wait_gone() { # <pid> : up to 5 s
  for _ in $(seq 1 50); do
    kill -0 "$1" 2>/dev/null || return 0
    sleep 0.1
  done
  return 1
}

# What became of the watchdog a stand-in inhibitor started: gone, running or
# missing (never started).
watchdog_state() { # <tool>
  local pid
  pid="$(cat "$LOG/$1.child" 2>/dev/null)"
  [[ -n "$pid" ]] || { echo missing; return; }
  wait_gone "$pid" && echo gone || echo running
}

# --- larp_xset_idle_state ------------------------------------------------------

parse() {
  printf '%s\n' "$1" > "$WORK/parse-state"
  # shellcheck disable=SC2016
  env -i PATH="$BIN" LOG="$WORK" XSET_STATE="$WORK/parse-state" DISPLAY=:fake \
    bash -c 'source "$1"; larp_xset_idle_state' _ "$REL/linux/common.sh" 2>&1
}
assert_eq "xset q parsing: screensaver and DPMS on" "600 600 on" "$(parse '600 600 on')"
assert_eq "xset q parsing: odd values, DPMS off" "321 123 off" "$(parse '321 123 off')"
assert_eq "xset q parsing: screensaver already off, no DPMS extension" "0 600 none" "$(parse '0 600 none')"

# --- X11 without a desktop environment ---------------------------------------

run_case x11 DISPLAY=:fake XDG_SESSION_TYPE=x11 -- ; rc_x11=$RC
assert_eq "X11, no DE: the screensaver and DPMS are off while the game runs" "0 Disabled " "$(xset_during)"
assert_eq "X11, no DE: settings are exactly as they were afterwards" "$INITIAL" "$(state_after)"
assert_eq "X11, no DE: no desktop inhibitor is started" "" "$(tools_during)"
assert_eq "X11, no DE: the screensaver is switched off, then put back" "q|s off|-dpms|s 600 600|+dpms|" "$(calls)"
assert_eq "X11, no DE: the launcher says so" "info: keeping the screen awake while the game runs (xset; restored on exit)." "$(grep '^info:' "$LOG/err")"

# The game's exit code still reaches the caller.
run_case x11-rc DISPLAY=:fake XDG_SESSION_TYPE=x11 UMU_RC=7 -- ; rc_x11=$RC
assert_eq "X11: the game's exit code is returned" "7" "$rc_x11"
assert_eq "X11: settings are restored after a failing game" "$INITIAL" "$(state_after)"

# Odd values are put back exactly.
INITIAL_STATE="321 123 on" run_case x11-odd DISPLAY=:fake XDG_SESSION_TYPE=x11 --
assert_eq "X11: unusual timeout and cycle are restored exactly" "321 123 on" "$(state_after)"

# A session whose type is not set, but with a display, is X11.
run_case x11-notype DISPLAY=:fake --
assert_eq "X11 without XDG_SESSION_TYPE: handled as X11" "0 Disabled " "$(xset_during)"

# --- opt-out -------------------------------------------------------------------

for value in 0 off OFF false no; do
  run_case "optout-$value" DISPLAY=:fake XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=GNOME \
    LARP_LINUX_INHIBIT_IDLE="$value" EXPECT_TOOL=never --
  assert_eq "LARP_LINUX_INHIBIT_IDLE=$value: xset is never called" "" "$(calls)"
  assert_eq "LARP_LINUX_INHIBIT_IDLE=$value: no inhibitor is started" "" "$(tools_during)"
done
printf 'LARP_LINUX_INHIBIT_IDLE=0\n' > "$WORK/optout.env"
run_case optout-conf DISPLAY=:fake XDG_SESSION_TYPE=x11 LARP_LINUX_CONFIG="$WORK/optout.env" --
assert_eq "LARP_LINUX_INHIBIT_IDLE=0 in linux.env: xset is never called" "" "$(calls)"

# --- Wayland ---------------------------------------------------------------------

run_case gnome-wl DISPLAY=:fake WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland \
  XDG_CURRENT_DESKTOP=GNOME EXPECT_TOOL=gnome-session-inhibit --
assert_eq "GNOME Wayland: gnome-session-inhibit is up while the game runs" "gnome-session-inhibit " "$(tools_during)"
assert_eq "GNOME Wayland: it inhibits idle, around a watchdog" \
  "--inhibit idle --reason larp is running bash -c while kill -0 \"\$1\" 2>/dev/null; do sleep 1; done _ $(sed -n 's/.* _ \([0-9]*\)$/\1/p' "$LOG/gnome-session-inhibit.args")" \
  "$(cat "$LOG/gnome-session-inhibit.args")"
assert_eq "GNOME Wayland: the inhibitor is gone afterwards" "no" "$([[ -e "$LOG/gnome-session-inhibit.alive" ]] && echo yes || echo no)"
assert_eq "GNOME Wayland: the X server (Xwayland) is left alone" "" "$(calls)"
assert_eq "GNOME Wayland: the watchdog does not outlive the launcher" "gone" "$(watchdog_state gnome-session-inhibit)"

run_case kde-wl DISPLAY=:fake WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland \
  XDG_CURRENT_DESKTOP=KDE EXPECT_TOOL=kde-inhibit --
assert_eq "KDE Wayland: kde-inhibit is up while the game runs" "kde-inhibit " "$(tools_during)"
assert_eq "KDE Wayland: it inhibits power management and the screensaver" "--power --screenSaver" \
  "$(cut -d' ' -f1,2 "$LOG/kde-inhibit.args")"
assert_eq "KDE Wayland: the inhibitor is gone afterwards" "no" "$([[ -e "$LOG/kde-inhibit.alive" ]] && echo yes || echo no)"
assert_eq "KDE Wayland: the X server is left alone" "" "$(calls)"

run_case sway-wl DISPLAY=:fake WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland \
  XDG_CURRENT_DESKTOP=sway EXPECT_TOOL=never --
assert_eq "other Wayland compositor: nothing is started or changed" "|" "$(tools_during)|$(calls)"

# Each Wayland signal on its own is enough to leave the X server (Xwayland) alone.
run_case wl-display-only DISPLAY=:fake WAYLAND_DISPLAY=wayland-0 \
  XDG_CURRENT_DESKTOP=sway EXPECT_TOOL=never --
assert_eq "Wayland by WAYLAND_DISPLAY alone: the X server is left alone" "" "$(calls)"

run_case wl-type-only DISPLAY=:fake XDG_SESSION_TYPE=wayland \
  XDG_CURRENT_DESKTOP=sway EXPECT_TOOL=never --
assert_eq "Wayland by XDG_SESSION_TYPE alone: the X server is left alone" "" "$(calls)"

# --- GNOME / KDE on X11 ------------------------------------------------------------

run_case gnome-x11 DISPLAY=:fake XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=ubuntu:GNOME \
  EXPECT_TOOL=gnome-session-inhibit --
assert_eq "GNOME X11 (ubuntu:GNOME): inhibitor and X server settings" "gnome-session-inhibit |0 Disabled " \
  "$(tools_during)|$(xset_during)"
assert_eq "GNOME X11: settings are restored" "$INITIAL" "$(state_after)"

run_case kde-x11 DISPLAY=:fake XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=KDE \
  EXPECT_TOOL=kde-inhibit --
assert_eq "KDE X11: inhibitor and X server settings" "kde-inhibit |0 Disabled " \
  "$(tools_during)|$(xset_during)"
assert_eq "KDE X11: settings are restored" "$INITIAL" "$(state_after)"

mv "$BIN/gnome-session-inhibit" "$WORK/gsi.away"
run_case gnome-missing DISPLAY=:fake WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland \
  XDG_CURRENT_DESKTOP=GNOME EXPECT_TOOL=never --
mv "$WORK/gsi.away" "$BIN/gnome-session-inhibit"
assert_eq "GNOME without gnome-session-inhibit: the game still runs" "0|" "$RC|$(tools_during)"
assert_eq "GNOME without gnome-session-inhibit: the launcher says the tool is missing" "1" \
  "$(grep -c 'gnome-session-inhibit is not installed' "$LOG/err")"

# --- only what is needed is changed ----------------------------------------------------

INITIAL_STATE="600 600 none" run_case nodpms DISPLAY=:fake XDG_SESSION_TYPE=x11 --
assert_eq "X11 without the DPMS extension: only the screensaver is touched" "q|s off|s 600 600|" "$(calls)"
assert_eq "X11 without the DPMS extension: restored" "600 600 none" "$(state_after)"

INITIAL_STATE="0 600 off" run_case alreadyoff DISPLAY=:fake XDG_SESSION_TYPE=x11 --
assert_eq "screensaver and DPMS already off: nothing is changed or restored" "q|" "$(calls)"

INITIAL_STATE="600 600 off" run_case dpmsoff DISPLAY=:fake XDG_SESSION_TYPE=x11 --
assert_eq "DPMS disabled by the user stays disabled" "600 600 off" "$(state_after)"
assert_eq "DPMS disabled by the user: dpms is never switched" "q|s off|s 600 600|" "$(calls)"

run_case xset-fails DISPLAY=:fake XDG_SESSION_TYPE=x11 XSET_FAIL=1 UMU_RC=3 --
assert_eq "xset refusing changes: the game still runs and its exit code is returned" "3" "$RC"
assert_eq "xset refusing changes: nothing is restored that was not changed" "q|s off|-dpms|" "$(calls)"

run_case no-display XDG_SESSION_TYPE=x11 --
assert_eq "no DISPLAY: xset is never called" "" "$(calls)"

# --- no effect outside a real run ------------------------------------------------------

run_case dry DISPLAY=:fake XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=GNOME -- --dry-run
assert_eq "--dry-run: nothing is started or changed" "|" "$(tools_during)|$(calls)"

run_case printenv DISPLAY=:fake XDG_SESSION_TYPE=x11 -- --print-env
assert_eq "--print-env: xset is never called" "" "$(calls)"

# --- leaving early ------------------------------------------------------------------------

# Ctrl-C and `kill` reach the launcher and the game together, as they do from a
# terminal: the game is the foreground child, the whole group is signalled.
# Job control gives each background job its own process group and leaves
# SIGINT enabled, which a plain `&` would not.
set -m
for sig in INT TERM HUP; do
  LOG="$WORK/log-sig-$sig"
  mkdir -p "$LOG"
  printf '%s\n' "$INITIAL" > "$LOG/state"
  env -i PATH="$BIN" HOME="$WORK/home" LARP_HOME="$WORK/home/larp" \
    LARP_LINUX_CONFIG=/dev/null LARP_NO_NIX_AUTO=1 LARP_LINUX_GPU=amd \
    PROTONPATH="$WORK/proton" LOG="$LOG" XSET_STATE="$LOG/state" \
    DISPLAY=:fake XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=KDE UMU_HOLD=1 \
      bash "$REL/linux/run.sh" --no-tail "$WORK/game" > "$LOG/out" 2> "$LOG/err" &
  pid=$!
  for _ in $(seq 1 50); do
    [[ -e "$LOG/umu.started" ]] && break
    sleep 0.1
  done
  assert_eq "SIG$sig: the game is running with the screen held awake" "0 Disabled " "$(xset_during)"
  kill -"$sig" -- "-$pid" 2>/dev/null
  wait "$pid" 2>/dev/null
  assert_eq "SIG$sig: settings are restored" "$INITIAL" "$(state_after)"
  assert_eq "SIG$sig: the inhibitor is gone" "no" "$([[ -e "$LOG/kde-inhibit.alive" ]] && echo yes || echo no)"
  assert_eq "SIG$sig: the watchdog is gone" "gone" "$(watchdog_state kde-inhibit)"
done

# SIGKILL cannot be caught, so settings stay changed, but the inhibitor's
# watchdog must still end by itself.
LOG="$WORK/log-kill"
mkdir -p "$LOG"
printf '%s\n' "$INITIAL" > "$LOG/state"
env -i PATH="$BIN" HOME="$WORK/home" LARP_HOME="$WORK/home/larp" \
  LARP_LINUX_CONFIG=/dev/null LARP_NO_NIX_AUTO=1 LARP_LINUX_GPU=amd \
  PROTONPATH="$WORK/proton" LOG="$LOG" XSET_STATE="$LOG/state" \
  DISPLAY=:fake WAYLAND_DISPLAY=wl XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME UMU_HOLD=1 \
  bash "$REL/linux/run.sh" --no-tail "$WORK/game" > "$LOG/out" 2> "$LOG/err" &
pid=$!
for _ in $(seq 1 50); do
  [[ -e "$LOG/umu.started" ]] && break
  sleep 0.1
done
kill -KILL "$pid" 2>/dev/null
wait "$pid" 2>/dev/null
assert_eq "SIGKILL of the launcher: the watchdog ends by itself" "gone" "$(watchdog_state gnome-session-inhibit)"
kill -KILL -- "-$pid" 2>/dev/null
set +m

if [[ "$FAILED" -ne 0 ]]; then
  printf '\ninhibit-idle: FAILED\n' >&2
  exit 1
fi
printf '\ninhibit-idle: all passed\n'
