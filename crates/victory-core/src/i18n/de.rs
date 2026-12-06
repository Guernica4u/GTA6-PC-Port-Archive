//! German (`de`) translation catalog for Launcher and F1/F3 overlays.

pub(super) fn lookup(text: &str) -> Option<&'static str> {
    Some(match text {
        // Navigation & Top Bar
        "PLAY" => "SPIELEN",
        "SETTINGS" => "EINSTELLUNGEN",
        "PROFILES" => "PROFILE",
        "CONFIGURATION" => "KONFIGURATION",
        "Display & Output" => "Anzeige & Ausgabe",
        "DISPLAY & OUTPUT" => "ANZEIGE & AUSGABE",
        "Upscaling & Quality" => "Upscaling & Qualität",
        "UPSCALING & QUALITY" => "UPSCALING & QUALITÄT",
        "Gameplay & Startup" => "Spiel & Start",
        "GAMEPLAY & STARTUP" => "SPIEL & START",
        "Engine & Cache" => "Engine & Cache",
        "ENGINE & CACHE" => "ENGINE & CACHE",
        "Engine & Memory" => "Engine & Speicher",
        "ENGINE & MEMORY" => "ENGINE & SPEICHER",
        "Game & Cache" => "Spiel & Cache",
        "GAME & CACHE" => "SPIEL & CACHE",
        "Launch Overrides" => "Start-Overrides",
        "LAUNCH OVERRIDES" => "START-OVERRIDES",
        "Languages" => "Sprachen",
        "LANGUAGES" => "SPRACHEN",

        // Play Hub & Bottom Dock
        "LAUNCH" => "STARTEN",
        "Quit" => "Beenden",
        "LOCATE GAME" => "SPIEL SUCHEN",
        "WARM FIRST" => "CACHE AUFWÄRMEN",
        "CANCEL" => "ABBRECHEN",
        "STARTING..." => "WIRD GESTARTET...",
        "RUNNING" => "LÄUFT",
        "READY TO LAUNCH" => "STARTBEREIT",
        "WORKING" => "ARBEITET",
        "GAME EXECUTABLE MISSING" => "SPIELDATEI FEHLT",
        "CACHE NEEDS WARM" => "CACHE MUSS AUFGEWÄRMT WERDEN",
        "PAGEFILE ATTENTION" => "PAGEFILE PRÜFEN",
        "Checking cache..." => "Cache wird geprüft...",
        "Done." => "Fertig.",
        "Ready." => "Bereit.",
        "Select game_scarlett_master.exe to enable launching." => "Wähle game_scarlett_master.exe aus, um das Spiel starten zu können.",
        "No overrides active" => "Keine Overrides aktiv",
        "NVIDIA GPU SUPPORT IS WIP  \u{00b7}  AUTO-COMPATIBILITY ACTIVE" => "NVIDIA-GPU-UNTERSTÜTZUNG IN ARBEIT  \u{00b7}  AUTO-KOMPATIBILITÄT AKTIV",
        "XBOX SERIES X  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY" => "XBOX SERIES X  \u{00b7}  DIRECT3D-12-RUNTIME  \u{00b7}  F1-OVERLAY & F3-TELEMETRIE",
        "XBOX SERIES S  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY" => "XBOX SERIES S  \u{00b7}  DIRECT3D-12-RUNTIME  \u{00b7}  F1-OVERLAY & F3-TELEMETRIE",
        "SAVE PROFILE" => "SPEICHERPROFIL",
        "Manage \u{203a}" => "Verwalten \u{203a}",
        "DISPLAY & UPSCALING" => "ANZEIGE & UPSCALING",
        "Configure \u{203a}" => "Konfigurieren \u{203a}",
        "SHADER & CACHE" => "SHADER & CACHE",
        "Inspect \u{203a}" => "Prüfen \u{203a}",
        "Browse \u{203a}" => "Durchsuchen \u{203a}",
        "TARGET" => "ZIEL",
        "Empty save" => "Leerer Spielstand",
        "Default (Player)" => "Standard (Spieler)",
        "Fast Renderer" => "Schneller Renderer",
        "Safe Mode" => "Abgesicherter Modus",
        "Borderless \u{00b7} F1" => "Randlos \u{00b7} F1",
        "Windowed \u{00b7} F1" => "Fenster \u{00b7} F1",
        "OFF" => "AUS",
        "ON" => "AN",
        "Rebuild needed" => "Neubau erforderlich",
        "Renderer settings changed since last build" => "Renderer-Einstellungen wurden seit dem letzten Build geändert",

        // Settings Subtitles & Descriptions
        "Game executable, startup, input & button prompts" => "Spieldatei, Startverhalten, Eingabe & Tastensymbole",
        "Renderer presets, worker threads, shader cache & pagefile" => "Renderer-Profile, Worker-Threads, Shader-Cache & Pagefile",
        "Advanced VICTORY_* environment variables" => "Erweiterte VICTORY_*-Umgebungsvariablen",

        // Display & Output
        "Presentation resolution, Hor+ ultrawide patch & frame pacing" => "Ausgabeauflösung, Hor+-Ultrawide-Patch & Frame-Pacing",
        "Output resolution" => "Ausgabeauflösung",
        "OUTPUT RESOLUTION" => "AUSGABEAUFLÖSUNG",
        "Ultrawide Hor+ patch" => "Ultrawide Hor+ Patch",
        "ULTRAWIDE HOR+ PATCH" => "ULTRAWIDE HOR+ PATCH",
        "Frame cap" => "FPS-Limit",
        "FRAME CAP" => "FPS-LIMIT",
        "Borderless fullscreen" => "Randloses Vollbild",
        "BORDERLESS FULLSCREEN" => "RANDLOSES VOLLBILD",
        "Console target" => "Zielkonsole",
        "CONSOLE TARGET" => "ZIELKONSOLE",
        "ACTIVE OUTPUT SUMMARY" => "AKTIVE AUSGABE",
        "OUTPUT" => "AUSGABE",
        "RENDER" => "RENDER",
        "ASPECT" => "SEITENVERH.",
        "Native / Dynamic" => "Nativ / Dynamisch",
        "SHORTCUT" => "TASTENKÜRZEL",
        "Q/E tabs \u{00b7} Esc Home" => "Q/E Reiter \u{00b7} Esc Start",
        "SYNC" => "SYNCHRO",
        "Shared with F1 menu" => "Synchron mit F1-Menü",
        "ACTIVE" => "AKTIV",

        // Upscaling & Quality
        "PC upscaler, frame generation, ray tracing & visual presets" => "PC-Upscaler, Frame-Generierung, Raytracing & Grafikprofile",
        "NVIDIA DLSS / AMD FSR, frame generation, ray tracing & PC High" => "NVIDIA DLSS / AMD FSR, Frame-Generierung, Raytracing & PC High",
        "16:9 Standard" => "16:9 Standard",
        "HOR+ PATCH" => "HOR+-PATCH",
        "16:9 stock" => "16:9 Original",
        "RENDER TARGET" => "RENDERZIEL",
        "Upscaler input" => "Upscaler-Eingabe",
        "SHADER CACHE" => "SHADER-CACHE",
        "No rebuild" => "Kein Neubau",
        "Resolution safe" => "Auflösungssicher",
        "Upscaler tier" => "Upscaler-Stufe",
        "UPSCALER TIER" => "UPSCALER-STUFE",
        "Upscaler engine" => "Upscaler-Engine",
        "UPSCALER ENGINE" => "UPSCALER-ENGINE",
        "Frame generation" => "Frame-Generierung (FG)",
        "FRAME GENERATION" => "FRAME-GENERIERUNG",
        "Generated by" => "Generiert von",
        "GENERATED BY" => "GENERIERT VON",
        "Ray-traced lighting" => "Raytracing-Beleuchtung",
        "RAY-TRACED LIGHTING" => "RAYTRACING-BELEUCHTUNG",
        "PC High quality preset" => "PC-High-Qualitätsprofil",
        "PC HIGH QUALITY PRESET" => "PC-HIGH-PROFIL",
        "Game's own upscaler" => "Spiel-eigener Upscaler",
        "Quality (1440p to 4K)" => "Qualität (1440p auf 4K)",
        "Balanced (1270p to 4K)" => "Ausgewogen (1270p auf 4K)",
        "Performance (1080p to 4K)" => "Leistung (1080p auf 4K)",
        "Ultra Performance (720p to 4K)" => "Ultra Leistung (720p auf 4K)",
        "Native (100% Native AA)" => "Nativ (100% Nativ AA)",
        "Native (Monitor)" => "Nativ (Monitor)",
        "3840\u{00d7}2160 (4K \u{00b7} Default)" => "3840\u{00d7}2160 (4K \u{00b7} Standard)",

        // Gameplay & Startup
        "Game executable, boot behavior, controller prompts & run logging" => "Spieldatei, Startverhalten, Tastensymbole & Protokollierung",
        "Game executable, intro skip, button prompts, phone web apps, auto-warm, logs, and updates." => "Spieldatei, Intro überspringen, Tastensymbole, Handy-Web-Apps, Auto-Aufwärmen, Logs und Updates.",
        "GAME EXECUTABLE & STARTUP" => "SPIELDATEI & START",
        "BINARY VERIFIED" => "DATEI GEPRÜFT",
        "Game executable" => "Spieldatei (EXE)",
        "VERIFIED" => "GEPRÜFT",
        "NOT SELECTED" => "NICHT GEWÄHLT",
        "BROWSE" => "DURCHSUCHEN",
        "Keyboard & mouse controls" => "Tastatur- & Maussteuerung",
        "KEYBOARD & MOUSE CONTROLS" => "TASTATUR- & MAUSSTEUERUNG",
        "Full PC KB+M: direct 1:1 raw mouse camera, W/S driving & free vehicle camera (F2/` locks mouse)." => "Volle PC-Tastatur+Maus: direkte 1:1-Raw-Mauskamera, W/S-Fahren & freie Fahrzeugkamera (F2/` sperrt Maus).",
        "Enables full PC keyboard & mouse support: GTA V PC bindings (F2 or ` locks mouse look), unaccelerated Raw Input, direct 1:1 mouse camera, W/S keyboard driving, and free vehicle camera (auto hold)." => "Aktiviert volle PC-Tastatur- & Maussteuerung: GTA-V-PC-Belegung (F2 oder ` sperrt Maus), unbeschleunigtes Raw Input, direkte 1:1-Mauskamera, W/S-Fahren und freie Fahrzeugkamera (auto hold).",
        "Button prompts" => "Tastensymbole",
        "BUTTON PROMPTS" => "TASTENSYMBOLE",
        "Xbox (Default)" => "Xbox (Standard)",
        "Xbox stock icons (default)" => "Xbox-Originalsymbole (Standard)",
        "Keyboard" => "Tastatur",
        "In-game HUD button glyphs (Xbox default, PlayStation, or Keyboard)." => "Tastensymbole im Spiel-HUD (Xbox Standard, PlayStation oder Tastatur).",
        "Replaces the game's Xbox controller button icons with PlayStation symbols or keyboard key caps (VICTORY_PROMPTS)." => "Ersetzt die Xbox-Controller-Symbole im Spiel durch PlayStation-Symbole oder Tastaturtasten (VICTORY_PROMPTS).",
        "Skip starting intro" => "Start-Intro überspringen",
        "SKIP STARTING INTRO" => "START-INTRO ÜBERSPRINGEN",
        "Skips only the 4K startup intro movie." => "Überspringt nur das 4K-Start-Intro.",
        "Skips the 4K startup splash movie while leaving all in-game cutscenes untouched." => "Überspringt das 4K-Startvideo und lässt alle Zwischensequenzen im Spiel unverändert.",
        "Phone web apps" => "Web-Apps im Handy",
        "PHONE WEB APPS" => "WEB-APPS IM HANDY",
        "Adds live WebView2 YouTube & DuckDuckGo apps to the in-game 3D phone." => "Fügt Live-WebView2-Apps für YouTube & DuckDuckGo zum 3D-Handy im Spiel hinzu.",
        "Adds live YouTube & DuckDuckGo apps (via Edge WebView2) to the in-game 3D phone home screen (VICTORY_PHONE_YOUTUBE=1). Off by default." => "Fügt Live-Apps für YouTube & DuckDuckGo (über Edge WebView2) zum Startbildschirm des 3D-Handys hinzu (VICTORY_PHONE_YOUTUBE=1). Standardmäßig aus.",
        "Auto-warm before playing" => "Vor dem Start auto-aufwärmen",
        "AUTO-WARM BEFORE PLAYING" => "VOR DEM START AUTO-AUFWÄRMEN",
        "Translates shaders & warms pipelines before launch." => "Übersetzt Shader & wärmt Pipelines vor dem Start auf.",
        "Automatically translates stale shaders and warms used pipelines on launch." => "Übersetzt veraltete Shader und wärmt genutzte Pipelines beim Start automatisch auf.",
        "Write run logs" => "Protokolle speichern",
        "WRITE RUN LOGS" => "PROTOKOLLE SPEICHERN",
        "Saves a per-run diagnostic log in %LOCALAPPDATA%\\revictory\\logs." => "Speichert pro Start ein Diagnoseprotokoll in %LOCALAPPDATA%\\revictory\\logs.",
        "Saves a log of each run in %LOCALAPPDATA%\\revictory\\logs." => "Speichert für jeden Start ein Protokoll in %LOCALAPPDATA%\\revictory\\logs.",
        "OPEN FOLDER" => "ORDNER ÖFFNEN",
        "OPEN LOGS FOLDER" => "LOG-ORDNER ÖFFNEN",
        "Opens the folder where run logs and launcher output are kept." => "Öffnet den Ordner mit den Startprotokollen und Launcher-Ausgaben.",
        "Cheats tab (F1)" => "Cheats-Reiter (F1)",
        "CHEATS TAB (F1)" => "CHEATS-REITER (F1)",
        "Shows the Cheats trainer tab in the F1 menu." => "Zeigt den Cheats-Reiter (Trainer) im F1-Menü an.",
        "Shows the Cheats trainer tab in the F1 menu (OFF by default)." => "Zeigt den Cheats-Reiter im F1-Menü an (standardmäßig AUS).",
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0)." => "Zeigt oder verbirgt den Cheats-Reiter im F1-Overlay im Spiel (VICTORY_CHEATS=1/0).",
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0). Off by default." => "Zeigt oder verbirgt den Cheats-Reiter im F1-Overlay im Spiel (VICTORY_CHEATS=1/0). Standardmäßig aus.",
        "Ultimate Edition" => "Ultimate Edition",
        "ULTIMATE EDITION" => "ULTIMATE EDITION",
        "Unlocks Ultimate Edition Upgrade content offline (VICTORY_OWNED=9PN4LLBR8RCH)." => "Schaltet Inhalte der Ultimate Edition offline frei (VICTORY_OWNED=9PN4LLBR8RCH).",
        "Unlocks Ultimate Edition Upgrade content offline via xstore durable licence (VICTORY_OWNED=9PN4LLBR8RCH)." => "Schaltet das Ultimate-Edition-Upgrade offline per xstore-Lizenz frei (VICTORY_OWNED=9PN4LLBR8RCH).",
        "CHECK FOR UPDATES" => "NACH UPDATES SUCHEN",
        "Check GitHub Releases for newer runtime or launcher builds." => "Prüft GitHub Releases auf neuere Runtime- oder Launcher-Builds.",
        "Enabled automatically on NVIDIA GPUs. NVIDIA support is still work in progress and may have visual or stability bugs." => "Wird auf NVIDIA-GPUs automatisch aktiviert. Die NVIDIA-Unterstützung befindet sich noch in Arbeit und kann Grafik- oder Stabilitätsfehler haben.",

        // Engine & Cache
        "Renderer profile, worker threads, pagefile health & shader caches" => "Renderer-Profil, Worker-Threads, Pagefile & Shader-Caches",
        "Renderer presets, worker threads, in-place memory, pagefile health, and shader/pipeline caches." => "Renderer-Profile, Worker-Threads, In-Place-Speicher, Pagefile und Shader-/Pipeline-Caches.",
        "Renderer presets, worker threads, pagefile health & overrides" => "Renderer-Profile, Worker-Threads, Pagefile & Overrides",
        "RENDERER & ENGINE" => "RENDERER & ENGINE",
        "DIAGNOSTICS & OVERRIDES" => "DIAGNOSE & OVERRIDES",
        "NVIDIA COMPATIBILITY MODE" => "NVIDIA-KOMPATIBILITÄTSMODUS",
        "Renderer profile" => "Renderer-Profil",
        "Fast renderer, streaming limits, software page table & GPU optimizations." => "Schneller Renderer, Streaming-Limits, Software-Seitentabelle & GPU-Optimierungen.",
        "FAST (REC.)" => "SCHNELL (EMPF.)",
        "SAFE MODE" => "SICHER",
        "DEFAULTS" => "STANDARD",
        "FLAGS" => "FLAGS",
        "Individual renderer flags" => "Einzelne Renderer-Flags",
        "INDIVIDUAL RENDERER FLAGS" => "EINZELNE RENDERER-FLAGS",
        "Fast renderer" => "Schneller Renderer",
        "Larger streaming limits" => "Höhere Streaming-Limits",
        "Software page table" => "Software-Seitentabelle",
        "Extra GPU optimizations" => "Zusätzliche GPU-Optimierungen",
        "Worker threads" => "Worker-Threads",
        "WORKER THREADS" => "WORKER-THREADS",
        "Parallel command-list translation thread budget scaled to your CPU." => "Paralleles Thread-Budget für Befehlslisten-Übersetzung, angepasst an deine CPU.",
        "In-place memory" => "In-Place-Speicher",
        "IN-PLACE MEMORY" => "IN-PLACE-SPEICHER",
        "Direct virtual memory window mapping for reduced CPU copy overhead." => "Direkte Zuordnung virtueller Speicherfenster für weniger CPU-Kopieraufwand.",
        "Off" => "Aus",
        "Windows (1)" => "Fenster (1)",
        "Windows + Buffers (2)" => "Fenster + Puffer (2)",
        "Windows pagefile" => "Windows-Auslagerung",
        "WINDOWS PAGEFILE" => "WINDOWS-AUSLAGERUNGSDATEI",
        "PAGEFILE SETUP" => "PAGEFILE EINRICHTEN",
        "Pagefile OK (32 GB+)" => "Pagefile OK (32 GB+)",
        "RAM almost full: Windows uses the disk" => "RAM fast voll: Windows nutzt die Festplatte",
        "Restart Windows for pagefile" => "Windows für Pagefile neu starten",
        "SHADERS & PIPELINE CACHE" => "SHADER- & PIPELINE-CACHE",
        "TRANSLATED SHADERS" => "ÜBERSETZTE SHADER",
        "USED PIPELINES" => "GENUTZTE PIPELINES",
        "TRANSLATE SHADERS" => "SHADER ÜBERSETZEN",
        "WARM USED" => "GENUTZTE WÄRMEN",
        "WARM ALL" => "ALLE AUFWÄRMEN",
        "CLEAR CACHES" => "CACHE LEEREN",
        "Scanning game files..." => "Spieldateien werden gescannt...",
        "All pipelines already up to date" => "Alle Pipelines sind bereits aktuell",
        "Matches current renderer flags" => "Passt zu aktuellen Renderer-Flags",
        "Ready for stutter-free launch" => "Bereit für ruckelfreien Start",
        "Not translated" => "Nicht übersetzt",
        "Run Translate Shaders first" => "Zuerst Shader übersetzen ausführen",
        "None recorded" => "Keine erfasst",
        "Populates after first play or Warm All" => "Füllt sich nach erstem Spielstart oder Alle aufwärmen",
        "Cache empty \u{2014} Translate & Warm needed" => "Cache leer \u{2014} Übersetzen & Aufwärmen nötig",
        "Shaders out of date for current settings" => "Shader für aktuelle Einstellungen veraltet",
        "Game executable missing" => "Spieldatei fehlt",

        // Launch Overrides & Catalog
        "Custom VICTORY_* environment variables applied over all launcher settings." => "Benutzerdefinierte VICTORY_*-Umgebungsvariablen über allen Launcher-Einstellungen.",
        "Search, add, edit, and remove custom VICTORY_* environment overrides." => "Benutzerdefinierte VICTORY_*-Umgebungs-Overrides suchen, hinzufügen, bearbeiten und entfernen.",
        "Search known VICTORY_* flags or add a custom launch override." => "Bekannte VICTORY_*-Flags suchen oder eigenen Start-Override hinzufügen.",
        "Removes all custom launch overrides from the list." => "Entfernt alle benutzerdefinierten Start-Overrides aus der Liste.",
        "Semicolon-separated VICTORY_* variables applied over all other settings." => "Durch Semikolon getrennte VICTORY_*-Variablen über allen anderen Einstellungen.",
        "CLEAR ALL" => "ALLE LÖSCHEN",
        "+ ADD OVERRIDE" => "+ OVERRIDE HINZUF.",
        "VARIABLE" => "VARIABLE",
        "VALUE" => "WERT",
        "DESCRIPTION & QUICK VALUES" => "BESCHREIBUNG & SCHNELLWERTE",
        "No launch overrides added" => "Keine Start-Overrides hinzugefügt",
        "Click + ADD OVERRIDE above to search known VICTORY_* flags or add a custom variable." => "Klicke oben auf + OVERRIDE HINZUF., um bekannte VICTORY_*-Flags zu suchen oder eine eigene Variable hinzuzufügen.",
        "Custom Variable" => "Eigene Variable",
        "Custom VICTORY_* environment override." => "Benutzerdefinierter VICTORY_*-Umgebungs-Override.",
        "Custom VICTORY_* environment override applied over all launcher settings." => "Benutzerdefinierter VICTORY_*-Umgebungs-Override über allen Launcher-Einstellungen.",
        "(empty)" => "(leer)",
        "ADD LAUNCH OVERRIDE" => "START-OVERRIDE HINZUFÜGEN",
        "CUSTOM FLAG" => "EIGENES FLAG",
        "+ ADD" => "+ HINZ.",
        "ADDED" => "HINZUGEF.",
        "No matching flags found. Type any VICTORY_* name to add a custom override." => "Keine passenden Flags gefunden. Gib einen beliebigen VICTORY_*-Namen als eigenen Override ein.",
        "Add custom environment override and edit its value in the list." => "Eigenen Umgebungs-Override hinzufügen und seinen Wert in der Liste bearbeiten.",
        "All Categories" => "Alle Kategorien",
        "Display & Camera" => "Anzeige & Kamera",
        "Graphics & Lighting" => "Grafik & Beleuchtung",
        "Performance & GPU" => "Leistung & GPU",
        "Memory & Streaming" => "Speicher & Streaming",
        "Gameplay & UI" => "Spiel & Oberfläche",
        "Diagnostics" => "Diagnose",
        "Click any Value box to edit inline \u{00b7} Press Enter when done \u{00b7} Scroll wheel to browse" => "Wert anklicken zum Bearbeiten \u{00b7} Enter zum Bestätigen \u{00b7} Mausrad zum Scrollen",
        "Click any item to add \u{00b7} Esc to close" => "Eintrag anklicken zum Hinzufügen \u{00b7} Esc zum Schließen",

        // Override Catalog Descriptions
        "Cap windowed client size without changing the internal render target." => "Begrenzt die Fenstergröße, ohne das interne Renderziel zu ändern.",
        "Exact frame-pacing interval in milliseconds (0 = uncapped, 16.667 = 60 fps)." => "Exaktes Frame-Pacing-Intervall in Millisekunden (0 = unbegrenzt, 16.667 = 60 FPS).",
        "Force Hor+ ultrawide aspect-ratio patch (0 or 1)." => "Erzwingt den Hor+-Ultrawide-Seitenverhältnis-Patch (0 oder 1).",
        "Launch in borderless fullscreen over the primary display." => "Startet im randlosen Vollbild auf dem Hauptbildschirm.",
        "Explicit presentation resolution override (WxH or native)." => "Expliziter Override für die Ausgabeauflösung (BxH oder native).",
        "Indirect lighting stand-in strength (0.0 disables, default 0.8)." => "Stärke des Ersatzes für indirekte Beleuchtung (0.0 = aus, Standard 0.8).",
        "Indoor air scatter limit multiplier (0 keeps stock game haze)." => "Multiplikator für Innenraum-Luftstreuung (0 behält Original-Dunst).",
        "Reflection stand-in strength for non-RT indoor surfaces." => "Stärke des Reflexions-Ersatzes für Innenflächen ohne RT.",
        "Geometry and world LOD distance multiplier (lower = sharper distance)." => "Multiplikator für Geometrie- und Welt-LOD-Distanz (niedriger = schärfere Fernsicht).",
        "Small-object culling distance multiplier." => "Distanz-Multiplikator für das Ausblenden kleiner Objekte.",
        "Toggle PostFX screen-edge vignette (0 = off, 1 = on)." => "PostFX-Bildschirmrand-Vignette umschalten (0 = aus, 1 = an).",
        "Toggle Depth of Field blur passes (0 = off, 1 = on)." => "Tiefenschärfe-Weichzeichner umschalten (0 = aus, 1 = an).",
        "Ray tracing shader preset override (e.g. nort)." => "Override für Raytracing-Shader-Profil (z. B. nort).",
        "Enable ray-tracing BVH builder and traced indirect lighting." => "Aktiviert den Raytracing-BVH-Builder und berechnete indirekte Beleuchtung.",
        "Split thin command-list translation across parallel worker threads (0 or 1)." => "Verteilt Thin-Befehlslisten-Übersetzung auf parallele Worker-Threads (0 oder 1).",
        "Use fast BMI2/AVX2 BC7 texture decompression path for streaming (0 or 1)." => "Nutzt schnellen BMI2/AVX2-BC7-Texturdekompressionspfad beim Streaming (0 oder 1).",
        "Comma-separated Store IDs of owned add-ons (9PN4LLBR8RCH = Ultimate Edition)." => "Kommagetrennte Store-IDs eigener Add-ons (9PN4LLBR8RCH = Ultimate Edition).",
        "Command-list translator thin worker thread count." => "Anzahl der Thin-Worker-Threads für die Befehlslisten-Übersetzung.",
        "Wide parallel command translation worker count." => "Anzahl der Wide-Worker für parallele Befehlsübersetzung.",
        "Per-frame host pipeline wait budget in milliseconds." => "Wartebudget pro Frame für Host-Pipelines in Millisekunden.",
        "DXIL shader optimizer pass bitmask (0 disables passes)." => "Bitmaske für DXIL-Shader-Optimierungspässe (0 deaktiviert Pässe).",
        "Use native FP16 arithmetic in translated shaders." => "Nutzt native FP16-Arithmetik in übersetzten Shadern.",
        "Shader recompilation optimization tier (0, 1, or 2)." => "Optimierungsstufe der Shader-Neukompilierung (0, 1 oder 2).",
        "Pin a specific DXGI GPU adapter substring on multi-GPU systems." => "Fixiert einen bestimmten DXGI-GPU-Adapter-Teilnamen bei Multi-GPU-Systemen.",
        "Force NVIDIA compatibility mode on or off (0 or 1)." => "Erzwingt NVIDIA-Kompatibilitätsmodus an oder aus (0 oder 1).",
        "In-place memory mode: 0 = off, 1 = windows, 2 = windows + buffers." => "In-Place-Speichermodus: 0 = aus, 1 = Fenster, 2 = Fenster + Puffer.",
        "VRAM budget for resident GPU buffers in MiB." => "VRAM-Budget für residente GPU-Puffer in MiB.",
        "Streaming texture ring capacity for title asset jobs." => "Kapazität des Streaming-Texturrings für Asset-Aufträge.",
        "Texture pool allocation block granularity in MiB." => "Blockgröße für Texturpool-Zuweisungen in MiB.",
        "Skip Bink movies: intro (4K boot logo only), all, or 0." => "Bink-Videos überspringen: intro (nur 4K-Startlogo), all oder 0.",
        "In-game button prompt icons (xbox, playstation, or keyboard)." => "Tastensymbole im Spiel (xbox, playstation oder keyboard).",
        "GTA V PC-style keyboard & mouse bindings (F2 or ` toggles mouse look)." => "Tastatur- & Mausbelegung im GTA-V-PC-Stil (F2 oder ` schaltet Mausblick um).",
        "Native 1:1 mouse camera (direct = raw deltas, 0 = right-stick smoothing)." => "Native 1:1-Mauskamera (direct = Roh-Deltas, 0 = Stick-Glättung).",
        "Radians per raw mouse count for direct 1:1 mouse camera." => "Radiant pro Raw-Maus-Count für direkte 1:1-Mauskamera.",
        "Use unaccelerated Win32 Raw Input mouse counts (0 forces cursor deltas)." => "Nutzt unbeschleunigte Win32-Raw-Input-Mausdaten (0 erzwingt Cursor-Deltas).",
        "Stick-mode mouse-look sensitivity multiplier (used in wheels/menus)." => "Empfindlichkeits-Multiplikator im Stick-Mausmodus (für Räder/Menüs).",
        "Invert vertical mouse look axis (0 = normal, 1 = inverted)." => "Vertikale Mausblick-Achse invertieren (0 = normal, 1 = invertiert).",
        "In cars/bikes/boats: W/S gas/brake, Shift/Ctrl lean, LMB/RMB shoulders." => "In Autos/Bikes/Booten: W/S Gas/Bremse, Shift/Strg neigen, LMB/RMB Schultertasten.",
        "Vehicle follow camera auto-centering: 0 = free, auto = 1.5s hold, 1 = stock." => "Auto-Zentrierung der Fahrzeugkamera: 0 = frei, auto = 1.5s halten, 1 = Standard.",
        "Show the Cheats tab in the F1 in-game overlay menu." => "Zeigt den Cheats-Reiter im F1-Overlay-Menü im Spiel an.",
        "Enable Dev & Live Tunables tabs in the F1 overlay menu." => "Aktiviert die Reiter Dev & Live Tunables im F1-Overlay-Menü.",
        "Enable or disable the in-game F1/F3 overlay completely." => "Aktiviert oder deaktiviert das F1/F3-Overlay im Spiel vollständig.",
        "Enable custom WebView2 apps on the in-game 3D phone." => "Aktiviert benutzerdefinierte WebView2-Apps auf dem 3D-Handy im Spiel.",
        "Toggle Discord Rich Presence reporting (0 = off, 1 = on)." => "Discord Rich Presence umschalten (0 = aus, 1 = an).",
        "Enable D3D12 DRED breadcrumbs for GPU crash triage." => "Aktiviert D3D12-DRED-Breadcrumbs zur GPU-Absturzanalyse.",
        "Log slow-present frame hitch diagnostics (>150 ms) to the run log." => "Protokolliert langsame Frame-Ruckler (>150 ms) im Startprotokoll.",

        // Languages
        "Interface language" => "Sprache der Oberfläche",
        "INTERFACE LANGUAGE" => "SPRACHE DER OBERFLÄCHE",
        "ACTIVE LANGUAGE" => "AKTIVE SPRACHE",
        "Applies live to Launcher + in-game F1 & F3 overlays" => "Sofort aktiv für Launcher und F1/F3-Overlays",
        "SYNCED WITH OVERLAYS" => "MIT OVERLAYS SYNCHRONISIERT",
        "Saved automatically in launcher & overlay settings" => "Automatisch in den Einstellungen gespeichert",
        "Interface language for Launcher, F1 menu & F3 telemetry overlay" => "Oberflächensprache für Launcher, F1-Menü & F3-Telemetrie-Overlay",
        "Select your preferred language. Changes apply immediately to the Launcher and sync automatically with the in-game F1 and F3 overlays." => "Wähle deine bevorzugte Sprache. Änderungen gelten sofort für den Launcher und synchronisieren sich automatisch mit den F1- und F3-Overlays.",
        "Choose interface language (English, Português, Español, Français, Italiano, Deutsch, Русский) for Launcher and F1/F3 overlays." => "Wähle die Oberflächensprache (English, Português, Español, Français, Italiano, Deutsch, Русский) für Launcher und F1/F3-Overlays.",

        // Profiles
        "SAVE PROFILES" => "SPEICHERPROFILE",
        "Isolated save folders for separate runs or testing \u{00b7} also switchable in-game via Account Picker (Y)" => "Isolierte Speicherordner für getrennte Spielstände oder Tests \u{00b7} auch im Spiel per Kontoauswahl (Y) wechselbar",
        "Legacy saves/ folder (protected)" => "Alter saves/-Ordner (geschützt)",
        "Default" => "Standard",
        "PROTECTED" => "GESCHÜTZT",
        "SELECTED" => "AUSGEWÄHLT",
        "+ NEW PROFILE" => "+ NEUES PROFIL",
        "DUPLICATE" => "DUPLIZIEREN",
        "RENAME" => "UMBENENNEN",
        "DELETE" => "LÖSCHEN",

        // Launcher Tooltips & Inline Help
        "IN-GAME F1 OVERLAY SYNC" => "F1-OVERLAY-SYNCHRONISATION",
        "Upscaler tier, FSR 3.1 / FSR 4 version, frame generation, and frame cap stay synced live with the in-game F1 drawer." => "Upscaler-Stufe, FSR-3.1-/FSR-4-Version, Frame-Generierung und FPS-Limit bleiben live mit dem F1-Menü synchron.",
        "Presentation resolution \u{2014} non-16:9 automatically enables Hor+ ultrawide." => "Ausgabeauflösung \u{2014} Formate ungleich 16:9 aktivieren automatisch Hor+-Ultrawide.",
        "True Hor+ camera perspective for 16:10, 21:9, and 32:9 monitors without stretch." => "Echte Hor+-Kameraperspektive für 16:10-, 21:9- und 32:9-Monitore ohne Streckung.",
        "Target framerate cap; synced live with the in-game F1 overlay." => "Ziel-FPS-Limit; live mit dem F1-Overlay im Spiel synchronisiert.",
        "Borderless fullscreen window matching your desktop display." => "Randloses Vollbildfenster passend zu deinem Desktop-Monitor.",
        "Emulated console profile (internal resolution targets and memory tier)." => "Emuliertes Konsolenprofil (interne Auflösungsziele und Speicherstufe).",
        "PC upscaling render tier (NVIDIA DLSS or AMD FSR) in place of the game's." => "PC-Upscaling-Renderstufe (NVIDIA DLSS oder AMD FSR) anstelle des Spiel-Upscalers.",
        "Active upscaling backend (NVIDIA DLSS via Streamline, AMD FSR 4, or FSR 3.1)." => "Aktives Upscaling-Backend (NVIDIA DLSS via Streamline, AMD FSR 4 oder FSR 3.1).",
        "Interpolates generated frames between real frames (requires a PC upscaler)." => "Interpoliert generierte Bilder zwischen echten Frames (erfordert PC-Upscaler).",
        "Selects DLSS Frame Generation (2x/3x/4x + Reflex) or AMD FSR Frame Gen." => "Wählt DLSS Frame Generation (2x/3x/4x + Reflex) oder AMD FSR Frame Gen.",
        "Enables the title's ray-traced indirect illumination (~30% heavier GPU load)." => "Aktiviert die indirekte Raytracing-Beleuchtung des Spiels (~30% höhere GPU-Last).",
        "Tuned PC High quality tiers, small-object cull 1.35, and 0.85 LOD scale." => "Abgestimmte PC-High-Qualitätsstufen, Kleinobjekt-Culling 1.35 und 0.85 LOD-Skala.",
        "Enables the recommended fast renderer, expanded streaming limits, software page table, and GPU optimizations." => "Aktiviert den empfohlenen schnellen Renderer, höhere Streaming-Limits, Software-Seitentabelle und GPU-Optimierungen.",
        "Turns newer optimizations off: the first preset to try if something goes wrong." => "Deaktiviert neuere Optimierungen: das erste Profil zum Testen bei Problemen.",
        "Restores all settings recommended for your detected GPU while keeping your game path and save profile." => "Stellt alle empfohlenen Einstellungen für deine GPU wieder her und behält Spielpfad und Profil bei.",
        "Command-list translator (thin) and host-copy refresh (wide) threads. Auto scales to your CPU core count." => "Threads für Befehlslisten-Übersetzung (thin) und Host-Kopien (wide). Auto passt sich an deine CPU-Kerne an.",
        "Exposes title RAM directly to the GPU (ID3D12Device13) instead of shadow-copying it. Pins up to 4 GiB of RAM up front; no shader rebuild needed." => "Stellt Titel-RAM direkt für die GPU bereit (ID3D12Device13) statt Schattenkopien. Reserviert bis zu 4 GiB RAM vorab; kein Shader-Neubau nötig.",
        "Show or hide individual renderer switches (Fast renderer, Streaming limits, Soft page table, Extra GPU optimizations)." => "Einzelne Renderer-Schalter ein- oder ausblenden (Schneller Renderer, Streaming-Limits, Software-Seitentabelle, Extra-GPU-Optimierungen).",
        "The renderer settings measured to save time. Recommended." => "Renderer-Einstellungen, die messbar Zeit sparen. Empfohlen.",
        "The game's streaming limits raised from the console's. Recommended." => "Streaming-Limits des Spiels über Konsolenniveau angehoben. Empfohlen.",
        "Streams through a page table of ours: no freezes while driving. Recommended." => "Streamt über unsere eigene Seitentabelle: keine Freezes beim Fahren. Empfohlen.",
        "Enables full GPU optimizations: port 5 CBVs, ReBAR mapped windows, safe fast-math + native FP16, surgical recomp, no-RT GI preset when RT is off, and barrier joining." => "Aktiviert alle GPU-Optimierungen: Port-5-CBVs, ReBAR-Fenster, sicheres Fast-Math + natives FP16, gezielte Neukompilierung, No-RT-GI-Profil bei RT aus und Barrier-Joining.",
        "Checks your Windows pagefile (32 GB+ recommended to prevent streaming stutter and OOM crashes) and helps configure it automatically or manually." => "Prüft deine Windows-Auslagerungsdatei (32 GB+ empfohlen gegen Streaming-Ruckler und OOM-Abstürze) und hilft bei der Einrichtung.",
        "Hero launch hub with quick profile switch, display summary, and launch controls." => "Startzentrale mit schnellem Profilwechsel, Anzeigeübersicht und Startsteuerung.",
        "Display, upscaling, engine tuning, shader cache, and diagnostics." => "Anzeige, Upscaling, Engine-Tuning, Shader-Cache und Diagnose.",
        "Manage isolated save-game profiles for separate playthroughs or testing." => "Verwalte isolierte Speicherprofile für getrennte Spieldurchläufe oder Tests.",
        "Detected GPU (NVIDIA mode is set automatically; click to switch on multi-GPU PCs). NVIDIA support is work in progress and may have bugs." => "Erkannte GPU (NVIDIA-Modus wird automatisch gesetzt; bei Multi-GPU-PCs zum Wechseln klicken). NVIDIA-Support ist in Arbeit und kann Fehler haben.",
        "Minimize launcher." => "Launcher minimieren.",
        "Save settings and close launcher." => "Einstellungen speichern und Launcher schließen.",
        "Click to open the Save Profiles manager." => "Klicken, um die Speicherprofil-Verwaltung zu öffnen.",
        "Switch active save profile right from Play (also switchable in-game via Account Picker Y)." => "Aktives Speicherprofil direkt hier wechseln (auch im Spiel über Kontoauswahl Y).",
        "Click to configure resolution, ultrawide, upscaling, frame generation, and frame cap." => "Klicken für Auflösung, Ultrawide, Upscaling, Frame-Generierung und FPS-Limit.",
        "Click to inspect shader cache, game executable, or pagefile setup." => "Klicken, um Shader-Cache, Spieldatei oder Pagefile-Einrichtung zu prüfen.",
        "Click to inspect Game & Cache or fix any pending setup alerts." => "Klicken, um Spiel & Cache zu prüfen oder offene Hinweise zu beheben.",
        "Click to open Game & Cache or locate the game executable." => "Klicken, um Spiel & Cache zu öffnen oder die Spieldatei zu suchen.",
        "Starts the game once warm; when showing WARM FIRST, click to translate shaders and warm used pipelines." => "Startet das Spiel, sobald der Cache bereit ist; bei CACHE AUFWÄRMEN klicken, um Shader zu übersetzen und Pipelines aufzuwärmen.",
        "Output resolution, Hor+ ultrawide patch, frame cap, fullscreen, and console target." => "Ausgabeauflösung, Hor+-Ultrawide-Patch, FPS-Limit, Vollbild und Zielkonsole.",
        "NVIDIA DLSS / AMD FSR tier, upscaler engine, frame generation, ray tracing, and PC High preset." => "NVIDIA DLSS / AMD FSR-Stufe, Upscaler-Engine, Frame-Generierung, Raytracing und PC-High-Profil.",
        "Fast/Safe presets, worker threads, in-place memory, logs, pagefile, and overrides." => "Schnell-/Sicher-Profile, Worker-Threads, In-Place-Speicher, Logs, Pagefile und Overrides.",
        "Game executable location, startup options, shader translation, and pipeline warming." => "Pfad zur Spieldatei, Startoptionen, Shader-Übersetzung und Pipeline-Aufwärmen.",
        "Creates a new isolated save profile (empty for a fresh game, or copied from the active profile)." => "Erstellt ein neues isoliertes Speicherprofil (leer für ein neues Spiel oder vom aktiven Profil kopiert).",
        "Copies the active profile's saves into a new profile so you can test or branch safely." => "Kopiert die Spielstände des aktiven Profils in ein neues Profil zum sicheren Testen.",
        "Renames the selected custom save profile without losing its saves. The Default profile is protected." => "Benennt das gewählte Speicherprofil um, ohne Spielstände zu verlieren. Das Standardprofil ist geschützt.",
        "Opens the active save profile's folder in Explorer." => "Öffnet den Ordner des aktiven Speicherprofils im Explorer.",
        "Permanently deletes the selected custom save profile. The Default profile is protected." => "Löscht das gewählte eigene Speicherprofil dauerhaft. Das Standardprofil ist geschützt.",
        "Locate game_scarlett_master.exe. Detected automatically when victory.exe is placed in the game's folder." => "Suche game_scarlett_master.exe. Wird automatisch erkannt, wenn victory.exe im Spielordner liegt.",
        "Skips only the game's 4K startup intro movie. In-game cutscenes, TVs, phone calls, and menu backgrounds still play normally." => "Überspringt nur das 4K-Startvideo. Zwischensequenzen, TVs, Anrufe und Menühintergründe laufen normal weiter.",
        "Automatically translates shaders and warms used pipelines before each launch. Quick when already up to date." => "Übersetzt Shader und wärmt genutzte Pipelines vor jedem Start automatisch auf. Sehr schnell, wenn bereits aktuell.",
        "Translates the game's shaders ahead of time. Run once after updates or renderer changes." => "Übersetzt die Spiel-Shader vorab. Einmalig nach Updates oder Renderer-Änderungen ausführen.",
        "Compiles pipelines you have met so far so gameplay does not stutter next time." => "Kompiliert bisher genutzte Pipelines, damit das Spiel beim nächsten Mal nicht ruckelt.",
        "Compiles every known pipeline. Long the first time; resumes where it stopped." => "Kompiliert alle bekannten Pipelines. Dauert beim ersten Mal länger; setzt beim letzten Stand fort.",
        "Deletes translated shaders, compiled pipelines and cached images. Saves, settings and profiles stay; the next launch rebuilds them." => "Löscht übersetzte Shader, kompilierte Pipelines und Bild-Caches. Spielstände, Einstellungen und Profile bleiben erhalten.",
        "Asks GitHub for the newest release and opens its page when there is one newer than this build." => "Prüft GitHub auf die neueste Version und öffnet die Seite, falls eine neuere verfügbar ist.",
        "Game presentation resolution (default 4K, native monitor, 16:9, 16:10, 21:9, or 32:9). Non-16:9 modes automatically enable the Hor+ ultrawide patch." => "Ausgabeauflösung (Standard 4K, nativer Monitor, 16:9, 16:10, 21:9 oder 32:9). Nicht-16:9-Modi aktivieren automatisch Hor+-Ultrawide.",
        "Removes the console 16:9 aspect-ratio snap so the camera renders true Hor+ perspective for 16:10, 21:9, and 32:9 displays without stretching." => "Entfernt die 16:9-Konsolenbegrenzung für echte Hor+-Perspektive auf 16:10-, 21:9- und 32:9-Monitoren ohne Streckung.",
        "The game's frame rate limit. Synced live with the in-game F1 overlay." => "FPS-Limit des Spiels. Live mit dem F1-Overlay synchronisiert.",
        "Fills the monitor without a window frame." => "Füllt den Monitor ohne Fensterrahmen aus.",
        "The console the game believes it runs on (picks internal resolution and memory profile)." => "Die Konsole, die dem Spiel gemeldet wird (bestimmt interne Auflösung und Speicherprofil).",
        "PC upscaler in place of the game's own (NVIDIA DLSS or AMD FSR). Lower tiers reduce GPU load." => "PC-Upscaler anstelle des Spiel-Upscalers (NVIDIA DLSS oder AMD FSR). Niedrigere Stufen senken die GPU-Last.",
        "NVIDIA DLSS (RTX GPUs via Streamline), AMD FSR 4 where supported, or AMD FSR 3.1. FSR versions can also switch in game (F1)." => "NVIDIA DLSS (RTX-GPUs via Streamline), AMD FSR 4 (wo unterstützt) oder AMD FSR 3.1. FSR-Versionen sind auch im Spiel (F1) umschaltbar.",
        "Generated frames between real frames (NVIDIA DLSS FG + Reflex, or AMD FSR FG). Requires a PC upscaler." => "Generierte Bilder zwischen echten Frames (NVIDIA DLSS FG + Reflex oder AMD FSR FG). Erfordert einen PC-Upscaler.",
        "NVIDIA DLSS Frame Generation (2x on RTX 40+, 3x/4x Multi Frame Gen on RTX 50+ with Reflex), or AMD FSR 4 / FSR 3.1." => "NVIDIA DLSS Frame Generation (2x auf RTX 40+, 3x/4x Multi Frame Gen auf RTX 50+ mit Reflex) oder AMD FSR 4 / FSR 3.1.",
        "The game's own ray-traced indirect light: better lit interiors, about a third slower." => "Spiel-eigenes indirektes Raytracing-Licht: besser beleuchtete Innenräume, etwa ein Drittel langsamer.",
        "Applies tuned PC High quality levels (shadows, volumetrics, water, decals), small-object cull 1.35, and LOD scale 0.85 for higher native FPS." => "Wendet abgestimmte PC-High-Stufen (Schatten, Volumetrik, Wasser, Decals), Kleinobjekt-Culling 1.35 und LOD-Skala 0.85 für höhere native FPS an.",

        // F1 / F3 Overlays — Tabs, Buttons & Common
        "Display" => "Anzeige",
        "Graphics" => "Grafik",
        "Lighting" => "Beleuchtung",
        "Overlay" => "Overlay",
        "Cheats" => "Cheats",
        "Dev" => "Dev",
        "DISPLAY" => "ANZEIGE",
        "GRAPHICS" => "GRAFIK",
        "LIGHTING" => "BELEUCHTUNG",
        "OVERLAY" => "OVERLAY",
        "CHEATS" => "CHEATS",
        "DEV" => "DEV",
        "Move: ON" => "Bewegen: AN",
        "Move: OFF" => "Bewegen: AUS",
        "Left" => "Links",
        "Right" => "Rechts",
        "Float" => "Frei",
        "Framerate Cap" | "Framerate cap" => "FPS-Limit",
        "Game Default (30 FPS)" => "Spielstandard (30 FPS)",
        "Uncapped" => "Unbegrenzt",
        "Game Default" => "Spielstandard",
        "Upscaling" => "Upscaling",
        "Frame Generation" => "Frame-Generierung",
        "Ray Tracing" => "Raytracing",
        "HUD Style" => "HUD-Stil",
        "HUD Corner" => "HUD-Position",
        "HUD Opacity" => "HUD-Deckkraft",
        "Language" => "Sprache",
        "INTERFACE" => "OBERFLÄCHE",
        "TELEMETRY HUD (F3)" => "TELEMETRIE-HUD (F3)",
        "Show F3 HUD" => "F3-HUD anzeigen",
        "F3 Performance HUD" => "F3-Leistungs-HUD",
        "Interface & Language" => "Oberfläche & Sprache",
        "LIVE" => "LIVE",
        "NEXT RUN" => "NÄCHSTER START",
        "PENDING" => "AUSSTEHEND",
        "Quit Game" => "Spiel beenden",
        "Quit game" => "Spiel beenden",
        "Restart" => "Neu starten",
        "Restart game" => "Spiel neu starten",
        "Close" => "Schließen",
        "Reset" => "Zurücksetzen",
        "Apply" => "Anwenden",
        "Performance" => "Leistung",
        "Balanced" => "Ausgewogen",
        "High" => "Hoch",
        "Ultra" => "Ultra",
        "Medium" => "Mittel",
        "Low" => "Niedrig",
        "Shadows" => "Schatten",
        "Textures" => "Texturen",
        "Water" => "Wasser",
        "Vignette" => "Vignette",
        "Depth of field" => "Tiefenschärfe (DoF)",
        "Hide cursor" => "Cursor ausblenden",
        "Last run" => "Letzte Sitzung",
        "Hover any setting for details \u{00b7} Q / E switch tabs" => "Für Details über eine Option fahren \u{00b7} Q / E Reiter wechseln",

        // F1 Display Tab
        "Resolution & Framing" => "Auflösung & Bildausschnitt",
        "Performance & Pacing" => "Leistung & Pacing",
        "Quality & Visuals" => "Qualität & Grafik",
        "World & Atmosphere" => "Welt & Atmosphäre",
        "Performance & Frame Pacing" => "Leistung & Frame-Pacing",
        "Applies immediately & saves across runs" => "Gilt sofort & bleibt dauerhaft gespeichert",
        "Locks both ReVIctory's frame clock and the game's internal limiter to a single target rate \u{2014} or Uncapped for maximum FPS. Remembered across launches." => "Synchronisiert den Frame-Takt von ReVIctory und den internen Spiel-Limiter auf ein festes Ziel \u{2014} oder Unbegrenzt für maximale FPS. Wird gespeichert.",
        "Switches at the next frame (FFX's swap chain is in place)." => "Wechselt beim nächsten Frame (FFX-Swap-Chain ist aktiv).",
        "AMD FSR or NVIDIA DLSS frame generation: generated frames between each two of the game's, from the PC upscaler's depth and motion vectors. Live once the run started with it (FFX or Streamline swap chain); otherwise from the next start. The game's HUD is kept out of interpolation (VICTORY_FRAMEGEN_HUDLESS). Remembered for the next runs." => "AMD FSR oder NVIDIA DLSS Frame-Generierung: erzeugt Zwischenbilder aus Tiefen- und Bewegungsvektoren des PC-Upscalers. Live, wenn damit gestartet; sonst ab dem nächsten Start. Das Spiel-HUD bleibt von der Interpolation ausgenommen (VICTORY_FRAMEGEN_HUDLESS).",
        "Upscaler quality" => "Upscaler-Qualität",
        "Off (Console)" => "Aus (Konsole)",
        "Native AA \u{00b7} 100%" => "Nativ AA \u{00b7} 100%",
        "Quality \u{00b7} 1440p" => "Qualität \u{00b7} 1440p",
        "Balanced \u{00b7} 1270p" => "Ausgewogen \u{00b7} 1270p",
        "Performance \u{00b7} 1080p" => "Leistung \u{00b7} 1080p",
        "Ultra Perf \u{00b7} 720p" => "Ultra Leist. \u{00b7} 720p",
        "Upscaler Quality Preset" => "Upscaler-Qualitätsprofil",
        "Selects the PC upscaling render preset (Quality / Balanced / Performance) used by NVIDIA DLSS or AMD FSR on the next launch." => "Wählt das PC-Upscaling-Profil (Qualität / Ausgewogen / Leistung) für NVIDIA DLSS oder AMD FSR beim nächsten Start.",
        "FSR version" => "FSR-Version",
        "Live when PC FSR is active" => "Live bei aktivem PC-FSR",
        "AMD FSR Version" => "AMD-FSR-Version",
        "Switches between FSR 3.1 and FSR 4 (where supported by the GPU). Applies immediately when running with the PC FSR upscaler." => "Wechselt zwischen FSR 3.1 und FSR 4 (sofern von der GPU unterstützt). Gilt sofort bei aktivem PC-FSR-Upscaler.",
        "Post-Processing" => "Nachbearbeitung",
        "Switches live on next frame" => "Wechselt live beim nächsten Frame",
        "Darkens screen corners and edges via the game's PostFX vignette layers (TimeCycle and effect vignettes). Switches live on the next frame and is remembered for future runs." => "Dunkelt Bildschirmecken und -ränder über die PostFX-Vignetten ab. Wechselt live beim nächsten Frame und wird gespeichert.",
        "Blurs out-of-focus foreground and background areas in gameplay and cutscenes via the game's DoF pass. Turning off skips the DoF passes cleanly on the next frame and is remembered for future runs." => "Zeichnet unscharfe Vorder- und Hintergründe per DoF weich. Ausschalten überspringt die DoF-Pässe sauber ab dem nächsten Frame und wird gespeichert.",
        "Session Summary" => "Sitzungsübersicht",
        "Output" => "Ausgabe",
        "Frame gen" => "Frame-Gen",
        "Adapter" => "Adapter",

        // F1 Graphics Tab
        "Quick Quality Preset" => "Schnell-Qualitätsprofil",
        "Waiting for the game to publish its graphics quality settings..." => "Warte auf die Grafikeinstellungen des Spiels...",
        "Lighting & Reflections" => "Beleuchtung & Reflexionen",
        "World & Detail" => "Welt & Details",
        "Water & Particles" => "Wasser & Partikel",
        "Other" => "Sonstiges",
        "Sun shadows" => "Sonnenschatten",
        "Local light shadows" => "Lokale Lichtschatten",
        "Terrain shadows" => "Geländeschatten",
        "Ambient lighting" => "Umgebungslicht",
        "Global illumination" => "Globale Beleuchtung",
        "Mirrors" => "Spiegel",
        "Reflections" => "Reflexionen",
        "Volumetrics" => "Volumetrik",
        "Light scattering" => "Lichtstreuung",
        "Volumetric lighting" => "Volumetrisches Licht",
        "Hair" => "Haare",
        "Anti-aliasing" => "Kantenglättung",
        "Tessellation" => "Tessellation",
        "Decals" => "Decals",
        "Terrain" => "Gelände",
        "Trees" => "Bäume",
        "Far trees" => "Ferne Bäume",
        "Particles" => "Partikel",
        "Particle lighting" => "Partikelbeleuchtung",
        "Water lighting" => "Wasserbeleuchtung",
        "Water reflections" => "Wasserreflexionen",
        "Water refraction" => "Wasserbrechung",
        "Water simulation" => "Wassersimulation",
        "Water tessellation" => "Wassertessellation",
        "TAA High" => "TAA Hoch",
        "Med \u{00b7} 1536" => "Mittel \u{00b7} 1536",
        "Low \u{00b7} 1280" => "Niedrig \u{00b7} 1280",
        "High \u{00b7} 2048" => "Hoch \u{00b7} 2048",
        "Ultra \u{00b7} 4096" => "Ultra \u{00b7} 4096",
        "Low \u{00b7} 384" => "Niedrig \u{00b7} 384",
        "Med \u{00b7} 512" => "Mittel \u{00b7} 512",
        "High \u{00b7} 512+" => "Hoch \u{00b7} 512+",
        "Ultra \u{00b7} 1024" => "Ultra \u{00b7} 1024",

        // F1 Lighting Tab
        "Ambient & Crease Lighting" => "Umgebungs- & Kantenlicht",
        "Indirect light" => "Indirektes Licht",
        "Hotkeys: F6 / F7" => "Tasten: F6 / F7",
        "Crease shading" => "Kantenschattierung",
        "Depth contact AO \u{00b7} Hotkey: F8" => "Tiefen-Kontakt-AO \u{00b7} Taste: F8",
        "Crease strength" => "Kantenstärke",
        "Indoor Reflections" => "Innenraum-Reflexionen",
        "Reflection stand-in" => "Reflexions-Ersatz",
        "Prevents sky bleed on indoor floors when RT is off" => "Verhindert Himmelsdurchscheinen auf Innenböden bei RT aus",
        "Restore Launch Lighting (F9)" => "Start-Beleuchtung wiederherstellen (F9)",
        "Enable Dev Tab" => "Dev-Reiter aktivieren",
        "Indirect light stand-in is inactive this run (ray tracing active or VICTORY_AMBIENT unset at launch)." => "Der Ersatz für indirektes Licht ist in dieser Sitzung inaktiv (Raytracing aktiv oder VICTORY_AMBIENT beim Start nicht gesetzt).",
        "17 advanced lighting stand-in parameters (probe settle, ray-miss bounds, glass/water gates, depth collisions) are kept in the opt-in Dev tab." => "17 erweiterte Beleuchtungsparameter (Probe-Settle, Ray-Miss-Grenzen, Glas-/Wasser-Gates, Tiefenkollisionen) befinden sich im optionalen Dev-Reiter.",
        "The stand-in for the traced indirect light: the estimate's share, or the constant. 0 leaves the title's own output. F6 / F7 step it." => "Ersatz für berechnetes indirektes Licht: Anteil der Schätzung oder Konstante. 0 belässt die Originalausgabe. F6 / F7 regeln schrittweise.",
        "Darken the stand-in's light in corners and creases, from the scene's depth (F8)." => "Dunkelt das Ersatzlicht in Ecken und Kanten anhand der Szenentiefe ab (F8).",
        "How dark creases get." => "Wie dunkel Ecken und Kanten werden.",
        "Without traced rays reflections show the sky, indoors too. Above 0, what a surface reflects is held near the light the estimate has for the reflected direction (where that way is sky, the title's stays). 0 leaves the title's reflections. Needs the indirect light's estimate." => "Ohne berechnete Strahlen zeigen Reflexionen auch innen den Himmel. Über 0 richtet sich die Reflexion an der geschätzten Lichtrichtung aus. 0 belässt die Originalreflexionen. Benötigt die Schätzung des indirekten Lichts.",

        // F1 Overlay Tab & F3 HUD
        "HUD layout" => "HUD-Layout",
        "Hotkey: F3 \u{00b7} Remembers state across restarts" => "Taste: F3 \u{00b7} Zustand bleibt nach Neustart erhalten",
        "Frameless, Compact Bar, Telemetry Card, or Compact Badge" => "Rahmenlos, Kompaktleiste, Telemetriekarte oder Kompakt-Badge",
        "Frameless" => "Rahmenlos",
        "Compact Bar" => "Kompaktleiste",
        "Telemetry Card" => "Telemetriekarte",
        "Compact Badge" => "Kompakt-Badge",
        "Top Left" => "Oben links",
        "Top Right" => "Oben rechts",
        "Bottom Left" => "Unten links",
        "Bottom Right" => "Unten rechts",
        "Top-Left" => "Oben links",
        "Top-Right" => "Oben rechts",
        "Bottom-Left" => "Unten links",
        "Bottom-Right" => "Unten rechts",
        "HUD position" => "HUD-Position",
        "HUD opacity" => "HUD-Deckkraft",
        "Overlay scale" => "Overlay-Skalierung",
        "F3 HUD Metrics" => "F3-HUD-Metriken",
        "Frame-time graph" => "Frametime-Graph",
        "CPU & RAM" => "CPU & RAM",
        "Developer HUD metrics" => "Entwickler-HUD-Metriken",
        "Submit ms & Late command lists" => "Submit ms & verspätete Befehlslisten",
        "Interface & Extra Tabs" => "Oberfläche & Extra-Reiter",
        "Startup card" => "Start-Karte",
        "Cheats tab" => "Cheats-Reiter",
        "Adds Cheats tab to F1 drawer" => "Fügt den Cheats-Reiter zum F1-Menü hinzu",
        "Developer Mode tab" => "Entwicklermodus-Reiter",
        "Adds Dev telemetry, tools & deep tuning tab" => "Fügt den Dev-Reiter mit Telemetrie, Tools & Detail-Tuning hinzu",
        "Show F3 Performance HUD" => "F3-Leistungs-HUD anzeigen",
        "Toggles the in-game F3 telemetry overlay. Your open or closed choice is saved in overlay.txt and restored on the next launch." => "Schaltet das F3-Telemetrie-Overlay im Spiel um. Der Zustand wird in overlay.txt gespeichert und beim nächsten Start wiederhergestellt.",
        "F3 HUD Layout" => "F3-HUD-Layout",
        "Choose how the F3 performance overlay is drawn: Frameless (shadowed telemetry with no box), Compact Bar, Telemetry Card, or Compact Badge." => "Darstellungsart des F3-Leistungs-Overlays: Rahmenlos (schattierte Telemetrie ohne Box), Kompaktleiste, Telemetriekarte oder Kompakt-Badge.",
        "F3 HUD Position" => "F3-HUD-Position",
        "Anchors the F3 overlay to any corner of the screen (Horizontal Ticker switches between top-center and bottom-center)." => "Verankert das F3-Overlay in einer Bildschirmecke (Kompaktleiste wechselt zwischen oben mittig und unten mittig).",
        "Controls background opacity on boxed F3 HUD styles (Ticker, Card, Pill) and text scrim contrast on Frameless." => "Steuert die Hintergrund-Deckkraft bei F3-Box-Stilen (Leiste, Karte, Badge) und den Kontrast bei Rahmenlos.",
        "Scales both the F3 HUD and the F1 drawer (also follows display height). Remembered for future runs." => "Skaliert sowohl das F3-HUD als auch das F1-Menü (folgt auch der Bildschirmhöhe). Bleibt gespeichert.",
        "Shows the live frame-time sparkline on the F3 HUD." => "Zeigt den Live-Frametime-Graphen im F3-HUD an.",
        "Shows overall CPU load and system memory usage on the F3 HUD." => "Zeigt die gesamte CPU-Auslastung und RAM-Nutzung im F3-HUD an.",
        "Shows translator timings (Submit ms and Late command lists) on the F3 HUD. Off by default to keep gameplay uncluttered." => "Zeigt Übersetzer-Zeiten (Submit ms und verspätete Befehlslisten) im F3-HUD an. Standardmäßig aus.",
        "Shows the small progress card in the top-right corner while shaders and pipelines load at launch. Remembered for future runs." => "Zeigt oben rechts die kleine Fortschrittskarte beim Laden von Shadern und Pipelines. Bleibt gespeichert.",
        "Shows the Cheats tab in the F1 drawer (story mode: God Mode, heal, cash, wanted level, vehicle repair, weather, time, vehicle spawn). Off by default." => "Zeigt den Cheats-Reiter im F1-Menü (Story-Modus: God Mode, Heilung, Geld, Fahndungslevel, Reparatur, Wetter, Zeit, Fahrzeuge). Standardmäßig aus.",
        "Shows the Dev tab with full telemetry, translator & pipeline stats, diagnostic dumps, streaming switches, 17 internal lighting sliders, and VICTORY_* launch variables." => "Zeigt den Dev-Reiter mit voller Telemetrie, Übersetzer- & Pipeline-Statistiken, Diagnose-Dumps, Streaming-Schaltern, 17 Lichtreglern und VICTORY_*-Variablen.",

        // Startup Card Static Lines
        "Starting the GPU" => "GPU wird gestartet",
        "Loading the pipeline cache" => "Pipeline-Cache wird geladen",
        "The game is starting" => "Das Spiel wird gestartet",
        "First start or a new translator: shaders and pipelines are being made, this can take a few minutes." => "Erster Start oder neuer Übersetzer: Shader und Pipelines werden erstellt, dies kann einige Minuten dauern.",
        "Caches warm: shaders and pipelines from earlier runs." => "Caches bereit: Shader und Pipelines aus früheren Sitzungen.",
        "Reading the caches." => "Caches werden eingelesen.",
        _ => return None,
    })
}

