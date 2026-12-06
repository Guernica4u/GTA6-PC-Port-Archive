//! Italian (`it`) translation catalog for Launcher and F1/F3 overlays.

pub(super) fn lookup(text: &str) -> Option<&'static str> {
    Some(match text {
        // Navigation & Top Bar
        "PLAY" => "GIOCA",
        "SETTINGS" => "IMPOSTAZIONI",
        "PROFILES" => "PROFILI",
        "CONFIGURATION" => "CONFIGURAZIONE",
        "Display & Output" => "Schermo e Uscita",
        "DISPLAY & OUTPUT" => "SCHERMO E USCITA",
        "Upscaling & Quality" => "Upscaling e Qualità",
        "UPSCALING & QUALITY" => "UPSCALING E QUALITÀ",
        "Gameplay & Startup" => "Gioco e Avvio",
        "GAMEPLAY & STARTUP" => "GIOCO E AVVIO",
        "Engine & Cache" => "Motore e Cache",
        "ENGINE & CACHE" => "MOTORE E CACHE",
        "Engine & Memory" => "Motore e Memoria",
        "ENGINE & MEMORY" => "MOTORE E MEMORIA",
        "Game & Cache" => "Gioco e Cache",
        "GAME & CACHE" => "GIOCO E CACHE",
        "Launch Overrides" => "Override di Avvio",
        "LAUNCH OVERRIDES" => "OVERRIDE DI AVVIO",
        "Languages" => "Lingue",
        "LANGUAGES" => "LINGUE",

        // Play Hub & Bottom Dock
        "LAUNCH" => "AVVIA",
        "Quit" => "Esci",
        "LOCATE GAME" => "TROVA GIOCO",
        "WARM FIRST" => "RISCALDA CACHE",
        "CANCEL" => "ANNULLA",
        "STARTING..." => "AVVIO...",
        "RUNNING" => "IN ESECUZIONE",
        "READY TO LAUNCH" => "PRONTO PER GIOCARE",
        "WORKING" => "ELABORAZIONE",
        "GAME EXECUTABLE MISSING" => "ESEGUIBILE DEL GIOCO MANCANTE",
        "CACHE NEEDS WARM" => "CACHE DA RISCALDARE",
        "PAGEFILE ATTENTION" => "ATTENZIONE AL PAGEFILE",
        "Checking cache..." => "Controllo cache...",
        "Done." => "Completato.",
        "Ready." => "Pronto.",
        "Select game_scarlett_master.exe to enable launching." => "Seleziona game_scarlett_master.exe per abilitare l'avvio.",
        "No overrides active" => "Nessun override attivo",
        "SAVE PROFILE" => "PROFILO SALVATAGGIO",
        "Manage \u{203a}" => "Gestisci \u{203a}",
        "DISPLAY & UPSCALING" => "SCHERMO E UPSCALING",
        "Configure \u{203a}" => "Configura \u{203a}",
        "SHADER & CACHE" => "SHADER E CACHE",
        "Inspect \u{203a}" => "Ispeziona \u{203a}",
        "Browse \u{203a}" => "Sfoglia \u{203a}",
        "TARGET" => "DESTINAZIONE",
        "Empty save" => "Salvataggio vuoto",
        "Default (Player)" => "Predefinito (Giocatore)",
        "Fast Renderer" => "Renderer Veloce",
        "Safe Mode" => "Modalità Sicura",
        "Borderless \u{00b7} F1" => "Senza bordi \u{00b7} F1",
        "Windowed \u{00b7} F1" => "Finestra \u{00b7} F1",
        "Rebuild needed" => "Ricostruzione necessaria",
        "Renderer settings changed since last build" => "Le impostazioni del renderer sono cambiate dall'ultima compilazione",
        "NVIDIA GPU SUPPORT IS WIP  \u{00b7}  AUTO-COMPATIBILITY ACTIVE" => "SUPPORTO GPU NVIDIA IN SVILUPPO  \u{00b7}  AUTO-COMPATIBILITÀ ATTIVA",
        "XBOX SERIES X  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY" => "XBOX SERIES X  \u{00b7}  RUNTIME DIRECT3D 12  \u{00b7}  OVERLAY F1 E TELEMETRIA F3",
        "XBOX SERIES S  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY" => "XBOX SERIES S  \u{00b7}  RUNTIME DIRECT3D 12  \u{00b7}  OVERLAY F1 E TELEMETRIA F3",
        "OFF" => "OFF",
        "ON" => "ON",
        "Move: ON" => "Sposta: ON",
        "Move: OFF" => "Sposta: OFF",
        "Left" => "Sinistra",
        "Right" => "Destra",
        "Float" => "Flottante",

        // Settings Sub-descriptions & Headers
        "Game executable, startup, input & button prompts" => "Eseguibile del gioco, avvio, input e icone dei pulsanti",
        "Renderer presets, worker threads, shader cache & pagefile" => "Preset del renderer, thread di lavoro, cache shader e pagefile",
        "Advanced VICTORY_* environment variables" => "Variabili di ambiente VICTORY_* avanzate",
        "Game executable, boot behavior, controller prompts & run logging" => "Eseguibile del gioco, avvio, icone del controller e log di esecuzione",
        "Game executable, intro skip, button prompts, phone web apps, auto-warm, logs, and updates." => "Eseguibile del gioco, salto intro, icone dei pulsanti, app web telefono, auto-riscaldamento, log e aggiornamenti.",
        "Presentation resolution, Hor+ ultrawide patch & frame pacing" => "Risoluzione di uscita, patch ultrawide Hor+ e frame pacing",
        "PC upscaler, frame generation, ray tracing & visual presets" => "Upscaler PC, generazione fotogrammi, ray tracing e preset visivi",
        "NVIDIA DLSS / AMD FSR, frame generation, ray tracing & PC High" => "NVIDIA DLSS / AMD FSR, generazione fotogrammi, ray tracing e PC High",
        "Renderer profile, worker threads, pagefile health & shader caches" => "Profilo renderer, thread di lavoro, stato del pagefile e cache shader",
        "Renderer presets, worker threads, in-place memory, pagefile health, and shader/pipeline caches." => "Preset del renderer, thread di lavoro, memoria in-place, stato del pagefile e cache shader/pipeline.",
        "Renderer presets, worker threads, pagefile health & overrides" => "Preset del renderer, thread di lavoro, stato del pagefile e override",

        // Display & Output
        "Output resolution" => "Risoluzione di uscita",
        "OUTPUT RESOLUTION" => "RISOLUZIONE DI USCITA",
        "Ultrawide Hor+ patch" => "Patch Ultrawide Hor+",
        "ULTRAWIDE HOR+ PATCH" => "PATCH ULTRAWIDE HOR+",
        "Frame cap" => "Limite FPS",
        "FRAME CAP" => "LIMITE FPS",
        "Borderless fullscreen" => "Schermo intero senza bordi",
        "BORDERLESS FULLSCREEN" => "SCHERMO INTERO SENZA BORDI",
        "Console target" => "Console di destinazione",
        "CONSOLE TARGET" => "CONSOLE DI DESTINAZIONE",
        "ACTIVE OUTPUT SUMMARY" => "RIEPILOGO USCITA ATTIVA",
        "OUTPUT" => "USCITA",
        "RENDER" => "RENDER",
        "ASPECT" => "ASPETTO",
        "SHORTCUT" => "SCORCIATOIA",
        "Q/E tabs \u{00b7} Esc Home" => "Schede Q/E \u{00b7} Esc Home",
        "SYNC" => "SINCRONIA",
        "Shared with F1 menu" => "Sincronizzato con il menu F1",
        "ACTIVE" => "ATTIVO",
        "Native / Dynamic" => "Nativo / Dinamico",
        "16:9 Standard" => "16:9 Standard",
        "HOR+ PATCH" => "PATCH HOR+",
        "16:9 stock" => "16:9 originale",
        "RENDER TARGET" => "TARGET DI RENDER",
        "Upscaler input" => "Input upscaler",
        "SHADER CACHE" => "CACHE SHADER",
        "No rebuild" => "Nessuna ricostruzione",
        "Resolution safe" => "Sicuro per risoluzione",
        "IN-GAME F1 OVERLAY SYNC" => "SINCRONIA OVERLAY F1 IN GIOCO",
        "Upscaler tier, FSR 3.1 / FSR 4 version, frame generation, and frame cap stay synced live with the in-game F1 drawer." => "Qualità upscaler, versione FSR 3.1 / FSR 4, generazione fotogrammi e limite FPS restano sincronizzati in tempo reale con il menu F1.",
        "Presentation resolution \u{2014} non-16:9 automatically enables Hor+ ultrawide." => "Risoluzione di uscita \u{2014} i formati non-16:9 attivano automaticamente la patch ultrawide Hor+.",
        "True Hor+ camera perspective for 16:10, 21:9, and 32:9 monitors without stretch." => "Prospettiva Hor+ reale per monitor 16:10, 21:9 e 32:9 senza distorsioni.",
        "Target framerate cap; synced live with the in-game F1 overlay." => "Limite di framerate desiderato; sincronizzato in tempo reale con l'overlay F1.",
        "Borderless fullscreen window matching your desktop display." => "Finestra a schermo intero senza bordi adattata al monitor principale.",
        "Emulated console profile (internal resolution targets and memory tier)." => "Profilo console emulato (risoluzioni interne e profilo di memoria).",

        // Upscaling & Quality
        "Upscaler tier" => "Qualità upscaler",
        "UPSCALER TIER" => "QUALITÀ UPSCALER",
        "Upscaler engine" => "Motore di upscaling",
        "UPSCALER ENGINE" => "MOTORE DI UPSCALING",
        "Frame generation" => "Generazione fotogrammi (FG)",
        "FRAME GENERATION" => "GENERAZIONE FOTOGRAMMI",
        "Generated by" => "Generato da",
        "GENERATED BY" => "GENERATO DA",
        "Ray-traced lighting" => "Illuminazione Ray Tracing",
        "RAY-TRACED LIGHTING" => "ILLUMINAZIONE RAY TRACING",
        "PC High quality preset" => "Preset qualità PC High",
        "PC HIGH QUALITY PRESET" => "PRESET QUALITÀ PC HIGH",
        "Game's own upscaler" => "Upscaler del gioco",
        "Quality (1440p to 4K)" => "Qualità (1440p a 4K)",
        "Balanced (1270p to 4K)" => "Bilanciato (1270p a 4K)",
        "Performance (1080p to 4K)" => "Prestazioni (1080p a 4K)",
        "Ultra Performance (720p to 4K)" => "Ultra Prestazioni (720p a 4K)",
        "Native (100% Native AA)" => "Nativo (100% AA Nativo)",
        "Native (Monitor)" => "Nativo (Monitor)",
        "3840\u{00d7}2160 (4K \u{00b7} Default)" => "3840\u{00d7}2160 (4K \u{00b7} Predef.)",
        "PC upscaling render tier (NVIDIA DLSS or AMD FSR) in place of the game's." => "Livello di upscaling PC (NVIDIA DLSS o AMD FSR) al posto di quello del gioco.",
        "Active upscaling backend (NVIDIA DLSS via Streamline, AMD FSR 4, or FSR 3.1)." => "Backend di upscaling attivo (NVIDIA DLSS via Streamline, AMD FSR 4 o FSR 3.1).",
        "Interpolates generated frames between real frames (requires a PC upscaler)." => "Interpola fotogrammi generati tra i fotogrammi reali (richiede un upscaler PC).",
        "Selects DLSS Frame Generation (2x/3x/4x + Reflex) or AMD FSR Frame Gen." => "Seleziona DLSS Frame Generation (2x/3x/4x + Reflex) o AMD FSR Frame Gen.",
        "Enables the title's ray-traced indirect illumination (~30% heavier GPU load)." => "Attiva l'illuminazione indiretta ray-traced del gioco (~30% di carico GPU in più).",
        "Tuned PC High quality tiers, small-object cull 1.35, and 0.85 LOD scale." => "Livelli di qualità PC High ottimizzati, culling piccoli oggetti 1.35 e scala LOD 0.85.",

        // Gameplay & Startup
        "GAME EXECUTABLE & STARTUP" => "ESEGUIBILE DEL GIOCO E AVVIO",
        "Game executable" => "Eseguibile del gioco",
        "BINARY VERIFIED" => "BINARIO VERIFICATO",
        "VERIFIED" => "VERIFICATO",
        "NOT SELECTED" => "NON SELEZIONATO",
        "BROWSE" => "SFOGLIA",
        "Keyboard & mouse controls" => "Controlli tastiera e mouse",
        "KEYBOARD & MOUSE CONTROLS" => "CONTROLLI TASTIERA E MOUSE",
        "Full PC KB+M: direct 1:1 raw mouse camera, W/S driving & free vehicle camera (F2/` locks mouse)." => "Tastiera+Mouse PC completo: telecamera mouse 1:1 diretta, guida W/S e telecamera veicolo libera (F2/` blocca il mouse).",
        "Enables full PC keyboard & mouse support: GTA V PC bindings (F2 or ` locks mouse look), unaccelerated Raw Input, direct 1:1 mouse camera, W/S keyboard driving, and free vehicle camera (auto hold)." => "Attiva il supporto completo tastiera e mouse PC: comandi stile GTA V PC (F2 o ` blocca la visuale), Raw Input senza accelerazione, telecamera mouse 1:1 diretta, guida con W/S e telecamera veicolo libera (blocco auto).",
        "Button prompts" => "Icone dei pulsanti",
        "BUTTON PROMPTS" => "ICONE DEI PULSANTI",
        "Xbox (Default)" => "Xbox (Predefinito)",
        "Xbox stock icons (default)" => "Icone originali Xbox (predefinito)",
        "Keyboard" => "Tastiera",
        "In-game HUD button glyphs (Xbox default, PlayStation, or Keyboard)." => "Icone dei pulsanti nell'HUD di gioco (Xbox predefinito, PlayStation o Tastiera).",
        "Replaces the game's Xbox controller button icons with PlayStation symbols or keyboard key caps (VICTORY_PROMPTS)." => "Sostituisce le icone dei pulsanti Xbox con i simboli PlayStation o i tasti della tastiera (VICTORY_PROMPTS).",
        "Skip starting intro" => "Salta video introduttivo",
        "SKIP STARTING INTRO" => "SALTA VIDEO INTRODUTTIVO",
        "Skips only the 4K startup intro movie." => "Salta solo il filmato introduttivo 4K all'avvio.",
        "Skips the 4K startup splash movie while leaving all in-game cutscenes untouched." => "Salta il filmato introduttivo 4K iniziale lasciando intatti tutti i filmati di gioco.",
        "Phone web apps" => "App web sul telefono",
        "PHONE WEB APPS" => "APP WEB SUL TELEFONO",
        "Adds live WebView2 YouTube & DuckDuckGo apps to the in-game 3D phone." => "Aggiunge le app YouTube e DuckDuckGo via WebView2 al telefono 3D in gioco.",
        "Adds live YouTube & DuckDuckGo apps (via Edge WebView2) to the in-game 3D phone home screen (VICTORY_PHONE_YOUTUBE=1). Off by default." => "Aggiunge le app YouTube e DuckDuckGo (via Edge WebView2) alla schermata principale del telefono 3D in gioco (VICTORY_PHONE_YOUTUBE=1). Disattivato per impostazione predefinita.",
        "Auto-warm before playing" => "Auto-riscaldamento all'avvio",
        "AUTO-WARM BEFORE PLAYING" => "AUTO-RISCALDAMENTO ALL'AVVIO",
        "Translates shaders & warms pipelines before launch." => "Traduce gli shader e riscalda le pipeline prima dell'avvio.",
        "Automatically translates stale shaders and warms used pipelines on launch." => "Traduce automaticamente gli shader obsoleti e riscalda le pipeline usate all'avvio.",
        "Write run logs" => "Salva log di esecuzione",
        "WRITE RUN LOGS" => "SALVA LOG DI ESECUZIONE",
        "OPEN LOGS FOLDER" => "APRI CARTELLA LOG",
        "OPEN FOLDER" => "APRI CARTELLA",
        "Saves a per-run diagnostic log in %LOCALAPPDATA%\\revictory\\logs." => "Salva un log diagnostico per ogni sessione in %LOCALAPPDATA%\\revictory\\logs.",
        "Saves a log of each run in %LOCALAPPDATA%\\revictory\\logs." => "Salva un log di ogni sessione in %LOCALAPPDATA%\\revictory\\logs.",
        "Opens the folder where run logs and launcher output are kept." => "Apre la cartella contenente i log di esecuzione e l'output del launcher.",
        "Cheats tab (F1)" => "Scheda Cheats (F1)",
        "CHEATS TAB (F1)" => "SCHEDA CHEATS (F1)",
        "Shows the Cheats trainer tab in the F1 menu." => "Mostra la scheda Cheats (trainer) nel menu F1.",
        "Shows the Cheats trainer tab in the F1 menu (OFF by default)." => "Mostra la scheda trainer Cheats nel menu F1 (disattivata per impostazione predefinita).",
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0)." => "Mostra o nasconde la scheda trainer Cheats nell'overlay F1 in gioco (VICTORY_CHEATS=1/0).",
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0). Off by default." => "Mostra o nasconde la scheda trainer Cheats nell'overlay F1 in gioco (VICTORY_CHEATS=1/0). Disattivata per impostazione predefinita.",
        "Ultimate Edition" => "Edizione Ultimate",
        "ULTIMATE EDITION" => "EDIZIONE ULTIMATE",
        "Unlocks Ultimate Edition Upgrade content offline (VICTORY_OWNED=9PN4LLBR8RCH)." => "Sblocca offline i contenuti dell'Edizione Ultimate (VICTORY_OWNED=9PN4LLBR8RCH).",
        "Unlocks Ultimate Edition Upgrade content offline via xstore durable licence (VICTORY_OWNED=9PN4LLBR8RCH)." => "Sblocca offline i contenuti dell'aggiornamento Edizione Ultimate tramite licenza xstore (VICTORY_OWNED=9PN4LLBR8RCH).",
        "CHECK FOR UPDATES" => "CERCA AGGIORNAMENTI",
        "Check GitHub Releases for newer runtime or launcher builds." => "Controlla su GitHub Releases eventuali versioni più recenti.",

        // Engine & Cache
        "RENDERER & ENGINE" => "RENDERER E MOTORE",
        "DIAGNOSTICS & OVERRIDES" => "DIAGNOSTICA E OVERRIDE",
        "Renderer profile" => "Profilo renderer",
        "FAST (REC.)" => "VELOCE (CONS.)",
        "SAFE MODE" => "MOD. SICURA",
        "DEFAULTS" => "PREDEFINITI",
        "FLAGS" => "OPZIONI",
        "Individual renderer flags" => "Opzioni individuali del renderer",
        "INDIVIDUAL RENDERER FLAGS" => "OPZIONI INDIVIDUALI DEL RENDERER",
        "Fast renderer" => "Renderer veloce",
        "Larger streaming limits" => "Limiti di streaming estesi",
        "Software page table" => "Tabella pagine software",
        "Extra GPU optimizations" => "Ottimizzazioni GPU extra",
        "Fast renderer, streaming limits, software page table & GPU optimizations." => "Renderer veloce, limiti di streaming, tabella pagine software e ottimizzazioni GPU.",
        "Worker threads" => "Thread di lavoro",
        "WORKER THREADS" => "THREAD DI LAVORO",
        "Parallel command-list translation thread budget scaled to your CPU." => "Numero di thread paralleli per la traduzione delle command-list, scalato sulla CPU.",
        "In-place memory" => "Memoria in-place",
        "IN-PLACE MEMORY" => "MEMORIA IN-PLACE",
        "Direct virtual memory window mapping for reduced CPU copy overhead." => "Mappatura diretta delle finestre di memoria virtuale per ridurre l'overhead di copia CPU.",
        "Off" => "Disattivato",
        "Windows (1)" => "Finestre (1)",
        "Windows + Buffers (2)" => "Finestre + Buffer (2)",
        "NVIDIA COMPATIBILITY MODE" => "MODALITÀ COMPATIBILITÀ NVIDIA",
        "Enabled automatically on NVIDIA GPUs. NVIDIA support is still work in progress and may have visual or stability bugs." => "Attivata automaticamente su GPU NVIDIA. Il supporto NVIDIA è ancora in sviluppo e può presentare bug visivi o di stabilità.",
        "Windows pagefile" => "File di paging Windows",
        "WINDOWS PAGEFILE" => "FILE DI PAGING WINDOWS",
        "PAGEFILE SETUP" => "CONFIGURA PAGEFILE",
        "Pagefile OK (32 GB+)" => "Pagefile OK (32 GB+)",
        "RAM almost full: Windows uses the disk" => "RAM quasi piena: Windows usa il disco",
        "Restart Windows for pagefile" => "Riavvia Windows per il pagefile",
        "SHADERS & PIPELINE CACHE" => "CACHE SHADER E PIPELINE",
        "TRANSLATED SHADERS" => "SHADER TRADOTTI",
        "USED PIPELINES" => "PIPELINE USATE",
        "TRANSLATE SHADERS" => "TRADUCI SHADER",
        "WARM USED" => "RISCALDA USATE",
        "WARM ALL" => "RISCALDA TUTTE",
        "CLEAR CACHES" => "SVUOTA CACHE",
        "Scanning game files..." => "Scansione file del gioco...",
        "All pipelines already up to date" => "Tutte le pipeline sono già aggiornate",
        "Matches current renderer flags" => "Corrisponde alle opzioni renderer attuali",
        "Ready for stutter-free launch" => "Pronto per un avvio senza scatti",
        "Not translated" => "Non tradotti",
        "Run Translate Shaders first" => "Esegui prima Traduci Shader",
        "None recorded" => "Nessuna registrata",
        "Populates after first play or Warm All" => "Si popola dopo la prima partita o Riscalda Tutte",
        "Cache empty \u{2014} Translate & Warm needed" => "Cache vuota \u{2014} traduzione e riscaldamento necessari",
        "Shaders out of date for current settings" => "Shader obsoleti per le impostazioni attuali",
        "Game executable missing" => "Eseguibile del gioco mancante",
        "Enables the recommended fast renderer, expanded streaming limits, software page table, and GPU optimizations." => "Attiva il renderer veloce consigliato, limiti di streaming estesi, tabella pagine software e ottimizzazioni GPU.",
        "Turns newer optimizations off: the first preset to try if something goes wrong." => "Disattiva le ottimizzazioni più recenti: il primo preset da provare in caso di problemi.",
        "Restores all settings recommended for your detected GPU while keeping your game path and save profile." => "Ripristina le impostazioni consigliate per la GPU rilevata mantenendo il percorso del gioco e il profilo di salvataggio.",
        "Command-list translator (thin) and host-copy refresh (wide) threads. Auto scales to your CPU core count." => "Thread per la traduzione delle command-list (thin) e copia host (wide). Automatico si adatta ai core della CPU.",
        "Exposes title RAM directly to the GPU (ID3D12Device13) instead of shadow-copying it. Pins up to 4 GiB of RAM up front; no shader rebuild needed." => "Espone la RAM del gioco direttamente alla GPU (ID3D12Device13) evitando copie shadow. Blocca fino a 4 GiB di RAM; nessuna ricostruzione shader necessaria.",
        "Show or hide individual renderer switches (Fast renderer, Streaming limits, Soft page table, Extra GPU optimizations)." => "Mostra o nasconde i singoli selettori del renderer (Renderer veloce, Limiti di streaming, Tabella pagine software, Ottimizzazioni GPU extra).",
        "The renderer settings measured to save time. Recommended." => "Impostazioni del renderer validate per ridurre i tempi di rendering. Consigliato.",
        "The game's streaming limits raised from the console's. Recommended." => "Limiti di streaming del gioco aumentati rispetto alla console. Consigliato.",
        "Streams through a page table of ours: no freezes while driving. Recommended." => "Gestisce lo streaming tramite la nostra tabella pagine: elimina i blocchi alla guida. Consigliato.",
        "Enables full GPU optimizations: port 5 CBVs, ReBAR mapped windows, safe fast-math + native FP16, surgical recomp, no-RT GI preset when RT is off, and barrier joining." => "Attiva tutte le ottimizzazioni GPU: CBV porta 5, finestre mappate ReBAR, fast-math sicuro + FP16 nativo, ricompilazione mirata, preset GI senza RT a RT spento e unione barriere.",
        "Checks your Windows pagefile (32 GB+ recommended to prevent streaming stutter and OOM crashes) and helps configure it automatically or manually." => "Controlla il file di paging di Windows (32 GB+ consigliati per evitare scatti e crash OOM) e aiuta a configurarlo automaticamente o manualmente.",

        // Launch Overrides
        "CLEAR ALL" => "CANCELLA TUTTO",
        "+ ADD OVERRIDE" => "+ AGGIUNGI OVERRIDE",
        "VARIABLE" => "VARIABILE",
        "VALUE" => "VALORE",
        "DESCRIPTION & QUICK VALUES" => "DESCRIZIONE E VALORI RAPIDI",
        "No launch overrides added" => "Nessun override aggiunto",
        "Custom Variable" => "Variabile Personalizzata",
        "Custom VICTORY_* environment override." => "Override di ambiente VICTORY_* personalizzato.",
        "Custom VICTORY_* environment variables applied over all launcher settings." => "Variabili di ambiente VICTORY_* personalizzate applicate sopra tutte le impostazioni del launcher.",
        "Search, add, edit, and remove custom VICTORY_* environment overrides." => "Cerca, aggiungi, modifica e rimuovi override di ambiente VICTORY_* personalizzati.",
        "Search known VICTORY_* flags or add a custom launch override." => "Cerca flag VICTORY_* conosciuti o aggiungi un override di avvio personalizzato.",
        "Removes all custom launch overrides from the list." => "Rimuove tutti gli override di avvio personalizzati dalla lista.",
        "Click + ADD OVERRIDE above to search known VICTORY_* flags or add a custom variable." => "Clicca + AGGIUNGI OVERRIDE in alto per cercare flag VICTORY_* conosciuti o aggiungere una variabile personalizzata.",
        "Custom VICTORY_* environment override applied over all launcher settings." => "Override di ambiente VICTORY_* applicato sopra tutte le impostazioni del launcher.",
        "Click any item to add \u{00b7} Esc to close" => "Clicca una voce per aggiungere \u{00b7} Esc per chiudere",
        "No matching flags found. Type any VICTORY_* name to add a custom override." => "Nessun flag trovato. Digita qualsiasi nome VICTORY_* per aggiungere un override personalizzato.",
        "Add custom environment override and edit its value in the list." => "Aggiungi un override personalizzato e modificane il valore nella lista.",
        "Semicolon-separated VICTORY_* variables applied over all other settings." => "Variabili VICTORY_* separate da punto e virgola applicate sopra tutte le altre impostazioni.",
        "(empty)" => "(vuoto)",
        "ADD LAUNCH OVERRIDE" => "AGGIUNGI OVERRIDE DI AVVIO",
        "CUSTOM FLAG" => "FLAG PERS.",
        "+ ADD" => "+ AGG.",
        "ADDED" => "AGGIUNTO",
        "All Categories" => "Tutte le categorie",
        "Display & Camera" => "Schermo e Telecamera",
        "Graphics & Lighting" => "Grafica e Illuminazione",
        "Performance & GPU" => "Prestazioni e GPU",
        "Memory & Streaming" => "Memoria e Streaming",
        "Gameplay & UI" => "Gioco e Interfaccia",
        "Diagnostics" => "Diagnostica",
        "Click any Value box to edit inline \u{00b7} Press Enter when done \u{00b7} Scroll wheel to browse" => "Clicca su un Valore per modificare \u{00b7} Invio per confermare \u{00b7} Rotellina per scorrere",

        // Launch Override Catalog Descriptions
        "Cap windowed client size without changing the internal render target." => "Limita la dimensione della finestra senza cambiare il render target interno.",
        "Exact frame-pacing interval in milliseconds (0 = uncapped, 16.667 = 60 fps)." => "Intervallo esatto di frame-pacing in millisecondi (0 = senza limite, 16.667 = 60 fps).",
        "Force Hor+ ultrawide aspect-ratio patch (0 or 1)." => "Forza la patch aspect-ratio ultrawide Hor+ (0 o 1).",
        "Launch in borderless fullscreen over the primary display." => "Avvia in schermo intero senza bordi sul monitor principale.",
        "Explicit presentation resolution override (WxH or native)." => "Override esplicito della risoluzione di uscita (LxA o native).",
        "Indirect lighting stand-in strength (0.0 disables, default 0.8)." => "Intensità illuminazione indiretta sostitutiva (0.0 disattiva, predef. 0.8).",
        "Indoor air scatter limit multiplier (0 keeps stock game haze)." => "Moltiplicatore limite diffusione aria in interni (0 mantiene la foschia originale).",
        "Reflection stand-in strength for non-RT indoor surfaces." => "Intensità riflessi sostitutivi per superfici interne senza RT.",
        "Geometry and world LOD distance multiplier (lower = sharper distance)." => "Moltiplicatore distanza LOD geometria e mondo (più basso = distanza più nitida).",
        "Small-object culling distance multiplier." => "Moltiplicatore distanza culling piccoli oggetti.",
        "Toggle PostFX screen-edge vignette (0 = off, 1 = on)." => "Attiva o disattiva la vignettatura PostFX ai bordi (0 = off, 1 = on).",
        "Toggle Depth of Field blur passes (0 = off, 1 = on)." => "Attiva o disattiva la sfocatura Depth of Field (0 = off, 1 = on).",
        "Ray tracing shader preset override (e.g. nort)." => "Override preset shader ray tracing (es. nort).",
        "Enable ray-tracing BVH builder and traced indirect lighting." => "Attiva il builder BVH ray-tracing e l'illuminazione indiretta tracciata.",
        "Split thin command-list translation across parallel worker threads (0 or 1)." => "Divide la traduzione delle command-list thin su thread paralleli (0 o 1).",
        "Use fast BMI2/AVX2 BC7 texture decompression path for streaming (0 or 1)." => "Usa la decompressione rapida BC7 BMI2/AVX2 per lo streaming texture (0 o 1).",
        "Comma-separated Store IDs of owned add-ons (9PN4LLBR8RCH = Ultimate Edition)." => "ID Store separati da virgola dei contenuti posseduti (9PN4LLBR8RCH = Edizione Ultimate).",
        "Command-list translator thin worker thread count." => "Numero di thread thin per la traduzione delle command-list.",
        "Wide parallel command translation worker count." => "Numero di thread wide per la traduzione parallela dei comandi.",
        "Per-frame host pipeline wait budget in milliseconds." => "Tempo massimo di attesa pipeline host per fotogramma in millisecondi.",
        "DXIL shader optimizer pass bitmask (0 disables passes)." => "Maschera di bit dei passaggi ottimizzatore shader DXIL (0 disattiva).",
        "Use native FP16 arithmetic in translated shaders." => "Usa aritmetica FP16 nativa negli shader tradotti.",
        "Shader recompilation optimization tier (0, 1, or 2)." => "Livello di ottimizzazione ricompilazione shader (0, 1 o 2).",
        "Pin a specific DXGI GPU adapter substring on multi-GPU systems." => "Fissa una specifica GPU DXGI tramite sottostringa su sistemi multi-GPU.",
        "Force NVIDIA compatibility mode on or off (0 or 1)." => "Forza la modalità compatibilità NVIDIA attiva o disattiva (0 o 1).",
        "In-place memory mode: 0 = off, 1 = windows, 2 = windows + buffers." => "Modalità memoria in-place: 0 = off, 1 = finestre, 2 = finestre + buffer.",
        "VRAM budget for resident GPU buffers in MiB." => "Budget VRAM per buffer GPU residenti in MiB.",
        "Streaming texture ring capacity for title asset jobs." => "Capacità del ring texture di streaming per gli asset del gioco.",
        "Texture pool allocation block granularity in MiB." => "Granularità blocchi di allocazione pool texture in MiB.",
        "Skip Bink movies: intro (4K boot logo only), all, or 0." => "Salta filmati Bink: intro (solo logo 4K iniziale), all o 0.",
        "In-game button prompt icons (xbox, playstation, or keyboard)." => "Icone dei pulsanti in gioco (xbox, playstation o keyboard).",
        "GTA V PC-style keyboard & mouse bindings (F2 or ` toggles mouse look)." => "Comandi tastiera e mouse stile GTA V PC (F2 o ` attiva/disattiva visuale mouse).",
        "Native 1:1 mouse camera (direct = raw deltas, 0 = right-stick smoothing)." => "Telecamera mouse 1:1 nativa (direct = delta grezzi, 0 = smoothing analogico).",
        "Radians per raw mouse count for direct 1:1 mouse camera." => "Radianti per unità mouse grezza per la telecamera mouse 1:1 diretta.",
        "Use unaccelerated Win32 Raw Input mouse counts (0 forces cursor deltas)." => "Usa input mouse Win32 Raw Input senza accelerazione (0 forza delta cursore).",
        "Stick-mode mouse-look sensitivity multiplier (used in wheels/menus)." => "Moltiplicatore sensibilità mouse in modalità stick (ruote/menu).",
        "Invert vertical mouse look axis (0 = normal, 1 = inverted)." => "Inverti l'asse verticale della visuale mouse (0 = normale, 1 = invertito).",
        "In cars/bikes/boats: W/S gas/brake, Shift/Ctrl lean, LMB/RMB shoulders." => "Su auto/moto/barche: W/S acceleratore/freno, Shift/Ctrl inclinazione, LMB/RMB dorsali.",
        "Vehicle follow camera auto-centering: 0 = free, auto = 1.5s hold, 1 = stock." => "Centratura automatica telecamera veicolo: 0 = libera, auto = attesa 1.5s, 1 = originale.",
        "Show the Cheats tab in the F1 in-game overlay menu." => "Mostra la scheda Cheats nel menu overlay F1 in gioco.",
        "Enable Dev & Live Tunables tabs in the F1 overlay menu." => "Attiva le schede Dev e Live Tunables nel menu overlay F1.",
        "Enable or disable the in-game F1/F3 overlay completely." => "Attiva o disattiva completamente l'overlay F1/F3 in gioco.",
        "Enable custom WebView2 apps on the in-game 3D phone." => "Attiva le app personalizzate WebView2 sul telefono 3D in gioco.",
        "Toggle Discord Rich Presence reporting (0 = off, 1 = on)." => "Attiva o disattiva Discord Rich Presence (0 = off, 1 = on).",
        "Enable D3D12 DRED breadcrumbs for GPU crash triage." => "Attiva i breadcrumb D3D12 DRED per la diagnosi dei crash GPU.",
        "Log slow-present frame hitch diagnostics (>150 ms) to the run log." => "Registra nel log diagnostica dei rallentamenti present (>150 ms).",

        // Languages
        "Interface language" => "Lingua dell'interfaccia",
        "INTERFACE LANGUAGE" => "LINGUA DELL'INTERFACCIA",
        "ACTIVE LANGUAGE" => "LINGUA ATTIVA",
        "Applies live to Launcher + in-game F1 & F3 overlays" => "Applicata subito al Launcher e agli overlay F1/F3",
        "SYNCED WITH OVERLAYS" => "SINCRONIZZATO CON GLI OVERLAY",
        "Saved automatically in launcher & overlay settings" => "Salvato automaticamente nelle impostazioni",
        "Interface language for Launcher, F1 menu & F3 telemetry overlay" => "Lingua dell'interfaccia per Launcher, menu F1 e overlay telemetria F3",
        "Select your preferred language. Changes apply immediately to the Launcher and sync automatically with the in-game F1 and F3 overlays." => "Seleziona la tua lingua preferita. Le modifiche si applicano subito al Launcher e si sincronizzano automaticamente con gli overlay F1 e F3.",
        "Choose interface language (English, Portugu\u{00ea}s, Espa\u{00f1}ol, Fran\u{00e7}ais, Italiano, Deutsch, \u{0420}\u{0443}\u{0441}\u{0441}\u{043a}\u{0438}\u{0439}) for Launcher and F1/F3 overlays." => "Scegli la lingua dell'interfaccia (English, Portugu\u{00ea}s, Espa\u{00f1}ol, Fran\u{00e7}ais, Italiano, Deutsch, \u{0420}\u{0443}\u{0441}\u{0441}\u{043a}\u{0438}\u{0439}) per Launcher e overlay F1/F3.",

        // Profiles
        "SAVE PROFILES" => "PROFILI DI SALVATAGGIO",
        "Default" => "Predefinito",
        "PROTECTED" => "PROTETTO",
        "SELECTED" => "SELEZIONATO",
        "+ NEW PROFILE" => "+ NUOVO PROFILO",
        "DUPLICATE" => "DUPLICA",
        "RENAME" => "RINOMINA",
        "DELETE" => "ELIMINA",
        "Isolated save folders for separate runs or testing \u{00b7} also switchable in-game via Account Picker (Y)" => "Cartelle di salvataggio isolate per partite separate o test \u{00b7} cambiabili anche in gioco dal Selettore Account (Y)",
        "Legacy saves/ folder (protected)" => "Cartella saves/ originale (protetta)",

        // Launcher Tooltips & Hover Hints
        "Hero launch hub with quick profile switch, display summary, and launch controls." => "Hub principale di avvio con cambio rapido profilo, riepilogo schermo e controlli di avvio.",
        "Display, upscaling, engine tuning, shader cache, and diagnostics." => "Schermo, upscaling, regolazioni del motore, cache shader e diagnostica.",
        "Manage isolated save-game profiles for separate playthroughs or testing." => "Gestisci profili di salvataggio isolati per partite separate o test.",
        "Detected GPU (NVIDIA mode is set automatically; click to switch on multi-GPU PCs). NVIDIA support is work in progress and may have bugs." => "GPU rilevata (modalità NVIDIA impostata automaticamente; clicca per cambiare su PC multi-GPU). Il supporto NVIDIA è in sviluppo e può presentare bug.",
        "Minimize launcher." => "Riduci a icona il launcher.",
        "Save settings and close launcher." => "Salva le impostazioni e chiudi il launcher.",
        "Click to open the Save Profiles manager." => "Clicca per aprire la gestione dei profili di salvataggio.",
        "Switch active save profile right from Play (also switchable in-game via Account Picker Y)." => "Cambia profilo di salvataggio direttamente da Gioca (cambiabile anche in gioco con Account Picker Y).",
        "Click to configure resolution, ultrawide, upscaling, frame generation, and frame cap." => "Clicca per configurare risoluzione, ultrawide, upscaling, generazione fotogrammi e limite FPS.",
        "Click to inspect shader cache, game executable, or pagefile setup." => "Clicca per ispezionare cache shader, eseguibile del gioco o configurazione pagefile.",
        "Click to inspect Game & Cache or fix any pending setup alerts." => "Clicca per ispezionare Gioco e Cache o risolvere gli avvisi di configurazione.",
        "Click to open Game & Cache or locate the game executable." => "Clicca per aprire Gioco e Cache o individuare l'eseguibile del gioco.",
        "Starts the game once warm; when showing WARM FIRST, click to translate shaders and warm used pipelines." => "Avvia il gioco quando la cache è pronta; se mostra RISCALDA CACHE, clicca per tradurre gli shader e riscaldare le pipeline usate.",
        "Output resolution, Hor+ ultrawide patch, frame cap, fullscreen, and console target." => "Risoluzione di uscita, patch ultrawide Hor+, limite FPS, schermo intero e console di destinazione.",
        "NVIDIA DLSS / AMD FSR tier, upscaler engine, frame generation, ray tracing, and PC High preset." => "Qualità NVIDIA DLSS / AMD FSR, motore upscaler, generazione fotogrammi, ray tracing e preset PC High.",
        "Fast/Safe presets, worker threads, in-place memory, logs, pagefile, and overrides." => "Preset Veloce/Sicura, thread di lavoro, memoria in-place, log, pagefile e override.",
        "Game executable location, startup options, shader translation, and pipeline warming." => "Percorso dell'eseguibile, opzioni di avvio, traduzione shader e riscaldamento pipeline.",
        "Creates a new isolated save profile (empty for a fresh game, or copied from the active profile)." => "Crea un nuovo profilo di salvataggio isolato (vuoto per una nuova partita o copiato dal profilo attivo).",
        "Copies the active profile's saves into a new profile so you can test or branch safely." => "Copia i salvataggi del profilo attivo in un nuovo profilo per testare o diramare in sicurezza.",
        "Renames the selected custom save profile without losing its saves. The Default profile is protected." => "Rinomina il profilo personalizzato selezionato senza perdere i salvataggi. Il profilo Predefinito è protetto.",
        "Opens the active save profile's folder in Explorer." => "Apre in Esplora file la cartella del profilo di salvataggio attivo.",
        "Permanently deletes the selected custom save profile. The Default profile is protected." => "Elimina definitivamente il profilo personalizzato selezionato. Il profilo Predefinito è protetto.",
        "Locate game_scarlett_master.exe. Detected automatically when victory.exe is placed in the game's folder." => "Individua game_scarlett_master.exe. Rilevato automaticamente se victory.exe si trova nella cartella del gioco.",
        "Skips only the game's 4K startup intro movie. In-game cutscenes, TVs, phone calls, and menu backgrounds still play normally." => "Salta solo il filmato introduttivo 4K all'avvio. Filmati di gioco, TV, chiamate e sfondi dei menu restano invariati.",
        "Automatically translates shaders and warms used pipelines before each launch. Quick when already up to date." => "Traduce automaticamente gli shader e riscalda le pipeline usate prima di ogni avvio. Rapido se già aggiornato.",
        "Translates the game's shaders ahead of time. Run once after updates or renderer changes." => "Traduce gli shader del gioco in anticipo. Eseguilo una volta dopo aggiornamenti o cambi al renderer.",
        "Compiles pipelines you have met so far so gameplay does not stutter next time." => "Compila le pipeline già incontrate così il gioco non scatta al prossimo avvio.",
        "Compiles every known pipeline. Long the first time; resumes where it stopped." => "Compila tutte le pipeline note. Lungo la prima volta; riprende dal punto interrotto.",
        "Deletes translated shaders, compiled pipelines and cached images. Saves, settings and profiles stay; the next launch rebuilds them." => "Elimina shader tradotti, pipeline compilate e immagini in cache. Salvataggi, impostazioni e profili restano intatti; il prossimo avvio ricostruirà la cache.",
        "Asks GitHub for the newest release and opens its page when there is one newer than this build." => "Controlla su GitHub l'ultima release disponibile e apre la pagina se ne esiste una più recente.",
        "Game presentation resolution (default 4K, native monitor, 16:9, 16:10, 21:9, or 32:9). Non-16:9 modes automatically enable the Hor+ ultrawide patch." => "Risoluzione di presentazione (predef. 4K, nativa monitor, 16:9, 16:10, 21:9 o 32:9). I formati non-16:9 attivano automaticamente la patch ultrawide Hor+.",
        "Removes the console 16:9 aspect-ratio snap so the camera renders true Hor+ perspective for 16:10, 21:9, and 32:9 displays without stretching." => "Rimuove il blocco 16:9 da console così la telecamera renderizza una vera prospettiva Hor+ su schermi 16:10, 21:9 e 32:9 senza stiramenti.",
        "The game's frame rate limit. Synced live with the in-game F1 overlay." => "Limite di framerate del gioco. Sincronizzato in tempo reale con l'overlay F1.",
        "Fills the monitor without a window frame." => "Riempie il monitor senza bordi finestra.",
        "The console the game believes it runs on (picks internal resolution and memory profile)." => "La console su cui il gioco crede di girare (determina risoluzione interna e profilo di memoria).",
        "PC upscaler in place of the game's own (NVIDIA DLSS or AMD FSR). Lower tiers reduce GPU load." => "Upscaler PC al posto di quello del gioco (NVIDIA DLSS o AMD FSR). Livelli più bassi riducono il carico GPU.",
        "NVIDIA DLSS (RTX GPUs via Streamline), AMD FSR 4 where supported, or AMD FSR 3.1. FSR versions can also switch in game (F1)." => "NVIDIA DLSS (GPU RTX via Streamline), AMD FSR 4 dove supportato o AMD FSR 3.1. Le versioni FSR si possono cambiare anche in gioco (F1).",
        "Generated frames between real frames (NVIDIA DLSS FG + Reflex, or AMD FSR FG). Requires a PC upscaler." => "Fotogrammi generati tra i fotogrammi reali (NVIDIA DLSS FG + Reflex o AMD FSR FG). Richiede un upscaler PC.",
        "NVIDIA DLSS Frame Generation (2x on RTX 40+, 3x/4x Multi Frame Gen on RTX 50+ with Reflex), or AMD FSR 4 / FSR 3.1." => "NVIDIA DLSS Frame Generation (2x su RTX 40+, 3x/4x Multi Frame Gen su RTX 50+ con Reflex), oppure AMD FSR 4 / FSR 3.1.",
        "The game's own ray-traced indirect light: better lit interiors, about a third slower." => "Illuminazione indiretta ray-traced originale del gioco: interni meglio illuminati, circa un terzo più pesante.",
        "Applies tuned PC High quality levels (shadows, volumetrics, water, decals), small-object cull 1.35, and LOD scale 0.85 for higher native FPS." => "Applica livelli PC High ottimizzati (ombre, volumetrici, acqua, decalcomanie), culling piccoli oggetti 1.35 e scala LOD 0.85 per FPS nativi più alti.",

        // F1 / F3 Overlays — Tabs & General
        "Display" => "Schermo",
        "Graphics" => "Grafica",
        "Lighting" => "Illuminazione",
        "Overlay" => "Overlay",
        "Cheats" => "Cheats",
        "Dev" => "Dev",
        "DISPLAY" => "SCHERMO",
        "GRAPHICS" => "GRAFICA",
        "LIGHTING" => "ILLUMINAZIONE",
        "OVERLAY" => "OVERLAY",
        "CHEATS" => "CHEATS",
        "DEV" => "DEV",
        "Framerate Cap" | "Framerate cap" => "Limite FPS",
        "Game Default (30 FPS)" => "Predefinito (30 FPS)",
        "Uncapped" => "Senza limite",
        "Game Default" => "Predefinito",
        "Upscaling" => "Upscaling",
        "Frame Generation" => "Generazione fotogrammi",
        "Ray Tracing" => "Ray Tracing",
        "HUD Style" => "Stile HUD",
        "HUD Corner" => "Posizione HUD",
        "HUD Opacity" => "Opacità HUD",
        "HUD layout" => "Layout HUD",
        "HUD position" => "Posizione HUD",
        "HUD opacity" => "Opacità HUD",
        "Overlay scale" => "Scala overlay",
        "Language" => "Lingua",
        "INTERFACE" => "INTERFACCIA",
        "TELEMETRY HUD (F3)" => "HUD TELEMETRIA (F3)",
        "Show F3 HUD" => "Mostra HUD F3",
        "F3 Performance HUD" => "HUD Prestazioni F3",
        "Interface & Language" => "Interfaccia e Lingua",
        "LIVE" => "IN DIRETTA",
        "NEXT RUN" => "PROSSIMO AVVIO",
        "PENDING" => "IN SOSPESO",
        "Quit Game" => "Esci dal gioco",
        "Quit game" => "Esci dal gioco",
        "Restart" => "Riavvia",
        "Restart game" => "Riavvia gioco",
        "Close" => "Chiudi",
        "Reset" => "Ripristina",
        "Apply" => "Applica",
        "Performance" => "Prestazioni",
        "Balanced" => "Bilanciato",
        "High" => "Alto",
        "Ultra" => "Ultra",
        "Medium" => "Medio",
        "Low" => "Basso",
        "Shadows" => "Ombre",
        "Textures" => "Texture",
        "Water" => "Acqua",
        "Vignette" => "Vignettatura",
        "Depth of field" => "Profondità di campo (DoF)",
        "Hide cursor" => "Nascondi cursore",
        "Last run" => "Ultima sessione",

        // F1 Display Tab
        "Resolution & Framing" => "Risoluzione e Inquadratura",
        "Performance & Pacing" => "Prestazioni e Frame Pacing",
        "Quality & Visuals" => "Qualità e Grafica",
        "World & Atmosphere" => "Mondo e Atmosfera",
        "Performance & Frame Pacing" => "Prestazioni e Frame Pacing",
        "Applies immediately & saves across runs" => "Si applica subito e resta salvato tra le sessioni",
        "Locks both ReVIctory's frame clock and the game's internal limiter to a single target rate \u{2014} or Uncapped for maximum FPS. Remembered across launches." => "Blocca sia il frame clock di ReVIctory sia il limitatore interno del gioco a un singolo valore \u{2014} oppure Senza limite per FPS massimi. Salvato tra gli avvii.",
        "Switches at the next frame (FFX's swap chain is in place)." => "Cambia al fotogramma successivo (swap chain FFX attiva).",
        "AMD FSR or NVIDIA DLSS frame generation: generated frames between each two of the game's, from the PC upscaler's depth and motion vectors. Live once the run started with it (FFX or Streamline swap chain); otherwise from the next start. The game's HUD is kept out of interpolation (VICTORY_FRAMEGEN_HUDLESS). Remembered for the next runs." => "Generazione fotogrammi AMD FSR o NVIDIA DLSS: genera fotogrammi intermedi usando profondità e vettori di movimento dell'upscaler PC. Attivo in diretta se avviato con FG (swap chain FFX o Streamline); altrimenti dal prossimo avvio. L'HUD di gioco è escluso dall'interpolazione (VICTORY_FRAMEGEN_HUDLESS). Salvato per le prossime sessioni.",
        "Upscaler quality" => "Qualità upscaler",
        "Off (Console)" => "Off (Console)",
        "Native AA \u{00b7} 100%" => "AA Nativo \u{00b7} 100%",
        "Quality \u{00b7} 1440p" => "Qualità \u{00b7} 1440p",
        "Balanced \u{00b7} 1270p" => "Bilanciato \u{00b7} 1270p",
        "Performance \u{00b7} 1080p" => "Prestazioni \u{00b7} 1080p",
        "Ultra Perf \u{00b7} 720p" => "Ultra Prest. \u{00b7} 720p",
        "Upscaler Quality Preset" => "Preset Qualità Upscaler",
        "Selects the PC upscaling render preset (Quality / Balanced / Performance) used by NVIDIA DLSS or AMD FSR on the next launch." => "Seleziona il preset di rendering PC (Qualità / Bilanciato / Prestazioni) usato da NVIDIA DLSS o AMD FSR al prossimo avvio.",
        "FSR version" => "Versione FSR",
        "Live when PC FSR is active" => "In diretta quando PC FSR è attivo",
        "AMD FSR Version" => "Versione AMD FSR",
        "Switches between FSR 3.1 and FSR 4 (where supported by the GPU). Applies immediately when running with the PC FSR upscaler." => "Alterna tra FSR 3.1 e FSR 4 (dove supportato dalla GPU). Si applica subito quando l'upscaler PC FSR è attivo.",
        "Post-Processing" => "Post-Processing",
        "Switches live on next frame" => "Cambia in diretta al fotogramma successivo",
        "Darkens screen corners and edges via the game's PostFX vignette layers (TimeCycle and effect vignettes). Switches live on the next frame and is remembered for future runs." => "Scurisce angoli e bordi dello schermo tramite i layer PostFX del gioco (TimeCycle ed effetti vignetta). Cambia al fotogramma successivo e resta salvato.",
        "Blurs out-of-focus foreground and background areas in gameplay and cutscenes via the game's DoF pass. Turning off skips the DoF passes cleanly on the next frame and is remembered for future runs." => "Sfoca gli elementi fuori fuoco in primo piano e sullo sfondo in gioco e nei filmati tramite il pass DoF. Disattivandolo salta i passaggi DoF al fotogramma successivo e resta salvato.",
        "Session Summary" => "Riepilogo Sessione",
        "Output" => "Uscita",
        "Frame gen" => "Frame gen",
        "Adapter" => "Scheda video",

        // F1 Graphics Tab
        "Quick Quality Preset" => "Preset Qualità Rapido",
        "Waiting for the game to publish its graphics quality settings..." => "In attesa che il gioco pubblichi le impostazioni di qualità grafica...",
        "Lighting & Reflections" => "Illuminazione e Riflessi",
        "World & Detail" => "Mondo e Dettagli",
        "Water & Particles" => "Acqua e Particelle",
        "Other" => "Altro",
        "Sun shadows" => "Ombre solari",
        "Local light shadows" => "Ombre luci locali",
        "Terrain shadows" => "Ombre terreno",
        "Ambient lighting" => "Illuminazione ambiente",
        "Global illumination" => "Illuminazione globale",
        "Mirrors" => "Specchi",
        "Reflections" => "Riflessi",
        "Volumetrics" => "Effetti volumetrici",
        "Light scattering" => "Diffusione luce",
        "Volumetric lighting" => "Illuminazione volumetrica",
        "Hair" => "Capelli",
        "Anti-aliasing" => "Anti-aliasing",
        "Tessellation" => "Tassellazione",
        "Decals" => "Decalcomanie",
        "Terrain" => "Terreno",
        "Trees" => "Alberi",
        "Far trees" => "Alberi lontani",
        "Particles" => "Particelle",
        "Particle lighting" => "Illuminazione particelle",
        "Water lighting" => "Illuminazione acqua",
        "Water reflections" => "Riflessi acqua",
        "Water refraction" => "Rifrazione acqua",
        "Water simulation" => "Simulazione acqua",
        "Water tessellation" => "Tassellazione acqua",
        "TAA High" => "TAA Alto",
        "Med \u{00b7} 1536" => "Med \u{00b7} 1536",
        "Low \u{00b7} 1280" => "Basso \u{00b7} 1280",
        "High \u{00b7} 2048" => "Alto \u{00b7} 2048",
        "Ultra \u{00b7} 4096" => "Ultra \u{00b7} 4096",
        "Low \u{00b7} 384" => "Basso \u{00b7} 384",
        "Med \u{00b7} 512" => "Med \u{00b7} 512",
        "High \u{00b7} 512+" => "Alto \u{00b7} 512+",
        "Ultra \u{00b7} 1024" => "Ultra \u{00b7} 1024",

        // F1 Lighting Tab
        "Ambient & Crease Lighting" => "Illuminazione Ambiente e Piega",
        "Indirect light" => "Luce indiretta",
        "Hotkeys: F6 / F7" => "Tasti rapidi: F6 / F7",
        "Crease shading" => "Ombreggiatura pieghe",
        "Depth contact AO \u{00b7} Hotkey: F8" => "AO contatto profondità \u{00b7} Tasto: F8",
        "Crease strength" => "Intensità pieghe",
        "Indoor Reflections" => "Riflessi Interni",
        "Reflection stand-in" => "Riflesso sostitutivo",
        "Prevents sky bleed on indoor floors when RT is off" => "Evita infiltrazioni del cielo sui pavimenti interni a RT spento",
        "Restore Launch Lighting (F9)" => "Ripristina Illuminazione Avvio (F9)",
        "Enable Dev Tab" => "Attiva Scheda Dev",
        "Indirect light stand-in is inactive this run (ray tracing active or VICTORY_AMBIENT unset at launch)." => "La luce indiretta sostitutiva non è attiva in questa sessione (ray tracing attivo o VICTORY_AMBIENT non impostato all'avvio).",
        "17 advanced lighting stand-in parameters (probe settle, ray-miss bounds, glass/water gates, depth collisions) are kept in the opt-in Dev tab." => "17 parametri avanzati di illuminazione sostitutiva (probe settle, limiti ray-miss, filtri vetro/acqua, collisioni profondità) sono nella scheda Dev opzionale.",
        "The stand-in for the traced indirect light: the estimate's share, or the constant. 0 leaves the title's own output. F6 / F7 step it." => "Sostituto della luce indiretta tracciata: quota stimata o costante. 0 mantiene l'output originale del gioco. F6 / F7 per regolare.",
        "Darken the stand-in's light in corners and creases, from the scene's depth (F8)." => "Scurisce la luce sostitutiva negli angoli e nelle pieghe usando la profondità della scena (F8).",
        "How dark creases get." => "Quanto scure diventano le pieghe.",
        "Without traced rays reflections show the sky, indoors too. Above 0, what a surface reflects is held near the light the estimate has for the reflected direction (where that way is sky, the title's stays). 0 leaves the title's reflections. Needs the indirect light's estimate." => "Senza raggi tracciati i riflessi mostrano il cielo anche al chiuso. Sopra 0, il riflesso viene avvicinato alla stima di luce nella direzione riflessa (se è cielo, resta l'originale). 0 lascia i riflessi del gioco. Richiede la stima di luce indiretta.",

        // F1 Overlay Tab & F3 HUD
        "Hotkey: F3 \u{00b7} Remembers state across restarts" => "Tasto: F3 \u{00b7} Ricorda lo stato al riavvio",
        "Frameless, Compact Bar, Telemetry Card, or Compact Badge" => "Senza cornice, Barra compatta, Scheda telemetria o Badge compatto",
        "Frameless" => "Senza cornice",
        "Compact Bar" => "Barra compatta",
        "Telemetry Card" => "Scheda telemetria",
        "Compact Badge" => "Badge compatto",
        "Top Left" => "In alto a sinistra",
        "Top Right" => "In alto a destra",
        "Bottom Left" => "In basso a sinistra",
        "Bottom Right" => "In basso a destra",
        "Top-Left" => "Alto-Sinistra",
        "Top-Right" => "Alto-Destra",
        "Bottom-Left" => "Basso-Sinistra",
        "Bottom-Right" => "Basso-Destra",
        "F3 HUD Metrics" => "Metriche HUD F3",
        "Frame-time graph" => "Grafico frame-time",
        "CPU & RAM" => "CPU e RAM",
        "Developer HUD metrics" => "Metriche HUD sviluppatore",
        "Submit ms & Late command lists" => "Submit ms e command list in ritardo",
        "Interface & Extra Tabs" => "Interfaccia e Schede Extra",
        "Startup card" => "Scheda di avvio",
        "Cheats tab" => "Scheda Cheats",
        "Adds Cheats tab to F1 drawer" => "Aggiunge la scheda Cheats al menu F1",
        "Developer Mode tab" => "Scheda Modalità Sviluppatore",
        "Adds Dev telemetry, tools & deep tuning tab" => "Aggiunge telemetria Dev, strumenti e regolazioni avanzate",
        "Show F3 Performance HUD" => "Mostra HUD Prestazioni F3",
        "Toggles the in-game F3 telemetry overlay. Your open or closed choice is saved in overlay.txt and restored on the next launch." => "Attiva o disattiva l'overlay telemetria F3 in gioco. Lo stato viene salvato in overlay.txt e ripristinato al prossimo avvio.",
        "F3 HUD Layout" => "Layout HUD F3",
        "Choose how the F3 performance overlay is drawn: Frameless (shadowed telemetry with no box), Compact Bar, Telemetry Card, or Compact Badge." => "Scegli come visualizzare l'overlay F3: Senza cornice (telemetria ombreggiata senza riquadro), Barra compatta, Scheda telemetria o Badge compatto.",
        "F3 HUD Position" => "Posizione HUD F3",
        "Anchors the F3 overlay to any corner of the screen (Horizontal Ticker switches between top-center and bottom-center)." => "Ancora l'overlay F3 a qualsiasi angolo dello schermo (la barra orizzontale alterna tra centro in alto e centro in basso).",
        "Controls background opacity on boxed F3 HUD styles (Ticker, Card, Pill) and text scrim contrast on Frameless." => "Controlla l'opacità dello sfondo negli stili riquadrati F3 (Barra, Scheda, Badge) e il contrasto testo in Senza cornice.",
        "Scales both the F3 HUD and the F1 drawer (also follows display height). Remembered for future runs." => "Scala sia l'HUD F3 sia il menu F1 (segue anche l'altezza dello schermo). Salvato per le prossime sessioni.",
        "Shows the live frame-time sparkline on the F3 HUD." => "Mostra il grafico live del frame-time nell'HUD F3.",
        "Shows overall CPU load and system memory usage on the F3 HUD." => "Mostra il carico CPU complessivo e l'uso della memoria di sistema nell'HUD F3.",
        "Shows translator timings (Submit ms and Late command lists) on the F3 HUD. Off by default to keep gameplay uncluttered." => "Mostra i tempi del traduttore (Submit ms e command list in ritardo) nell'HUD F3. Disattivato di default per mantenere pulita la schermata.",
        "Shows the small progress card in the top-right corner while shaders and pipelines load at launch. Remembered for future runs." => "Mostra la piccola scheda di avanzamento in alto a destra durante il caricamento di shader e pipeline all'avvio. Salvato per le prossime sessioni.",
        "Shows the Cheats tab in the F1 drawer (story mode: God Mode, heal, cash, wanted level, vehicle repair, weather, time, vehicle spawn). Off by default." => "Mostra la scheda Cheats nel menu F1 (storia: God Mode, cura, denaro, livello sospetto, ripara veicolo, meteo, ora, spawn veicoli). Disattivata di default.",
        "Shows the Dev tab with full telemetry, translator & pipeline stats, diagnostic dumps, streaming switches, 17 internal lighting sliders, and VICTORY_* launch variables." => "Mostra la scheda Dev con telemetria completa, statistiche traduttore e pipeline, dump diagnostici, selettori streaming, 17 slider illuminazione e variabili VICTORY_*.",
        "Hover any setting for details \u{00b7} Q / E switch tabs" => "Passa su un'opzione per i dettagli \u{00b7} Q / E cambia scheda",

        // Startup Card Static Lines
        "Starting the GPU" => "Avvio della GPU",
        "Loading the pipeline cache" => "Caricamento cache pipeline",
        "The game is starting" => "Avvio del gioco in corso",
        "First start or a new translator: shaders and pipelines are being made, this can take a few minutes." => "Primo avvio o nuovo traduttore: creazione di shader e pipeline in corso, potrebbe richiedere alcuni minuti.",
        "Caches warm: shaders and pipelines from earlier runs." => "Cache pronte: shader e pipeline caricati da sessioni precedenti.",
        "Reading the caches." => "Lettura delle cache in corso.",

        _ => return None,
    })
}

