//! French (`fr`) translation catalog for Launcher and F1/F3 overlays.

pub(super) fn lookup(text: &str) -> Option<&'static str> {
    Some(match text {
        // Navigation & Top Bar
        "PLAY" => "JOUER",
        "SETTINGS" => "PARAMÈTRES",
        "PROFILES" => "PROFILS",
        "CONFIGURATION" => "CONFIGURATION",
        "Display & Output" => "Affichage et Sortie",
        "DISPLAY & OUTPUT" => "AFFICHAGE ET SORTIE",
        "Upscaling & Quality" => "Upscaling et Qualité",
        "UPSCALING & QUALITY" => "UPSCALING ET QUALITÉ",
        "Gameplay & Startup" => "Jeu et Démarrage",
        "GAMEPLAY & STARTUP" => "JEU ET DÉMARRAGE",
        "Engine & Cache" => "Moteur et Cache",
        "ENGINE & CACHE" => "MOTEUR ET CACHE",
        "Engine & Memory" => "Moteur et Mémoire",
        "ENGINE & MEMORY" => "MOTEUR ET MÉMOIRE",
        "Game & Cache" => "Jeu et Cache",
        "GAME & CACHE" => "JEU ET CACHE",
        "Launch Overrides" => "Overrides de Lancement",
        "LAUNCH OVERRIDES" => "OVERRIDES DE LANCEMENT",
        "Languages" => "Langues",
        "LANGUAGES" => "LANGUES",

        // Play Hub & Bottom Dock
        "LAUNCH" => "LANCER",
        "Quit" => "Quitter",
        "LOCATE GAME" => "LOCALISER LE JEU",
        "WARM FIRST" => "PRÉCHAUFFER",
        "CANCEL" => "ANNULER",
        "STARTING..." => "DÉMARRAGE...",
        "RUNNING" => "EN COURS",
        "READY TO LAUNCH" => "PRÊT À JOUER",
        "WORKING" => "EN TRAITEMENT",
        "GAME EXECUTABLE MISSING" => "EXÉCUTABLE DU JEU MANQUANT",
        "CACHE NEEDS WARM" => "CACHE À PRÉCHAUFFER",
        "PAGEFILE ATTENTION" => "ATTENTION AU PAGEFILE",
        "Checking cache..." => "Analyse du cache...",
        "Done." => "Terminé.",
        "Ready." => "Prêt.",
        "Select game_scarlett_master.exe to enable launching." => {
            "Sélectionnez game_scarlett_master.exe pour activer le lancement."
        }
        "No overrides active" => "Aucun override actif",
        "SAVE PROFILE" => "PROFIL DE SAUVEGARDE",
        "Manage \u{203a}" => "Gérer \u{203a}",
        "DISPLAY & UPSCALING" => "AFFICHAGE ET UPSCALING",
        "Configure \u{203a}" => "Configurer \u{203a}",
        "SHADER & CACHE" => "SHADERS ET CACHE",
        "Inspect \u{203a}" => "Inspecter \u{203a}",
        "Browse \u{203a}" => "Parcourir \u{203a}",
        "TARGET" => "CIBLE",
        "Empty save" => "Sauvegarde vide",
        "Default (Player)" => "Par défaut (Joueur)",
        "Fast Renderer" => "Rendu Rapide",
        "Safe Mode" => "Mode Sans Échec",
        "Borderless \u{00b7} F1" => "Sans bordures \u{00b7} F1",
        "Windowed \u{00b7} F1" => "Fenêtré \u{00b7} F1",
        "OFF" => "DÉSACTIVÉ",
        "ON" => "ACTIVÉ",
        "Rebuild needed" => "Reconstruction requise",
        "Renderer settings changed since last build" => {
            "Les paramètres de rendu ont changé depuis la dernière compilation"
        }
        "NVIDIA GPU SUPPORT IS WIP  \u{00b7}  AUTO-COMPATIBILITY ACTIVE" => {
            "SUPPORT GPU NVIDIA EN COURS  \u{00b7}  COMPATIBILITÉ AUTO ACTIVE"
        }
        "XBOX SERIES X  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY" => {
            "XBOX SERIES X  \u{00b7}  RUNTIME DIRECT3D 12  \u{00b7}  OVERLAY F1 ET TÉLÉMÉTRIE F3"
        }
        "XBOX SERIES S  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY" => {
            "XBOX SERIES S  \u{00b7}  RUNTIME DIRECT3D 12  \u{00b7}  OVERLAY F1 ET TÉLÉMÉTRIE F3"
        }

        // Settings Subtitles & Descriptions
        "Game executable, startup, input & button prompts" => {
            "Exécutable du jeu, démarrage, entrées et icônes de boutons"
        }
        "Renderer presets, worker threads, shader cache & pagefile" => {
            "Préréglages du moteur, threads, cache de shaders et pagefile"
        }
        "Advanced VICTORY_* environment variables" => {
            "Variables d'environnement VICTORY_* avancées"
        }
        "Game executable, boot behavior, controller prompts & run logging" => {
            "Exécutable du jeu, démarrage, icônes manette et journaux d'exécution"
        }
        "Game executable, intro skip, button prompts, phone web apps, auto-warm, logs, and updates." => {
            "Exécutable du jeu, saut d'intro, icônes, apps web téléphone, préchauffage auto, logs et mises à jour."
        }
        "Presentation resolution, Hor+ ultrawide patch & frame pacing" => {
            "Résolution d'affichage, patch ultrawide Hor+ et cadence d'images"
        }
        "PC upscaler, frame generation, ray tracing & visual presets" => {
            "Upscaler PC, génération d'images, ray tracing et préréglages visuels"
        }
        "NVIDIA DLSS / AMD FSR, frame generation, ray tracing & PC High" => {
            "NVIDIA DLSS / AMD FSR, génération d'images, ray tracing et PC High"
        }
        "Renderer profile, worker threads, pagefile health & shader caches" => {
            "Profil de rendu, threads, état du pagefile et caches de shaders"
        }
        "Renderer presets, worker threads, in-place memory, pagefile health, and shader/pipeline caches." => {
            "Préréglages de rendu, threads, mémoire in-place, état du pagefile et caches shaders/pipelines."
        }
        "Renderer presets, worker threads, pagefile health & overrides" => {
            "Préréglages de rendu, threads, état du pagefile et overrides"
        }

        // Display & Output
        "Output resolution" => "Résolution de sortie",
        "OUTPUT RESOLUTION" => "RÉSOLUTION DE SORTIE",
        "Ultrawide Hor+ patch" => "Patch Ultrawide Hor+",
        "ULTRAWIDE HOR+ PATCH" => "PATCH ULTRAWIDE HOR+",
        "Frame cap" => "Limite de FPS",
        "FRAME CAP" => "LIMITE DE FPS",
        "Borderless fullscreen" => "Plein écran sans bordures",
        "BORDERLESS FULLSCREEN" => "PLEIN ÉCRAN SANS BORDURES",
        "Console target" => "Console cible",
        "CONSOLE TARGET" => "CONSOLE CIBLE",
        "Native / Dynamic" => "Natif / Dynamique",
        "ACTIVE OUTPUT SUMMARY" => "RÉSUMÉ DE SORTIE ACTIVE",
        "OUTPUT" => "SORTIE",
        "RENDER" => "RENDU",
        "ASPECT" => "FORMAT",
        "SHORTCUT" => "RACCOURCI",
        "Q/E tabs \u{00b7} Esc Home" => "Onglets Q/E \u{00b7} Esc Accueil",
        "SYNC" => "SYNCHRO",
        "Shared with F1 menu" => "Synchronisé avec le menu F1",
        "ACTIVE" => "ACTIF",
        "16:9 Standard" => "16:9 Standard",
        "HOR+ PATCH" => "PATCH HOR+",
        "16:9 stock" => "16:9 d'origine",
        "RENDER TARGET" => "CIBLE DE RENDU",
        "Upscaler input" => "Entrée upscaler",
        "SHADER CACHE" => "CACHE SHADERS",
        "No rebuild" => "Sans recompilation",
        "Resolution safe" => "Compatible résolution",
        "IN-GAME F1 OVERLAY SYNC" => "SYNCHRO OVERLAY F1 EN JEU",
        "Upscaler tier, FSR 3.1 / FSR 4 version, frame generation, and frame cap stay synced live with the in-game F1 drawer." => {
            "Le niveau d'upscaling, la version FSR 3.1 / FSR 4, la génération d'images et la limite de FPS restent synchronisés en direct avec le menu F1."
        }
        "Presentation resolution \u{2014} non-16:9 automatically enables Hor+ ultrawide." => {
            "Résolution d'affichage \u{2014} les formats hors 16:9 activent automatiquement l'ultrawide Hor+."
        }
        "True Hor+ camera perspective for 16:10, 21:9, and 32:9 monitors without stretch." => {
            "Vraie perspective caméra Hor+ pour écrans 16:10, 21:9 et 32:9 sans étirement."
        }
        "Target framerate cap; synced live with the in-game F1 overlay." => {
            "Limite de FPS cible ; synchronisée en direct avec l'overlay F1 en jeu."
        }
        "Borderless fullscreen window matching your desktop display." => {
            "Fenêtre plein écran sans bordures adaptée à votre écran de bureau."
        }
        "Emulated console profile (internal resolution targets and memory tier)." => {
            "Profil de console émulée (cibles de résolution interne et palier mémoire)."
        }

        // Upscaling & Quality
        "Upscaler tier" => "Niveau d'upscaling",
        "UPSCALER TIER" => "NIVEAU D'UPSCALING",
        "Upscaler engine" => "Moteur d'upscaling",
        "UPSCALER ENGINE" => "MOTEUR D'UPSCALING",
        "Frame generation" => "Génération d'images (FG)",
        "FRAME GENERATION" => "GÉNÉRATION D'IMAGES",
        "Generated by" => "Généré par",
        "GENERATED BY" => "GÉNÉRÉ PAR",
        "Ray-traced lighting" => "Éclairage Ray Tracing",
        "RAY-TRACED LIGHTING" => "ÉCLAIRAGE RAY TRACING",
        "PC High quality preset" => "Préréglage PC High",
        "PC HIGH QUALITY PRESET" => "PRÉRÉGLAGE PC HIGH",
        "Game's own upscaler" => "Upscaler du jeu",
        "Quality (1440p to 4K)" => "Qualité (1440p vers 4K)",
        "Balanced (1270p to 4K)" => "Équilibré (1270p vers 4K)",
        "Performance (1080p to 4K)" => "Performances (1080p vers 4K)",
        "Ultra Performance (720p to 4K)" => "Ultra Performances (720p vers 4K)",
        "Native (100% Native AA)" => "Natif (100% AA Natif)",
        "Native (Monitor)" => "Natif (Écran)",
        "3840\u{00d7}2160 (4K \u{00b7} Default)" => "3840\u{00d7}2160 (4K \u{00b7} Défaut)",
        "PC upscaling render tier (NVIDIA DLSS or AMD FSR) in place of the game's." => {
            "Palier d'upscaling PC (NVIDIA DLSS ou AMD FSR) à la place de celui du jeu."
        }
        "Active upscaling backend (NVIDIA DLSS via Streamline, AMD FSR 4, or FSR 3.1)." => {
            "Moteur d'upscaling actif (NVIDIA DLSS via Streamline, AMD FSR 4 ou FSR 3.1)."
        }
        "Interpolates generated frames between real frames (requires a PC upscaler)." => {
            "Interpole des images générées entre les vraies images (requiert un upscaler PC)."
        }
        "Selects DLSS Frame Generation (2x/3x/4x + Reflex) or AMD FSR Frame Gen." => {
            "Sélectionne DLSS Frame Generation (2x/3x/4x + Reflex) ou AMD FSR Frame Gen."
        }
        "Enables the title's ray-traced indirect illumination (~30% heavier GPU load)." => {
            "Active l'illumination indirecte ray tracing du jeu (~30% de charge GPU en plus)."
        }
        "Tuned PC High quality tiers, small-object cull 1.35, and 0.85 LOD scale." => {
            "Paliers PC High optimisés, culling petits objets 1.35 et échelle LOD 0.85."
        }

        // Gameplay & Startup
        "Game executable" => "Exécutable du jeu",
        "GAME EXECUTABLE & STARTUP" => "EXÉCUTABLE DU JEU ET DÉMARRAGE",
        "VERIFIED" => "VÉRIFIÉ",
        "BINARY VERIFIED" => "BINAIRE VÉRIFIÉ",
        "NOT SELECTED" => "NON SÉLECTIONNÉ",
        "BROWSE" => "PARCOURIR",
        "Keyboard & mouse controls" => "Contrôles clavier et souris",
        "KEYBOARD & MOUSE CONTROLS" => "CONTRÔLES CLAVIER ET SOURIS",
        "Full PC KB+M: direct 1:1 raw mouse camera, W/S driving & free vehicle camera (F2/` locks mouse)." => {
            "Clavier+souris PC complet : caméra souris 1:1 brute, conduite W/S et caméra véhicule libre (F2/` verrouille)."
        }
        "Enables full PC keyboard & mouse support: GTA V PC bindings (F2 or ` locks mouse look), unaccelerated Raw Input, direct 1:1 mouse camera, W/S keyboard driving, and free vehicle camera (auto hold)." => {
            "Active le support clavier et souris PC complet : touches GTA V PC (F2 ou ` verrouille la souris), Raw Input sans accélération, caméra souris 1:1, conduite W/S et caméra véhicule libre."
        }
        "Button prompts" => "Icônes des boutons",
        "BUTTON PROMPTS" => "ICÔNES DES BOUTONS",
        "Xbox (Default)" => "Xbox (Défaut)",
        "Xbox stock icons (default)" => "Icônes Xbox d'origine (défaut)",
        "Keyboard" => "Clavier",
        "In-game HUD button glyphs (Xbox default, PlayStation, or Keyboard)." => {
            "Icônes de boutons du HUD en jeu (Xbox par défaut, PlayStation ou Clavier)."
        }
        "Replaces the game's Xbox controller button icons with PlayStation symbols or keyboard key caps (VICTORY_PROMPTS)." => {
            "Remplace les icônes manette Xbox du jeu par les symboles PlayStation ou les touches clavier (VICTORY_PROMPTS)."
        }
        "Skip starting intro" => "Passer la vidéo d'intro",
        "SKIP STARTING INTRO" => "PASSER LA VIDÉO D'INTRO",
        "Skips only the 4K startup intro movie." => "Passe uniquement la vidéo d'intro 4K au démarrage.",
        "Skips the 4K startup splash movie while leaving all in-game cutscenes untouched." => {
            "Passe la vidéo d'intro 4K au démarrage tout en conservant toutes les cinématiques en jeu."
        }
        "Phone web apps" => "Apps web sur le téléphone",
        "PHONE WEB APPS" => "APPS WEB TÉLÉPHONE",
        "Adds live WebView2 YouTube & DuckDuckGo apps to the in-game 3D phone." => {
            "Ajoute les apps YouTube et DuckDuckGo via WebView2 au téléphone 3D en jeu."
        }
        "Adds live YouTube & DuckDuckGo apps (via Edge WebView2) to the in-game 3D phone home screen (VICTORY_PHONE_YOUTUBE=1). Off by default." => {
            "Ajoute YouTube et DuckDuckGo en direct (via Edge WebView2) sur l'écran d'accueil du téléphone 3D (VICTORY_PHONE_YOUTUBE=1). Désactivé par défaut."
        }
        "Auto-warm before playing" => "Préchauffage auto au lancement",
        "AUTO-WARM BEFORE PLAYING" => "PRÉCHAUFFAGE AUTO AU LANCEMENT",
        "Translates shaders & warms pipelines before launch." => {
            "Traduit les shaders et préchauffe les pipelines avant le lancement."
        }
        "Automatically translates stale shaders and warms used pipelines on launch." => {
            "Traduit automatiquement les shaders obsolètes et préchauffe les pipelines utilisés au lancement."
        }
        "Write run logs" => "Enregistrer les logs",
        "WRITE RUN LOGS" => "ENREGISTRER LES LOGS",
        "Saves a per-run diagnostic log in %LOCALAPPDATA%\\revictory\\logs." => {
            "Enregistre un journal de diagnostic par session dans %LOCALAPPDATA%\\revictory\\logs."
        }
        "Saves a log of each run in %LOCALAPPDATA%\\revictory\\logs." => {
            "Enregistre un log de chaque session dans %LOCALAPPDATA%\\revictory\\logs."
        }
        "OPEN FOLDER" => "OUVRIR DOSSIER",
        "OPEN LOGS FOLDER" => "OUVRIR DOSSIER DES LOGS",
        "Cheats tab (F1)" => "Onglet Cheats (F1)",
        "CHEATS TAB (F1)" => "ONGLET CHEATS (F1)",
        "Shows the Cheats trainer tab in the F1 menu." => "Affiche l'onglet Cheats (trainer) dans le menu F1.",
        "Shows the Cheats trainer tab in the F1 menu (OFF by default)." => {
            "Affiche l'onglet Cheats (trainer) dans le menu F1 (désactivé par défaut)."
        }
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0)." => {
            "Affiche ou masque l'onglet Cheats dans l'overlay F1 en jeu (VICTORY_CHEATS=1/0)."
        }
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0). Off by default." => {
            "Affiche ou masque l'onglet Cheats dans l'overlay F1 en jeu (VICTORY_CHEATS=1/0). Désactivé par défaut."
        }
        "Ultimate Edition" => "Édition Ultimate",
        "ULTIMATE EDITION" => "ÉDITION ULTIMATE",
        "Unlocks Ultimate Edition Upgrade content offline (VICTORY_OWNED=9PN4LLBR8RCH)." => {
            "Débloque le contenu de l'Édition Ultimate hors ligne (VICTORY_OWNED=9PN4LLBR8RCH)."
        }
        "Unlocks Ultimate Edition Upgrade content offline via xstore durable licence (VICTORY_OWNED=9PN4LLBR8RCH)." => {
            "Débloque le contenu Édition Ultimate hors ligne via licence xstore (VICTORY_OWNED=9PN4LLBR8RCH)."
        }
        "CHECK FOR UPDATES" => "VÉRIFIER LES MISES À JOUR",
        "Check GitHub Releases for newer runtime or launcher builds." => {
            "Vérifie sur GitHub Releases si une version plus récente est disponible."
        }

        // Engine & Cache
        "RENDERER & ENGINE" => "RENDU ET MOTEUR",
        "DIAGNOSTICS & OVERRIDES" => "DIAGNOSTICS ET OVERRIDES",
        "Renderer profile" => "Profil de rendu",
        "Fast renderer, streaming limits, software page table & GPU optimizations." => {
            "Rendu rapide, limites de streaming, table de pages logicielle et optimisations GPU."
        }
        "FAST (REC.)" => "RAPIDE (REC.)",
        "SAFE MODE" => "MODE SÛR",
        "DEFAULTS" => "DÉFAUT",
        "FLAGS" => "OPTIONS",
        "Individual renderer flags" => "Options individuelles de rendu",
        "INDIVIDUAL RENDERER FLAGS" => "OPTIONS INDIVIDUELLES DE RENDU",
        "Fast renderer" => "Rendu rapide",
        "Larger streaming limits" => "Limites de streaming étendues",
        "Software page table" => "Table de pages logicielle",
        "Extra GPU optimizations" => "Optimisations GPU avancées",
        "Worker threads" => "Threads de travail",
        "WORKER THREADS" => "THREADS DE TRAVAIL",
        "Parallel command-list translation thread budget scaled to your CPU." => {
            "Nombre de threads parallèles de traduction de listes de commandes adapté à votre CPU."
        }
        "In-place memory" => "Mémoire in-place",
        "IN-PLACE MEMORY" => "MÉMOIRE IN-PLACE",
        "Direct virtual memory window mapping for reduced CPU copy overhead." => {
            "Mappage direct de fenêtre mémoire virtuelle pour réduire les copies CPU."
        }
        "Off" => "Désactivé",
        "Windows (1)" => "Fenêtres (1)",
        "Windows + Buffers (2)" => "Fenêtres + Buffers (2)",
        "NVIDIA COMPATIBILITY MODE" => "MODE DE COMPATIBILITÉ NVIDIA",
        "Enabled automatically on NVIDIA GPUs. NVIDIA support is still work in progress and may have visual or stability bugs." => {
            "Activé automatiquement sur les GPU NVIDIA. Le support NVIDIA est en cours de développement et peut présenter des bugs visuels ou de stabilité."
        }
        "Windows pagefile" => "Fichier d'échange Windows",
        "WINDOWS PAGEFILE" => "FICHIER D'ÉCHANGE WINDOWS",
        "PAGEFILE SETUP" => "CONFIGURER PAGEFILE",
        "Pagefile OK (32 GB+)" => "Pagefile OK (32 Go+)",
        "RAM almost full: Windows uses the disk" => "RAM presque pleine : Windows utilise le disque",
        "Restart Windows for pagefile" => "Redémarrez Windows pour le pagefile",
        "SHADERS & PIPELINE CACHE" => "CACHE DE SHADERS ET PIPELINES",
        "TRANSLATED SHADERS" => "SHADERS TRADUITS",
        "USED PIPELINES" => "PIPELINES UTILISÉS",
        "TRANSLATE SHADERS" => "TRADUIRE SHADERS",
        "WARM USED" => "PRÉCHAUFFER UTILISÉS",
        "WARM ALL" => "TOUT PRÉCHAUFFER",
        "CLEAR CACHES" => "VIDER LES CACHES",
        "Scanning game files..." => "Analyse des fichiers du jeu...",
        "All pipelines already up to date" => "Tous les pipelines sont déjà à jour",
        "Matches current renderer flags" => "Correspond aux options de rendu actuelles",
        "Ready for stutter-free launch" => "Prêt pour un lancement sans saccades",
        "Not translated" => "Non traduits",
        "Run Translate Shaders first" => "Lancez d'abord Traduire Shaders",
        "None recorded" => "Aucun enregistré",
        "Populates after first play or Warm All" => "Se remplit après la première partie ou Tout Préchauffer",
        "Cache empty \u{2014} Translate & Warm needed" => "Cache vide \u{2014} Traduction et préchauffage requis",
        "Shaders out of date for current settings" => "Shaders obsolètes pour les paramètres actuels",
        "Game executable missing" => "Exécutable du jeu manquant",

        // Engine & Cache Tooltips
        "Enables the recommended fast renderer, expanded streaming limits, software page table, and GPU optimizations." => {
            "Active le rendu rapide recommandé, les limites de streaming étendues, la table de pages logicielle et les optimisations GPU."
        }
        "Turns newer optimizations off: the first preset to try if something goes wrong." => {
            "Désactive les optimisations récentes : le premier profil à essayer en cas de problème."
        }
        "Restores all settings recommended for your detected GPU while keeping your game path and save profile." => {
            "Restaure tous les paramètres recommandés pour votre GPU détecté en conservant le chemin du jeu et le profil de sauvegarde."
        }
        "Command-list translator (thin) and host-copy refresh (wide) threads. Auto scales to your CPU core count." => {
            "Threads de traduction (thin) et de copie hôte (wide). Auto s'adapte au nombre de cœurs de votre CPU."
        }
        "Exposes title RAM directly to the GPU (ID3D12Device13) instead of shadow-copying it. Pins up to 4 GiB of RAM up front; no shader rebuild needed." => {
            "Expose la RAM du jeu directement au GPU (ID3D12Device13) sans copie tampon. Réserve jusqu'à 4 Gio de RAM ; aucune recompilation de shaders requise."
        }
        "Show or hide individual renderer switches (Fast renderer, Streaming limits, Soft page table, Extra GPU optimizations)." => {
            "Affiche ou masque les options individuelles de rendu (Rendu rapide, Limites de streaming, Table logicielle, Optimisations GPU)."
        }
        "The renderer settings measured to save time. Recommended." => {
            "Les paramètres de rendu mesurés pour gagner du temps. Recommandé."
        }
        "The game's streaming limits raised from the console's. Recommended." => {
            "Limites de streaming du jeu augmentées par rapport à la console. Recommandé."
        }
        "Streams through a page table of ours: no freezes while driving. Recommended." => {
            "Streaming via notre table de pages : supprime les gels en conduite. Recommandé."
        }
        "Enables full GPU optimizations: port 5 CBVs, ReBAR mapped windows, safe fast-math + native FP16, surgical recomp, no-RT GI preset when RT is off, and barrier joining." => {
            "Active toutes les optimisations GPU : CBV port 5, fenêtres ReBAR, fast-math sûr + FP16 natif, recompilation ciblée, GI sans RT quand RT est coupé et fusion de barrières."
        }
        "Opens the folder where run logs and launcher output are kept." => {
            "Ouvre le dossier contenant les logs de session et la sortie du launcher."
        }
        "Checks your Windows pagefile (32 GB+ recommended to prevent streaming stutter and OOM crashes) and helps configure it automatically or manually." => {
            "Vérifie votre fichier d'échange Windows (32 Go+ recommandés contre les saccades et crashs OOM) et aide à le configurer."
        }

        // Launch Overrides & Catalog Modal
        "CLEAR ALL" => "TOUT EFFACER",
        "+ ADD OVERRIDE" => "+ AJOUTER OVERRIDE",
        "VARIABLE" => "VARIABLE",
        "VALUE" => "VALEUR",
        "DESCRIPTION & QUICK VALUES" => "DESCRIPTION ET VALEURS RAPIDES",
        "No launch overrides added" => "Aucun override ajouté",
        "Custom Variable" => "Variable Personnalisée",
        "Custom VICTORY_* environment override." => "Override d'environnement VICTORY_* personnalisé.",
        "Custom VICTORY_* environment override applied over all launcher settings." => {
            "Override d'environnement VICTORY_* appliqué par-dessus tous les paramètres du launcher."
        }
        "Custom VICTORY_* environment variables applied over all launcher settings." => {
            "Variables d'environnement VICTORY_* personnalisées appliquées par-dessus les réglages du launcher."
        }
        "Semicolon-separated VICTORY_* variables applied over all other settings." => {
            "Variables VICTORY_* séparées par des points-virgules, appliquées par-dessus tout autre réglage."
        }
        "Search, add, edit, and remove custom VICTORY_* environment overrides." => {
            "Recherchez, ajoutez, modifiez et supprimez des overrides VICTORY_* personnalisés."
        }
        "Search known VICTORY_* flags or add a custom launch override." => {
            "Recherchez des flags VICTORY_* connus ou ajoutez un override personnalisé."
        }
        "Removes all custom launch overrides from the list." => {
            "Supprime tous les overrides de lancement personnalisés de la liste."
        }
        "Click + ADD OVERRIDE above to search known VICTORY_* flags or add a custom variable." => {
            "Cliquez sur + AJOUTER OVERRIDE ci-dessus pour chercher un flag VICTORY_* ou ajouter une variable."
        }
        "No matching flags found. Type any VICTORY_* name to add a custom override." => {
            "Aucun flag trouvé. Saisissez n'importe quel nom VICTORY_* pour ajouter un override personnalisé."
        }
        "Add custom environment override and edit its value in the list." => {
            "Ajoute un override d'environnement personnalisé et permet d'éditer sa valeur dans la liste."
        }
        "(empty)" => "(vide)",
        "ADD LAUNCH OVERRIDE" => "AJOUTER UN OVERRIDE",
        "CUSTOM FLAG" => "FLAG PERSO",
        "+ ADD" => "+ AJOUT.",
        "ADDED" => "AJOUTÉ",
        "All Categories" => "Toutes les catégories",
        "Display & Camera" => "Affichage et Caméra",
        "Graphics & Lighting" => "Graphismes et Éclairage",
        "Performance & GPU" => "Performances et GPU",
        "Memory & Streaming" => "Mémoire et Streaming",
        "Gameplay & UI" => "Jeu et Interface",
        "Diagnostics" => "Diagnostics",
        "Click any Value box to edit inline \u{00b7} Press Enter when done \u{00b7} Scroll wheel to browse" => {
            "Cliquez sur une Valeur pour éditer \u{00b7} Entrée pour valider \u{00b7} Molette pour défiler"
        }
        "Click any item to add \u{00b7} Esc to close" => {
            "Cliquez sur un élément pour ajouter \u{00b7} Esc pour fermer"
        }

        // Launch Overrides Catalog Descriptions
        "Cap windowed client size without changing the internal render target." => {
            "Limite la taille de la fenêtre sans modifier la résolution interne de rendu."
        }
        "Exact frame-pacing interval in milliseconds (0 = uncapped, 16.667 = 60 fps)." => {
            "Intervalle exact de cadence en millisecondes (0 = illimité, 16.667 = 60 fps)."
        }
        "Force Hor+ ultrawide aspect-ratio patch (0 or 1)." => {
            "Force le patch d'aspect ultrawide Hor+ (0 ou 1)."
        }
        "Launch in borderless fullscreen over the primary display." => {
            "Lance en plein écran sans bordures sur l'écran principal."
        }
        "Explicit presentation resolution override (WxH or native)." => {
            "Force la résolution d'affichage explicite (LxH ou native)."
        }
        "Indirect lighting stand-in strength (0.0 disables, default 0.8)." => {
            "Intensité de l'éclairage indirect de substitution (0.0 désactive, défaut 0.8)."
        }
        "Indoor air scatter limit multiplier (0 keeps stock game haze)." => {
            "Multiplicateur de diffusion atmosphérique intérieure (0 conserve la brume d'origine)."
        }
        "Reflection stand-in strength for non-RT indoor surfaces." => {
            "Intensité des reflets de substitution sur les surfaces intérieures sans RT."
        }
        "Geometry and world LOD distance multiplier (lower = sharper distance)." => {
            "Multiplicateur de distance LOD de géométrie (plus bas = plus net au loin)."
        }
        "Small-object culling distance multiplier." => {
            "Multiplicateur de distance d'élimination des petits objets."
        }
        "Toggle PostFX screen-edge vignette (0 = off, 1 = on)." => {
            "Active ou désactive le vignettage PostFX en bord d'écran (0 = off, 1 = on)."
        }
        "Toggle Depth of Field blur passes (0 = off, 1 = on)." => {
            "Active ou désactive les passes de flou de profondeur de champ (0 = off, 1 = on)."
        }
        "Ray tracing shader preset override (e.g. nort)." => {
            "Override du préréglage de shaders ray tracing (ex. nort)."
        }
        "Enable ray-tracing BVH builder and traced indirect lighting." => {
            "Active le constructeur BVH ray tracing et l'éclairage indirect tracé."
        }
        "Split thin command-list translation across parallel worker threads (0 or 1)." => {
            "Répartit la traduction des listes de commandes thin sur plusieurs threads (0 ou 1)."
        }
        "Use fast BMI2/AVX2 BC7 texture decompression path for streaming (0 or 1)." => {
            "Utilise le chemin rapide BMI2/AVX2 de décompression BC7 pour le streaming (0 ou 1)."
        }
        "Comma-separated Store IDs of owned add-ons (9PN4LLBR8RCH = Ultimate Edition)." => {
            "IDs Store séparés par des virgules des contenus possédés (9PN4LLBR8RCH = Édition Ultimate)."
        }
        "Command-list translator thin worker thread count." => {
            "Nombre de threads thin pour le traducteur de listes de commandes."
        }
        "Wide parallel command translation worker count." => {
            "Nombre de threads wide pour la traduction parallèle des commandes."
        }
        "Per-frame host pipeline wait budget in milliseconds." => {
            "Budget d'attente de pipeline hôte par image en millisecondes."
        }
        "DXIL shader optimizer pass bitmask (0 disables passes)." => {
            "Masque binaire des passes d'optimisation de shaders DXIL (0 désactive)."
        }
        "Use native FP16 arithmetic in translated shaders." => {
            "Utilise l'arithmétique FP16 native dans les shaders traduits."
        }
        "Shader recompilation optimization tier (0, 1, or 2)." => {
            "Niveau d'optimisation de recompilation des shaders (0, 1 ou 2)."
        }
        "Pin a specific DXGI GPU adapter substring on multi-GPU systems." => {
            "Épingle un adaptateur GPU DXGI spécifique sur les systèmes multi-GPU."
        }
        "Force NVIDIA compatibility mode on or off (0 or 1)." => {
            "Force l'activation ou la désactivation du mode compatibilité NVIDIA (0 ou 1)."
        }
        "In-place memory mode: 0 = off, 1 = windows, 2 = windows + buffers." => {
            "Mode mémoire in-place : 0 = off, 1 = fenêtres, 2 = fenêtres + buffers."
        }
        "VRAM budget for resident GPU buffers in MiB." => {
            "Budget VRAM pour les buffers GPU résidents en Mio."
        }
        "Streaming texture ring capacity for title asset jobs." => {
            "Capacité de l'anneau de textures en streaming pour les tâches d'actifs."
        }
        "Texture pool allocation block granularity in MiB." => {
            "Granularité des blocs d'allocation du pool de textures en Mio."
        }
        "Skip Bink movies: intro (4K boot logo only), all, or 0." => {
            "Saut des vidéos Bink : intro (logo 4K uniquement), all ou 0."
        }
        "In-game button prompt icons (xbox, playstation, or keyboard)." => {
            "Icônes de boutons en jeu (xbox, playstation ou keyboard)."
        }
        "GTA V PC-style keyboard & mouse bindings (F2 or ` toggles mouse look)." => {
            "Commandes clavier et souris style GTA V PC (F2 ou ` bascule la caméra souris)."
        }
        "Native 1:1 mouse camera (direct = raw deltas, 0 = right-stick smoothing)." => {
            "Caméra souris native 1:1 (direct = deltas bruts, 0 = lissage stick droit)."
        }
        "Radians per raw mouse count for direct 1:1 mouse camera." => {
            "Radians par unité souris brute pour la caméra souris 1:1 directe."
        }
        "Use unaccelerated Win32 Raw Input mouse counts (0 forces cursor deltas)." => {
            "Utilise les données Win32 Raw Input sans accélération (0 force les deltas curseur)."
        }
        "Stick-mode mouse-look sensitivity multiplier (used in wheels/menus)." => {
            "Multiplicateur de sensibilité souris en mode stick (roues d'armes et menus)."
        }
        "Invert vertical mouse look axis (0 = normal, 1 = inverted)." => {
            "Inverse l'axe vertical de la caméra souris (0 = normal, 1 = inversé)."
        }
        "In cars/bikes/boats: W/S gas/brake, Shift/Ctrl lean, LMB/RMB shoulders." => {
            "En véhicule/moto/bateau : W/S gaz/frein, Shift/Ctrl incliner, LMB/RMB gâchettes."
        }
        "Vehicle follow camera auto-centering: 0 = free, auto = 1.5s hold, 1 = stock." => {
            "Recentrage auto caméra véhicule : 0 = libre, auto = maintien 1,5 s, 1 = d'origine."
        }
        "Show the Cheats tab in the F1 in-game overlay menu." => {
            "Affiche l'onglet Cheats dans le menu overlay F1 en jeu."
        }
        "Enable Dev & Live Tunables tabs in the F1 overlay menu." => {
            "Active les onglets Dev et Live Tunables dans le menu overlay F1."
        }
        "Enable or disable the in-game F1/F3 overlay completely." => {
            "Active ou désactive complètement l'overlay F1/F3 en jeu."
        }
        "Enable custom WebView2 apps on the in-game 3D phone." => {
            "Active les apps WebView2 personnalisées sur le téléphone 3D en jeu."
        }
        "Toggle Discord Rich Presence reporting (0 = off, 1 = on)." => {
            "Active ou désactive Discord Rich Presence (0 = off, 1 = on)."
        }
        "Enable D3D12 DRED breadcrumbs for GPU crash triage." => {
            "Active les repères D3D12 DRED pour diagnostiquer les crashs GPU."
        }
        "Log slow-present frame hitch diagnostics (>150 ms) to the run log." => {
            "Consigne les saccades lentes (>150 ms) dans le log de session."
        }

        // Languages
        "Interface language" => "Langue de l'interface",
        "INTERFACE LANGUAGE" => "LANGUE DE L'INTERFACE",
        "ACTIVE LANGUAGE" => "LANGUE ACTIVE",
        "Applies live to Launcher + in-game F1 & F3 overlays" => {
            "Appliqué en direct au Launcher et aux overlays F1/F3"
        }
        "SYNCED WITH OVERLAYS" => "SYNCHRONISÉ AVEC LES OVERLAYS",
        "Saved automatically in launcher & overlay settings" => {
            "Enregistré automatiquement dans les paramètres"
        }
        "Interface language for Launcher, F1 menu & F3 telemetry overlay" => {
            "Langue d'interface pour le Launcher, le menu F1 et l'overlay F3"
        }
        "Select your preferred language. Changes apply immediately to the Launcher and sync automatically with the in-game F1 and F3 overlays." => {
            "Choisissez votre langue préférée. Les changements s'appliquent immédiatement au Launcher et se synchronisent avec les overlays F1 et F3."
        }
        "Choose interface language (English, Português, Español, Français, Italiano, Deutsch, Русский) for Launcher and F1/F3 overlays." => {
            "Choisissez la langue d'interface (English, Português, Español, Français, Italiano, Deutsch, Русский) pour le Launcher et les overlays F1/F3."
        }

        // Profiles
        "SAVE PROFILES" => "PROFILS DE SAUVEGARDE",
        "Default" => "Par défaut",
        "PROTECTED" => "PROTÉGÉ",
        "SELECTED" => "SÉLECTIONNÉ",
        "+ NEW PROFILE" => "+ NOUVEAU PROFIL",
        "DUPLICATE" => "DUPLIQUER",
        "RENAME" => "RENOMMER",
        "DELETE" => "SUPPRIMER",
        "Isolated save folders for separate runs or testing \u{00b7} also switchable in-game via Account Picker (Y)" => {
            "Dossiers de sauvegarde isolés pour parties séparées ou tests \u{00b7} aussi commutables en jeu via Sélecteur de compte (Y)"
        }
        "Legacy saves/ folder (protected)" => "Ancien dossier saves/ (protégé)",

        // Launcher Hover Hints & Tooltips
        "Hero launch hub with quick profile switch, display summary, and launch controls." => {
            "Accueil de lancement avec changement rapide de profil, résumé d'affichage et contrôles."
        }
        "Display, upscaling, engine tuning, shader cache, and diagnostics." => {
            "Affichage, upscaling, réglages moteur, cache de shaders et diagnostics."
        }
        "Manage isolated save-game profiles for separate playthroughs or testing." => {
            "Gérez des profils de sauvegarde isolés pour des parties séparées ou des tests."
        }
        "Detected GPU (NVIDIA mode is set automatically; click to switch on multi-GPU PCs). NVIDIA support is work in progress and may have bugs." => {
            "GPU détecté (mode NVIDIA automatique ; cliquez pour changer sur PC multi-GPU). Le support NVIDIA est en cours et peut avoir des bugs."
        }
        "Minimize launcher." => "Réduire le launcher.",
        "Save settings and close launcher." => "Enregistrer les paramètres et fermer le launcher.",
        "Click to open the Save Profiles manager." => "Cliquez pour ouvrir le gestionnaire de profils de sauvegarde.",
        "Switch active save profile right from Play (also switchable in-game via Account Picker Y)." => {
            "Changez de profil actif depuis Jouer (aussi disponible en jeu via Sélecteur de compte Y)."
        }
        "Click to configure resolution, ultrawide, upscaling, frame generation, and frame cap." => {
            "Cliquez pour configurer résolution, ultrawide, upscaling, génération d'images et limite de FPS."
        }
        "Click to inspect shader cache, game executable, or pagefile setup." => {
            "Cliquez pour inspecter le cache de shaders, l'exécutable ou le pagefile."
        }
        "Click to inspect Game & Cache or fix any pending setup alerts." => {
            "Cliquez pour inspecter Jeu et Cache ou corriger les alertes en attente."
        }
        "Click to open Game & Cache or locate the game executable." => {
            "Cliquez pour ouvrir Jeu et Cache ou localiser l'exécutable du jeu."
        }
        "Starts the game once warm; when showing WARM FIRST, click to translate shaders and warm used pipelines." => {
            "Lance le jeu une fois préchauffé ; si PRÉCHAUFFER s'affiche, cliquez pour traduire les shaders et préchauffer les pipelines."
        }
        "Output resolution, Hor+ ultrawide patch, frame cap, fullscreen, and console target." => {
            "Résolution de sortie, patch ultrawide Hor+, limite de FPS, plein écran et console cible."
        }
        "NVIDIA DLSS / AMD FSR tier, upscaler engine, frame generation, ray tracing, and PC High preset." => {
            "Palier NVIDIA DLSS / AMD FSR, moteur d'upscaling, génération d'images, ray tracing et préréglage PC High."
        }
        "Fast/Safe presets, worker threads, in-place memory, logs, pagefile, and overrides." => {
            "Profils Rapide/Sûr, threads, mémoire in-place, logs, pagefile et overrides."
        }
        "Game executable location, startup options, shader translation, and pipeline warming." => {
            "Emplacement de l'exécutable, options de démarrage, traduction de shaders et préchauffage."
        }
        "Creates a new isolated save profile (empty for a fresh game, or copied from the active profile)." => {
            "Crée un nouveau profil de sauvegarde isolé (vide pour nouvelle partie ou copié du profil actif)."
        }
        "Copies the active profile's saves into a new profile so you can test or branch safely." => {
            "Copie les sauvegardes du profil actif vers un nouveau profil pour tester sans risque."
        }
        "Renames the selected custom save profile without losing its saves. The Default profile is protected." => {
            "Renomme le profil personnalisé sélectionné sans perdre ses sauvegardes. Le profil Par défaut est protégé."
        }
        "Opens the active save profile's folder in Explorer." => {
            "Ouvre le dossier du profil de sauvegarde actif dans l'Explorateur."
        }
        "Permanently deletes the selected custom save profile. The Default profile is protected." => {
            "Supprime définitivement le profil personnalisé sélectionné. Le profil Par défaut est protégé."
        }
        "Locate game_scarlett_master.exe. Detected automatically when victory.exe is placed in the game's folder." => {
            "Localisez game_scarlett_master.exe. Détecté automatiquement si victory.exe est dans le dossier du jeu."
        }
        "Skips only the game's 4K startup intro movie. In-game cutscenes, TVs, phone calls, and menu backgrounds still play normally." => {
            "Passe uniquement la vidéo d'intro 4K. Les cinématiques, télés, appels et fonds de menu restent intacts."
        }
        "Automatically translates shaders and warms used pipelines before each launch. Quick when already up to date." => {
            "Traduit automatiquement les shaders et préchauffe les pipelines avant chaque lancement. Rapide si déjà à jour."
        }
        "Translates the game's shaders ahead of time. Run once after updates or renderer changes." => {
            "Traduit les shaders du jeu à l'avance. À lancer une fois après mise à jour ou changement de moteur."
        }
        "Compiles pipelines you have met so far so gameplay does not stutter next time." => {
            "Compile les pipelines rencontrés pour éviter les saccades à la prochaine partie."
        }
        "Compiles every known pipeline. Long the first time; resumes where it stopped." => {
            "Compile tous les pipelines connus. Long la première fois ; reprend là où il s'est arrêté."
        }
        "Deletes translated shaders, compiled pipelines and cached images. Saves, settings and profiles stay; the next launch rebuilds them." => {
            "Supprime shaders traduits, pipelines compilés et images en cache. Sauvegardes, réglages et profils sont conservés."
        }
        "Asks GitHub for the newest release and opens its page when there is one newer than this build." => {
            "Vérifie la dernière version sur GitHub et ouvre la page si une mise à jour est disponible."
        }
        "Game presentation resolution (default 4K, native monitor, 16:9, 16:10, 21:9, or 32:9). Non-16:9 modes automatically enable the Hor+ ultrawide patch." => {
            "Résolution d'affichage (4K par défaut, écran natif, 16:9, 16:10, 21:9 ou 32:9). Les formats hors 16:9 activent le patch Hor+."
        }
        "Removes the console 16:9 aspect-ratio snap so the camera renders true Hor+ perspective for 16:10, 21:9, and 32:9 displays without stretching." => {
            "Supprime le verrouillage 16:9 console pour une vraie perspective Hor+ sur écrans 16:10, 21:9 et 32:9 sans étirement."
        }
        "The game's frame rate limit. Synced live with the in-game F1 overlay." => {
            "Limite d'images par seconde du jeu. Synchronisée en direct avec l'overlay F1."
        }
        "Fills the monitor without a window frame." => "Remplit l'écran sans bordure de fenêtre.",
        "The console the game believes it runs on (picks internal resolution and memory profile)." => {
            "Console simulée pour le jeu (détermine résolution interne et profil mémoire)."
        }
        "PC upscaler in place of the game's own (NVIDIA DLSS or AMD FSR). Lower tiers reduce GPU load." => {
            "Upscaler PC à la place de celui du jeu (NVIDIA DLSS ou AMD FSR). Les paliers inférieurs réduisent la charge GPU."
        }
        "NVIDIA DLSS (RTX GPUs via Streamline), AMD FSR 4 where supported, or AMD FSR 3.1. FSR versions can also switch in game (F1)." => {
            "NVIDIA DLSS (GPU RTX via Streamline), AMD FSR 4 si pris en charge, ou AMD FSR 3.1. Les versions FSR changent aussi en jeu (F1)."
        }
        "Generated frames between real frames (NVIDIA DLSS FG + Reflex, or AMD FSR FG). Requires a PC upscaler." => {
            "Images générées entre les vraies images (NVIDIA DLSS FG + Reflex ou AMD FSR FG). Requiert un upscaler PC."
        }
        "NVIDIA DLSS Frame Generation (2x on RTX 40+, 3x/4x Multi Frame Gen on RTX 50+ with Reflex), or AMD FSR 4 / FSR 3.1." => {
            "NVIDIA DLSS Frame Generation (2x sur RTX 40+, Multi Frame Gen 3x/4x sur RTX 50+ avec Reflex), ou AMD FSR 4 / FSR 3.1."
        }
        "The game's own ray-traced indirect light: better lit interiors, about a third slower." => {
            "Éclairage indirect ray tracing du jeu : intérieurs mieux éclairés, environ un tiers plus lourd."
        }
        "Applies tuned PC High quality levels (shadows, volumetrics, water, decals), small-object cull 1.35, and LOD scale 0.85 for higher native FPS." => {
            "Applique des niveaux PC High optimisés (ombres, volumétrie, eau, décals), culling 1.35 et LOD 0.85 pour plus de FPS natifs."
        }

        // F1 / F3 Overlays — Tabs & Docking
        "Display" => "Affichage",
        "Graphics" => "Graphismes",
        "Lighting" => "Éclairage",
        "Overlay" => "Overlay",
        "Cheats" => "Cheats",
        "Dev" => "Dev",
        "DISPLAY" => "AFFICHAGE",
        "GRAPHICS" => "GRAPHISMES",
        "LIGHTING" => "ÉCLAIRAGE",
        "OVERLAY" => "OVERLAY",
        "CHEATS" => "CHEATS",
        "DEV" => "DEV",
        "Move: ON" => "Dépl. : ON",
        "Move: OFF" => "Dépl. : OFF",
        "Left" => "Gauche",
        "Right" => "Droite",
        "Float" => "Flottant",

        // F1 Display & Performance
        "Framerate Cap" | "Framerate cap" => "Limite de FPS",
        "Game Default (30 FPS)" => "Défaut du jeu (30 FPS)",
        "Uncapped" => "Illimité",
        "Game Default" => "Défaut du jeu",
        "Upscaling" => "Upscaling",
        "Frame Generation" => "Génération d'images",
        "Ray Tracing" => "Ray Tracing",
        "Resolution & Framing" => "Résolution et Cadrage",
        "Performance & Pacing" => "Performances et Cadence",
        "Performance & Frame Pacing" => "Performances et Cadence d'images",
        "Quality & Visuals" => "Qualité et Visuels",
        "World & Atmosphere" => "Monde et Atmosphère",
        "Applies immediately & saves across runs" => "S'applique immédiatement et est conservé",
        "Locks both ReVIctory's frame clock and the game's internal limiter to a single target rate \u{2014} or Uncapped for maximum FPS. Remembered across launches." => {
            "Verrouille l'horloge ReVIctory et le limiteur interne du jeu sur une cible unique \u{2014} ou Illimité pour le maximum de FPS. Conservé entre sessions."
        }
        "Switches at the next frame (FFX's swap chain is in place)." => {
            "Bascule dès l'image suivante (chaîne d'échange FFX active)."
        }
        "AMD FSR or NVIDIA DLSS frame generation: generated frames between each two of the game's, from the PC upscaler's depth and motion vectors. Live once the run started with it (FFX or Streamline swap chain); otherwise from the next start. The game's HUD is kept out of interpolation (VICTORY_FRAMEGEN_HUDLESS). Remembered for the next runs." => {
            "Génération d'images AMD FSR ou NVIDIA DLSS via profondeur et vecteurs de mouvement. En direct si activée au lancement, sinon au prochain démarrage. Le HUD du jeu est exclu de l'interpolation (VICTORY_FRAMEGEN_HUDLESS)."
        }
        "Upscaler quality" => "Qualité de l'upscaler",
        "Off (Console)" => "Désactivé (Console)",
        "Native AA \u{00b7} 100%" => "AA Natif \u{00b7} 100%",
        "Quality \u{00b7} 1440p" => "Qualité \u{00b7} 1440p",
        "Balanced \u{00b7} 1270p" => "Équilibré \u{00b7} 1270p",
        "Performance \u{00b7} 1080p" => "Performances \u{00b7} 1080p",
        "Ultra Perf \u{00b7} 720p" => "Ultra Perf \u{00b7} 720p",
        "Upscaler Quality Preset" => "Préréglage de qualité d'upscaling",
        "Selects the PC upscaling render preset (Quality / Balanced / Performance) used by NVIDIA DLSS or AMD FSR on the next launch." => {
            "Sélectionne le palier d'upscaling PC (Qualité / Équilibré / Performances) utilisé par DLSS ou FSR au prochain lancement."
        }
        "FSR version" => "Version FSR",
        "Live when PC FSR is active" => "En direct lorsque PC FSR est actif",
        "AMD FSR Version" => "Version AMD FSR",
        "Switches between FSR 3.1 and FSR 4 (where supported by the GPU). Applies immediately when running with the PC FSR upscaler." => {
            "Bascule entre FSR 3.1 et FSR 4 (si pris en charge par le GPU). S'applique immédiatement avec l'upscaler PC FSR."
        }
        "Post-Processing" => "Post-traitement",
        "Switches live on next frame" => "Bascule en direct à l'image suivante",
        "Darkens screen corners and edges via the game's PostFX vignette layers (TimeCycle and effect vignettes). Switches live on the next frame and is remembered for future runs." => {
            "Assombrit les coins et bords de l'écran via les couches PostFX du jeu. Bascule à l'image suivante et est mémorisé."
        }
        "Blurs out-of-focus foreground and background areas in gameplay and cutscenes via the game's DoF pass. Turning off skips the DoF passes cleanly on the next frame and is remembered for future runs." => {
            "Floute les plans hors mise au point via la passe DoF du jeu. Désactiver saute proprement les passes DoF à l'image suivante."
        }
        "Session Summary" => "Résumé de session",
        "Output" => "Sortie",
        "Frame gen" => "Gén. d'images",
        "Adapter" => "Adaptateur",

        // F1 Graphics
        "Quick Quality Preset" => "Préréglage rapide de qualité",
        "Waiting for the game to publish its graphics quality settings..." => {
            "En attente des paramètres graphiques publiés par le jeu..."
        }
        "PENDING" => "EN ATTENTE",
        "Lighting & Reflections" => "Éclairage et Reflets",
        "World & Detail" => "Monde et Détails",
        "Water & Particles" => "Eau et Particules",
        "Other" => "Autres",
        "Sun shadows" => "Ombres solaires",
        "Local light shadows" => "Ombres lumières locales",
        "Terrain shadows" => "Ombres du terrain",
        "Ambient lighting" => "Éclairage ambiant",
        "Global illumination" => "Illumination globale",
        "Mirrors" => "Miroirs",
        "Reflections" => "Reflets",
        "Volumetrics" => "Volumétrie",
        "Light scattering" => "Diffusion lumineuse",
        "Volumetric lighting" => "Éclairage volumétrique",
        "Hair" => "Cheveux",
        "Anti-aliasing" => "Anticrénelage",
        "Tessellation" => "Tessellation",
        "Decals" => "Décals",
        "Terrain" => "Terrain",
        "Trees" => "Arbres",
        "Far trees" => "Arbres lointains",
        "Particles" => "Particules",
        "Particle lighting" => "Éclairage particules",
        "Water lighting" => "Éclairage eau",
        "Water reflections" => "Reflets de l'eau",
        "Water refraction" => "Réfraction de l'eau",
        "Water simulation" => "Simulation de l'eau",
        "Water tessellation" => "Tessellation de l'eau",
        "TAA High" => "TAA Élevé",
        "Med \u{00b7} 1536" => "Moy \u{00b7} 1536",
        "Low \u{00b7} 1280" => "Bas \u{00b7} 1280",
        "High \u{00b7} 2048" => "Élevé \u{00b7} 2048",
        "Ultra \u{00b7} 4096" => "Ultra \u{00b7} 4096",
        "Low \u{00b7} 384" => "Bas \u{00b7} 384",
        "Med \u{00b7} 512" => "Moy \u{00b7} 512",
        "High \u{00b7} 512+" => "Élevé \u{00b7} 512+",
        "Ultra \u{00b7} 1024" => "Ultra \u{00b7} 1024",

        // F1 Lighting
        "Ambient & Crease Lighting" => "Éclairage ambiant et d'occlusion",
        "Indirect light" => "Lumière indirecte",
        "Hotkeys: F6 / F7" => "Raccourcis : F6 / F7",
        "Crease shading" => "Ombrage de contact",
        "Depth contact AO \u{00b7} Hotkey: F8" => "AO de contact \u{00b7} Raccourci : F8",
        "Crease strength" => "Intensité du contact",
        "Indoor Reflections" => "Reflets intérieurs",
        "Reflection stand-in" => "Reflets de substitution",
        "Prevents sky bleed on indoor floors when RT is off" => {
            "Évite les fuites de ciel sur les sols intérieurs sans RT"
        }
        "Restore Launch Lighting (F9)" => "Restaurer l'éclairage initial (F9)",
        "Enable Dev Tab" => "Activer l'onglet Dev",
        "Indirect light stand-in is inactive this run (ray tracing active or VICTORY_AMBIENT unset at launch)." => {
            "L'éclairage indirect de substitution est inactif (ray tracing actif ou VICTORY_AMBIENT non défini au lancement)."
        }
        "17 advanced lighting stand-in parameters (probe settle, ray-miss bounds, glass/water gates, depth collisions) are kept in the opt-in Dev tab." => {
            "17 paramètres avancés d'éclairage de substitution sont disponibles dans l'onglet Dev optionnel."
        }
        "The stand-in for the traced indirect light: the estimate's share, or the constant. 0 leaves the title's own output. F6 / F7 step it." => {
            "Substitution de la lumière indirecte tracée : part de l'estimation ou constante. 0 garde la sortie du jeu. F6 / F7 ajustent."
        }
        "Darken the stand-in's light in corners and creases, from the scene's depth (F8)." => {
            "Assombrit la lumière de substitution dans les coins et plis selon la profondeur de scène (F8)."
        }
        "How dark creases get." => "Intensité d'assombrissement des plis.",
        "Without traced rays reflections show the sky, indoors too. Above 0, what a surface reflects is held near the light the estimate has for the reflected direction (where that way is sky, the title's stays). 0 leaves the title's reflections. Needs the indirect light's estimate." => {
            "Sans rayons tracés, les reflets affichent le ciel même en intérieur. Au-dessus de 0, les reflets suivent l'estimation directionnelle. 0 laisse les reflets du jeu."
        }

        // F1 Overlay & F3 HUD
        "HUD Style" => "Style du HUD",
        "HUD layout" => "Disposition du HUD",
        "HUD Corner" => "Position du HUD",
        "HUD position" => "Position du HUD",
        "HUD Opacity" => "Opacité du HUD",
        "HUD opacity" => "Opacité du HUD",
        "Overlay scale" => "Échelle de l'overlay",
        "Hotkey: F3 \u{00b7} Remembers state across restarts" => {
            "Raccourci : F3 \u{00b7} État mémorisé entre sessions"
        }
        "Frameless, Compact Bar, Telemetry Card, or Compact Badge" => {
            "Sans cadre, Barre compacte, Carte télémétrie ou Badge compact"
        }
        "Frameless" => "Sans cadre",
        "Compact Bar" => "Barre compacte",
        "Telemetry Card" => "Carte télémétrie",
        "Compact Badge" => "Badge compact",
        "Top Left" => "Haut gauche",
        "Top Right" => "Haut droite",
        "Bottom Left" => "Bas gauche",
        "Bottom Right" => "Bas droite",
        "Top-Left" => "Haut-Gauche",
        "Top-Right" => "Haut-Droite",
        "Bottom-Left" => "Bas-Gauche",
        "Bottom-Right" => "Bas-Droite",
        "F3 HUD Metrics" => "Métriques HUD F3",
        "Frame-time graph" => "Graphe frametime",
        "CPU & RAM" => "CPU et RAM",
        "Developer HUD metrics" => "Métriques HUD Dev",
        "Submit ms & Late command lists" => "Submit ms et listes tardives",
        "Interface & Extra Tabs" => "Interface et Onglets",
        "Startup card" => "Carte de démarrage",
        "Cheats tab" => "Onglet Cheats",
        "Adds Cheats tab to F1 drawer" => "Ajoute l'onglet Cheats au menu F1",
        "Developer Mode tab" => "Onglet Mode Dev",
        "Adds Dev telemetry, tools & deep tuning tab" => {
            "Ajoute l'onglet Dev (télémétrie, outils et réglages avancés)"
        }
        "Show F3 Performance HUD" => "Afficher le HUD de performances F3",
        "Toggles the in-game F3 telemetry overlay. Your open or closed choice is saved in overlay.txt and restored on the next launch." => {
            "Affiche ou masque l'overlay télémétrie F3. Votre choix est sauvegardé dans overlay.txt."
        }
        "F3 HUD Layout" => "Disposition du HUD F3",
        "Choose how the F3 performance overlay is drawn: Frameless (shadowed telemetry with no box), Compact Bar, Telemetry Card, or Compact Badge." => {
            "Choisissez le style du HUD F3 : Sans cadre, Barre compacte, Carte télémétrie ou Badge compact."
        }
        "F3 HUD Position" => "Position du HUD F3",
        "Anchors the F3 overlay to any corner of the screen (Horizontal Ticker switches between top-center and bottom-center)." => {
            "Ancre l'overlay F3 dans n'importe quel coin de l'écran (la barre horizontale alterne haut-centre et bas-centre)."
        }
        "Controls background opacity on boxed F3 HUD styles (Ticker, Card, Pill) and text scrim contrast on Frameless." => {
            "Contrôle l'opacité du fond des styles encadrés F3 et le contraste du texte en mode Sans cadre."
        }
        "Scales both the F3 HUD and the F1 drawer (also follows display height). Remembered for future runs." => {
            "Redimensionne le HUD F3 et le menu F1 (suit aussi la hauteur d'écran). Mémorisé."
        }
        "Shows the live frame-time sparkline on the F3 HUD." => {
            "Affiche le graphique de frametime en direct sur le HUD F3."
        }
        "Shows overall CPU load and system memory usage on the F3 HUD." => {
            "Affiche la charge CPU globale et l'utilisation RAM sur le HUD F3."
        }
        "Shows translator timings (Submit ms and Late command lists) on the F3 HUD. Off by default to keep gameplay uncluttered." => {
            "Affiche les temps du traducteur (Submit ms et listes tardives) sur le HUD F3. Désactivé par défaut."
        }
        "Shows the small progress card in the top-right corner while shaders and pipelines load at launch. Remembered for future runs." => {
            "Affiche la petite carte de progression en haut à droite pendant le chargement des shaders au démarrage."
        }
        "Shows the Cheats tab in the F1 drawer (story mode: God Mode, heal, cash, wanted level, vehicle repair, weather, time, vehicle spawn). Off by default." => {
            "Affiche l'onglet Cheats dans le menu F1 (mode histoire : God Mode, soin, argent, indice de recherche, réparation, météo, heure, véhicules). Désactivé par défaut."
        }
        "Shows the Dev tab with full telemetry, translator & pipeline stats, diagnostic dumps, streaming switches, 17 internal lighting sliders, and VICTORY_* launch variables." => {
            "Affiche l'onglet Dev avec télémétrie complète, stats traducteur/pipelines, diagnostics, streaming, 17 curseurs d'éclairage et variables VICTORY_*."
        }
        "Hover any setting for details \u{00b7} Q / E switch tabs" => {
            "Survolez un paramètre pour les détails \u{00b7} Q / E changer d'onglet"
        }

        // Startup Card Static Lines
        "Starting the GPU" => "Démarrage du GPU",
        "Loading the pipeline cache" => "Chargement du cache de pipelines",
        "The game is starting" => "Le jeu démarre",
        "First start or a new translator: shaders and pipelines are being made, this can take a few minutes." => {
            "Premier démarrage ou nouveau traducteur : création des shaders et pipelines, cela peut prendre quelques minutes."
        }
        "Caches warm: shaders and pipelines from earlier runs." => {
            "Caches prêts : shaders et pipelines issus des sessions précédentes."
        }
        "Reading the caches." => "Lecture des caches.",

        // General Controls & Labels
        "Language" => "Langue",
        "INTERFACE" => "INTERFACE",
        "TELEMETRY HUD (F3)" => "HUD DE TÉLÉMÉTRIE (F3)",
        "Show F3 HUD" => "Afficher le HUD F3",
        "F3 Performance HUD" => "HUD de Performances F3",
        "Interface & Language" => "Interface et Langue",
        "LIVE" => "EN DIRECT",
        "NEXT RUN" => "PROCHAIN LANC.",
        "Quit Game" => "Quitter le jeu",
        "Quit game" => "Quitter le jeu",
        "Restart" => "Redémarrer",
        "Restart game" => "Redémarrer le jeu",
        "Close" => "Fermer",
        "Reset" => "Réinitialiser",
        "Apply" => "Appliquer",
        "Performance" => "Performances",
        "Balanced" => "Équilibré",
        "High" => "Élevé",
        "Ultra" => "Ultra",
        "Medium" => "Moyen",
        "Low" => "Bas",
        "Shadows" => "Ombres",
        "Textures" => "Textures",
        "Water" => "Eau",
        "Vignette" => "Vignettage",
        "Depth of field" => "Profondeur de champ (DoF)",
        "Hide cursor" => "Masquer le curseur",
        "Last run" => "Dernière session",
        _ => return None,
    })
}