pub(super) fn dynamic(text: &str) -> Option<String> {
    // Must come BEFORE `strip_prefix("Warm · ")` because status lines combine both!
    if text.contains("F1 menu synced") || text.contains("F1 overlay & F3 telemetry synced") {
        let s = text
            .replace("Warm \u{00b7} ", "Bereit \u{00b7} ")
            .replace("F1 menu synced", "F1-Menü synchron")
            .replace(
                "F1 overlay & F3 telemetry synced",
                "F1-Overlay & F3-Telemetrie synchron",
            );
        if s != text {
            return Some(s);
        }
    }
    if let Some(rest) = text.strip_prefix("Warm \u{00b7} ") {
        return Some(format!("Bereit \u{00b7} {rest}"));
    }
    if let Some(rest) = text.strip_prefix("Native (") {
        return Some(format!("Nativ ({rest}"));
    }
    if let Some(rest) = text.strip_prefix("Selected GPU: ") {
        let translated_rest = rest.replace(
            " \u{2014} vendor defaults applied.",
            " \u{2014} Herstellerstandards angewendet.",
        );
        return Some(format!("Ausgewählte GPU: {translated_rest}"));
    }
    if let Some(name) = text.strip_prefix("Selected: ") {
        let translated_name = if name == "Default" { "Standard" } else { name };
        return Some(format!("Ausgewählt: {translated_name}"));
    }
    if text.starts_with("In-game: ") {
        let mut s = text.replacen("In-game: ", "Im Spiel: ", 1);
        s = s.replace("Im Spiel: Player", "Im Spiel: Spieler");
        if let Some(p) = s.strip_suffix(" files") {
            s = format!("{p} Dateien");
        }
        return Some(s);
    }
    if text.starts_with("FSR ") || text.starts_with("DLSS ") {
        let s = text
            .replace("Ultra Performance", "Ultra Leistung")
            .replace("Performance", "Leistung")
            .replace("Balanced", "Ausgewogen")
            .replace("Quality", "Qualität")
            .replace("Native", "Nativ");
        if s != text {
            return Some(s);
        }
    }
    if let Some(num) = text.strip_suffix(" shaders up to date") {
        return Some(format!("{num} Shader aktuell"));
    }
    if let Some(rest) = text.strip_prefix("Shaders stale \u{00b7} ")
        && let Some(num) = rest.strip_suffix(" used to warm")
    {
        return Some(format!("Shader veraltet \u{00b7} {num} zum Aufwärmen"));
    }
    if let Some(num) = text.strip_suffix(" to warm") {
        return Some(format!("{num} zum Aufwärmen"));
    }
    if let Some(num) = text.strip_suffix(" total used pipelines recorded") {
        return Some(format!("{num} genutzte Pipelines erfasst"));
    }
    if let Some(num) = text.strip_suffix(" active overrides") {
        return Some(format!("{num} aktive Overrides"));
    }
    if let Some(num) = text.strip_suffix(" active override") {
        return Some(format!("{num} aktiver Override"));
    }
    if let Some(num) = text.strip_suffix(" active")
        && num.chars().all(|c| c.is_ascii_digit())
    {
        return Some(format!("{num} aktiv"));
    }
    if let Some(val) = text.strip_prefix("default: ") {
        return Some(format!("Standard: {val}"));
    }
    if let Some(rest) = text.strip_prefix("Showing ")
        && let Some(mid) = rest.strip_suffix(" known flags")
        && let Some((a, b)) = mid.split_once(" of ")
    {
        return Some(format!("Zeige {a} von {b} bekannten Flags"));
    }
    if let Some(key) = text.strip_prefix("Added launch override: ") {
        return Some(format!("Start-Override hinzugefügt: {key}"));
    }
    if text.starts_with("STEP ") {
        let s = text
            .replacen("STEP ", "SCHRITT ", 1)
            .replace("TRANSLATING SHADERS", "SHADER WERDEN ÜBERSETZT")
            .replace("WARMING USED PIPELINES", "GENUTZTE PIPELINES AUFWÄRMEN")
            .replace("WARMING ALL PIPELINES", "ALLE PIPELINES AUFWÄRMEN")
            .replace("WARMING PIPELINES", "PIPELINES AUFWÄRMEN");
        return Some(s);
    }
    if text.contains(" shaders cached  \u{00b7}  ") && text.contains(" files  \u{00b7}  ") {
        let s = text
            .replace(" shaders cached  \u{00b7}  ", " Shader im Cache  \u{00b7}  ")
            .replace(" files  \u{00b7}  ", " Dateien  \u{00b7}  ");
        return Some(s);
    }
    if text.contains(" cached, ") && text.contains(" compiled  \u{00b7}  ") {
        let s = text
            .replace(" cached, ", " im Cache, ")
            .replace(" compiled  \u{00b7}  ", " kompiliert  \u{00b7}  ");
        return Some(s);
    }
    if let Some(prefix) = text.strip_suffix(" warm")
        && prefix.contains('/')
    {
        return Some(format!("{prefix} bereit"));
    }
    if let Some(name) = text.strip_prefix("SAVE: ") {
        let translated_name = if name == "DEFAULT" { "STANDARD" } else { name };
        return Some(format!("SPIELSTAND: {translated_name}"));
    }
    if let Some(prefix) = text.strip_suffix(" files")
        && prefix.contains('\u{00b7}')
    {
        return Some(format!("{prefix} Dateien"));
    }
    if text.starts_with("Active ") && text.contains("RAM ") && text.contains("Free ") {
        let s = text
            .replacen("Active ", "Aktiv ", 1)
            .replace("Free ", "Frei ")
            .replace(" on ", " auf ");
        return Some(s);
    }
    if text.contains(" thin \u{00b7} ") && text.ends_with(" wide)") {
        for (en, de) in [
            ("Auto (", "Auto ("),
            ("Low (", "Niedrig ("),
            ("Medium (", "Mittel ("),
            ("High (", "Hoch ("),
            ("Max (", "Max ("),
        ] {
            if let Some(rest) = text.strip_prefix(en) {
                return Some(format!("{de}{rest}"));
            }
        }
    }
    if let Some(rest) = text.strip_prefix("Active: ") {
        return Some(format!("Aktiv: {rest}"));
    }
    if text.ends_with(" \u{00b7} F1/ESC close \u{00b7} Q/E tabs") {
        let s = text
            .replace("FPS cap", "FPS-Limit")
            .replace("Game Default", "Spielstandard")
            .replace("Uncapped", "Unbegrenzt")
            .replace(
                "F1/ESC close \u{00b7} Q/E tabs",
                "F1/ESC schließen \u{00b7} Q/E Reiter",
            );
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Apply (") {
        return Some(format!("Anwenden ({rest}"));
    }
    if text.contains(" knobs \u{00b7} ") {
        let s = text
            .replace(" knobs \u{00b7} last sync ", " Optionen \u{00b7} letzte Synchro vor ")
            .replace(" knobs \u{00b7} sync active", " Optionen \u{00b7} Synchro aktiv")
            .replace(" knobs \u{00b7} ", " Optionen \u{00b7} vor ")
            .replace("s ago", "s");
        return Some(s);
    }
    if text.contains(" Current: ") || text.contains(" Pending: ") {
        let mut s = text.to_owned();
        let pairs: &[(&str, &str)] = &[
            (
                "Sunlight shadow cascade resolution (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Lowering saves significant GPU shadow time.",
                "Auflösung der Sonnenschatten-Kaskaden (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Niedrigere Stufen sparen viel GPU-Zeit.",
            ),
            (
                "Shadow map tile resolution for headlights, streetlamps, and indoor lights (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
                "Shadow-Map-Auflösung für Scheinwerfer, Straßenlaternen und Innenlichter (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
            ),
            (
                "Bounce-lighting fidelity across interiors and streets. High GPU cost in dense urban scenes.",
                "Qualität des indirekten Lichts in Innenräumen und Straßen. Hohe GPU-Last in dichten Stadtgebieten.",
            ),
            (
                "Ambient sky and bounce fill quality across world geometry.",
                "Qualität der Umgebungs- und Himmelsbeleuchtung auf der Weltgeometrie.",
            ),
            (
                "Reflection resolution and update fidelity on glass, water, and vehicles.",
                "Auflösung und Aktualisierungsqualität von Reflexionen auf Glas, Wasser und Fahrzeugen.",
            ),
            (
                "Built-in Temporal Anti-Aliasing and subpixel jitter. When DLSS or FSR is active, the upscaler handles temporal anti-aliasing.",
                "Integriertes Temporales Anti-Aliasing. Bei aktivem DLSS oder FSR übernimmt der Upscaler das TAA.",
            ),
            (
                "Streaming mip bias and surface detail resolution. Directly impacts VRAM usage.",
                "Streaming-Mip-Bias und Detailauflösung der Texturen. Wirkt sich direkt auf den VRAM-Bedarf aus.",
            ),
            (
                "Volumetric fog, clouds, and atmospheric light shafts.",
                "Volumetrischer Nebel, Wolken und atmosphärische Lichtstrahlen.",
            ),
            (
                "Near-field foliage density, branches, and leaf geometry detail.",
                "Vegetationsdichte im Nahbereich, Äste und geometrische Blattdetails.",
            ),
            (
                "Distant tree and foliage billboard quality.",
                "Qualität entfernter Bäume und Vegetations-Billboards.",
            ),
            (
                "Ocean and water surface shading detail.",
                "Schattierungsdetail für Ozean und Wasseroberflächen.",
            ),
            (
                "Adjusts this in-game graphics tier. Stage changes, then click Apply in the footer to rebuild live.",
                "Passt diese Grafikstufe im Spiel an. Änderungen vormerken und unten auf Anwenden klicken.",
            ),
        ];
        for &(en, de) in pairs {
            if s.contains(en) {
                s = s.replace(en, de);
                break;
            }
        }
        s = s
            .replace(" Current: ", " Aktuell: ")
            .replace(" Pending: ", " Ausstehend: ")
            .replace(" (live: ", " (live: ")
            .replace("Level ", "Stufe ");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Compiling pipelines: ")
        && let Some(n) = rest.strip_suffix(" left")
    {
        return Some(format!("Pipelines werden kompiliert: noch {n}"));
    }
    if text.starts_with("Preparing shaders: ") {
        let s = text
            .replacen("Preparing shaders: ", "Shader werden vorbereitet: ", 1)
            .replace(" ready (", " bereit (")
            .replace(" translated)", " übersetzt)")
            .replace(" of ", " von ");
        return Some(s);
    }
    if text.starts_with("The game is loading its data: ") {
        let s = text
            .replacen(
                "The game is loading its data: ",
                "Das Spiel lädt seine Daten: ",
                1,
            )
            .replace(" MB read,", " MB gelesen,");
        return Some(s);
    }
    if text.starts_with("shaders ") && text.contains(" ready \u{00b7} data ") {
        let s = text
            .replacen("shaders ", "Shader ", 1)
            .replace(" ready \u{00b7} data ", " bereit \u{00b7} Daten ")
            .replace(" GB read", " GB gelesen");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Card full: ")
        && let Some(gb) = rest.strip_suffix(" went to the RAM")
    {
        return Some(format!("VRAM voll: {gb} in den RAM ausgelagert"));
    }
    if let Some(rest) = text.strip_prefix("Other programs: ")
        && let Some(pct) = rest.strip_suffix(" of the processor")
    {
        return Some(format!("Andere Programme: {pct} der CPU"));
    }
    None
}