pub(super) fn dynamic(text: &str) -> Option<String> {
    // Must come BEFORE `strip_prefix("Warm · ")` because status lines combine both!
    if text.contains("F1 menu synced") || text.contains("F1 overlay & F3 telemetry synced") {
        let mut s = text.to_owned();
        s = s.replace("Warm \u{00b7} ", "Pronto \u{00b7} ");
        s = s.replace("F1 menu synced", "Menu F1 sincronizzato");
        s = s.replace(
            "F1 overlay & F3 telemetry synced",
            "Overlay F1 e telemetria F3 sincronizzati",
        );
        if s != text {
            return Some(s);
        }
    }
    if let Some(rest) = text.strip_prefix("Warm \u{00b7} ") {
        return Some(format!("Pronto \u{00b7} {rest}"));
    }
    if let Some(rest) = text.strip_prefix("Native (") {
        return Some(format!("Nativo ({rest}"));
    }
    if let Some(rest) = text.strip_prefix("Selected GPU: ") {
        let translated_rest = rest.replace(
            " \u{2014} vendor defaults applied.",
            " \u{2014} valori predefiniti del produttore applicati.",
        );
        return Some(format!("GPU selezionata: {translated_rest}"));
    }
    if let Some(name) = text.strip_prefix("Selected: ") {
        let translated_name = if name == "Default" {
            "Predefinito"
        } else {
            name
        };
        return Some(format!("Selezionato: {translated_name}"));
    }
    if text.starts_with("In-game: ") {
        let mut s = text.replacen("In-game: ", "In gioco: ", 1);
        s = s.replace("In gioco: Player", "In gioco: Giocatore");
        if let Some(p) = s.strip_suffix(" files") {
            s = format!("{p} file");
        }
        return Some(s);
    }
    if text.starts_with("FSR ") || text.starts_with("DLSS ") {
        let mut s = text.to_owned();
        s = s.replace("Ultra Performance", "Ultra Prestazioni");
        s = s.replace("Performance", "Prestazioni");
        s = s.replace("Balanced", "Bilanciato");
        s = s.replace("Quality", "Qualità");
        s = s.replace("Native", "Nativo");
        if s != text {
            return Some(s);
        }
    }
    if let Some(num) = text.strip_suffix(" shaders up to date") {
        return Some(format!("{num} shader aggiornati"));
    }
    if let Some(rest) = text.strip_prefix("Shaders stale \u{00b7} ")
        && let Some(num) = rest.strip_suffix(" used to warm")
    {
        return Some(format!("Shader obsoleti \u{00b7} {num} usate da riscaldare"));
    }
    if let Some(num) = text.strip_suffix(" to warm") {
        return Some(format!("{num} da riscaldare"));
    }
    if let Some(num) = text.strip_suffix(" total used pipelines recorded") {
        return Some(format!("{num} pipeline usate registrate"));
    }
    if let Some(num) = text.strip_suffix(" active overrides") {
        return Some(format!("{num} override attivi"));
    }
    if let Some(num) = text.strip_suffix(" active override") {
        return Some(format!("{num} override attivo"));
    }
    if let Some(num) = text.strip_suffix(" active")
        && num.chars().all(|c| c.is_ascii_digit())
    {
        let plural = num != "1";
        return Some(format!("{num} {}", if plural { "attivi" } else { "attivo" }));
    }
    if let Some(val) = text.strip_prefix("default: ") {
        return Some(format!("predef.: {val}"));
    }
    if let Some(rest) = text.strip_prefix("Showing ")
        && let Some(mid) = rest.strip_suffix(" known flags")
        && let Some((a, b)) = mid.split_once(" of ")
    {
        return Some(format!("Mostrati {a} di {b} flag conosciuti"));
    }
    if let Some(key) = text.strip_prefix("Added launch override: ") {
        return Some(format!("Override aggiunto: {key}"));
    }
    if text.starts_with("STEP ") {
        let s = text
            .replacen("STEP ", "FASE ", 1)
            .replace("TRANSLATING SHADERS", "TRADUZIONE SHADER")
            .replace("WARMING USED PIPELINES", "RISCALDAMENTO PIPELINE USATE")
            .replace("WARMING ALL PIPELINES", "RISCALDAMENTO TUTTE LE PIPELINE")
            .replace("WARMING PIPELINES", "RISCALDAMENTO PIPELINE");
        return Some(s);
    }
    if text.contains(" shaders cached  \u{00b7}  ") && text.contains(" files  \u{00b7}  ") {
        let s = text
            .replace(" shaders cached  \u{00b7}  ", " shader in cache  \u{00b7}  ")
            .replace(" files  \u{00b7}  ", " file  \u{00b7}  ");
        return Some(s);
    }
    if text.contains(" cached, ") && text.contains(" compiled  \u{00b7}  ") {
        let s = text
            .replace(" cached, ", " in cache, ")
            .replace(" compiled  \u{00b7}  ", " compilate  \u{00b7}  ");
        return Some(s);
    }
    if let Some(prefix) = text.strip_suffix(" warm")
        && prefix.contains('/')
    {
        return Some(format!("{prefix} pronte"));
    }
    if let Some(name) = text.strip_prefix("SAVE: ") {
        let translated_name = if name == "DEFAULT" { "PREDEF." } else { name };
        return Some(format!("SAVE: {translated_name}"));
    }
    if let Some(prefix) = text.strip_suffix(" files")
        && prefix.contains('\u{00b7}')
    {
        return Some(format!("{prefix} file"));
    }
    if text.starts_with("Active ") && text.contains("RAM ") && text.contains("Free ") {
        let s = text
            .replacen("Active ", "Attivo ", 1)
            .replace("Free ", "Liberi ")
            .replace(" on ", " su ");
        return Some(s);
    }
    if text.contains(" thin \u{00b7} ") && text.ends_with(" wide)") {
        for (en, it) in [
            ("Auto (", "Automatico ("),
            ("Low (", "Basso ("),
            ("Medium (", "Medio ("),
            ("High (", "Alto ("),
            ("Max (", "Massimo ("),
        ] {
            if let Some(rest) = text.strip_prefix(en) {
                return Some(format!("{it}{rest}"));
            }
        }
    }
    if let Some(rest) = text.strip_prefix("Active: ") {
        return Some(format!("Attivo: {rest}"));
    }
    if text.ends_with(" \u{00b7} F1/ESC close \u{00b7} Q/E tabs") {
        let s = text
            .replace("FPS cap", "Limite FPS")
            .replace("Game Default", "Predefinito")
            .replace("Uncapped", "Senza limite")
            .replace(
                "F1/ESC close \u{00b7} Q/E tabs",
                "F1/ESC chiudi \u{00b7} Q/E schede",
            );
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Apply (") {
        return Some(format!("Applica ({rest}"));
    }
    if text.contains(" knobs \u{00b7} ") {
        let s = text
            .replace(" knobs \u{00b7} last sync ", " opzioni \u{00b7} ultima sincronia ")
            .replace(" knobs \u{00b7} sync active", " opzioni \u{00b7} sincronia attiva")
            .replace(" knobs \u{00b7} ", " opzioni \u{00b7} ")
            .replace("s ago", "s fa");
        return Some(s);
    }
    if text.contains(" Current: ") || text.contains(" Pending: ") {
        let mut s = text.to_owned();
        let pairs: &[(&str, &str)] = &[
            (
                "Sunlight shadow cascade resolution (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Lowering saves significant GPU shadow time.",
                "Risoluzione delle cascate di ombre solari (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Ridurla risparmia molto tempo GPU.",
            ),
            (
                "Shadow map tile resolution for headlights, streetlamps, and indoor lights (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
                "Risoluzione mappe d'ombra per fari, lampioni e luci interne (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
            ),
            (
                "Bounce-lighting fidelity across interiors and streets. High GPU cost in dense urban scenes.",
                "Fedeltà dell'illuminazione indiretta in interni e strade. Alto costo GPU nelle aree urbane dense.",
            ),
            (
                "Ambient sky and bounce fill quality across world geometry.",
                "Qualità dell'illuminazione ambientale del cielo e riempimento sulla geometria del mondo.",
            ),
            (
                "Reflection resolution and update fidelity on glass, water, and vehicles.",
                "Risoluzione e fedeltà di aggiornamento dei riflessi su vetri, acqua e veicoli.",
            ),
            (
                "Built-in Temporal Anti-Aliasing and subpixel jitter. When DLSS or FSR is active, the upscaler handles temporal anti-aliasing.",
                "Anti-Aliasing Temporale integrato e jitter subpixel. Quando DLSS o FSR è attivo, l'upscaler gestisce il TAA.",
            ),
            (
                "Streaming mip bias and surface detail resolution. Directly impacts VRAM usage.",
                "Mip bias di streaming e risoluzione dettagli superficiali. Impatta direttamente l'uso di VRAM.",
            ),
            (
                "Volumetric fog, clouds, and atmospheric light shafts.",
                "Nebbia volumetrica, nuvole e fasci di luce atmosferici.",
            ),
            (
                "Near-field foliage density, branches, and leaf geometry detail.",
                "Densità vegetazione vicina, rami e dettaglio geometrico delle foglie.",
            ),
            (
                "Distant tree and foliage billboard quality.",
                "Qualità di alberi e vegetazione in lontananza.",
            ),
            (
                "Ocean and water surface shading detail.",
                "Dettaglio di ombreggiatura di oceano e superfici d'acqua.",
            ),
            (
                "Adjusts this in-game graphics tier. Stage changes, then click Apply in the footer to rebuild live.",
                "Regola questo livello grafico in gioco. Prepara le modifiche e clicca Applica in basso per aggiornare in diretta.",
            ),
        ];
        for &(en, it) in pairs {
            if s.contains(en) {
                s = s.replace(en, it);
                break;
            }
        }
        s = s.replace(" Current: ", " Attuale: ");
        s = s.replace(" Pending: ", " In sospeso: ");
        s = s.replace(" (live: ", " (attivo: ");
        s = s.replace("Level ", "Livello ");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Compiling pipelines: ")
        && let Some(n) = rest.strip_suffix(" left")
    {
        return Some(format!("Compilazione pipeline: {n} rimanenti"));
    }
    if text.starts_with("Preparing shaders: ") {
        let s = text
            .replacen("Preparing shaders: ", "Preparazione shader: ", 1)
            .replace(" ready (", " pronti (")
            .replace(" translated)", " tradotti)")
            .replace(" of ", " di ");
        return Some(s);
    }
    if text.starts_with("The game is loading its data: ") {
        let s = text
            .replacen("The game is loading its data: ", "Caricamento dati del gioco: ", 1)
            .replace(" MB read,", " MB letti,");
        return Some(s);
    }
    if text.starts_with("shaders ") && text.contains(" ready \u{00b7} data ") {
        let s = text
            .replace(" ready \u{00b7} data ", " pronti \u{00b7} dati ")
            .replace(" GB read", " GB letti");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Card full: ")
        && let Some(gb) = rest.strip_suffix(" went to the RAM")
    {
        return Some(format!("VRAM piena: {gb} spostati in RAM"));
    }
    if let Some(rest) = text.strip_prefix("Other programs: ")
        && let Some(pct) = rest.strip_suffix(" of the processor")
    {
        return Some(format!("Altri programmi: {pct} del processore"));
    }
    None
}
