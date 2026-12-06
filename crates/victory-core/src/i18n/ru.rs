//! Russian (`ru`) translation catalog for Launcher and F1/F3 overlays.

pub(super) fn lookup(text: &str) -> Option<&'static str> {
    Some(match text {
        // Navigation & Top Bar
        "PLAY" => "ИГРАТЬ",
        "SETTINGS" => "НАСТРОЙКИ",
        "PROFILES" => "ПРОФИЛИ",
        "CONFIGURATION" => "КОНФИГУРАЦИЯ",
        "Display & Output" => "Экран и Вывод",
        "DISPLAY & OUTPUT" => "ЭКРАН И ВЫВОД",
        "Upscaling & Quality" => "Апскейлинг и Качество",
        "UPSCALING & QUALITY" => "АПСКЕЙЛИНГ И КАЧЕСТВО",
        "Engine & Memory" => "Движок и Память",
        "ENGINE & MEMORY" => "ДВИЖОК И ПАМЯТЬ",
        "Game & Cache" => "Игра и Кэш",
        "GAME & CACHE" => "ИГРА И КЭШ",
        "Gameplay & Startup" => "Игра и Запуск",
        "GAMEPLAY & STARTUP" => "ИГРА И ЗАПУСК",
        "Engine & Cache" => "Движок и Кэш",
        "ENGINE & CACHE" => "ДВИЖОК И КЭШ",
        "Launch Overrides" => "Параметры запуска",
        "LAUNCH OVERRIDES" => "ПАРАМЕТРЫ ЗАПУСКА",
        "Languages" => "Языки",
        "LANGUAGES" => "ЯЗЫКИ",

        // Play Hub & Bottom Dock
        "LAUNCH" => "ЗАПУСТИТЬ",
        "Quit" => "Выход",
        "LOCATE GAME" => "УКАЗАТЬ ИГРУ",
        "WARM FIRST" => "ПРОГРЕТЬ КЭШ",
        "CANCEL" => "ОТМЕНА",
        "STARTING..." => "ЗАПУСК...",
        "RUNNING" => "ЗАПУЩЕНО",
        "READY TO LAUNCH" => "ГОТОВО К ЗАПУСКУ",
        "WORKING" => "ВЫПОЛНЯЕТСЯ",
        "GAME EXECUTABLE MISSING" => "НЕ НАЙДЕН ФАЙЛ ИГРЫ",
        "CACHE NEEDS WARM" => "ТРЕБУЕТСЯ ПРОГРЕВ КЭША",
        "PAGEFILE ATTENTION" => "ПРОВЕРЬТЕ ФАЙЛ ПОДКАЧКИ",
        "Checking cache..." => "Проверка кэша...",
        "Done." => "Готово.",
        "Ready." => "Готово.",
        "Select game_scarlett_master.exe to enable launching." => {
            "Выберите game_scarlett_master.exe для запуска."
        }
        "No overrides active" => "Нет активных параметров",
        "SAVE PROFILE" => "ПРОФИЛЬ СОХРАНЕНИЙ",
        "Manage \u{203a}" => "Управлять \u{203a}",
        "DISPLAY & UPSCALING" => "ЭКРАН И АПСКЕЙЛИНГ",
        "Configure \u{203a}" => "Настроить \u{203a}",
        "SHADER & CACHE" => "ШЕЙДЕРЫ И КЭШ",
        "Inspect \u{203a}" => "Открыть \u{203a}",
        "Browse \u{203a}" => "Обзор \u{203a}",
        "TARGET" => "ЦЕЛЬ",
        "Empty save" => "Пустое сохранение",
        "Default (Player)" => "По умолчанию (Игрок)",
        "Fast Renderer" => "Быстрый рендер",
        "Safe Mode" => "Безопасный режим",
        "Borderless \u{00b7} F1" => "Без рамок \u{00b7} F1",
        "Windowed \u{00b7} F1" => "В окне \u{00b7} F1",
        "OFF" => "ВЫКЛ.",
        "ON" => "ВКЛ.",
        "Rebuild needed" => "Требуется пересборка",
        "Renderer settings changed since last build" => {
            "Настройки рендера изменились с последней сборки"
        }
        "NVIDIA GPU SUPPORT IS WIP  \u{00b7}  AUTO-COMPATIBILITY ACTIVE" => {
            "ПОДДЕРЖКА NVIDIA GPU В РАЗРАБОТКЕ  \u{00b7}  АВТОСОВМЕСТИМОСТЬ АКТИВНА"
        }
        "XBOX SERIES X  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY" => {
            "XBOX SERIES X  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  ОВЕРЛЕЙ F1 И ТЕЛЕМЕТРИЯ F3"
        }
        "XBOX SERIES S  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  F1 OVERLAY & F3 TELEMETRY" => {
            "XBOX SERIES S  \u{00b7}  DIRECT3D 12 RUNTIME  \u{00b7}  ОВЕРЛЕЙ F1 И ТЕЛЕМЕТРИЯ F3"
        }

        // Settings Subtitles & Tooltips (Hub & Sidebar)
        "Game executable, startup, input & button prompts" => {
            "Файл игры, запуск, управление и иконки кнопок"
        }
        "Renderer presets, worker threads, shader cache & pagefile" => {
            "Профили рендера, рабочие потоки, кэш шейдеров и подкачка"
        }
        "Advanced VICTORY_* environment variables" => {
            "Расширенные переменные окружения VICTORY_*"
        }
        "Presentation resolution, Hor+ ultrawide patch & frame pacing" => {
            "Разрешение вывода, патч Hor+ ultrawide и лимит FPS"
        }
        "PC upscaler, frame generation, ray tracing & visual presets" => {
            "ПК-апскейлер, генерация кадров, трассировка лучей и профили"
        }
        "NVIDIA DLSS / AMD FSR, frame generation, ray tracing & PC High" => {
            "NVIDIA DLSS / AMD FSR, генерация кадров, Ray Tracing и PC High"
        }
        "Renderer presets, worker threads, pagefile health & overrides" => {
            "Профили рендера, потоки, файл подкачки и параметры"
        }
        "Hero launch hub with quick profile switch, display summary, and launch controls." => {
            "Главный экран запуска с быстрым выбором профиля, сводкой экрана и кнопкой старта."
        }
        "Display, upscaling, engine tuning, shader cache, and diagnostics." => {
            "Экран, апскейлинг, настройка движка, кэш шейдеров и диагностика."
        }
        "Manage isolated save-game profiles for separate playthroughs or testing." => {
            "Управление изолированными профилями сохранений для разных прохождений или тестов."
        }
        "Detected GPU (NVIDIA mode is set automatically; click to switch on multi-GPU PCs). NVIDIA support is work in progress and may have bugs." => {
            "Обнаруженный GPU (режим NVIDIA включается автоматически; нажмите для переключения при нескольких GPU). Поддержка NVIDIA в разработке и может содержать ошибки."
        }
        "Minimize launcher." => "Свернуть лаунчер.",
        "Save settings and close launcher." => "Сохранить настройки и закрыть лаунчер.",
        "Click to open the Save Profiles manager." => "Нажмите, чтобы открыть менеджер профилей сохранений.",
        "Switch active save profile right from Play (also switchable in-game via Account Picker Y)." => {
            "Переключить активный профиль прямо из вкладки Играть (также доступно в игре через Y)."
        }
        "Click to configure resolution, ultrawide, upscaling, frame generation, and frame cap." => {
            "Нажмите для настройки разрешения, ultrawide, апскейлинга, генерации кадров и лимита FPS."
        }
        "Click to inspect shader cache, game executable, or pagefile setup." => {
            "Нажмите для проверки кэша шейдеров, файла игры или файла подкачки."
        }
        "Click to inspect Game & Cache or fix any pending setup alerts." => {
            "Нажмите, чтобы открыть Игра и Кэш или устранить предупреждения настройки."
        }
        "Click to open Game & Cache or locate the game executable." => {
            "Нажмите, чтобы открыть Игра и Кэш или указать файл игры."
        }
        "Starts the game once warm; when showing WARM FIRST, click to translate shaders and warm used pipelines." => {
            "Запускает игру после прогрева; если показано ПРОГРЕТЬ КЭШ, нажмите для перевода шейдеров и прогрева пайплайнов."
        }
        "Output resolution, Hor+ ultrawide patch, frame cap, fullscreen, and console target." => {
            "Разрешение вывода, патч Hor+ ultrawide, лимит FPS, полный экран и целевая консоль."
        }
        "NVIDIA DLSS / AMD FSR tier, upscaler engine, frame generation, ray tracing, and PC High preset." => {
            "Качество NVIDIA DLSS / AMD FSR, движок апскейлинга, генерация кадров, трассировка лучей и профиль PC High."
        }
        "Fast/Safe presets, worker threads, in-place memory, logs, pagefile, and overrides." => {
            "Быстрый/Безопасный профили, рабочие потоки, память in-place, логи, подкачка и параметры."
        }
        "Game executable location, startup options, shader translation, and pipeline warming." => {
            "Путь к файлу игры, параметры запуска, перевод шейдеров и прогрев пайплайнов."
        }

        // Display & Output
        "Output resolution" => "Разрешение вывода",
        "OUTPUT RESOLUTION" => "РАЗРЕШЕНИЕ ВЫВОДА",
        "Ultrawide Hor+ patch" => "Патч Ultrawide Hor+",
        "ULTRAWIDE HOR+ PATCH" => "ПАТЧ ULTRAWIDE HOR+",
        "Frame cap" => "Лимит FPS",
        "FRAME CAP" => "ЛИМИТ FPS",
        "Borderless fullscreen" => "Полный экран без рамок",
        "BORDERLESS FULLSCREEN" => "ПОЛНЫЙ ЭКРАН БЕЗ РАМОК",
        "Console target" => "Целевая консоль",
        "CONSOLE TARGET" => "ЦЕЛЕВАЯ КОНСОЛЬ",
        "Native / Dynamic" => "Нативное / Динамич.",
        "ACTIVE OUTPUT SUMMARY" => "ТЕКУЩИЙ ВЫВОД",
        "OUTPUT" => "ВЫВОД",
        "RENDER" => "РЕНДЕР",
        "ASPECT" => "ФОРМАТ",
        "SHORTCUT" => "КЛАВИШИ",
        "Q/E tabs \u{00b7} Esc Home" => "Q/E вкладки \u{00b7} Esc Назад",
        "SYNC" => "СИНХР.",
        "Shared with F1 menu" => "Синхронизировано с меню F1",
        "ACTIVE" => "АКТИВНО",
        "16:9 Standard" => "16:9 Стандарт",
        "HOR+ PATCH" => "ПАТЧ HOR+",
        "16:9 stock" => "16:9 штатный",
        "RENDER TARGET" => "ЦЕЛЬ РЕНДЕРА",
        "Upscaler input" => "Вход апскейлера",
        "SHADER CACHE" => "КЭШ ШЕЙДЕРОВ",
        "No rebuild" => "Без пересборки",
        "Resolution safe" => "Безопасно для разрешения",
        "IN-GAME F1 OVERLAY SYNC" => "СИНХРОНИЗАЦИЯ С ОВЕРЛЕЕМ F1",
        "Upscaler tier, FSR 3.1 / FSR 4 version, frame generation, and frame cap stay synced live with the in-game F1 drawer." => {
            "Качество апскейлера, версия FSR 3.1 / FSR 4, генерация кадров и лимит FPS синхронизируются с меню F1 в реальном времени."
        }
        "Presentation resolution \u{2014} non-16:9 automatically enables Hor+ ultrawide." => {
            "Разрешение вывода \u{2014} форматы, отличные от 16:9, автоматически включают патч Hor+ ultrawide."
        }
        "True Hor+ camera perspective for 16:10, 21:9, and 32:9 monitors without stretch." => {
            "Честная перспектива Hor+ для мониторов 16:10, 21:9 и 32:9 без растяжения."
        }
        "Target framerate cap; synced live with the in-game F1 overlay." => {
            "Целевой лимит FPS; синхронизируется с меню F1 в реальном времени."
        }
        "Borderless fullscreen window matching your desktop display." => {
            "Окно без рамок на весь экран по размеру рабочего стола."
        }
        "Emulated console profile (internal resolution targets and memory tier)." => {
            "Профиль эмулируемой консоли (внутреннее разрешение и профиль памяти)."
        }
        "Game presentation resolution (default 4K, native monitor, 16:9, 16:10, 21:9, or 32:9). Non-16:9 modes automatically enable the Hor+ ultrawide patch." => {
            "Разрешение вывода игры (по умолчанию 4K, нативное монитора, 16:9, 16:10, 21:9 или 32:9). Форматы не 16:9 автоматически включают патч Hor+."
        }
        "Removes the console 16:9 aspect-ratio snap so the camera renders true Hor+ perspective for 16:10, 21:9, and 32:9 displays without stretching." => {
            "Убирает привязку консоли к 16:9, обеспечивая честную перспективу Hor+ на экранах 16:10, 21:9 и 32:9 без растяжения."
        }
        "The game's frame rate limit. Synced live with the in-game F1 overlay." => {
            "Ограничение частоты кадров игры. Синхронизируется с меню F1 в реальном времени."
        }
        "Fills the monitor without a window frame." => "Заполняет весь монитор без рамки окна.",
        "The console the game believes it runs on (picks internal resolution and memory profile)." => {
            "Консоль, которую видит игра (определяет внутреннее разрешение и профиль памяти)."
        }

        // Upscaling & Quality
        "Upscaler tier" => "Качество апскейлинга",
        "UPSCALER TIER" => "КАЧЕСТВО АПСКЕЙЛИНГА",
        "Upscaler engine" => "Движок апскейлинга",
        "UPSCALER ENGINE" => "ДВИЖОК АПСКЕЙЛИНГА",
        "Frame generation" => "Генерация кадров (FG)",
        "FRAME GENERATION" => "ГЕНЕРАЦИЯ КАДРОВ",
        "Generated by" => "Генератор",
        "GENERATED BY" => "ГЕНЕРАТОР",
        "Ray-traced lighting" => "Освещение Ray Tracing",
        "RAY-TRACED LIGHTING" => "ОСВЕЩЕНИЕ RAY TRACING",
        "PC High quality preset" => "Профиль качества PC High",
        "PC HIGH QUALITY PRESET" => "ПРОФИЛЬ КАЧЕСТВА PC HIGH",
        "Game's own upscaler" => "Встроенный апскейлер",
        "Quality (1440p to 4K)" => "Качество (1440p в 4K)",
        "Balanced (1270p to 4K)" => "Баланс (1270p в 4K)",
        "Performance (1080p to 4K)" => "Производительность (1080p в 4K)",
        "Ultra Performance (720p to 4K)" => "Ультра произв. (720p в 4K)",
        "Native (100% Native AA)" => "Нативное (100% Native AA)",
        "Native (Monitor)" => "Нативное (Монитор)",
        "3840\u{00d7}2160 (4K \u{00b7} Default)" => "3840\u{00d7}2160 (4K \u{00b7} Стандарт)",
        "PC upscaling render tier (NVIDIA DLSS or AMD FSR) in place of the game's." => {
            "Уровень ПК-апскейлинга (NVIDIA DLSS или AMD FSR) вместо встроенного."
        }
        "Active upscaling backend (NVIDIA DLSS via Streamline, AMD FSR 4, or FSR 3.1)." => {
            "Активный движок апскейлинга (NVIDIA DLSS через Streamline, AMD FSR 4 или FSR 3.1)."
        }
        "Interpolates generated frames between real frames (requires a PC upscaler)." => {
            "Добавляет сгенерированные кадры между реальными (требуется ПК-апскейлер)."
        }
        "Selects DLSS Frame Generation (2x/3x/4x + Reflex) or AMD FSR Frame Gen." => {
            "Выбирает DLSS Frame Generation (2x/3x/4x + Reflex) или AMD FSR Frame Gen."
        }
        "Enables the title's ray-traced indirect illumination (~30% heavier GPU load)." => {
            "Включает непрямое освещение с трассировкой лучей (~на 30% выше нагрузка на GPU)."
        }
        "Tuned PC High quality tiers, small-object cull 1.35, and 0.85 LOD scale." => {
            "Настроенный профиль PC High: отсечение мелких объектов 1.35 и масштаб LOD 0.85."
        }
        "PC upscaler in place of the game's own (NVIDIA DLSS or AMD FSR). Lower tiers reduce GPU load." => {
            "ПК-апскейлер вместо встроенного (NVIDIA DLSS или AMD FSR). Более низкие уровни снижают нагрузку на GPU."
        }
        "NVIDIA DLSS (RTX GPUs via Streamline), AMD FSR 4 where supported, or AMD FSR 3.1. FSR versions can also switch in game (F1)." => {
            "NVIDIA DLSS (RTX через Streamline), AMD FSR 4 при поддержке или AMD FSR 3.1. Версию FSR можно менять в игре (F1)."
        }
        "Generated frames between real frames (NVIDIA DLSS FG + Reflex, or AMD FSR FG). Requires a PC upscaler." => {
            "Генерация кадров между реальными (NVIDIA DLSS FG + Reflex или AMD FSR FG). Требуется ПК-апскейлер."
        }
        "NVIDIA DLSS Frame Generation (2x on RTX 40+, 3x/4x Multi Frame Gen on RTX 50+ with Reflex), or AMD FSR 4 / FSR 3.1." => {
            "NVIDIA DLSS Frame Generation (2x на RTX 40+, 3x/4x Multi Frame Gen на RTX 50+ с Reflex) или AMD FSR 4 / FSR 3.1."
        }
        "The game's own ray-traced indirect light: better lit interiors, about a third slower." => {
            "Встроенное непрямое освещение с трассировкой лучей: лучше интерьеры, примерно на треть медленнее."
        }
        "Applies tuned PC High quality levels (shadows, volumetrics, water, decals), small-object cull 1.35, and LOD scale 0.85 for higher native FPS." => {
            "Применяет профиль PC High (тени, объёмный свет, вода, декали), отсечение мелких объектов 1.35 и LOD 0.85 для более высокого FPS."
        }

        // Gameplay & Startup
        "Game executable, boot behavior, controller prompts & run logging" => {
            "Файл игры, параметры запуска, иконки кнопок и запись логов"
        }
        "Game executable, intro skip, button prompts, phone web apps, auto-warm, logs, and updates." => {
            "Файл игры, пропуск интро, иконки кнопок, веб-приложения в телефоне, авто-прогрев, логи и обновления."
        }
        "GAME EXECUTABLE & STARTUP" => "ФАЙЛ ИГРЫ И ЗАПУСК",
        "BINARY VERIFIED" => "ФАЙЛ ПРОВЕРЕН",
        "Game executable" => "Файл игры (EXE)",
        "VERIFIED" => "ПРОВЕРЕНО",
        "NOT SELECTED" => "НЕ ВЫБРАНО",
        "BROWSE" => "ОБЗОР",
        "Keyboard & mouse controls" => "Клавиатура и мышь",
        "KEYBOARD & MOUSE CONTROLS" => "КЛАВИАТУРА И МЫШЬ",
        "Full PC KB+M: direct 1:1 raw mouse camera, W/S driving & free vehicle camera (F2/` locks mouse)." => {
            "Полная поддержка ПК КиМ: камера 1:1 raw, газ/тормоз W/S и свободная камера в авто (F2/` захват мыши)."
        }
        "Enables full PC keyboard & mouse support: GTA V PC bindings (F2 or ` locks mouse look), unaccelerated Raw Input, direct 1:1 mouse camera, W/S keyboard driving, and free vehicle camera (auto hold)." => {
            "Включает полную поддержку клавиатуры и мыши как в GTA V на ПК (F2 или ` захват мыши), Raw Input без ускорения, прямую камеру 1:1, управление транспортом W/S и свободную камеру в авто."
        }
        "Button prompts" => "Иконки кнопок",
        "BUTTON PROMPTS" => "ИКОНКИ КНОПОК",
        "Xbox (Default)" => "Xbox (По умолч.)",
        "Xbox stock icons (default)" => "Стандартные иконки Xbox (по умолч.)",
        "Keyboard" => "Клавиатура",
        "In-game HUD button glyphs (Xbox default, PlayStation, or Keyboard)." => {
            "Иконки кнопок в интерфейсе игры (Xbox по умолч., PlayStation или Клавиатура)."
        }
        "Replaces the game's Xbox controller button icons with PlayStation symbols or keyboard key caps (VICTORY_PROMPTS)." => {
            "Заменяет иконки кнопок Xbox на символы PlayStation или клавиши клавиатуры (VICTORY_PROMPTS)."
        }
        "Skip starting intro" => "Пропустить вступительное видео",
        "SKIP STARTING INTRO" => "ПРОПУСТИТЬ ВСТУПИТЕЛЬНОЕ ВИДЕО",
        "Skips only the 4K startup intro movie." => "Пропускает только стартовое 4K-интро.",
        "Skips the 4K startup splash movie while leaving all in-game cutscenes untouched." => {
            "Пропускает стартовую 4K-заставку, не затрагивая внутриигровые кат-сцены."
        }
        "Skips only the game's 4K startup intro movie. In-game cutscenes, TVs, phone calls, and menu backgrounds still play normally." => {
            "Пропускает только стартовый 4K-ролик. Кат-сцены, ТВ, звонки и фоны меню работают как обычно."
        }
        "Phone web apps" => "Веб-приложения в телефоне",
        "PHONE WEB APPS" => "ВЕБ-ПРИЛОЖЕНИЯ В ТЕЛЕФОНЕ",
        "Adds live WebView2 YouTube & DuckDuckGo apps to the in-game 3D phone." => {
            "Добавляет рабочие приложения WebView2 YouTube и DuckDuckGo в игровой 3D-телефон."
        }
        "Adds live YouTube & DuckDuckGo apps (via Edge WebView2) to the in-game 3D phone home screen (VICTORY_PHONE_YOUTUBE=1). Off by default." => {
            "Добавляет приложения YouTube и DuckDuckGo (через Edge WebView2) на экран 3D-телефона в игре (VICTORY_PHONE_YOUTUBE=1). Выкл. по умолчанию."
        }
        "Auto-warm before playing" => "Авто-прогрев перед запуском",
        "AUTO-WARM BEFORE PLAYING" => "АВТО-ПРОГРЕВ ПЕРЕД ЗАПУСКОМ",
        "Translates shaders & warms pipelines before launch." => {
            "Переводит шейдеры и прогревает пайплайны перед запуском."
        }
        "Automatically translates stale shaders and warms used pipelines on launch." => {
            "Автоматически переводит устаревшие шейдеры и прогревает используемые пайплайны при запуске."
        }
        "Automatically translates shaders and warms used pipelines before each launch. Quick when already up to date." => {
            "Автоматически переводит шейдеры и прогревает используемые пайплайны перед запуском. Быстро, если всё актуально."
        }
        "Write run logs" => "Записывать логи запуска",
        "WRITE RUN LOGS" => "ЗАПИСЫВАТЬ ЛОГИ ЗАПУСКА",
        "OPEN FOLDER" => "ОТКРЫТЬ ПАПКУ",
        "OPEN LOGS FOLDER" => "ОТКРЫТЬ ПАПКУ ЛОГОВ",
        "Saves a per-run diagnostic log in %LOCALAPPDATA%\\revictory\\logs." => {
            "Сохраняет диагностический лог каждого запуска в %LOCALAPPDATA%\\revictory\\logs."
        }
        "Saves a log of each run in %LOCALAPPDATA%\\revictory\\logs." => {
            "Сохраняет лог каждого запуска в %LOCALAPPDATA%\\revictory\\logs."
        }
        "Opens the folder where run logs and launcher output are kept." => {
            "Открывает папку с логами запусков и вывода лаунчера."
        }
        "Cheats tab (F1)" => "Вкладка Cheats (F1)",
        "CHEATS TAB (F1)" => "ВКЛАДКА CHEATS (F1)",
        "Shows the Cheats trainer tab in the F1 menu." => {
            "Показывает вкладку Cheats (трейнер) в меню F1."
        }
        "Shows the Cheats trainer tab in the F1 menu (OFF by default)." => {
            "Показывает вкладку Cheats (трейнер) в меню F1 (выкл. по умолчанию)."
        }
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0)." => {
            "Показывает или скрывает вкладку Cheats в игровом меню F1 (VICTORY_CHEATS=1/0)."
        }
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0). Off by default." => {
            "Показывает или скрывает вкладку Cheats в игровом меню F1 (VICTORY_CHEATS=1/0). Выкл. по умолчанию."
        }
        "Ultimate Edition" => "Версия Ultimate",
        "ULTIMATE EDITION" => "ВЕРСИЯ ULTIMATE",
        "Unlocks Ultimate Edition Upgrade content offline (VICTORY_OWNED=9PN4LLBR8RCH)." => {
            "Открывает контент версии Ultimate оффлайн (VICTORY_OWNED=9PN4LLBR8RCH)."
        }
        "Unlocks Ultimate Edition Upgrade content offline via xstore durable licence (VICTORY_OWNED=9PN4LLBR8RCH)." => {
            "Открывает контент версии Ultimate оффлайн через лицензию xstore (VICTORY_OWNED=9PN4LLBR8RCH)."
        }
        "CHECK FOR UPDATES" => "ПРОВЕРИТЬ ОБНОВЛЕНИЯ",
        "Check GitHub Releases for newer runtime or launcher builds." => {
            "Проверяет GitHub Releases на наличие более новых сборок."
        }
        "Asks GitHub for the newest release and opens its page when there is one newer than this build." => {
            "Проверяет последний релиз на GitHub и открывает страницу, если доступна более новая сборка."
        }
        "Locate game_scarlett_master.exe. Detected automatically when victory.exe is placed in the game's folder." => {
            "Укажите game_scarlett_master.exe. Определяется автоматически, если victory.exe лежит в папке с игрой."
        }

        // Engine & Cache
        "Renderer profile, worker threads, pagefile health & shader caches" => {
            "Профиль рендера, рабочие потоки, файл подкачки и кэш шейдеров"
        }
        "Renderer presets, worker threads, in-place memory, pagefile health, and shader/pipeline caches." => {
            "Профили рендера, рабочие потоки, память in-place, файл подкачки и кэш шейдеров/пайплайнов."
        }
        "RENDERER & ENGINE" => "РЕНДЕРЕР И ДВИЖОК",
        "DIAGNOSTICS & OVERRIDES" => "ДИАГНОСТИКА И ПАРАМЕТРЫ",
        "Renderer profile" => "Профиль рендера",
        "FAST (REC.)" => "БЫСТРЫЙ (РЕК.)",
        "SAFE MODE" => "БЕЗОПАСНЫЙ",
        "DEFAULTS" => "СБРОС",
        "FLAGS" => "ФЛАГИ",
        "Individual renderer flags" => "Отдельные флаги рендера",
        "INDIVIDUAL RENDERER FLAGS" => "ОТДЕЛЬНЫЕ ФЛАГИ РЕНДЕРА",
        "Fast renderer" => "Быстрый рендер",
        "Larger streaming limits" => "Увеличенные лимиты стриминга",
        "Software page table" => "Программная таблица страниц",
        "Extra GPU optimizations" => "Доп. оптимизации GPU",
        "Worker threads" => "Рабочие потоки",
        "WORKER THREADS" => "РАБОЧИЕ ПОТОКИ",
        "In-place memory" => "Память in-place",
        "IN-PLACE MEMORY" => "ПАМЯТЬ IN-PLACE",
        "NVIDIA COMPATIBILITY MODE" => "РЕЖИМ СОВМЕСТИМОСТИ NVIDIA",
        "Enabled automatically on NVIDIA GPUs. NVIDIA support is still work in progress and may have visual or stability bugs." => {
            "Включается автоматически на GPU NVIDIA. Поддержка NVIDIA в разработке и возможны визуальные или стабильностные ошибки."
        }
        "Off" => "Выкл.",
        "Windows (1)" => "Окна (1)",
        "Windows + Buffers (2)" => "Окна + Буферы (2)",
        "Windows pagefile" => "Файл подкачки Windows",
        "WINDOWS PAGEFILE" => "ФАЙЛ ПОДКАЧКИ WINDOWS",
        "PAGEFILE SETUP" => "НАСТРОИТЬ ПОДКАЧКУ",
        "Pagefile OK (32 GB+)" => "Подкачка в норме (32 ГБ+)",
        "RAM almost full: Windows uses the disk" => "RAM почти заполнена: Windows использует диск",
        "Restart Windows for pagefile" => "Перезагрузите Windows для файла подкачки",
        "Fast renderer, streaming limits, software page table & GPU optimizations." => {
            "Быстрый рендер, лимиты стриминга, программная таблица страниц и оптимизации GPU."
        }
        "Parallel command-list translation thread budget scaled to your CPU." => {
            "Число потоков параллельной трансляции списков команд под ваш CPU."
        }
        "Direct virtual memory window mapping for reduced CPU copy overhead." => {
            "Прямое отображение окон виртуальной памяти для снижения копирования на CPU."
        }
        "Enables the recommended fast renderer, expanded streaming limits, software page table, and GPU optimizations." => {
            "Включает рекомендуемый быстрый рендер, расширенные лимиты стриминга, программную таблицу страниц и оптимизации GPU."
        }
        "Turns newer optimizations off: the first preset to try if something goes wrong." => {
            "Отключает новые оптимизации: первый профиль для проверки при возникновении проблем."
        }
        "Restores all settings recommended for your detected GPU while keeping your game path and save profile." => {
            "Сбрасывает настройки на рекомендуемые для вашего GPU, сохраняя путь к игре и профиль сохранений."
        }
        "Command-list translator (thin) and host-copy refresh (wide) threads. Auto scales to your CPU core count." => {
            "Потоки транслятора списков команд (thin) и обновления копий (wide). Авто подстраивается под число ядер CPU."
        }
        "Exposes title RAM directly to the GPU (ID3D12Device13) instead of shadow-copying it. Pins up to 4 GiB of RAM up front; no shader rebuild needed." => {
            "Открывает RAM игры напрямую для GPU (ID3D12Device13) без теневого копирования. Резервирует до 4 GiB RAM; пересборка шейдеров не нужна."
        }
        "Show or hide individual renderer switches (Fast renderer, Streaming limits, Soft page table, Extra GPU optimizations)." => {
            "Показать или скрыть отдельные переключатели рендера (Быстрый рендер, Лимиты стриминга, Таблица страниц, Оптимизации GPU)."
        }
        "The renderer settings measured to save time. Recommended." => {
            "Настройки рендера, проверенно ускоряющие работу. Рекомендуется."
        }
        "The game's streaming limits raised from the console's. Recommended." => {
            "Лимиты стриминга игры увеличены сверх консольных. Рекомендуется."
        }
        "Streams through a page table of ours: no freezes while driving. Recommended." => {
            "Стриминг через собственную таблицу страниц: без фризов при езде. Рекомендуется."
        }
        "Enables full GPU optimizations: port 5 CBVs, ReBAR mapped windows, safe fast-math + native FP16, surgical recomp, no-RT GI preset when RT is off, and barrier joining." => {
            "Включает полные оптимизации GPU: CBV порта 5, ReBAR-окна, безопасный fast-math + нативный FP16, точечную перекомпиляцию, no-RT GI при выкл. RT и объединение барьеров."
        }
        "Checks your Windows pagefile (32 GB+ recommended to prevent streaming stutter and OOM crashes) and helps configure it automatically or manually." => {
            "Проверяет файл подкачки Windows (рекомендуется 32 ГБ+ против фризов и вылетов OOM) и помогает настроить его."
        }
        "SHADERS & PIPELINE CACHE" => "КЭШ ШЕЙДЕРОВ И ПАЙПЛАЙНОВ",
        "TRANSLATED SHADERS" => "ПЕРЕВЕДЁННЫЕ ШЕЙДЕРЫ",
        "USED PIPELINES" => "ИСПОЛЬЗУЕМЫЕ ПАЙПЛАЙНЫ",
        "TRANSLATE SHADERS" => "ПЕРЕВЕСТИ ШЕЙДЕРЫ",
        "WARM USED" => "ПРОГРЕТЬ ИСПОЛЬЗ.",
        "WARM ALL" => "ПРОГРЕТЬ ВСЕ",
        "CLEAR CACHES" => "ОЧИСТИТЬ КЭШ",
        "Scanning game files..." => "Сканирование файлов игры...",
        "All pipelines already up to date" => "Все пайплайны уже актуальны",
        "Matches current renderer flags" => "Соответствует текущим флагам рендера",
        "Ready for stutter-free launch" => "Готово к запуску без фризов",
        "Not translated" => "Не переведены",
        "Run Translate Shaders first" => "Сначала выполните Перевести шейдеры",
        "None recorded" => "Нет записей",
        "Populates after first play or Warm All" => "Заполняется после первого запуска или Прогреть все",
        "Cache empty \u{2014} Translate & Warm needed" => "Кэш пуст \u{2014} нужен перевод и прогрев",
        "Shaders out of date for current settings" => "Шейдеры устарели для текущих настроек",
        "Game executable missing" => "Файл игры не найден",
        "Translates the game's shaders ahead of time. Run once after updates or renderer changes." => {
            "Заранее переводит шейдеры игры. Запустите один раз после обновлений или смены настроек рендера."
        }
        "Compiles pipelines you have met so far so gameplay does not stutter next time." => {
            "Компилирует уже встреченные пайплайны, чтобы игра не фризила в следующий раз."
        }
        "Compiles every known pipeline. Long the first time; resumes where it stopped." => {
            "Компилирует все известные пайплайны. В первый раз долго; продолжает с места остановки."
        }
        "Deletes translated shaders, compiled pipelines and cached images. Saves, settings and profiles stay; the next launch rebuilds them." => {
            "Удаляет переведённые шейдеры, скомпилированные пайплайны и кэш. Сохранения, настройки и профили останутся; при следующем запуске кэш пересоберётся."
        }

        // Launch Overrides
        "CLEAR ALL" => "ОЧИСТИТЬ ВСЁ",
        "+ ADD OVERRIDE" => "+ ДОБАВИТЬ",
        "VARIABLE" => "ПЕРЕМЕННАЯ",
        "VALUE" => "ЗНАЧЕНИЕ",
        "DESCRIPTION & QUICK VALUES" => "ОПИСАНИЕ И БЫСТРЫЕ ЗНАЧЕНИЯ",
        "No launch overrides added" => "Параметры запуска не добавлены",
        "Custom Variable" => "Своя переменная",
        "Custom VICTORY_* environment override." => "Пользовательский параметр окружения VICTORY_*.",
        "Custom VICTORY_* environment variables applied over all launcher settings." => {
            "Пользовательские переменные VICTORY_*, применяемые поверх настроек лаунчера."
        }
        "Search, add, edit, and remove custom VICTORY_* environment overrides." => {
            "Поиск, добавление, правка и удаление переменных VICTORY_*."
        }
        "Search known VICTORY_* flags or add a custom launch override." => {
            "Поиск известных флагов VICTORY_* или добавление своего параметра."
        }
        "Removes all custom launch overrides from the list." => {
            "Удаляет все пользовательские параметры запуска из списка."
        }
        "Click + ADD OVERRIDE above to search known VICTORY_* flags or add a custom variable." => {
            "Нажмите + ДОБАВИТЬ выше для поиска флагов VICTORY_* или добавления своей переменной."
        }
        "Custom VICTORY_* environment override applied over all launcher settings." => {
            "Пользовательский параметр VICTORY_*, применяемый поверх всех настроек лаунчера."
        }
        "Click any item to add \u{00b7} Esc to close" => {
            "Нажмите на пункт для добавления \u{00b7} Esc для закрытия"
        }
        "No matching flags found. Type any VICTORY_* name to add a custom override." => {
            "Подходящие флаги не найдены. Введите любое имя VICTORY_* для добавления."
        }
        "Add custom environment override and edit its value in the list." => {
            "Добавить свой параметр окружения и изменить его значение в списке."
        }
        "Semicolon-separated VICTORY_* variables applied over all other settings." => {
            "Переменные VICTORY_* через точку с запятой поверх остальных настроек."
        }
        "(empty)" => "(пусто)",
        "ADD LAUNCH OVERRIDE" => "ДОБАВИТЬ ПАРАМЕТР ЗАПУСКА",
        "CUSTOM FLAG" => "СВОЙ ФЛАГ",
        "+ ADD" => "+ ДОБ.",
        "ADDED" => "ДОБАВЛЕНО",
        "All Categories" => "Все категории",
        "Display & Camera" => "Экран и Камера",
        "Graphics & Lighting" => "Графика и Освещение",
        "Performance & GPU" => "Производительность и GPU",
        "Memory & Streaming" => "Память и Стриминг",
        "Gameplay & UI" => "Геймплей и Интерфейс",
        "Diagnostics" => "Диагностика",
        "Click any Value box to edit inline \u{00b7} Press Enter when done \u{00b7} Scroll wheel to browse" => {
            "Нажмите на Значение для правки \u{00b7} Enter для сохранения \u{00b7} Колесо мыши для прокрутки"
        }

        // Launch Overrides Catalog Descriptions
        "Cap windowed client size without changing the internal render target." => {
            "Ограничить размер окна без изменения внутреннего разрешения рендера."
        }
        "Exact frame-pacing interval in milliseconds (0 = uncapped, 16.667 = 60 fps)." => {
            "Точный интервал кадров в мс (0 = без лимита, 16.667 = 60 fps)."
        }
        "Force Hor+ ultrawide aspect-ratio patch (0 or 1)." => {
            "Принудительно включить патч соотношения сторон Hor+ ultrawide (0 или 1)."
        }
        "Launch in borderless fullscreen over the primary display." => {
            "Запуск в полноэкранном режиме без рамок на основном мониторе."
        }
        "Explicit presentation resolution override (WxH or native)." => {
            "Явное переопределение разрешения вывода (WxH или native)."
        }
        "Indirect lighting stand-in strength (0.0 disables, default 0.8)." => {
            "Сила имитации непрямого освещения (0.0 откл., по умолч. 0.8)."
        }
        "Indoor air scatter limit multiplier (0 keeps stock game haze)." => {
            "Множитель рассеивания воздуха в помещениях (0 оставляет штатную дымку)."
        }
        "Reflection stand-in strength for non-RT indoor surfaces." => {
            "Сила имитации отражений на поверхностях в помещениях без RT."
        }
        "Geometry and world LOD distance multiplier (lower = sharper distance)." => {
            "Множитель дистанции LOD геометрии и мира (ниже = чётче вдали)."
        }
        "Small-object culling distance multiplier." => {
            "Множитель дистанции отсечения мелких объектов."
        }
        "Toggle PostFX screen-edge vignette (0 = off, 1 = on)." => {
            "Переключить виньетку PostFX по краям экрана (0 = выкл., 1 = вкл.)."
        }
        "Toggle Depth of Field blur passes (0 = off, 1 = on)." => {
            "Переключить проходы глубины резкости DoF (0 = выкл., 1 = вкл.)."
        }
        "Ray tracing shader preset override (e.g. nort)." => {
            "Переопределение пресета шейдеров Ray Tracing (напр. nort)."
        }
        "Enable ray-tracing BVH builder and traced indirect lighting." => {
            "Включить построитель BVH и непрямое освещение с трассировкой лучей."
        }
        "Split thin command-list translation across parallel worker threads (0 or 1)." => {
            "Распределить трансляцию thin-списков команд между рабочими потоками (0 или 1)."
        }
        "Use fast BMI2/AVX2 BC7 texture decompression path for streaming (0 or 1)." => {
            "Использовать быструю распаковку текстур BC7 через BMI2/AVX2 для стриминга (0 или 1)."
        }
        "Comma-separated Store IDs of owned add-ons (9PN4LLBR8RCH = Ultimate Edition)." => {
            "Store ID дополнений через запятую (9PN4LLBR8RCH = Ultimate Edition)."
        }
        "Command-list translator thin worker thread count." => {
            "Количество thin-потоков транслятора списков команд."
        }
        "Wide parallel command translation worker count." => {
            "Количество wide-потоков параллельной трансляции команд."
        }
        "Per-frame host pipeline wait budget in milliseconds." => {
            "Бюджет ожидания пайплайна хоста на кадр в миллисекундах."
        }
        "DXIL shader optimizer pass bitmask (0 disables passes)." => {
            "Битовая маска проходов оптимизатора шейдеров DXIL (0 отключает)."
        }
        "Use native FP16 arithmetic in translated shaders." => {
            "Использовать нативную арифметику FP16 в переведённых шейдерах."
        }
        "Shader recompilation optimization tier (0, 1, or 2)." => {
            "Уровень оптимизации перекомпиляции шейдеров (0, 1 или 2)."
        }
        "Pin a specific DXGI GPU adapter substring on multi-GPU systems." => {
            "Закрепить конкретный GPU DXGI по подстроке имени на системах с несколькими GPU."
        }
        "Force NVIDIA compatibility mode on or off (0 or 1)." => {
            "Принудительно включить или отключить режим совместимости NVIDIA (0 или 1)."
        }
        "In-place memory mode: 0 = off, 1 = windows, 2 = windows + buffers." => {
            "Режим памяти in-place: 0 = выкл., 1 = окна, 2 = окна + буферы."
        }
        "VRAM budget for resident GPU buffers in MiB." => {
            "Бюджет VRAM для резидентных буферов GPU в MiB."
        }
        "Streaming texture ring capacity for title asset jobs." => {
            "Ёмкость кольца стриминга текстур для задач ассетов игры."
        }
        "Texture pool allocation block granularity in MiB." => {
            "Размер блока выделения пула текстур в MiB."
        }
        "Skip Bink movies: intro (4K boot logo only), all, or 0." => {
            "Пропуск роликов Bink: intro (только 4K-заставка), all или 0."
        }
        "In-game button prompt icons (xbox, playstation, or keyboard)." => {
            "Иконки кнопок в игре (xbox, playstation или keyboard)."
        }
        "GTA V PC-style keyboard & mouse bindings (F2 or ` toggles mouse look)." => {
            "Управление клавиатурой и мышью в стиле GTA V на ПК (F2 или ` захват мыши)."
        }
        "Native 1:1 mouse camera (direct = raw deltas, 0 = right-stick smoothing)." => {
            "Нативная камера мышью 1:1 (direct = сырые дельты, 0 = сглаживание правого стика)."
        }
        "Radians per raw mouse count for direct 1:1 mouse camera." => {
            "Радиан на единицу raw-мыши для прямой камеры 1:1."
        }
        "Use unaccelerated Win32 Raw Input mouse counts (0 forces cursor deltas)." => {
            "Использовать Win32 Raw Input без ускорения (0 — дельты курсора)."
        }
        "Stick-mode mouse-look sensitivity multiplier (used in wheels/menus)." => {
            "Множитель чувствительности мыши в режиме стика (колёса выбора/меню)."
        }
        "Invert vertical mouse look axis (0 = normal, 1 = inverted)." => {
            "Инвертировать вертикальную ось обзора мышью (0 = обычная, 1 = инверсия)."
        }
        "In cars/bikes/boats: W/S gas/brake, Shift/Ctrl lean, LMB/RMB shoulders." => {
            "В авто/мото/лодках: W/S газ/тормоз, Shift/Ctrl наклон, ЛКМ/ПКМ плечевые."
        }
        "Vehicle follow camera auto-centering: 0 = free, auto = 1.5s hold, 1 = stock." => {
            "Автоцентровка камеры в транспорте: 0 = свободно, auto = пауза 1.5 с, 1 = штатно."
        }
        "Show the Cheats tab in the F1 in-game overlay menu." => {
            "Показывать вкладку Cheats в игровом меню F1."
        }
        "Enable Dev & Live Tunables tabs in the F1 overlay menu." => {
            "Включить вкладки Dev и Live Tunables в меню оверлея F1."
        }
        "Enable or disable the in-game F1/F3 overlay completely." => {
            "Полностью включить или отключить игровой оверлей F1/F3."
        }
        "Enable custom WebView2 apps on the in-game 3D phone." => {
            "Включить пользовательские WebView2-приложения на игровом 3D-телефоне."
        }
        "Toggle Discord Rich Presence reporting (0 = off, 1 = on)." => {
            "Переключить статус Discord Rich Presence (0 = выкл., 1 = вкл.)."
        }
        "Enable D3D12 DRED breadcrumbs for GPU crash triage." => {
            "Включить D3D12 DRED breadcrumbs для диагностики вылетов GPU."
        }
        "Log slow-present frame hitch diagnostics (>150 ms) to the run log." => {
            "Записывать диагностику медленных кадров (>150 мс) в лог запуска."
        }

        // Languages
        "Interface language" => "Язык интерфейса",
        "INTERFACE LANGUAGE" => "ЯЗЫК ИНТЕРФЕЙСА",
        "ACTIVE LANGUAGE" => "АКТИВНЫЙ ЯЗЫК",
        "Interface language for Launcher, F1 menu & F3 telemetry overlay" => {
            "Язык интерфейса для Лаунчера, меню F1 и телеметрии F3"
        }
        "Select your preferred language. Changes apply immediately to the Launcher and sync automatically with the in-game F1 and F3 overlays." => {
            "Выберите предпочитаемый язык. Изменения сразу применяются к Лаунчеру и синхронизируются с оверлеями F1 и F3 в игре."
        }
        "Choose interface language (English, Português, Español, Français, Italiano, Deutsch, Русский) for Launcher and F1/F3 overlays." => {
            "Выберите язык интерфейса (English, Português, Español, Français, Italiano, Deutsch, Русский) для Лаунчера и оверлеев F1/F3."
        }
        "Applies live to Launcher + in-game F1 & F3 overlays" => {
            "Применяется сразу для Лаунчера и оверлеев F1/F3"
        }
        "SYNCED WITH OVERLAYS" => "СИНХРОНИЗИРОВАНО С ОВЕРЛЕЯМИ",
        "Saved automatically in launcher & overlay settings" => {
            "Сохраняется автоматически в настройках"
        }

        // Profiles
        "SAVE PROFILES" => "ПРОФИЛИ СОХРАНЕНИЙ",
        "Isolated save folders for separate runs or testing \u{00b7} also switchable in-game via Account Picker (Y)" => {
            "Изолированные папки сохранений для отдельных прохождений \u{00b7} также переключаются в игре через Y"
        }
        "Legacy saves/ folder (protected)" => "Старая папка saves/ (защищена)",
        "Default" => "По умолчанию",
        "PROTECTED" => "ЗАЩИЩЁН",
        "SELECTED" => "ВЫБРАН",
        "+ NEW PROFILE" => "+ НОВЫЙ ПРОФИЛЬ",
        "DUPLICATE" => "ДУБЛИРОВАТЬ",
        "RENAME" => "ПЕРЕИМЕНОВАТЬ",
        "DELETE" => "УДАЛИТЬ",
        "Creates a new isolated save profile (empty for a fresh game, or copied from the active profile)." => {
            "Создаёт новый изолированный профиль сохранений (пустой для новой игры или копию активного)."
        }
        "Copies the active profile's saves into a new profile so you can test or branch safely." => {
            "Копирует сохранения активного профиля в новый для безопасных тестов."
        }
        "Renames the selected custom save profile without losing its saves. The Default profile is protected." => {
            "Переименовывает выбранный пользовательский профиль без потери сохранений. Профиль по умолчанию защищён."
        }
        "Opens the active save profile's folder in Explorer." => {
            "Открывает папку активного профиля сохранений в Проводнике."
        }
        "Permanently deletes the selected custom save profile. The Default profile is protected." => {
            "Безвозвратно удаляет выбранный пользовательский профиль. Профиль по умолчанию защищён."
        }

        // F1 / F3 Overlays — Tabs & Common
        "Display" => "Экран",
        "Graphics" => "Графика",
        "Lighting" => "Освещение",
        "Overlay" => "Оверлей",
        "Cheats" => "Cheats",
        "Dev" => "Dev",
        "DISPLAY" => "ЭКРАН",
        "GRAPHICS" => "ГРАФИКА",
        "LIGHTING" => "ОСВЕЩЕНИЕ",
        "OVERLAY" => "ОВЕРЛЕЙ",
        "CHEATS" => "CHEATS",
        "DEV" => "DEV",
        "Move: ON" => "Перемещение: ВКЛ.",
        "Move: OFF" => "Перемещение: ВЫКЛ.",
        "Left" => "Слева",
        "Right" => "Справа",
        "Float" => "Плавающий",
        "Framerate Cap" | "Framerate cap" => "Лимит FPS",
        "Game Default (30 FPS)" => "По умолч. (30 FPS)",
        "Uncapped" => "Без лимита",
        "Game Default" => "По умолчанию",
        "Upscaling" => "Апскейлинг",
        "Frame Generation" => "Генерация кадров",
        "Ray Tracing" => "Трассировка лучей",
        "HUD Style" => "Стиль HUD",
        "HUD Corner" => "Позиция HUD",
        "HUD Opacity" => "Прозрачность HUD",
        "HUD layout" => "Макет HUD",
        "HUD position" => "Позиция HUD",
        "HUD opacity" => "Прозрачность HUD",
        "Overlay scale" => "Масштаб оверлея",
        "Language" => "Язык",
        "INTERFACE" => "ИНТЕРФЕЙС",
        "TELEMETRY HUD (F3)" => "ТЕЛЕМЕТРИЯ HUD (F3)",
        "Show F3 HUD" => "Показать HUD F3",
        "F3 Performance HUD" => "HUD производительности F3",
        "Hotkey: F3 \u{00b7} Remembers state across restarts" => {
            "Клавиша: F3 \u{00b7} Состояние сохраняется между запусками"
        }
        "Frameless, Compact Bar, Telemetry Card, or Compact Badge" => {
            "Без рамки, Компактная полоса, Карточка телеметрии или Значок"
        }
        "Resolution & Framing" => "Разрешение и Кадрирование",
        "Performance & Pacing" => "Производительность и Кадры",
        "Performance & Frame Pacing" => "Производительность и Фрейм-пейсинг",
        "Quality & Visuals" => "Качество и Визуал",
        "World & Atmosphere" => "Мир и Атмосфера",
        "Frameless" => "Без рамки",
        "Compact Bar" => "Компактная полоса",
        "Telemetry Card" => "Карточка телеметрии",
        "Compact Badge" => "Компактный значок",
        "Top Left" => "Сверху слева",
        "Top Right" => "Сверху справа",
        "Bottom Left" => "Снизу слева",
        "Bottom Right" => "Снизу справа",
        "Top-Left" => "Сверху слева",
        "Top-Right" => "Сверху справа",
        "Bottom-Left" => "Снизу слева",
        "Bottom-Right" => "Снизу справа",
        "Interface & Language" => "Интерфейс и Язык",
        "LIVE" => "В РЕАЛ. ВРЕМЕНИ",
        "NEXT RUN" => "СЛЕД. ЗАПУСК",
        "PENDING" => "ОЖИДАЕТ",
        "Quit Game" => "Выйти из игры",
        "Quit game" => "Выйти из игры",
        "Restart" => "Перезапуск",
        "Restart game" => "Перезапустить игру",
        "Close" => "Закрыть",
        "Reset" => "Сброс",
        "Apply" => "Применить",
        "Performance" => "Производит.",
        "Balanced" => "Баланс",
        "High" => "Высокое",
        "Ultra" => "Ультра",
        "Medium" => "Среднее",
        "Low" => "Низкое",
        "Shadows" => "Тени",
        "Textures" => "Текстуры",
        "Water" => "Вода",
        "Vignette" => "Виньетка",
        "Depth of field" => "Глубина резкости (DoF)",
        "Hide cursor" => "Скрыть курсор",
        "Last run" => "Последний запуск",

        // F1 Display Tab
        "Applies immediately & saves across runs" => {
            "Применяется сразу и сохраняется между запусками"
        }
        "Locks both ReVIctory's frame clock and the game's internal limiter to a single target rate \u{2014} or Uncapped for maximum FPS. Remembered across launches." => {
            "Синхронизирует таймер кадров ReVIctory и внутренний лимит игры на одну частоту \u{2014} или Без лимита для макс. FPS. Сохраняется между запусками."
        }
        "Switches at the next frame (FFX's swap chain is in place)." => {
            "Переключается со следующего кадра (swap chain FFX уже активен)."
        }
        "AMD FSR or NVIDIA DLSS frame generation: generated frames between each two of the game's, from the PC upscaler's depth and motion vectors. Live once the run started with it (FFX or Streamline swap chain); otherwise from the next start. The game's HUD is kept out of interpolation (VICTORY_FRAMEGEN_HUDLESS). Remembered for the next runs." => {
            "Генерация кадров AMD FSR или NVIDIA DLSS: строит промежуточные кадры по глубине и векторам движения. Работает сразу, если игра запущена с ней; иначе со следующего запуска. HUD игры исключён из интерполяции (VICTORY_FRAMEGEN_HUDLESS)."
        }
        "Upscaler quality" => "Качество апскейлера",
        "Off (Console)" => "Выкл. (Консоль)",
        "Native AA \u{00b7} 100%" => "Native AA \u{00b7} 100%",
        "Quality \u{00b7} 1440p" => "Качество \u{00b7} 1440p",
        "Balanced \u{00b7} 1270p" => "Баланс \u{00b7} 1270p",
        "Performance \u{00b7} 1080p" => "Производит. \u{00b7} 1080p",
        "Ultra Perf \u{00b7} 720p" => "Ультра произв. \u{00b7} 720p",
        "Upscaler Quality Preset" => "Профиль качества апскейлера",
        "Selects the PC upscaling render preset (Quality / Balanced / Performance) used by NVIDIA DLSS or AMD FSR on the next launch." => {
            "Выбирает профиль ПК-апскейлинга (Качество / Баланс / Производительность) для NVIDIA DLSS или AMD FSR при следующем запуске."
        }
        "FSR version" => "Версия FSR",
        "Live when PC FSR is active" => "В реал. времени при активном ПК FSR",
        "AMD FSR Version" => "Версия AMD FSR",
        "Switches between FSR 3.1 and FSR 4 (where supported by the GPU). Applies immediately when running with the PC FSR upscaler." => {
            "Переключает между FSR 3.1 и FSR 4 (при поддержке GPU). Применяется сразу, если активен ПК-апскейлер FSR."
        }
        "Post-Processing" => "Постобработка",
        "Switches live on next frame" => "Переключается со следующего кадра",
        "Darkens screen corners and edges via the game's PostFX vignette layers (TimeCycle and effect vignettes). Switches live on the next frame and is remembered for future runs." => {
            "Затемняет углы и края экрана через слои виньетки PostFX. Переключается со следующего кадра и сохраняется."
        }
        "Blurs out-of-focus foreground and background areas in gameplay and cutscenes via the game's DoF pass. Turning off skips the DoF passes cleanly on the next frame and is remembered for future runs." => {
            "Размывает области вне фокуса в геймплее и кат-сценах (DoF). Отключение чисто пропускает проходы DoF со следующего кадра."
        }
        "Session Summary" => "Сводка сессии",
        "Output" => "Вывод",
        "Frame gen" => "Ген. кадров",
        "Adapter" => "Адаптер",

        // F1 Graphics Tab
        "Quick Quality Preset" => "Быстрый профиль качества",
        "Waiting for the game to publish its graphics quality settings..." => {
            "Ожидание публикации настроек графики игрой..."
        }
        "Lighting & Reflections" => "Освещение и Отражения",
        "World & Detail" => "Мир и Детализация",
        "Water & Particles" => "Вода и Частицы",
        "Other" => "Прочее",
        "Sun shadows" => "Тени от солнца",
        "Local light shadows" => "Тени локальных источников",
        "Terrain shadows" => "Тени ландшафта",
        "Ambient lighting" => "Фоновое освещение",
        "Global illumination" => "Глобальное освещение",
        "Mirrors" => "Зеркала",
        "Reflections" => "Отражения",
        "Volumetrics" => "Объёмные эффекты",
        "Light scattering" => "Рассеивание света",
        "Volumetric lighting" => "Объёмное освещение",
        "Hair" => "Волосы",
        "Anti-aliasing" => "Сглаживание",
        "Tessellation" => "Тесселяция",
        "Decals" => "Декали",
        "Terrain" => "Ландшафт",
        "Trees" => "Деревья",
        "Far trees" => "Дальние деревья",
        "Particles" => "Частицы",
        "Particle lighting" => "Освещение частиц",
        "Water lighting" => "Освещение воды",
        "Water reflections" => "Отражения в воде",
        "Water refraction" => "Преломление воды",
        "Water simulation" => "Симуляция воды",
        "Water tessellation" => "Тесселяция воды",
        "TAA High" => "TAA Высокое",
        "Med \u{00b7} 1536" => "Сред. \u{00b7} 1536",
        "Low \u{00b7} 1280" => "Низк. \u{00b7} 1280",
        "High \u{00b7} 2048" => "Выс. \u{00b7} 2048",
        "Ultra \u{00b7} 4096" => "Ультра \u{00b7} 4096",
        "Low \u{00b7} 384" => "Низк. \u{00b7} 384",
        "Med \u{00b7} 512" => "Сред. \u{00b7} 512",
        "High \u{00b7} 512+" => "Выс. \u{00b7} 512+",
        "Ultra \u{00b7} 1024" => "Ультра \u{00b7} 1024",

        // F1 Lighting Tab
        "Ambient & Crease Lighting" => "Окружающий свет и затенение стыков",
        "Indirect light" => "Непрямой свет",
        "Hotkeys: F6 / F7" => "Клавиши: F6 / F7",
        "Crease shading" => "Затенение стыков",
        "Depth contact AO \u{00b7} Hotkey: F8" => "Контактное AO по глубине \u{00b7} Клавиша: F8",
        "Crease strength" => "Сила затенения",
        "Indoor Reflections" => "Отражения в помещениях",
        "Reflection stand-in" => "Имитация отражений",
        "Prevents sky bleed on indoor floors when RT is off" => {
            "Убирает засветку неба на полах в помещениях при выкл. RT"
        }
        "Restore Launch Lighting (F9)" => "Сбросить освещение (F9)",
        "Enable Dev Tab" => "Включить вкладку Dev",
        "Indirect light stand-in is inactive this run (ray tracing active or VICTORY_AMBIENT unset at launch)." => {
            "Имитация непрямого света неактивна в этом запуске (включён Ray Tracing или не задан VICTORY_AMBIENT)."
        }
        "17 advanced lighting stand-in parameters (probe settle, ray-miss bounds, glass/water gates, depth collisions) are kept in the opt-in Dev tab." => {
            "17 расширенных параметров имитации освещения находятся во вкладке Dev."
        }
        "The stand-in for the traced indirect light: the estimate's share, or the constant. 0 leaves the title's own output. F6 / F7 step it." => {
            "Имитация непрямого света без RT: доля оценки или константа. 0 оставляет штатный вывод игры. Регулируется F6 / F7."
        }
        "Darken the stand-in's light in corners and creases, from the scene's depth (F8)." => {
            "Затемняет имитацию света в углах и стыках по буферу глубины сцены (F8)."
        }
        "How dark creases get." => "Степень затемнения стыков и углов.",
        "Without traced rays reflections show the sky, indoors too. Above 0, what a surface reflects is held near the light the estimate has for the reflected direction (where that way is sky, the title's stays). 0 leaves the title's reflections. Needs the indirect light's estimate." => {
            "Без RT отражения показывают небо даже в помещениях. Значение выше 0 ограничивает отражение оценкой окружающего света. 0 оставляет отражения игры."
        }

        // F1 Overlay Tab & Startup Card
        "F3 HUD Metrics" => "Метрики HUD F3",
        "Frame-time graph" => "График времени кадра",
        "CPU & RAM" => "CPU и RAM",
        "Developer HUD metrics" => "Метрики разработчика в HUD",
        "Submit ms & Late command lists" => "Submit ms и опоздавшие списки команд",
        "Interface & Extra Tabs" => "Интерфейс и доп. вкладки",
        "Startup card" => "Карточка запуска",
        "Cheats tab" => "Вкладка Cheats",
        "Adds Cheats tab to F1 drawer" => "Добавляет вкладку Cheats в меню F1",
        "Developer Mode tab" => "Вкладка режима Dev",
        "Adds Dev telemetry, tools & deep tuning tab" => {
            "Добавляет вкладку Dev с телеметрией и глубокой настройкой"
        }
        "Show F3 Performance HUD" => "Показать HUD производительности F3",
        "Toggles the in-game F3 telemetry overlay. Your open or closed choice is saved in overlay.txt and restored on the next launch." => {
            "Включает или отключает игровой оверлей телеметрии F3. Выбор сохраняется в overlay.txt."
        }
        "F3 HUD Layout" => "Макет HUD F3",
        "Choose how the F3 performance overlay is drawn: Frameless (shadowed telemetry with no box), Compact Bar, Telemetry Card, or Compact Badge." => {
            "Стиль отображения оверлея F3: Без рамки, Компактная полоса, Карточка телеметрии или Компактный значок."
        }
        "F3 HUD Position" => "Позиция HUD F3",
        "Anchors the F3 overlay to any corner of the screen (Horizontal Ticker switches between top-center and bottom-center)." => {
            "Закрепляет оверлей F3 в любом углу экрана (горизонтальная полоса переключается между верхом и низом по центру)."
        }
        "Controls background opacity on boxed F3 HUD styles (Ticker, Card, Pill) and text scrim contrast on Frameless." => {
            "Управляет прозрачностью фона в стилях с рамкой и контрастностью подложки текста в стиле Без рамки."
        }
        "Scales both the F3 HUD and the F1 drawer (also follows display height). Remembered for future runs." => {
            "Масштабирует HUD F3 и меню F1 (учитывая высоту экрана). Сохраняется между запусками."
        }
        "Shows the live frame-time sparkline on the F3 HUD." => {
            "Показывает график времени кадра в реальном времени на HUD F3."
        }
        "Shows overall CPU load and system memory usage on the F3 HUD." => {
            "Показывает общую загрузку CPU и потребление RAM на HUD F3."
        }
        "Shows translator timings (Submit ms and Late command lists) on the F3 HUD. Off by default to keep gameplay uncluttered." => {
            "Показывает тайминги транслятора (Submit ms и опоздавшие списки) на HUD F3. Выкл. по умолчанию."
        }
        "Shows the small progress card in the top-right corner while shaders and pipelines load at launch. Remembered for future runs." => {
            "Показывает карточку прогресса в правом верхнем углу при загрузке шейдеров и пайплайнов."
        }
        "Shows the Cheats tab in the F1 drawer (story mode: God Mode, heal, cash, wanted level, vehicle repair, weather, time, vehicle spawn). Off by default." => {
            "Показывает вкладку Cheats в меню F1 (сюжет: бессмертие, лечение, деньги, розыск, ремонт авто, погода, время, спавн). Выкл. по умолчанию."
        }
        "Shows the Dev tab with full telemetry, translator & pipeline stats, diagnostic dumps, streaming switches, 17 internal lighting sliders, and VICTORY_* launch variables." => {
            "Показывает вкладку Dev с полной телеметрией, статистикой пайплайнов, дампами, стримингом, 17 ползунками света и переменными VICTORY_*."
        }
        "Starting the GPU" => "Запуск GPU",
        "Loading the pipeline cache" => "Загрузка кэша пайплайнов",
        "The game is starting" => "Запуск игры",
        "First start or a new translator: shaders and pipelines are being made, this can take a few minutes." => {
            "Первый запуск или новый транслятор: создаются шейдеры и пайплайны, это может занять несколько минут."
        }
        "Caches warm: shaders and pipelines from earlier runs." => {
            "Кэш прогрет: используются шейдеры и пайплайны прошлых запусков."
        }
        "Reading the caches." => "Чтение кэша.",
        "Hover any setting for details \u{00b7} Q / E switch tabs" => {
            "Наведите на параметр для подробностей \u{00b7} Q / E переключение вкладок"
        }
        _ => return None,
    })
}

