# UI tracer (LARP_UI_TRACE)

Records what the game itself does when the menus are driven with the **pad**: each UI message, whom it
was delivered to, in which order, with which result, the focus, the scrolling and the script events.
The mouse can then replay the same path instead of guessing it. Read-only: nothing in the game changes.
Build 1.0.2.1. Code: `crates/larp-hle/src/uitrace.rs`.

## Turning it on

Set `LARP_UI_TRACE=1`. Without it the tracer is not even installed.

- **F11** (with the game window in front) starts the recording; **F11** again stops it.
- Each start/stop is a **segment** in the file. Make one segment per case.
- File: `%LOCALAPPDATA%\larp\data\ui-trace-YYYY-MM-DD.log` (the `LARP_DATA_DIR` folder; never the game's
  folder). Several sessions on the same day go to the same file, one after the other.
- In the normal log: `ui trace: hooks placed`, `ui trace: recording on (F11)` and
  `ui trace: recording off (F11)` with the call counts of the segment.

## Suggested cases (pad only; do not use the mouse or the keyboard during a segment)

Before each case, reach the screen with the recording off. Do each action slowly, one at a time.

1. **Control scheme -> Preview.** Open Settings -> Control scheme. **F11.** Go down to the Preview with
   the D-pad, change the option with the D-pad and confirm with **A**; change it once more to another
   option. **F11.**
2. **Pause menu -> a tab with categories.** Open the pause menu and go to the tab. **F11.** Switch
   category with the D-pad (two or three times), enter a submenu with **A**, go back with **B**, enter
   another one. **F11.**
3. **Map -> side bar of icons.** Open the map. **F11.** Move from one icon to another in the side bar
   with the D-pad, expand one with **right**, go back, move to another icon and expand it. **F11.**
4. **Scrolling.** Open a long list and a long text panel. **F11.** Scroll the list with the **D-pad**
   and then with the **right stick**; scroll the text with the **right stick**. **F11.**

Close the game normally at the end. The file is flushed every second while recording and in full on the
F11 that stops it.

## File format

One JSON object per line:

- `{"k":"rec","on":true|false,"seg":N,"f":frame,"time":...}` start/end of a segment;
- `{"k":"in","seq":N,"d":depth,"f":frame,"t":thread,"fn":"dispatch","rva":"22beda0",...,"stack":[rvas]}`
  entry of a function (arguments, objects with class, name and widget, and up to 8 return addresses);
- `{"k":"out","seq":N,"fn":...,"r":result,...}` the return of the same call (result and what changed:
  navigation index, focus, tab, value, scroll offset);
- `{"k":"scroll",...}` the offset of a ScrollViewer that changed between two frames; `{"k":"viewer",...}`
  a ScrollViewer started being watched.

Result of a delivery (`deliver` and the handlers): 0 = the behaviour declined, 1 = handled without
consuming it, 2 = consumed. Class and message names come from the joaat of the title's UI class names;
the ones not found stay in hex.

## Limits

- 1.0.2.1 only: each point compares its bytes first; a point another module already detoured (e.g. the
  hotkey handler `0x2331730` with `LARP_KEYMAP_SCREEN=1`) is left out, with a warning in the log. The
  deliveries to it still show up through `deliver`.
- The callers are a scan of the stack (addresses right after a `call`): one may be a stale address.
- Fields marked [I] in the code (the behaviour's name at `+0x38`, the ScrollViewer's offset at `+0x3b0`)
  are read from the binary but not measured yet; the trace itself confirms or refutes them.
- While recording, the game runs slower (each call writes a line). Off, it costs one test per call.
