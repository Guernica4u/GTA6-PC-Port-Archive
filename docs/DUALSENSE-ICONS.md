# PlayStation button prompts

`VICTORY_DUALSENSE=1` enables the DualSense features. This optional setting
goes one step further and replaces the Xbox button prompts and controller
picture with the PlayStation ones:

```ini
VICTORY_DUALSENSE=1
VICTORY_DUALSENSE_ICONS_PATH=Z:/path/to/dualsense-icons
```

The repository ships no game assets. Build the folder from copies you own.

## What the tool reads

The tool takes the base folders of your two copies and finds the assets itself

The icon movies are not loose files. The tool scans the data archives for the
GFX resource, whether it is stored raw or zlib-compressed. If the copy is
already exported, you can point at the file directly instead (see below).

The Xbox movie supplies the names, classes and hold-prompt behaviour the Xbox
UI expects. The PlayStation movie supplies the glyph artwork and the DualSense
picture. The tool never changes either source file.

## Build the folder

Run the tool from the repository root:

```sh
./tools/dualsense-icons.py --ps5-dump /path/to/ps5-copy
```

The Xbox copy defaults to `GAME` in `run.conf`. If it lives elsewhere:

```sh
./tools/dualsense-icons.py \
  --ps5-dump  /path/to/ps5-copy \
  --xbox-dump /path/to/xbox-copy
```

Both arguments may name the folder containing `data/`, or its parent (for
example the folder with the PlayStation title ID). The output defaults to
`local/dualsense-icons`; use `--out` to change it.

It writes:

```text
local/dualsense-icons/platform_ps5.input_icons.gfx
local/dualsense-icons/platform.ttpf
```

Point `VICTORY_DUALSENSE_ICONS_PATH` at the folder. The path is read by the
Windows side of the game, so under Wine or Proton use the path as that side
sees it, usually `Z:/...`:

```ini
VICTORY_DUALSENSE_ICONS_PATH=Z:/home/you/VIctory-xmem/local/dualsense-icons
```

Leave the setting empty to keep the Xbox prompts.

## Troubleshooting

- `looking for platform_ps5.input_icons` means the archive scan is running; a
  full-size copy can take a few seconds.
- `DualSense icons: using the PlayStation button icons` in the log means the
  folder was loaded.
- `dstorage: replaced the Xbox button icons with the PlayStation ones` means
  the movie was substituted at runtime.
- `the converted movie is larger than this request's destination` means the
  tool and the game build do not match; regenerate the folder with the same
  tool.
- Keep the generated folder out of git. It contains your game's artwork.
