# Sourced by build.sh and run.sh (after env.sh, for $root).

# What victory.exe is built from, as one word: the trees of the source folders
# and the files that pin the build, at the commit checked out. build.sh writes
# it beside the binary, run.sh compares it. A commit of documents or scripts
# leaves it as it is. Nothing where the folder is no git checkout.
source_id() {
  git -C "$root" rev-parse HEAD:crates HEAD:apps HEAD:Cargo.toml HEAD:Cargo.lock HEAD:rust-toolchain.toml 2>/dev/null |
    sha256sum | cut -c1-16
  return "${PIPESTATUS[0]}"
}

# Says why the game does not start, in the terminal and as a desktop
# notification (for a start from Steam or a launcher, where no terminal
# shows), then ends. Notifications go to the desktop's own service (KDE,
# GNOME, and Hyprland with a notification daemon), else to Hyprland itself.
# The Proton and Steam library paths of this shell are kept from the tools.
stop() {
  echo "$1: $2" >&2
  local clean=(env -u LD_LIBRARY_PATH -u LD_PRELOAD)
  "${clean[@]}" notify-send -a VIctory -u critical -i dialog-warning "VIctory: $1" "$2" 2>/dev/null ||
    "${clean[@]}" gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications \
      --method org.freedesktop.Notifications.Notify VIctory 0 dialog-warning "VIctory: $1" "$2" '[]' '{"urgency": <byte 2>}' 0 >/dev/null 2>&1 ||
    { [ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ] && "${clean[@]}" hyprctl notify 0 15000 "rgb(ff5555)" "VIctory: $1. $2" >/dev/null 2>&1; } ||
    true
  exit 1
}
