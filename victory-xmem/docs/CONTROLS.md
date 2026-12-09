# Controls

[Back to README](../README.md)

A connected controller works, as does the keyboard and mouse while the window has focus.

### Native PC layout (default, `VICTORY_NATIVE_INPUT=1`)

By default, Victory maps keyboard keys, mouse buttons, and scroll wheel directly to the title's active in-game actions using [`config/native-keys.default.txt`](../config/native-keys.default.txt), while raw mouse motion drives the camera, map pan, radial wheels, and menu navigation.

- `VICTORY_NATIVE_KEYS=<path>`: custom key-binding file in the same format (hot-reloaded within 1 s while playing).
- `VICTORY_MOUSE_SENS=<float>`: scales mouse look sensitivity (default `1.0`).
- `VICTORY_MOUSE_INVERT_Y=1`: inverts vertical mouse look.
- `F2`, backtick/tilde (`` ` ``), or `F6`: toggles mouse capture.
- `VICTORY_NATIVE_INPUT=0`: disables native KB/M mode (falls back to the static keyboard table below; `VICTORY_KEYBOARD_EVENTS=0|1|log` overrides keyboard event forwarding independently).

### Fallback keyboard layout (`VICTORY_NATIVE_INPUT=0`)

| Keys | Controller |
|---|---|
| W/A/S/D, I/J/K/L | Left stick, right stick |
| Arrows | D-pad |
| Enter, Backspace, X, Y | A, B, X, Y |
| Q/E, Z/C | Shoulders, triggers |
| F/H | Stick clicks |
| Esc, Tab | Menu, View |

### Static PC controller layout (`VICTORY_KBM_PC=1`)

Setting `VICTORY_KBM_PC=1` selects the static controller-style PC layout below and automatically disables `VICTORY_NATIVE_INPUT` (unless `VICTORY_NATIVE_INPUT=1` is also set explicitly).

| Input | Controller |
|---|---|
| W/A/S/D | Left stick |
| I/J/K/L | Right stick fallback |
| Mouse | Right stick when locked |
| `F2`, backtick/tilde or `F6` | Toggles mouse lock |
| Left / right mouse | RT / LT |
| Left Shift / Right Shift, Enter | A |
| Space, X | X |
| R, Backspace | B |
| F | Y |
| Tab | LB |
| Q | RB |
| Left Ctrl / Right Ctrl | L3 |
| C, Caps Lock, H, middle mouse | R3 |
| E, Right arrow | D-pad Right |
| Up arrow, M | D-pad Up |
| Down arrow, Z | D-pad Down |
| Left arrow, G | D-pad Left |
| Esc | Menu (also unlocks the mouse) |
| P | Pause/Map (also unlocks the mouse) |
| V | View |

`VICTORY_MOUSE_SENS` scales mouse look; `VICTORY_MOUSE_INVERT_Y=1` inverts Y.

### DualSense (`VICTORY_DUALSENSE=1`)

- Light bar, adaptive triggers and actuator haptics, as sent by the PS5 build.
- Two PS5-only behaviours are ported: the R2 throttle notch in vehicles, and
  how a single rumble strength is split between the two motors.
- Rumble adds to the haptics.
- Light bar and trigger output goes through `/dev/hidrawN`, which **must be
  writable by you** (Steam's udev rules do this).
- Haptics use channels 3 and 4 of the controller's USB audio device.
- **Haptics need wired USB.** Light bar and triggers over Bluetooth are untested.

### DualShock 4 (`VICTORY_DUALSHOCK=1`)

Light bar colours only, over USB or Bluetooth. No adaptive triggers or actuator
haptics.

`VICTORY_RUMBLE_GAIN` and `VICTORY_DUALSENSE_RUMBLE=0` apply to both Sony
controllers.