pub(super) fn dynamic(text: &str) -> Option<String> {
    // Must come BEFORE `strip_prefix("Warm · ")` because status lines combine both!
    if text.contains("F1 menu synced") || text.contains("F1 overlay & F3 telemetry synced") {
        let mut s = text.to_owned();
        s = s.replace("Warm \u{00b7} ", "Prêt \u{00b7} ");
        s = s.replace("F1 menu synced", "Menu F1 synchronisé");
        s = s.replace(
            "F1 overlay & F3 telemetry synced",
            "Overlay F1 et télémétrie F3 synchronisés",
        );
        if s != text {
            return Some(s);
        }
    }
    if let Some(rest) = text.strip_prefix("Warm \u{00b7} ") {
        return Some(format!("Prêt \u{00b7} {rest}"));
    }
    if let Some(rest) = text.strip_prefix("Native (") {
        return Some(format!("Natif ({rest}"));
    }
    if let Some(rest) = text.strip_prefix("Selected GPU: ") {
        let translated_rest = rest.replace(
            " \u{2014} vendor defaults applied.",
            " \u{2014} valeurs par défaut du fabricant appliquées.",
        );
        return Some(format!("GPU sélectionné : {translated_rest}"));
    }
    if let Some(name) = text.strip_prefix("Selected: ") {
        let translated_name = if name == "Default" { "Par défaut" } else { name };
        return Some(format!("Sélectionné : {translated_name}"));
    }
    if text.starts_with("In-game: ") {
        let mut s = text.replacen("In-game: ", "En jeu : ", 1);
        s = s.replace("En jeu : Player", "En jeu : Joueur");
        if let Some(p) = s.strip_suffix(" files") {
            s = format!("{p} fichiers");
        }
        return Some(s);
    }
    if text.starts_with("FSR ") || text.starts_with("DLSS ") {
        let mut s = text.to_owned();
        s = s.replace("Ultra Performance", "Ultra Performances");
        s = s.replace("Performance", "Performances");
        s = s.replace("Balanced", "Équilibré");
        s = s.replace("Quality", "Qualité");
        s = s.replace("Native", "Natif");
        if s != text {
            return Some(s);
        }
    }
    if let Some(num) = text.strip_suffix(" shaders up to date") {
        return Some(format!("{num} shaders à jour"));
    }
    if let Some(rest) = text.strip_prefix("Shaders stale \u{00b7} ")
        && let Some(num) = rest.strip_suffix(" used to warm")
    {
        return Some(format!("Shaders obsolètes \u{00b7} {num} utilisés à préchauffer"));
    }
    if let Some(num) = text.strip_suffix(" to warm") {
        return Some(format!("{num} à préchauffer"));
    }
    if let Some(num) = text.strip_suffix(" total used pipelines recorded") {
        return Some(format!("{num} pipelines utilisés enregistrés"));
    }
    if let Some(num) = text.strip_suffix(" active overrides") {
        return Some(format!("{num} overrides actifs"));
    }
    if let Some(num) = text.strip_suffix(" active override") {
        return Some(format!("{num} override actif"));
    }
    if let Some(num) = text.strip_suffix(" active")
        && num.chars().all(|c| c.is_ascii_digit())
    {
        let plural = num != "1";
        return Some(format!("{num} {}", if plural { "actifs" } else { "actif" }));
    }
    if let Some(val) = text.strip_prefix("default: ") {
        return Some(format!("défaut : {val}"));
    }
    if let Some(rest) = text.strip_prefix("Showing ")
        && let Some(mid) = rest.strip_suffix(" known flags")
        && let Some((a, b)) = mid.split_once(" of ")
    {
        return Some(format!("Affichage de {a} sur {b} flags connus"));
    }
    if let Some(key) = text.strip_prefix("Added launch override: ") {
        return Some(format!("Override ajouté : {key}"));
    }
    if text.starts_with("STEP ") {
        let s = text
            .replacen("STEP ", "ÉTAPE ", 1)
            .replace("TRANSLATING SHADERS", "TRADUCTION DES SHADERS")
            .replace("WARMING USED PIPELINES", "PRÉCHAUFFAGE DES PIPELINES UTILISÉS")
            .replace("WARMING ALL PIPELINES", "PRÉCHAUFFAGE DE TOUS LES PIPELINES")
            .replace("WARMING PIPELINES", "PRÉCHAUFFAGE DES PIPELINES");
        return Some(s);
    }
    if text.contains(" shaders cached  \u{00b7}  ") && text.contains(" files  \u{00b7}  ") {
        let s = text
            .replace(" shaders cached  \u{00b7}  ", " shaders en cache  \u{00b7}  ")
            .replace(" files  \u{00b7}  ", " fichiers  \u{00b7}  ");
        return Some(s);
    }
    if text.contains(" cached, ") && text.contains(" compiled  \u{00b7}  ") {
        let s = text
            .replace(" cached, ", " en cache, ")
            .replace(" compiled  \u{00b7}  ", " compilés  \u{00b7}  ");
        return Some(s);
    }
    if let Some(prefix) = text.strip_suffix(" warm")
        && prefix.contains('/')
    {
        return Some(format!("{prefix} préchauffés"));
    }
    if let Some(name) = text.strip_prefix("SAVE: ") {
        let translated_name = if name == "DEFAULT" { "DÉFAUT" } else { name };
        return Some(format!("SAUV. : {translated_name}"));
    }
    if let Some(prefix) = text.strip_suffix(" files")
        && prefix.contains('\u{00b7}')
    {
        return Some(format!("{prefix} fichiers"));
    }
    if text.starts_with("Active ") && text.contains("RAM ") && text.contains("Free ") {
        let s = text
            .replacen("Active ", "Actif ", 1)
            .replace("Free ", "Libre ")
            .replace(" on ", " sur ");
        return Some(s);
    }
    if text.contains(" thin \u{00b7} ") && text.ends_with(" wide)") {
        for (en, fr) in [
            ("Auto (", "Auto ("),
            ("Low (", "Bas ("),
            ("Medium (", "Moyen ("),
            ("High (", "Élevé ("),
            ("Max (", "Max ("),
        ] {
            if let Some(rest) = text.strip_prefix(en) {
                return Some(format!("{fr}{rest}"));
            }
        }
    }
    if let Some(rest) = text.strip_prefix("Active: ") {
        return Some(format!("Actif : {rest}"));
    }
    if text.ends_with(" \u{00b7} F1/ESC close \u{00b7} Q/E tabs") {
        let s = text
            .replace("FPS cap", "FPS max")
            .replace("Game Default", "Défaut du jeu")
            .replace("Uncapped", "Illimité")
            .replace("F1/ESC close \u{00b7} Q/E tabs", "F1/ESC fermer \u{00b7} Q/E onglets");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Apply (") {
        return Some(format!("Appliquer ({rest}"));
    }
    if text.contains(" knobs \u{00b7} ") {
        let s = text
            .replace(" knobs \u{00b7} last sync ", " options \u{00b7} dernière synchro il y a ")
            .replace(" knobs \u{00b7} sync active", " options \u{00b7} synchro active")
            .replace(" knobs \u{00b7} ", " options \u{00b7} il y a ")
            .replace("s ago", "s");
        return Some(s);
    }
    if text.contains(" Current: ") || text.contains(" Pending: ") {
        let mut s = text.to_owned();
        let pairs: &[(&str, &str)] = &[
            (
                "Sunlight shadow cascade resolution (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Lowering saves significant GPU shadow time.",
                "Résolution des cascades d'ombres solaires (0 : 1536 px, 1 : 1280 px, 2 : 2048 px, 3 : 4096 px). Réduire économise beaucoup de temps GPU.",
            ),
            (
                "Shadow map tile resolution for headlights, streetlamps, and indoor lights (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
                "Résolution des ombres pour phares, lampadaires et lumières intérieures (0 : 384 px, 1\u{2013}2 : 512 px, 3 : 1024 px).",
            ),
            (
                "Bounce-lighting fidelity across interiors and streets. High GPU cost in dense urban scenes.",
                "Fidélité de l'éclairage indirect en intérieur et dans les rues. Coût GPU élevé en zone urbaine dense.",
            ),
            (
                "Ambient sky and bounce fill quality across world geometry.",
                "Qualité de l'éclairage ambiant du ciel et du remplissage sur la géométrie du monde.",
            ),
            (
                "Reflection resolution and update fidelity on glass, water, and vehicles.",
                "Résolution et fidélité de mise à jour des reflets sur le verre, l'eau et les véhicules.",
            ),
            (
                "Built-in Temporal Anti-Aliasing and subpixel jitter. When DLSS or FSR is active, the upscaler handles temporal anti-aliasing.",
                "Anticrénelage temporel intégré. Lorsque DLSS ou FSR est actif, l'upscaler gère le TAA.",
            ),
            (
                "Streaming mip bias and surface detail resolution. Directly impacts VRAM usage.",
                "Biais de mip de streaming et résolution des détails de surface. Impacte directement la VRAM.",
            ),
            (
                "Volumetric fog, clouds, and atmospheric light shafts.",
                "Brouillard volumétrique, nuages et rayons de lumière atmosphériques.",
            ),
            (
                "Near-field foliage density, branches, and leaf geometry detail.",
                "Densité du feuillage proche, branches et détail géométrique des feuilles.",
            ),
            (
                "Distant tree and foliage billboard quality.",
                "Qualité des arbres et du feuillage à distance.",
            ),
            (
                "Ocean and water surface shading detail.",
                "Détail d'ombrage de l'océan et des surfaces d'eau.",
            ),
            (
                "Adjusts this in-game graphics tier. Stage changes, then click Apply in the footer to rebuild live.",
                "Ajuste ce niveau graphique en jeu. Préparez vos choix puis cliquez sur Appliquer en bas.",
            ),
        ];
        for &(en, fr) in pairs {
            if s.contains(en) {
                s = s.replace(en, fr);
                break;
            }
        }
        s = s.replace(" Current: ", " Actuel : ");
        s = s.replace(" Pending: ", " En attente : ");
        s = s.replace(" (live: ", " (actuel : ");
        s = s.replace("Level ", "Niveau ");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Compiling pipelines: ")
        && let Some(n) = rest.strip_suffix(" left")
    {
        return Some(format!("Compilation des pipelines : {n} restants"));
    }
    if text.starts_with("Preparing shaders: ") {
        let s = text
            .replacen("Preparing shaders: ", "Préparation des shaders : ", 1)
            .replace(" ready (", " prêts (")
            .replace(" translated)", " traduits)")
            .replace(" of ", " sur ");
        return Some(s);
    }
    if text.starts_with("The game is loading its data: ") {
        let s = text
            .replacen("The game is loading its data: ", "Chargement des données du jeu : ", 1)
            .replace(" MB read,", " Mo lus,");
        return Some(s);
    }
    if text.starts_with("shaders ") && text.contains(" ready \u{00b7} data ") {
        let s = text
            .replace(" ready \u{00b7} data ", " prêts \u{00b7} données ")
            .replace(" GB read", " Go lus");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Card full: ")
        && let Some(gb) = rest.strip_suffix(" went to the RAM")
    {
        return Some(format!("VRAM pleine : {gb} transférés en RAM"));
    }
    if let Some(rest) = text.strip_prefix("Other programs: ")
        && let Some(pct) = rest.strip_suffix(" of the processor")
    {
        return Some(format!("Autres programmes : {pct} du processeur"));
    }
    None
}