pub(super) fn dynamic(text: &str) -> Option<String> {
    // Must come BEFORE `strip_prefix("Warm · ")` because status lines combine both!
    if text.contains("F1 menu synced") || text.contains("F1 overlay & F3 telemetry synced") {
        let mut s = text.to_owned();
        s = s.replace("Warm \u{00b7} ", "Прогрет \u{00b7} ");
        s = s.replace("F1 menu synced", "Меню F1 синхронизировано");
        s = s.replace(
            "F1 overlay & F3 telemetry synced",
            "Оверлей F1 и телеметрия F3 синхронизированы",
        );
        if s != text {
            return Some(s);
        }
    }
    if let Some(rest) = text.strip_prefix("Warm \u{00b7} ") {
        return Some(format!("Прогрет \u{00b7} {rest}"));
    }
    if let Some(rest) = text.strip_prefix("Native (") {
        return Some(format!("Нативное ({rest}"));
    }
    if let Some(rest) = text.strip_prefix("Selected GPU: ") {
        let translated_rest = rest.replace(
            " \u{2014} vendor defaults applied.",
            " \u{2014} применены настройки по умолчанию.",
        );
        return Some(format!("Выбранный GPU: {translated_rest}"));
    }
    if let Some(name) = text.strip_prefix("Selected: ") {
        let translated_name = if name == "Default" {
            "По умолчанию"
        } else {
            name
        };
        return Some(format!("Выбран: {translated_name}"));
    }
    if text.starts_with("In-game: ") {
        let mut s = text.replacen("In-game: ", "В игре: ", 1);
        s = s.replace("В игре: Player", "В игре: Игрок");
        if let Some(p) = s.strip_suffix(" files") {
            s = format!("{p} файлов");
        }
        return Some(s);
    }
    if text.starts_with("FSR ") || text.starts_with("DLSS ") {
        let mut s = text.to_owned();
        s = s.replace("Ultra Performance", "Ультра произв.");
        s = s.replace("Performance", "Производительность");
        s = s.replace("Balanced", "Баланс");
        s = s.replace("Quality", "Качество");
        s = s.replace("Native", "Нативное");
        if s != text {
            return Some(s);
        }
    }
    if let Some(num) = text.strip_suffix(" shaders up to date") {
        return Some(format!("{num} шейдеров актуально"));
    }
    if let Some(rest) = text.strip_prefix("Shaders stale \u{00b7} ")
        && let Some(num) = rest.strip_suffix(" used to warm")
    {
        return Some(format!("Шейдеры устарели \u{00b7} {num} к прогреву"));
    }
    if let Some(num) = text.strip_suffix(" to warm") {
        return Some(format!("{num} к прогреву"));
    }
    if let Some(num) = text.strip_suffix(" total used pipelines recorded") {
        return Some(format!("Записано используемых пайплайнов: {num}"));
    }
    if let Some(num) = text.strip_suffix(" active overrides") {
        return Some(format!("{num} активн. параметров"));
    }
    if let Some(num) = text.strip_suffix(" active override") {
        return Some(format!("{num} активн. параметр"));
    }
    if let Some(num) = text.strip_suffix(" active")
        && num.chars().all(|c| c.is_ascii_digit())
    {
        return Some(format!("{num} активн."));
    }
    if let Some(val) = text.strip_prefix("default: ") {
        return Some(format!("по умолч.: {val}"));
    }
    if let Some(rest) = text.strip_prefix("Showing ")
        && let Some(mid) = rest.strip_suffix(" known flags")
        && let Some((a, b)) = mid.split_once(" of ")
    {
        return Some(format!("Показано {a} из {b} известных флагов"));
    }
    if let Some(key) = text.strip_prefix("Added launch override: ") {
        return Some(format!("Добавлен параметр запуска: {key}"));
    }
    if text.starts_with("STEP ") {
        let s = text
            .replacen("STEP ", "ШАГ ", 1)
            .replace("TRANSLATING SHADERS", "ПЕРЕВОД ШЕЙДЕРОВ")
            .replace("WARMING USED PIPELINES", "ПРОГРЕВ ИСПОЛЬЗ. ПАЙПЛАЙНОВ")
            .replace("WARMING ALL PIPELINES", "ПРОГРЕВ ВСЕХ ПАЙПЛАЙНОВ")
            .replace("WARMING PIPELINES", "ПРОГРЕВ ПАЙПЛАЙНОВ");
        return Some(s);
    }
    if text.contains(" shaders cached  \u{00b7}  ") && text.contains(" files  \u{00b7}  ") {
        let s = text
            .replace(" shaders cached  \u{00b7}  ", " шейдеров в кэше  \u{00b7}  ")
            .replace(" files  \u{00b7}  ", " файлов  \u{00b7}  ");
        return Some(s);
    }
    if text.contains(" cached, ") && text.contains(" compiled  \u{00b7}  ") {
        let s = text
            .replace(" cached, ", " в кэше, ")
            .replace(" compiled  \u{00b7}  ", " скомпилировано  \u{00b7}  ");
        return Some(s);
    }
    if let Some(prefix) = text.strip_suffix(" warm")
        && prefix.contains('/')
    {
        return Some(format!("{prefix} прогрето"));
    }
    if let Some(name) = text.strip_prefix("SAVE: ") {
        let translated_name = if name == "DEFAULT" {
            "ПО УМОЛЧ."
        } else {
            name
        };
        return Some(format!("СОХР.: {translated_name}"));
    }
    if let Some(prefix) = text.strip_suffix(" files")
        && prefix.contains('\u{00b7}')
    {
        return Some(format!("{prefix} файлов"));
    }
    if text.starts_with("Active ") && text.contains("RAM ") && text.contains("Free ") {
        let s = text
            .replacen("Active ", "Активно ", 1)
            .replace("Free ", "Свободно ")
            .replace(" on ", " на ");
        return Some(s);
    }
    if text.contains(" thin \u{00b7} ") && text.ends_with(" wide)") {
        for (en, ru) in [
            ("Auto (", "Авто ("),
            ("Low (", "Низко ("),
            ("Medium (", "Средне ("),
            ("High (", "Высоко ("),
            ("Max (", "Макс. ("),
        ] {
            if let Some(rest) = text.strip_prefix(en) {
                return Some(format!("{ru}{rest}"));
            }
        }
    }
    if let Some(rest) = text.strip_prefix("Active: ") {
        return Some(format!("Активно: {rest}"));
    }
    if text.ends_with(" \u{00b7} F1/ESC close \u{00b7} Q/E tabs") {
        let s = text
            .replace("FPS cap", "лимит FPS")
            .replace("Game Default", "По умолчанию")
            .replace("Uncapped", "Без лимита")
            .replace(
                "F1/ESC close \u{00b7} Q/E tabs",
                "F1/ESC закрыть \u{00b7} Q/E вкладки",
            );
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Apply (") {
        return Some(format!("Применить ({rest}"));
    }
    if text.contains(" knobs \u{00b7} ") {
        let s = text
            .replace(" knobs \u{00b7} last sync ", " парам. \u{00b7} синхр. ")
            .replace(" knobs \u{00b7} sync active", " парам. \u{00b7} синхр. активна")
            .replace(" knobs \u{00b7} ", " парам. \u{00b7} ")
            .replace("s ago", " с назад");
        return Some(s);
    }
    if text.contains(" Current: ") || text.contains(" Pending: ") {
        let mut s = text.to_owned();
        let pairs: &[(&str, &str)] = &[
            (
                "Sunlight shadow cascade resolution (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Lowering saves significant GPU shadow time.",
                "Разрешение каскадов солнечных теней (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Снижение заметно экономит GPU.",
            ),
            (
                "Shadow map tile resolution for headlights, streetlamps, and indoor lights (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
                "Разрешение карт теней для фар, фонарей и ламп в помещениях (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
            ),
            (
                "Bounce-lighting fidelity across interiors and streets. High GPU cost in dense urban scenes.",
                "Качество отражённого освещения в интерьерах и на улицах. Высокая нагрузка на GPU в плотной застройке.",
            ),
            (
                "Ambient sky and bounce fill quality across world geometry.",
                "Качество фонового освещения неба и заполняющего света в мире.",
            ),
            (
                "Reflection resolution and update fidelity on glass, water, and vehicles.",
                "Разрешение и частота обновления отражений на стекле, воде и транспорте.",
            ),
            (
                "Built-in Temporal Anti-Aliasing and subpixel jitter. When DLSS or FSR is active, the upscaler handles temporal anti-aliasing.",
                "Встроенное временное сглаживание (TAA). При активном DLSS или FSR сглаживанием управляет апскейлер.",
            ),
            (
                "Streaming mip bias and surface detail resolution. Directly impacts VRAM usage.",
                "Смещение мип-уровней стриминга и детализация текстур. Напрямую влияет на потребление VRAM.",
            ),
            (
                "Volumetric fog, clouds, and atmospheric light shafts.",
                "Объёмный туман, облака и атмосферные лучи света.",
            ),
            (
                "Near-field foliage density, branches, and leaf geometry detail.",
                "Плотность ближней растительности, детализация веток и листвы.",
            ),
            (
                "Distant tree and foliage billboard quality.",
                "Качество дальних деревьев и билбордов растительности.",
            ),
            (
                "Ocean and water surface shading detail.",
                "Детализация шейдинга океана и водной поверхности.",
            ),
            (
                "Adjusts this in-game graphics tier. Stage changes, then click Apply in the footer to rebuild live.",
                "Настраивает этот уровень графики. Отметьте изменения и нажмите Применить внизу для обновления в игре.",
            ),
        ];
        for &(en, ru) in pairs {
            if s.contains(en) {
                s = s.replace(en, ru);
                break;
            }
        }
        s = s
            .replace(" Current: ", " Текущее: ")
            .replace(" Pending: ", " Ожидает: ")
            .replace(" (live: ", " (сейчас: ")
            .replace("Level ", "Уровень ");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Compiling pipelines: ")
        && let Some(n) = rest.strip_suffix(" left")
    {
        return Some(format!("Компиляция пайплайнов: осталось {n}"));
    }
    if text.starts_with("Preparing shaders: ") {
        let s = text
            .replacen("Preparing shaders: ", "Подготовка шейдеров: ", 1)
            .replace(" ready (", " готово (")
            .replace(" translated)", " переведено)")
            .replace(" of ", " из ");
        return Some(s);
    }
    if text.starts_with("The game is loading its data: ") {
        let s = text
            .replacen("The game is loading its data: ", "Загрузка данных игры: ", 1)
            .replace(" MB read,", " МБ прочитано,");
        return Some(s);
    }
    if text.starts_with("shaders ") && text.contains(" ready \u{00b7} data ") {
        let s = text
            .replace(" ready \u{00b7} data ", " готово \u{00b7} данные ")
            .replace(" GB read", " ГБ прочитано");
        return Some(s);
    }
    if let Some(rest) = text.strip_prefix("Card full: ")
        && let Some(gb) = rest.strip_suffix(" went to the RAM")
    {
        return Some(format!("VRAM заполнена: {gb} перенесено в RAM"));
    }
    if let Some(rest) = text.strip_prefix("Other programs: ")
        && let Some(pct) = rest.strip_suffix(" of the processor")
    {
        return Some(format!("Другие программы: {pct} процессора"));
    }
    None
}
