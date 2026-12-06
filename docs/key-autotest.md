# In-game key autotest

larp presses, one at a time, each key of the keymap table (`crates/larp-hle/src/keymap_default.tsv`
plus the user's remaps in `%LOCALAPPDATA%\larp\data\keymappings.xml`) whose context is on, and checks
the game's action records to see whether **the right action fired, and only that one**. At the end it
writes a TSV report.

Code: `crates/larp-hle/src/keyautotest.rs`.

## What it proves and what it does not

- **Proves** the key reaches the action: the key goes in by the same path as a real key (the engine's
  native keyboard device, `0x43a1890`, inside the device's update, with the Esc route), and the action's
  record (`+0x158`, value at `+0xd0`) goes non-zero with the planned sign, or the key's binding completes
  its sequence.
- **Proves** no other action fired with it: every action of the mapper is read on each update (one copy
  of the records array); one that goes non-zero with the key and does not have that key in the table is
  listed in `other_actions` (e.g. a door opening by itself on W).
- **Does not prove** the game's reaction: entering the car, the door opening, the menu moving to the next
  item, the shot going off. That remains a manual test, and it takes precedence over the autotest.
- An action whose context is not on where the test runs is **out-of-context**, never "ok".

## Before starting

- Set `LARP_KEY_AUTOTEST=<group>` together with `LARP_NATIVE_KBM=1`, `LARP_NATIVE_KEYMAP=1` and
  `LARP_ACTION_PROBE=1`. Groups: `onfoot`, `vehicle`, `map`, `menu`, `warning`, `all`, `now`, `prompts`.
  `LARP_KEY_AUTOTEST_ALL=1` also tests the harmful keys (see below).
- The log says `autotest: armed` once the native keyboard is ready.
- During the test **do not touch the keyboard or the mouse**: a real key press turns the row into
  `interference`. Moving the mouse can make camera/cursor actions show up in `other_actions`.
- **F12** starts. F12 during the test stops it (partial report; the rest is `interrupted`). Without the
  window's focus, creating the file `%LOCALAPPDATA%\larp\data\autoteste-iniciar` does the same as F12.

## Where to put the character, per group

| group | position | what is tested | approximate time |
|---|---|---|---|
| `onfoot` | on foot, in an open place, nobody and no car nearby, weapon holstered | actions of context `OnFoot` | 3 to 5 min |
| `vehicle` | at the wheel of a **parked** car, engine on, empty street | actions of context `InVehicle` | 3 to 4 min |
| `map` | map open (M), cursor in the middle | actions of context `map` | 1 to 2 min |
| `menu` | pause menu open (Esc), on the first tab | `FrontendMenu`, `GameMenu`, `GameMenuMouse` | 2 to 3 min |
| `warning` | a confirmation window open (e.g. "Save settings?" in Settings; never the quit-game one) | actions of the warning screen `0xD60D9673` ("Yes" = Enter, "No" = Esc/Backspace) | < 1 min |
| `all` | any position: tests everything that is on there | every binding with a key | the longest of the above |
| `now` | any screen (e.g. the gun shop open) | the own actions of the contexts on at F12 (rule R1 of `contextprobe`: the top of every slot, requests still in the title's list, requests of the last 250 ms; own actions from `keymap_context_actions.tsv`) | depends on the screen |
| `prompts` | the screen with the prompts in view (stay on it a few seconds before F12) | the keys drawn in the prompts of the last 30 s (`crate::prompticons`), each against the prompt's action: "Exit (Esc)" passes only if Esc fires the "Exit" action | < 1 min |

The start line (`autotest: started ... presses= about_s=`) says how many keys and how many seconds.

## How it presses

- One key at a time: ~350 ms of baseline (whatever is already non-zero is noise and does not count),
  the key, then ~700 ms after the release (tap actions fire on the release).
- The hold time comes from the action's pad sequence (read when the controls are compiled): tap (80 ms),
  hold N ms (N + 300 ms), double tap (press, release and press within one device update, since the
  game's window is 99 ms), 5 taps, tap and hold. Actions on the same key with the same way of pressing
  are tested together.
- Keys that open or close something (Esc/P pause, M map, Tab wheel, L player menu, E enter/exit the car,
  Enter/Esc in the menus...) go last.
- **Harmful keys skipped**: if a harmful action is live on the key (shooting, vehicle attack, detonate,
  drop weapon/ammo, rob, arrest, quit a minigame/activity, delete...), the whole key is `skipped`. With
  `LARP_KEY_AUTOTEST_ALL=1` they are tested; in `onfoot` that includes the left mouse button (shoot),
  G (detonate), F9/F10 (drop weapon/ammo) and Esc/Backspace (`INPUT_QUIT`). Punch and grab (F, E) stay
  in the test: in an empty place they do nothing.
- **Contexts changed**: if after a key the contexts on top of the slots do not come back within 2.5 s,
  the test pauses and the log says `autotest: PAUSED ... put the character back`. Close what opened, put
  the character back and press F12: it goes on from the next key (the contexts at that moment become the
  reference).

## Reading the result

- End of the run in the log: `autotest: finished ... counts=ok=.. fail=..` and
  `autotest: report written path=...`.
- Per key, a line `autotest: key tested key= press= held_ms= expected= failed= others= same_key=
  contexts=`; the probe's lines (`action probe: ...`) still hold the details.
- Report: `%LOCALAPPDATA%\larp\data\autotest-<group>-<YYYY-MM-DD_HHMMSS>.tsv` (outside the game's
  folder). First line `# autotest group= date= seconds= pauses= all_keys= counts=`, then one line per
  binding and key:

| column | meaning |
|---|---|
| `key` | the key pressed (`KEY_*`/`MOUSE_*`) |
| `expected_action` | the table's id (`INPUT_JUMP`, `INPUT_MOVE_UD:UP`, `0x79767699`) |
| `fired` | `y` / `n` / `-` (not tested) |
| `other_actions` | actions WITHOUT this key in the table that went non-zero with it (`name=value`); empty = clean |
| `context` | the contexts on top of the slots before the key |
| `note` | why (value read, the binding's state when it failed, reason for out-of-context/skipped) |
| `result` | `ok`, `fail`, `double` (fired, but another action too), `out-of-context` (context not on), `skipped` (harmful), `inconclusive` (the action was already non-zero before), `interference` (a real key was pressed), `interrupted` |
| `action_hash` | joaat of the name (what the data uses) |
| `table_group` | the row's group in the table |
| `same_key` | other actions that DO have this key in the table and fired with it (informative) |
| `sequence` | the action's pad sequences |
| `press` | how it was pressed |
| `held_ms` | how long the key was actually down |
| `value` | the largest value read on the action |

## Variables

| variable | effect |
|---|---|
| `LARP_KEY_AUTOTEST=<group>` | turns the autotest on (needs `LARP_NATIVE_KBM=1`, `LARP_NATIVE_KEYMAP=1`, `LARP_ACTION_PROBE=1`) |
| `LARP_KEY_AUTOTEST_ALL=1` | also tests the keys of harmful actions |
| `LARP_DATA_DIR` | folder of the report and of the trigger file (default `%LOCALAPPDATA%\larp\data`) |
