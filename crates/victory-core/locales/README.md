# Interface translations

The Windows launcher and the in-game menus share these UTF-8 TOML catalogs.
The English catalog is the reference for message IDs and formatting arguments.
Editing an English sentence keeps its translations linked through the same ID.

## Add a language

Create a directory named after its BCP 47 tag, such as `fr`. Add a
`locale.toml` with its native name, for example `name = "Français"`.
A pack can also specify `aliases` (an array of alternate locale tags) and
`windows_font` (the launcher typeface, which defaults to Segoe UI). For scripts outside egui’s
bundled fonts, set `overlay_fonts` to candidate filenames in the Windows Fonts
directory, in preference order. The overlay loads the first available face.

Copy the messages you want to translate from `en/` into TOML files alongside
`locale.toml`, keeping their IDs. On the next build, both language menus list
the pack automatically. A missing regional translation uses its parent pack
where available, then English. For example, `fr-CA` can inherit from `fr`.
The launcher and the game save the selected tag in the same preference file.

## Write a message

Use a stable ID that describes the role of a label. Keep a whole sentence or
paragraph in one entry so translators can choose word order and line breaks.
Use explicit `\n` or `\r\n` where the interface requires a paragraph or line
break. Labels and formatted messages are looked up at display time.

```toml
[text]
"launcher.language" = "Language"

[format]
"overlay.upscaler.active" = "Active: {active_upscaler}"

[plural."launcher.profile.files"]
one = "{size} · {count} file"
other = "{size} · {count} files"
```

- Render a label with `tr("launcher.language")`. For formatted text, use
  `ui_format!("overlay.upscaler.active", active_upscaler = name)`. Rust checks
  translated templates against the arguments at the call site.
- Render counts with `plural_format!("launcher.profile.files", n, size = size)`.
  Each language supplies its CLDR cardinal forms. The `other` form is required.
  The macro binds `count` to the numeric value.
- Store a delayed status as `Message` or use `message_format!` so switching
  language updates an existing notice without replaying the action.
- Game-supplied names with a known vocabulary can use a scoped table such as
  `[context.weather]`. For example, `tr_in("weather", "Clear")` selects the
  weather term. An unrecognized name is displayed verbatim. Keep user-created
  names, paths, persisted settings, and command-line arguments verbatim.
