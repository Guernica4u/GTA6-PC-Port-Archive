//! Lightweight runtime internationalization (i18n) shared between the Launcher
//! and the in-game F1 / F3 overlays.
//!
//! Supported languages:
//! - [`Lang::En`]   — English (US)
//! - [`Lang::PtBr`] — Português (Brasil)
//! - [`Lang::EsLa`] — Español (Latino)
//! - [`Lang::Fr`]   — Français
//! - [`Lang::It`]   — Italiano
//! - [`Lang::De`]   — Deutsch
//! - [`Lang::Ru`]   — Русский

mod de;
mod fr;
mod it;
mod ru;

use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    #[default]
    En = 0,
    PtBr = 1,
    EsLa = 2,
    Fr = 3,
    It = 4,
    De = 5,
    Ru = 6,
}

impl Lang {
    pub const ALL: [Lang; 7] = [
        Lang::En,
        Lang::PtBr,
        Lang::EsLa,
        Lang::Fr,
        Lang::It,
        Lang::De,
        Lang::Ru,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::PtBr => "pt-BR",
            Lang::EsLa => "es-LA",
            Lang::Fr => "fr",
            Lang::It => "it",
            Lang::De => "de",
            Lang::Ru => "ru",
        }
    }

    /// Native display name shown in language pickers (never translated away).
    pub const fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English (US)",
            Lang::PtBr => "Português (Brasil)",
            Lang::EsLa => "Español (Latino)",
            Lang::Fr => "Français",
            Lang::It => "Italiano",
            Lang::De => "Deutsch",
            Lang::Ru => "Русский",
        }
    }

    pub const fn short_badge(self) -> &'static str {
        match self {
            Lang::En => "EN-US",
            Lang::PtBr => "PT-BR",
            Lang::EsLa => "ES-LA",
            Lang::Fr => "FR",
            Lang::It => "IT",
            Lang::De => "DE",
            Lang::Ru => "RU",
        }
    }

    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" | "en_us" | "english" => Some(Lang::En),
            "pt" | "pt-br" | "pt_br" | "portugues" | "português" => Some(Lang::PtBr),
            "es" | "es-la" | "es_la" | "es-419" | "espanol" | "español" => Some(Lang::EsLa),
            "fr" | "fr-fr" | "fr_fr" | "french" | "francais" | "français" => Some(Lang::Fr),
            "it" | "it-it" | "it_it" | "italian" | "italiano" => Some(Lang::It),
            "de" | "de-de" | "de_de" | "german" | "deutsch" => Some(Lang::De),
            "ru" | "ru-ru" | "ru_ru" | "russian" | "русский" => Some(Lang::Ru),
            _ => None,
        }
    }

    const fn from_u8(v: u8) -> Self {
        match v {
            1 => Lang::PtBr,
            2 => Lang::EsLa,
            3 => Lang::Fr,
            4 => Lang::It,
            5 => Lang::De,
            6 => Lang::Ru,
            _ => Lang::En,
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Returns the active UI language.
pub fn current() -> Lang {
    Lang::from_u8(CURRENT.load(Ordering::Relaxed))
}

/// Sets the active UI language immediately for both Launcher and overlays.
pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// Initializes the active language from `VICTORY_LANG` if present.
pub fn init_from_env() {
    if let Ok(raw) = std::env::var("VICTORY_LANG")
        && let Some(lang) = Lang::from_code(&raw)
    {
        set(lang);
    }
}

/// Translates a UI string into the active language.
/// Returns the original English text unchanged if `Lang::En` is active or no
/// translation entry exists.
pub fn tr<'a>(text: &'a str) -> Cow<'a, str> {
    let lang = current();
    if lang == Lang::En || text.is_empty() {
        return Cow::Borrowed(text);
    }
    if let Some(exact) = lookup_exact(text, lang) {
        return Cow::Borrowed(exact);
    }
    if let Some(dyn_tr) = translate_dynamic(text, lang) {
        return Cow::Owned(dyn_tr);
    }
    Cow::Borrowed(text)
}

/// Convenience helper returning an owned `String` (useful for egui labels).
pub fn tr_s(text: &str) -> String {
    tr(text).into_owned()
}

fn pick(lang: Lang, pt: &'static str, es: &'static str) -> &'static str {
    match lang {
        Lang::PtBr => pt,
        Lang::EsLa => es,
        _ => "",
    }
}

fn lookup_exact(text: &str, lang: Lang) -> Option<&'static str> {
    match lang {
        Lang::Fr => return fr::lookup(text),
        Lang::It => return it::lookup(text),
        Lang::De => return de::lookup(text),
        Lang::Ru => return ru::lookup(text),
        Lang::En => return None,
        Lang::PtBr | Lang::EsLa => {}
    }
    let pair: (&'static str, &'static str) = match text {
        // ====================================================================
        // Launcher — Top Bar & Navigation
        // ====================================================================
        "PLAY" => ("JOGAR", "JUGAR"),
        "SETTINGS" => ("CONFIGURAÇÕES", "AJUSTES"),
        "PROFILES" => ("PERFIS", "PERFILES"),
        "CONFIGURATION" => ("CONFIGURAÇÃO", "CONFIGURACIÓN"),
        "Display & Output" => ("Tela e Saída", "Pantalla y Salida"),
        "DISPLAY & OUTPUT" => ("TELA E SAÍDA", "PANTALLA Y SALIDA"),
        "Upscaling & Quality" => ("Upscaling e Qualidade", "Reescalado y Calidad"),
        "UPSCALING & QUALITY" => ("UPSCALING E QUALIDADE", "REESCALADO Y CALIDAD"),
        "Engine & Memory" => ("Motor e Memória", "Motor y Memoria"),
        "ENGINE & MEMORY" => ("MOTOR E MEMÓRIA", "MOTOR Y MEMORIA"),
        "Game & Cache" => ("Jogo e Cache", "Juego y Caché"),
        "GAME & CACHE" => ("JOGO E CACHE", "JUEGO Y CACHÉ"),
        "Gameplay & Startup" => ("Jogabilidade e Início", "Jugabilidad e Inicio"),
        "GAMEPLAY & STARTUP" => ("JOGABILIDADE E INÍCIO", "JUGABILIDAD E INICIO"),
        "Engine & Cache" => ("Motor e Cache", "Motor y Caché"),
        "ENGINE & CACHE" => ("MOTOR E CACHE", "MOTOR Y CACHÉ"),
        "Launch Overrides" => ("Overrides de Início", "Overrides de Inicio"),
        "Keyboard & mouse controls" => ("Controles de teclado e mouse", "Controles de teclado y ratón"),
        "KEYBOARD & MOUSE CONTROLS" => ("TECLADO E MOUSE", "TECLADO Y RATÓN"),
        "CLEAR ALL" => ("LIMPAR TUDO", "BORRAR TODO"),
        "+ ADD OVERRIDE" => ("+ ADICIONAR OVERRIDE", "+ AÑADIR OVERRIDE"),
        "FLAGS" => ("FLAGS", "FLAGS"),
        "Select game_scarlett_master.exe to enable launching." => (
            "Selecione game_scarlett_master.exe para habilitar a inicialização.",
            "Selecciona game_scarlett_master.exe para habilitar el inicio.",
        ),
        "Browse \u{203a}" => ("Procurar \u{203a}", "Buscar \u{203a}"),
        "Rebuild needed" => ("Reconstrução necessária", "Reconstrucción necesaria"),
        "Renderer settings changed since last build" => (
            "Configurações do renderizador mudaram desde a última compilação",
            "Los ajustes del renderizador cambiaron desde la última compilación",
        ),
        "No overrides active" => ("Nenhum override ativo", "Ningún override activo"),
        "Game executable, startup, input & button prompts" => (
            "Executável do jogo, inicialização, controles e ícones de botões",
            "Ejecutable del juego, inicio, controles e iconos de botones",
        ),
        "Renderer presets, worker threads, shader cache & pagefile" => (
            "Presets do renderizador, threads, cache de shaders e pagefile",
            "Preajustes del renderizador, hilos, caché de shaders y pagefile",
        ),
        "Advanced VICTORY_* environment variables" => (
            "Variáveis de ambiente VICTORY_* avançadas",
            "Variables de entorno VICTORY_* avanzadas",
        ),
        // Gameplay & Startup (v0.3.0)
        "Game executable, boot behavior, controller prompts & run logging" => (
            "Executável do jogo, inicialização, ícones de botões e logs",
            "Ejecutable del juego, inicio, iconos de botones y logs",
        ),
        "Game executable, intro skip, button prompts, phone web apps, auto-warm, logs, and updates." => (
            "Executável do jogo, pular abertura, ícones de botões, apps do celular, auto-warm, logs e atualizações.",
            "Ejecutable del juego, saltar intro, iconos de botones, apps del móvil, auto-warm, logs y actualizaciones.",
        ),
        "Game executable" => ("Executável do jogo", "Ejecutable del juego"),
        "VERIFIED" => ("VERIFICADO", "VERIFICADO"),
        "Full PC KB+M: direct 1:1 raw mouse camera, W/S driving & free vehicle camera (F2/` locks mouse)." => (
            "Teclado e Mouse completos no PC: câmera 1:1 raw, direção W/S e câmera livre em veículos (F2/` trava o mouse).",
            "Teclado y ratón completos en PC: cámara 1:1 raw, conducción W/S y cámara libre en vehículos (F2/` bloquea el ratón).",
        ),
        "Enables full PC keyboard & mouse support: GTA V PC bindings (F2 or ` locks mouse look), unaccelerated Raw Input, direct 1:1 mouse camera, W/S keyboard driving, and free vehicle camera (auto hold)." => (
            "Ativa suporte completo a teclado e mouse no estilo GTA V PC (F2 ou ` trava o mouse), Raw Input sem aceleração, câmera 1:1 direta, direção W/S e câmera livre em veículos.",
            "Activa soporte completo de teclado y ratón estilo GTA V PC (F2 o ` bloquea el ratón), Raw Input sin aceleración, cámara 1:1 directa, conducción W/S y cámara libre.",
        ),
        "In-game HUD button glyphs (Xbox default, PlayStation, or Keyboard)." => (
            "Ícones de botões no HUD do jogo (Xbox padrão, PlayStation ou Teclado).",
            "Iconos de botones en el HUD del juego (Xbox predet., PlayStation o Teclado).",
        ),
        "Skips the 4K startup splash movie while leaving all in-game cutscenes untouched." => (
            "Pula o vídeo 4K de abertura mantendo todas as cutscenes do jogo intactas.",
            "Salta el video 4K de inicio manteniendo intactas todas las cinemáticas.",
        ),
        "Automatically translates stale shaders and warms used pipelines on launch." => (
            "Traduz shaders desatualizados e aquece pipelines usados automaticamente ao iniciar.",
            "Traduce shaders desactualizados y calienta pipelines usados automáticamente al iniciar.",
        ),
        "Saves a per-run diagnostic log in %LOCALAPPDATA%\\revictory\\logs." => (
            "Salva um log de diagnóstico por partida em %LOCALAPPDATA%\\revictory\\logs.",
            "Guarda un registro de diagnóstico por partida en %LOCALAPPDATA%\\revictory\\logs.",
        ),
        "Shows the Cheats trainer tab in the F1 menu." => (
            "Exibe a aba Cheats (trainer) no menu F1 dentro do jogo.",
            "Muestra la pestaña Cheats (trainer) en el menú F1 dentro del juego.",
        ),
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0)." => (
            "Exibe ou oculta a aba Cheats dentro do menu F1 no jogo (VICTORY_CHEATS=1/0).",
            "Muestra u oculta la pestaña Cheats dentro del menú F1 en el juego (VICTORY_CHEATS=1/0).",
        ),
        "Ultimate Edition" => ("Versão Ultimate", "Versión Ultimate"),
        "ULTIMATE EDITION" => ("VERSÃO ULTIMATE", "VERSIÓN ULTIMATE"),
        "Unlocks Ultimate Edition Upgrade content offline (VICTORY_OWNED=9PN4LLBR8RCH)." => (
            "Desbloqueia o conteúdo da Versão Ultimate offline (VICTORY_OWNED=9PN4LLBR8RCH).",
            "Desbloquea el contenido de la Versión Ultimate offline (VICTORY_OWNED=9PN4LLBR8RCH).",
        ),
        "Unlocks Ultimate Edition Upgrade content offline via xstore durable licence (VICTORY_OWNED=9PN4LLBR8RCH)." => (
            "Desbloqueia offline a licença da Versão Ultimate via xstore (VICTORY_OWNED=9PN4LLBR8RCH).",
            "Desbloquea offline la licencia de la Versión Ultimate vía xstore (VICTORY_OWNED=9PN4LLBR8RCH).",
        ),
        "Check GitHub Releases for newer runtime or launcher builds." => (
            "Verifica no GitHub Releases se há versões mais novas do runtime ou launcher.",
            "Comprueba en GitHub Releases si hay versiones más nuevas del runtime o launcher.",
        ),
        // Engine & Cache (v0.3.0)
        "Renderer profile, worker threads, pagefile health & shader caches" => (
            "Perfil do renderizador, threads, pagefile e caches de shaders",
            "Perfil del renderizador, hilos, pagefile y cachés de shaders",
        ),
        "Renderer presets, worker threads, in-place memory, pagefile health, and shader/pipeline caches." => (
            "Presets do renderizador, threads de trabalho, memória in-place, pagefile e caches de shaders/pipelines.",
            "Preajustes del renderizador, hilos de trabajo, memoria in-place, pagefile y cachés de shaders/pipelines.",
        ),
        "Renderer profile" => ("Perfil do renderizador", "Perfil del renderizador"),
        "Fast renderer, streaming limits, software page table & GPU optimizations." => (
            "Renderizador rápido, limites de streaming, tabela por software e otimizações de GPU.",
            "Renderizador rápido, límites de streaming, tabla por software y optimizaciones de GPU.",
        ),
        "Parallel command-list translation thread budget scaled to your CPU." => (
            "Orçamento de threads paralelas de tradução escalado para a sua CPU.",
            "Presupuesto de hilos paralelos de traducción escalado a tu CPU.",
        ),
        "Direct virtual memory window mapping for reduced CPU copy overhead." => (
            "Mapeamento direto de janela de memória virtual para reduzir cópias na CPU.",
            "Mapeo directo de ventana de memoria virtual para reducir copias en CPU.",
        ),
        // Launch Overrides & Modal (v0.3.0)
        "Custom VICTORY_* environment variables applied over all launcher settings." => (
            "Variáveis de ambiente VICTORY_* aplicadas acima das configurações do launcher.",
            "Variables de entorno VICTORY_* aplicadas sobre los ajustes del launcher.",
        ),
        "Search, add, edit, and remove custom VICTORY_* environment overrides." => (
            "Pesquise, adicione, edite e remova overrides de ambiente VICTORY_*.",
            "Busca, añade, edita y elimina overrides de entorno VICTORY_*.",
        ),
        "Search known VICTORY_* flags or add a custom launch override." => (
            "Pesquise flags VICTORY_* conhecidas ou adicione um override personalizado.",
            "Busca flags VICTORY_* conocidas o añade un override personalizado.",
        ),
        "Removes all custom launch overrides from the list." => (
            "Remove todos os overrides de inicialização da lista.",
            "Elimina todos los overrides de inicio de la lista.",
        ),
        "VARIABLE" => ("VARIÁVEL", "VARIABLE"),
        "VALUE" => ("VALOR", "VALOR"),
        "DESCRIPTION & QUICK VALUES" => ("DESCRIÇÃO E VALORES RÁPIDOS", "DESCRIPCIÓN Y VALORES RÁPIDOS"),
        "No launch overrides added" => ("Nenhum override adicionado", "Ningún override añadido"),
        "Click + ADD OVERRIDE above to search known VICTORY_* flags or add a custom variable." => (
            "Clique em + ADICIONAR OVERRIDE acima para buscar flags VICTORY_* ou adicionar uma variável.",
            "Haz clic en + AÑADIR OVERRIDE arriba para buscar flags VICTORY_* o añadir una variable.",
        ),
        "Custom Variable" => ("Variável Personalizada", "Variable Personalizada"),
        "Custom VICTORY_* environment override." => (
            "Override de ambiente VICTORY_* personalizado.",
            "Override de entorno VICTORY_* personalizado.",
        ),
        "Custom VICTORY_* environment override applied over all launcher settings." => (
            "Override de ambiente VICTORY_* aplicado acima de todas as configurações do launcher.",
            "Override de entorno VICTORY_* aplicado sobre todos los ajustes del launcher.",
        ),
        "(empty)" => ("(vazio)", "(vacío)"),
        "Click any Value box to edit inline \u{00b7} Press Enter when done \u{00b7} Scroll wheel to browse" => (
            "Clique em qualquer caixa de Valor para editar \u{00b7} Enter para confirmar \u{00b7} Roda do mouse para rolar",
            "Haz clic en cualquier caja de Valor para editar \u{00b7} Enter al terminar \u{00b7} Rueda para desplazarse",
        ),
        "Click any item to add \u{00b7} Esc to close" => (
            "Clique em qualquer item para adicionar \u{00b7} Esc para fechar",
            "Haz clic en cualquier elemento para añadir \u{00b7} Esc para cerrar",
        ),
        "ADD LAUNCH OVERRIDE" => ("ADICIONAR OVERRIDE DE INÍCIO", "AÑADIR OVERRIDE DE INICIO"),
        "CUSTOM FLAG" => ("FLAG CUSTOM.", "FLAG CUSTOM."),
        "+ ADD" => ("+ ADD", "+ AÑAD."),
        "ADDED" => ("ADICIONADO", "AÑADIDO"),
        "No matching flags found. Type any VICTORY_* name to add a custom override." => (
            "Nenhuma flag encontrada. Digite qualquer nome VICTORY_* para adicionar um override personalizado.",
            "No se encontraron flags. Escribe cualquier nombre VICTORY_* para añadir un override personalizado.",
        ),
        "Add custom environment override and edit its value in the list." => (
            "Adiciona um override personalizado e permite editar o valor na lista.",
            "Añade un override personalizado y permite editar su valor en la lista.",
        ),
        // Override Catalog Categories
        "All Categories" => ("Todas as Categorias", "Todas las Categorías"),
        "Display & Camera" => ("Tela e Câmera", "Pantalla y Cámara"),
        "Graphics & Lighting" => ("Gráficos e Iluminação", "Gráficos e Iluminación"),
        "Performance & GPU" => ("Desempenho e GPU", "Rendimiento y GPU"),
        "Memory & Streaming" => ("Memória e Streaming", "Memoria y Streaming"),
        "Gameplay & UI" => ("Jogabilidade e UI", "Jugabilidad e UI"),
        "Diagnostics" => ("Diagnósticos", "Diagnósticos"),
        // Override Catalog Descriptions (names & literal values kept intact)
        "Cap windowed client size without changing the internal render target." => (
            "Limita o tamanho da janela sem alterar a resolução interna de renderização.",
            "Limita el tamaño de la ventana sin cambiar el objetivo interno de renderizado.",
        ),
        "Exact frame-pacing interval in milliseconds (0 = uncapped, 16.667 = 60 fps)." => (
            "Intervalo exato de ritmo de quadros em ms (0 = sem limite, 16.667 = 60 fps).",
            "Intervalo exacto de fotogramas en ms (0 = sin límite, 16.667 = 60 fps).",
        ),
        "Force Hor+ ultrawide aspect-ratio patch (0 or 1)." => (
            "Força o patch de proporção ultrawide Hor+ (0 ou 1).",
            "Fuerza el parche de relación ultrawide Hor+ (0 o 1).",
        ),
        "Launch in borderless fullscreen over the primary display." => (
            "Inicia em tela cheia sem bordas no monitor principal.",
            "Inicia en pantalla completa sin bordes en el monitor principal.",
        ),
        "Explicit presentation resolution override (WxH or native)." => (
            "Força a resolução de exibição explicitamente (LxA ou native).",
            "Fuerza explícitamente la resolución de pantalla (AnxAl o native).",
        ),
        "Indirect lighting stand-in strength (0.0 disables, default 0.8)." => (
            "Intensidade da iluminação indireta substituta (0.0 desliga, padrão 0.8).",
            "Intensidad de iluminación indirecta sustituta (0.0 desactiva, predet. 0.8).",
        ),
        "Indoor air scatter limit multiplier (0 keeps stock game haze)." => (
            "Multiplicador do limite de dispersão aérea interna (0 mantém névoa original).",
            "Multiplicador del límite de dispersión aérea interior (0 mantiene niebla original).",
        ),
        "Reflection stand-in strength for non-RT indoor surfaces." => (
            "Intensidade dos reflexos substitutos em superfícies internas sem RT.",
            "Intensidad de reflejos sustitutos en superficies interiores sin RT.",
        ),
        "Geometry and world LOD distance multiplier (lower = sharper distance)." => (
            "Multiplicador de distância LOD de geometria e mundo (menor = mais nítido ao longe).",
            "Multiplicador de distancia LOD de geometría y mundo (menor = más nítido a distancia).",
        ),
        "Small-object culling distance multiplier." => (
            "Multiplicador de distância para ocultação (culling) de objetos pequenos.",
            "Multiplicador de distancia de ocultación (culling) de objetos pequeños.",
        ),
        "Toggle PostFX screen-edge vignette (0 = off, 1 = on)." => (
            "Alterna a vinheta PostFX nas bordas da tela (0 = desligado, 1 = ligado).",
            "Alterna la viñeta PostFX en los bordes de pantalla (0 = off, 1 = on).",
        ),
        "Toggle Depth of Field blur passes (0 = off, 1 = on)." => (
            "Alterna os passes de desfoque de Profundidade de Campo (0 = desligado, 1 = ligado).",
            "Alterna los pases de Profundidad de Campo (0 = off, 1 = on).",
        ),
        "Ray tracing shader preset override (e.g. nort)." => (
            "Substitui o preset de shaders de Ray Tracing (ex.: nort).",
            "Sustituye el preajuste de shaders de Ray Tracing (ej.: nort).",
        ),
        "Enable ray-tracing BVH builder and traced indirect lighting." => (
            "Ativa o construtor BVH de Ray Tracing e a iluminação indireta traçada.",
            "Activa el constructor BVH de Ray Tracing y la iluminación indirecta trazada.",
        ),
        "Split thin command-list translation across parallel worker threads (0 or 1)." => (
            "Divide a tradução de command-lists (thin) em paralelo entre threads (0 ou 1).",
            "Divide la traducción de listas de comandos (thin) en paralelo entre hilos (0 o 1).",
        ),
        "Use fast BMI2/AVX2 BC7 texture decompression path for streaming (0 or 1)." => (
            "Usa descompressão rápida BMI2/AVX2 de texturas BC7 no streaming (0 ou 1).",
            "Usa descompresión rápida BMI2/AVX2 de texturas BC7 en streaming (0 o 1).",
        ),
        "Comma-separated Store IDs of owned add-ons (9PN4LLBR8RCH = Ultimate Edition)." => (
            "Store IDs de add-ons separados por vírgula (9PN4LLBR8RCH = Versão Ultimate).",
            "Store IDs de complementos separados por coma (9PN4LLBR8RCH = Versión Ultimate).",
        ),
        "Command-list translator thin worker thread count." => (
            "Quantidade de threads thin para tradução de command-lists.",
            "Cantidad de hilos thin para traducción de listas de comandos.",
        ),
        "Wide parallel command translation worker count." => (
            "Quantidade de threads wide para tradução paralela ampla.",
            "Cantidad de hilos wide para traducción paralela amplia.",
        ),
        "Per-frame host pipeline wait budget in milliseconds." => (
            "Tempo máximo de espera por quadro para pipelines no host (ms).",
            "Tiempo máximo de espera por cuadro para pipelines en el host (ms).",
        ),
        "DXIL shader optimizer pass bitmask (0 disables passes)." => (
            "Máscara de bits dos passes do otimizador DXIL (0 desativa).",
            "Máscara de bits de los pases del optimizador DXIL (0 desactiva).",
        ),
        "Use native FP16 arithmetic in translated shaders." => (
            "Usa aritmética FP16 nativa nos shaders traduzidos.",
            "Usa aritmética FP16 nativa en los shaders traducidos.",
        ),
        "Shader recompilation optimization tier (0, 1, or 2)." => (
            "Nível de otimização da recompilação de shaders (0, 1 ou 2).",
            "Nivel de optimización de recompilación de shaders (0, 1 o 2).",
        ),
        "Pin a specific DXGI GPU adapter substring on multi-GPU systems." => (
            "Fixa uma GPU DXGI específica pelo nome em sistemas multi-GPU.",
            "Fija una GPU DXGI específica por nombre en sistemas multi-GPU.",
        ),
        "Force NVIDIA compatibility mode on or off (0 or 1)." => (
            "Força o modo de compatibilidade NVIDIA ligado ou desligado (0 ou 1).",
            "Fuerza el modo de compatibilidad NVIDIA activado o desactivado (0 o 1).",
        ),
        "In-place memory mode: 0 = off, 1 = windows, 2 = windows + buffers." => (
            "Modo de memória in-place: 0 = desligado, 1 = janelas, 2 = janelas + buffers.",
            "Modo de memoria in-place: 0 = off, 1 = ventanas, 2 = ventanas + buffers.",
        ),
        "VRAM budget for resident GPU buffers in MiB." => (
            "Orçamento de VRAM para buffers residentes na GPU em MiB.",
            "Presupuesto de VRAM para buffers residentes en GPU en MiB.",
        ),
        "Streaming texture ring capacity for title asset jobs." => (
            "Capacidade do anel de streaming de texturas para tarefas do jogo.",
            "Capacidad del anillo de streaming de texturas para tareas del juego.",
        ),
        "Texture pool allocation block granularity in MiB." => (
            "Tamanho do bloco de alocação do pool de texturas em MiB.",
            "Granularidad del bloque de asignación del pool de texturas en MiB.",
        ),
        "Skip Bink movies: intro (4K boot logo only), all, or 0." => (
            "Pular vídeos Bink: intro (só abertura 4K), all (todos) ou 0.",
            "Saltar videos Bink: intro (solo inicio 4K), all (todos) o 0.",
        ),
        "In-game button prompt icons (xbox, playstation, or keyboard)." => (
            "Ícones de botões no jogo (xbox, playstation ou keyboard).",
            "Iconos de botones en juego (xbox, playstation o keyboard).",
        ),
        "GTA V PC-style keyboard & mouse bindings (F2 or ` toggles mouse look)." => (
            "Mapeamento de teclado e mouse estilo GTA V PC (F2 ou ` alterna câmera do mouse).",
            "Controles de teclado y ratón estilo GTA V PC (F2 o ` alterna cámara de ratón).",
        ),
        "Native 1:1 mouse camera (direct = raw deltas, 0 = right-stick smoothing)." => (
            "Câmera nativa 1:1 no mouse (direct = deltas puros, 0 = suavização de analógico).",
            "Cámara nativa 1:1 de ratón (direct = deltas puros, 0 = suavizado de stick).",
        ),
        "Radians per raw mouse count for direct 1:1 mouse camera." => (
            "Radianos por unidade raw do mouse para a câmera direta 1:1.",
            "Radianes por conteo raw del ratón para la cámara directa 1:1.",
        ),
        "Use unaccelerated Win32 Raw Input mouse counts (0 forces cursor deltas)." => (
            "Usa leitura Win32 Raw Input sem aceleração (0 força deltas do cursor).",
            "Usa lectura Win32 Raw Input sin aceleración (0 fuerza deltas del cursor).",
        ),
        "Stick-mode mouse-look sensitivity multiplier (used in wheels/menus)." => (
            "Multiplicador de sensibilidade do mouse no modo analógico (menus/rodas).",
            "Multiplicador de sensibilidad del ratón en modo stick (menús/ruedas).",
        ),
        "Invert vertical mouse look axis (0 = normal, 1 = inverted)." => (
            "Inverte o eixo vertical da câmera no mouse (0 = normal, 1 = invertido).",
            "Invierte el eje vertical de la cámara con ratón (0 = normal, 1 = invertido).",
        ),
        "In cars/bikes/boats: W/S gas/brake, Shift/Ctrl lean, LMB/RMB shoulders." => (
            "Em carros/motos/barcos: W/S acelera/freia, Shift/Ctrl inclina, LMB/RMB ombros.",
            "En autos/motos/barcos: W/S acelera/frena, Shift/Ctrl inclina, LMB/RMB hombros.",
        ),
        "Vehicle follow camera auto-centering: 0 = free, auto = 1.5s hold, 1 = stock." => (
            "Autocentralização da câmera em veículos: 0 = livre, auto = segura 1.5s, 1 = original.",
            "Autocentrado de cámara en vehículos: 0 = libre, auto = espera 1.5s, 1 = original.",
        ),
        "Show the Cheats tab in the F1 in-game overlay menu." => (
            "Mostra a aba Cheats no menu overlay F1 dentro do jogo.",
            "Muestra la pestaña Cheats en el menú overlay F1 dentro del juego.",
        ),
        "Enable Dev & Live Tunables tabs in the F1 overlay menu." => (
            "Ativa as abas Dev e Tunables ao vivo no menu overlay F1.",
            "Activa las pestañas Dev y Tunables en vivo en el menú overlay F1.",
        ),
        "Enable or disable the in-game F1/F3 overlay completely." => (
            "Ativa ou desativa completamente o overlay F1/F3 no jogo.",
            "Activa o desactiva por completo el overlay F1/F3 en el juego.",
        ),
        "Enable custom WebView2 apps on the in-game 3D phone." => (
            "Ativa os aplicativos WebView2 no celular 3D do jogo.",
            "Activa las aplicaciones WebView2 en el teléfono 3D del juego.",
        ),
        "Toggle Discord Rich Presence reporting (0 = off, 1 = on)." => (
            "Alterna o status no Discord Rich Presence (0 = desligado, 1 = ligado).",
            "Alterna el estado en Discord Rich Presence (0 = off, 1 = on).",
        ),
        "Enable D3D12 DRED breadcrumbs for GPU crash triage." => (
            "Ativa breadcrumbs D3D12 DRED para diagnóstico de crashes de GPU.",
            "Activa breadcrumbs D3D12 DRED para diagnóstico de fallos de GPU.",
        ),
        "Log slow-present frame hitch diagnostics (>150 ms) to the run log." => (
            "Registra diagnósticos de travadas lentas de quadro (>150 ms) no log.",
            "Registra diagnósticos de tirones lentos de cuadro (>150 ms) en el log.",
        ),
        "Scanning game files..." => ("Escaneando arquivos do jogo...", "Escaneando archivos del juego..."),
        "All pipelines already up to date" => ("Todos os pipelines já estão atualizados", "Todos los pipelines ya están al día"),
        "Languages" => ("Idiomas", "Idiomas"),
        "LANGUAGES" => ("IDIOMAS", "IDIOMAS"),

        // ====================================================================
        // Launcher — Play Hub & Bottom Dock
        // ====================================================================
        "LAUNCH" => ("INICIAR", "INICIAR"),
        "Quit" => ("Sair", "Salir"),
        "Hide cursor" => ("Ocultar cursor", "Ocultar cursor"),
        "Move: ON" => ("Mover: ON", "Mover: ON"),
        "Move: OFF" => ("Mover: OFF", "Mover: OFF"),
        "Left" => ("Esq.", "Izq."),
        "Right" => ("Dir.", "Der."),
        "Float" => ("Flutuar", "Flotar"),
        "Last run" => ("Última execução", "Última ejecución"),
        "Cheats tab (F1)" => ("Aba Cheats (F1)", "Pestaña Cheats (F1)"),
        "CHEATS TAB (F1)" => ("ABA CHEATS (F1)", "PESTAÑA CHEATS (F1)"),
        "Shows the Cheats trainer tab in the F1 menu (OFF by default)." => (
            "Exibe a aba Cheats (trainer) no menu F1 (desligada por padrão).",
            "Muestra la pestaña Cheats (trainer) en el menú F1 (desactivada por defecto).",
        ),
        "Shows or hides the Cheats trainer tab inside the in-game F1 overlay (VICTORY_CHEATS=1/0). Off by default." => (
            "Exibe ou oculta a aba Cheats dentro do menu F1 no jogo (VICTORY_CHEATS=1/0). Desligada por padrão.",
            "Muestra u oculta la pestaña Cheats dentro del menú F1 en el juego (VICTORY_CHEATS=1/0). Desactivada por defecto.",
        ),
        "Phone web apps" => ("Apps web no celular", "Apps web en el móvil"),
        "PHONE WEB APPS" => ("APPS WEB NO CELULAR", "APPS WEB EN EL MÓVIL"),
        "Adds live WebView2 YouTube & DuckDuckGo apps to the in-game 3D phone." => (
            "Adiciona YouTube e DuckDuckGo ao vivo (WebView2) no celular 3D do jogo.",
            "Añade YouTube y DuckDuckGo en vivo (WebView2) al teléfono 3D del juego.",
        ),
        "Adds live YouTube & DuckDuckGo apps (via Edge WebView2) to the in-game 3D phone home screen (VICTORY_PHONE_YOUTUBE=1). Off by default." => (
            "Adiciona apps ao vivo do YouTube e DuckDuckGo (via Edge WebView2) na tela inicial do celular 3D do jogo (VICTORY_PHONE_YOUTUBE=1). Desligado por padrão.",
            "Añade apps en vivo de YouTube y DuckDuckGo (vía Edge WebView2) a la pantalla de inicio del teléfono 3D del juego (VICTORY_PHONE_YOUTUBE=1). Desactivado por defecto.",
        ),
        "Enabled automatically on NVIDIA GPUs. NVIDIA support is still work in progress and may have visual or stability bugs." => (
            "Ativado automaticamente em GPUs NVIDIA. O suporte NVIDIA ainda está em desenvolvimento e pode apresentar bugs visuais ou de estabilidade.",
            "Activado automáticamente en GPUs NVIDIA. El soporte NVIDIA aún está en desarrollo y puede presentar fallos visuales o de estabilidad.",
        ),
        "LOCATE GAME" => ("LOCALIZAR JOGO", "UBICAR JUEGO"),
        "WARM FIRST" => ("AQUECER CACHE", "CALENTAR CACHÉ"),
        "CANCEL" => ("CANCELAR", "CANCELAR"),
        "STARTING..." => ("INICIANDO...", "INICIANDO..."),
        "RUNNING" => ("EM EXECUÇÃO", "EN EJECUCIÓN"),
        "READY TO LAUNCH" => ("PRONTO PARA JOGAR", "LISTO PARA JUGAR"),
        "WORKING" => ("PROCESSANDO", "PROCESANDO"),
        "GAME EXECUTABLE MISSING" => ("EXECUTÁVEL DO JOGO AUSENTE", "FALTA EJECUTABLE DEL JUEGO"),
        "CACHE NEEDS WARM" => ("CACHE PRECISA AQUECER", "LA CACHÉ NECESITA CALENTAR"),
        "PAGEFILE ATTENTION" => ("ATENÇÃO À PAGINAÇÃO", "ATENCIÓN AL PAGEFILE"),
        "Checking cache..." => ("Analisando cache...", "Comprobando caché..."),
        "Done." => ("Concluído.", "Listo."),
        "Ready." => ("Pronto.", "Listo."),
        "NVIDIA GPU SUPPORT IS WIP  ·  AUTO-COMPATIBILITY ACTIVE" => (
            "GPU NVIDIA (WIP)  ·  COMPATIBILIDADE AUTOMÁTICA ATIVA",
            "GPU NVIDIA (WIP)  ·  COMPATIBILIDAD AUTOMÁTICA ACTIVA",
        ),
        "XBOX SERIES X  ·  DIRECT3D 12 RUNTIME  ·  F1 OVERLAY & F3 TELEMETRY" => (
            "XBOX SERIES X  ·  RUNTIME DIRECT3D 12  ·  MENU F1 & TELEMETRIA F3",
            "XBOX SERIES X  ·  RUNTIME DIRECT3D 12  ·  MENÚ F1 Y TELEMETRÍA F3",
        ),
        "XBOX SERIES S  ·  DIRECT3D 12 RUNTIME  ·  F1 OVERLAY & F3 TELEMETRY" => (
            "XBOX SERIES S  ·  RUNTIME DIRECT3D 12  ·  MENU F1 & TELEMETRIA F3",
            "XBOX SERIES S  ·  RUNTIME DIRECT3D 12  ·  MENÚ F1 Y TELEMETRÍA F3",
        ),
        "SAVE PROFILE" => ("PERFIL DE SAVE", "PERFIL DE GUARDADO"),
        "Manage ›" => ("Gerenciar ›", "Gestionar ›"),
        "DISPLAY & UPSCALING" => ("TELA E UPSCALING", "PANTALLA Y REESCALADO"),
        "Configure ›" => ("Configurar ›", "Configurar ›"),
        "SHADER & CACHE" => ("SHADERS E CACHE", "SHADERS Y CACHÉ"),
        "Inspect ›" => ("Inspecionar ›", "Inspeccionar ›"),
        "TARGET" => ("ALVO", "OBJETIVO"),
        "Empty save" => ("Save vazio", "Guardado vacío"),
        "Default (Player)" => ("Padrão (Jogador)", "Predeterminado (Jugador)"),
        "Fast Renderer" => ("Renderizador Rápido", "Renderizador Rápido"),
        "Safe Mode" => ("Modo Seguro", "Modo Seguro"),
        "Borderless · F1" => ("Sem Bordas · F1", "Sin Bordes · F1"),
        "Windowed · F1" => ("Janela · F1", "Ventana · F1"),
        "OFF" => ("OFF", "OFF"),
        "ON" => ("ON", "ON"),

        // ====================================================================
        // Launcher — Display & Output
        // ====================================================================
        "Presentation resolution, Hor+ ultrawide patch & frame pacing" => (
            "Resolução de saída, patch ultrawide Hor+ e controle de FPS",
            "Resolución de salida, parche ultrawide Hor+ y límite de FPS",
        ),
        "Output resolution" => ("Resolução de saída", "Resolución de salida"),
        "OUTPUT RESOLUTION" => ("RESOLUÇÃO DE SAÍDA", "RESOLUCIÓN DE SALIDA"),
        "Ultrawide Hor+ patch" => ("Patch Ultrawide Hor+", "Parche Ultrawide Hor+"),
        "ULTRAWIDE HOR+ PATCH" => ("PATCH ULTRAWIDE HOR+", "PARCHE ULTRAWIDE HOR+"),
        "Frame cap" => ("Limite de FPS", "Límite de FPS"),
        "FRAME CAP" => ("LIMITE DE FPS", "LÍMITE DE FPS"),
        "Borderless fullscreen" => ("Tela cheia sem bordas", "Pantalla completa sin bordes"),
        "BORDERLESS FULLSCREEN" => ("TELA CHEIA SEM BORDAS", "PANTALLA COMPLETA SIN BORDES"),
        "Console target" => ("Console alvo", "Consola objetivo"),
        "CONSOLE TARGET" => ("CONSOLE ALVO", "CONSOLA OBJETIVO"),
        "ACTIVE OUTPUT SUMMARY" => ("RESUMO DA SAÍDA ATIVA", "RESUMEN DE SALIDA ACTIVA"),
        "OUTPUT" => ("SAÍDA", "SALIDA"),
        "RENDER" => ("RENDER", "RENDER"),
        "ASPECT" => ("PROPORÇÃO", "ASPECTO"),
        "Native / Dynamic" => ("Nativo / Dinâmico", "Nativo / Dinámico"),
        "SHORTCUT" => ("ATALHO", "ATAJO"),
        "Q/E tabs · Esc Home" => ("Abas Q/E · Esc Início", "Pestañas Q/E · Esc Inicio"),
        "SYNC" => ("SINCRONIA", "SINCRONÍA"),
        "Shared with F1 menu" => ("Sincronizado com o menu F1", "Sincronizado con el menú F1"),
        "ACTIVE" => ("ATIVO", "ACTIVO"),

        // ====================================================================
        // Launcher — Upscaling & Quality
        // ====================================================================
        "PC upscaler, frame generation, ray tracing & visual presets" => (
            "Upscaler de PC, geração de quadros, ray tracing e presets visuais",
            "Reescalado de PC, generación de fotogramas, ray tracing y ajustes visuales",
        ),
        "NVIDIA DLSS / AMD FSR, frame generation, ray tracing & PC High" => (
            "NVIDIA DLSS / AMD FSR, geração de quadros, ray tracing e PC High",
            "NVIDIA DLSS / AMD FSR, generación de fotogramas, ray tracing y PC Alto",
        ),
        "16:9 Standard" => ("16:9 Padrão", "16:9 Estándar"),
        "HOR+ PATCH" => ("PATCH HOR+", "PARCHE HOR+"),
        "16:9 stock" => ("16:9 original", "16:9 original"),
        "RENDER TARGET" => ("ALVO DE RENDER", "OBJETIVO DE RENDER"),
        "Upscaler input" => ("Entrada do upscaler", "Entrada de reescalado"),
        "SHADER CACHE" => ("CACHE DE SHADERS", "CACHÉ DE SHADERS"),
        "No rebuild" => ("Sem recompilar", "Sin recompilar"),
        "Resolution safe" => ("Seguro p/ resolução", "Seguro p/ resolución"),
        "3840\u{00d7}2160 (4K \u{00b7} Default)" => ("3840\u{00d7}2160 (4K \u{00b7} Padrão)", "3840\u{00d7}2160 (4K \u{00b7} Predet.)"),
        "Native (Monitor)" => ("Nativo (Monitor)", "Nativo (Monitor)"),
        "Game's own upscaler" => ("Upscaler do Jogo", "Reescalador del Juego"),
        "Quality (1440p to 4K)" => ("Qualidade (1440p para 4K)", "Calidad (1440p a 4K)"),
        "Balanced (1270p to 4K)" => ("Balanceado (1270p para 4K)", "Equilibrado (1270p a 4K)"),
        "Performance (1080p to 4K)" => ("Desempenho (1080p para 4K)", "Rendimiento (1080p a 4K)"),
        "Ultra Performance (720p to 4K)" => ("Ultra Desempenho (720p para 4K)", "Ultra Rendimiento (720p a 4K)"),
        "Native (100% Native AA)" => ("Nativo (100% AA Nativo)", "Nativo (100% AA Nativo)"),
        "Upscaler tier" => ("Qualidade do upscaler", "Nivel de reescalado"),
        "UPSCALER TIER" => ("QUALIDADE DO UPSCALER", "NIVEL DE REESCALADO"),
        "Upscaler engine" => ("Motor de upscaling", "Motor de reescalado"),
        "UPSCALER ENGINE" => ("MOTOR DE UPSCALING", "MOTOR DE REESCALADO"),
        "Frame generation" => ("Geração de quadros (FG)", "Generación de fotogramas (FG)"),
        "FRAME GENERATION" => ("GERAÇÃO DE QUADROS", "GENERACIÓN DE FOTOGRAMAS"),
        "Generated by" => ("Gerado por", "Generado por"),
        "GENERATED BY" => ("GERADO POR", "GENERADO POR"),
        "Ray-traced lighting" => ("Iluminação Ray Tracing", "Iluminación Ray Tracing"),
        "RAY-TRACED LIGHTING" => ("ILUMINAÇÃO RAY TRACING", "ILUMINACIÓN RAY TRACING"),
        "PC High quality preset" => ("Preset de qualidade PC High", "Preajuste de calidad PC Alto"),
        "PC HIGH QUALITY PRESET" => ("PRESET PC HIGH", "PREAJUSTE PC ALTO"),

        // ====================================================================
        // Launcher — Engine & Memory
        // ====================================================================
        "RENDERER & ENGINE" => ("RENDERIZADOR E MOTOR", "RENDERIZADOR Y MOTOR"),
        "DIAGNOSTICS & OVERRIDES" => ("DIAGNÓSTICO E OVERRIDES", "DIAGNÓSTICO Y OVERRIDES"),
        "LAUNCH OVERRIDES" => ("OVERRIDES DE INICIALIZAÇÃO", "OVERRIDES DE INICIO"),
        "FAST (REC.)" => ("RÁPIDO (REC.)", "RÁPIDO (REC.)"),
        "SAFE MODE" => ("MODO SEGURO", "MODO SEGURO"),
        "DEFAULTS" => ("PADRÃO", "RESTABLECER"),
        "Worker threads" => ("Threads de trabalho", "Hilos de trabajo"),
        "WORKER THREADS" => ("THREADS DE TRABALHO", "HILOS DE TRABAJO"),
        "In-place memory" => ("Memória in-place", "Memoria in-place"),
        "IN-PLACE MEMORY" => ("MEMÓRIA IN-PLACE", "MEMORIA IN-PLACE"),
        "Individual renderer flags" => ("Flags individuais do renderizador", "Flags individuales del renderizador"),
        "INDIVIDUAL RENDERER FLAGS" => ("FLAGS DO RENDERIZADOR", "FLAGS DEL RENDERIZADOR"),
        "Fast renderer" => ("Renderizador rápido", "Renderizador rápido"),
        "Larger streaming limits" => ("Limites de streaming ampliados", "Límites de streaming ampliados"),
        "Software page table" => ("Tabela de páginas por software", "Tabla de páginas por software"),
        "Extra GPU optimizations" => ("Otimizações extras de GPU", "Optimizaciones extra de GPU"),
        "Write run logs" => ("Gravar logs de execução", "Guardar logs de ejecución"),
        "WRITE RUN LOGS" => ("GRAVAR LOGS", "GUARDAR LOGS"),
        "OPEN LOGS FOLDER" => ("ABRIR PASTA DE LOGS", "ABRIR CARPETA DE LOGS"),
        "PAGEFILE SETUP" => ("CONFIGURAR PAGEFILE", "CONFIGURAR PAGEFILE"),
        "NVIDIA COMPATIBILITY MODE" => ("MODO DE COMPATIBILIDADE NVIDIA", "MODO DE COMPATIBILIDAD NVIDIA"),
        "Renderer presets, worker threads, pagefile health & overrides" => (
            "Presets do renderizador, threads de trabalho, pagefile e overrides",
            "Preajustes del renderizador, hilos de trabajo, pagefile y overrides",
        ),
        "Windows pagefile" => ("Paginação do Windows", "Paginación de Windows"),
        "WINDOWS PAGEFILE" => ("PAGINAÇÃO DO WINDOWS", "PAGINACIÓN DE WINDOWS"),
        "Pagefile OK (32 GB+)" => ("Pagefile OK (32 GB+)", "Pagefile OK (32 GB+)"),
        "Semicolon-separated VICTORY_* variables applied over all other settings." => (
            "Variáveis VICTORY_* separadas por ponto e vírgula, aplicadas acima das demais.",
            "Variables VICTORY_* separadas por punto y coma, aplicadas sobre el resto.",
        ),
        "Off" => ("Desligado", "Desactivado"),
        "Windows (1)" => ("Janelas (1)", "Ventanas (1)"),
        "Windows + Buffers (2)" => ("Janelas + Buffers (2)", "Ventanas + Buffers (2)"),
        "IN-GAME F1 OVERLAY SYNC" => ("SINCRONIA COM O MENU F1 NO JOGO", "SINCRONÍA CON EL MENÚ F1 EN JUEGO"),
        "Upscaler tier, FSR 3.1 / FSR 4 version, frame generation, and frame cap stay synced live with the in-game F1 drawer." => (
            "Qualidade do upscaler, versão FSR 3.1 / FSR 4, geração de quadros e limite de FPS ficam sincronizados ao vivo com o menu F1.",
            "Nivel de reescalado, versión FSR 3.1 / FSR 4, generación de fotogramas y límite de FPS se sincronizan en vivo con el menú F1.",
        ),
        "Presentation resolution — non-16:9 automatically enables Hor+ ultrawide." => (
            "Resolução de exibição — formatos não-16:9 ativam o ultrawide Hor+ automaticamente.",
            "Resolución de pantalla — formatos no 16:9 activan ultrawide Hor+ automáticamente.",
        ),
        "True Hor+ camera perspective for 16:10, 21:9, and 32:9 monitors without stretch." => (
            "Perspectiva de câmera Hor+ real para monitores 16:10, 21:9 e 32:9 sem esticar.",
            "Perspectiva de cámara Hor+ real para monitores 16:10, 21:9 y 32:9 sin estirar.",
        ),
        "Target framerate cap; synced live with the in-game F1 overlay." => (
            "Limite de FPS alvo; sincronizado ao vivo com o overlay F1 no jogo.",
            "Límite de FPS objetivo; sincronizado en vivo con el overlay F1 en juego.",
        ),
        "Borderless fullscreen window matching your desktop display." => (
            "Janela em tela cheia sem bordas na resolução da sua área de trabalho.",
            "Ventana en pantalla completa sin bordes a la resolución del escritorio.",
        ),
        "Emulated console profile (internal resolution targets and memory tier)." => (
            "Perfil de console emulado (resolução interna alvo e nível de memória).",
            "Perfil de consola emulada (resolución interna objetivo y nivel de memoria).",
        ),
        "PC upscaling render tier (NVIDIA DLSS or AMD FSR) in place of the game's." => (
            "Nível de upscaling de PC (NVIDIA DLSS ou AMD FSR) no lugar do original do jogo.",
            "Nivel de reescalado de PC (NVIDIA DLSS o AMD FSR) en lugar del original.",
        ),
        "Active upscaling backend (NVIDIA DLSS via Streamline, AMD FSR 4, or FSR 3.1)." => (
            "Motor de upscaling ativo (NVIDIA DLSS via Streamline, AMD FSR 4 ou FSR 3.1).",
            "Motor de reescalado activo (NVIDIA DLSS vía Streamline, AMD FSR 4 o FSR 3.1).",
        ),
        "Interpolates generated frames between real frames (requires a PC upscaler)." => (
            "Interpola quadros gerados entre quadros reais (requer um upscaler de PC).",
            "Interpola fotogramas generados entre reales (requiere un reescalador de PC).",
        ),
        "Selects DLSS Frame Generation (2x/3x/4x + Reflex) or AMD FSR Frame Gen." => (
            "Seleciona DLSS Frame Generation (2×/3×/4× + Reflex) ou AMD FSR Frame Gen.",
            "Selecciona DLSS Frame Generation (2×/3×/4× + Reflex) o AMD FSR Frame Gen.",
        ),
        "Enables the title's ray-traced indirect illumination (~30% heavier GPU load)." => (
            "Ativa a iluminação indireta por Ray Tracing do jogo (~30% mais carga na GPU).",
            "Activa la iluminación indirecta por Ray Tracing del juego (~30% más carga de GPU).",
        ),
        "Tuned PC High quality tiers, small-object cull 1.35, and 0.85 LOD scale." => (
            "Níveis PC High ajustados, cull de objetos pequenos 1.35 e escala de LOD 0.85.",
            "Niveles PC Alto ajustados, cull de objetos pequeños 1.35 y escala LOD 0.85.",
        ),
        "Enables the recommended fast renderer, expanded streaming limits, software page table, and GPU optimizations." => (
            "Ativa o renderizador rápido recomendado, limites de streaming ampliados, tabela de páginas por software e otimizações de GPU.",
            "Activa el renderizador rápido recomendado, límites de streaming ampliados, tabla de páginas por software y optimizaciones de GPU.",
        ),
        "Turns newer optimizations off: the first preset to try if something goes wrong." => (
            "Desativa otimizações mais novas: o primeiro preset para testar se algo der errado.",
            "Desactiva optimizaciones recientes: el primer preajuste a probar si algo falla.",
        ),
        "Restores all settings recommended for your detected GPU while keeping your game path and save profile." => (
            "Restaura todas as configurações recomendadas para sua GPU mantendo o caminho do jogo e seu perfil de save.",
            "Restaura todos los ajustes recomendados para tu GPU manteniendo la ruta del juego y tu perfil de guardado.",
        ),
        "Command-list translator (thin) and host-copy refresh (wide) threads. Auto scales to your CPU core count." => (
            "Threads de tradução de command-lists (thin) e cópias do host (wide). Auto ajusta conforme os núcleos da sua CPU.",
            "Hilos de traducción de listas de comandos (thin) y copias del host (wide). Auto escala según los núcleos de tu CPU.",
        ),
        "Exposes title RAM directly to the GPU (ID3D12Device13) instead of shadow-copying it. Pins up to 4 GiB of RAM up front; no shader rebuild needed." => (
            "Expõe a RAM do jogo direto para a GPU (ID3D12Device13) sem cópia espelho. Reserva até 4 GiB de RAM; não exige recompilar shaders.",
            "Expone la RAM del juego directo a la GPU (ID3D12Device13) sin copia espejo. Reserva hasta 4 GiB de RAM; no requiere recompilar shaders.",
        ),
        "Show or hide individual renderer switches (Fast renderer, Streaming limits, Soft page table, Extra GPU optimizations)." => (
            "Mostra ou oculta as chaves individuais do renderizador (Renderizador rápido, Limites de streaming, Tabela por software, Otimizações extras).",
            "Muestra u oculta interruptores individuales del renderizador (Renderizador rápido, Streaming, Tabla por software, Optimizaciones extra).",
        ),
        "The renderer settings measured to save time. Recommended." => (
            "Configurações do renderizador medidas para economizar tempo de quadro. Recomendado.",
            "Ajustes del renderizador medidos para ahorrar tiempo de cuadro. Recomendado.",
        ),
        "The game's streaming limits raised from the console's. Recommended." => (
            "Eleva os limites de streaming do jogo acima do padrão de console. Recomendado.",
            "Eleva los límites de streaming del juego sobre el estándar de consola. Recomendado.",
        ),
        "Streams through a page table of ours: no freezes while driving. Recommended." => (
            "Faz streaming via tabela de páginas própria: evita travamentos ao dirigir. Recomendado.",
            "Hace streaming con tabla de páginas propia: evita congelamientos al conducir. Recomendado.",
        ),
        "Enables full GPU optimizations: port 5 CBVs, ReBAR mapped windows, safe fast-math + native FP16, surgical recomp, no-RT GI preset when RT is off, and barrier joining." => (
            "Ativa otimizações completas de GPU: 5 CBVs, janelas ReBAR, fast-math seguro + FP16 nativo, recomp cirúrgica, GI sem RT quando RT está off e junção de barreiras.",
            "Activa optimizaciones completas de GPU: 5 CBVs, ventanas ReBAR, fast-math seguro + FP16 nativo, recomp quirúrgica, GI sin RT y unión de barreras.",
        ),
        "Saves a log of each run in %LOCALAPPDATA%\\revictory\\logs." => (
            "Salva um log detalhado de cada partida na pasta de logs.",
            "Guarda un registro detallado de cada partida en la carpeta de logs.",
        ),
        "Opens the folder where run logs and launcher output are kept." => (
            "Abre a pasta onde ficam salvos os logs das partidas e do launcher.",
            "Abre la carpeta donde se guardan los logs de partidas y del launcher.",
        ),
        "Checks your Windows pagefile (32 GB+ recommended to prevent streaming stutter and OOM crashes) and helps configure it automatically or manually." => (
            "Verifica o pagefile do Windows (32 GB+ recomendados para evitar engasgos de streaming e crashes por falta de RAM) e ajuda a configurar.",
            "Comprueba el pagefile de Windows (32 GB+ recomendados para evitar tirones y cierres por falta de RAM) y ayuda a configurarlo.",
        ),

        // ====================================================================
        // Launcher — Game & Cache
        // ====================================================================
        "GAME EXECUTABLE & STARTUP" => ("EXECUTÁVEL DO JOGO E INICIALIZAÇÃO", "EJECUTABLE DEL JUEGO E INICIO"),
        "BINARY VERIFIED" => ("BINÁRIO VERIFICADO", "BINARIO VERIFICADO"),
        "NOT SELECTED" => ("NÃO SELECIONADO", "NO SELECCIONADO"),
        "BROWSE" => ("PROCURAR", "BUSCAR"),
        "Button prompts" => ("Ícones de botões", "Iconos de botones"),
        "BUTTON PROMPTS" => ("ÍCONES DE BOTÕES", "ICONOS DE BOTONES"),
        "Xbox (Default)" => ("Xbox (Padrão)", "Xbox (Predeterminado)"),
        "Keyboard" => ("Teclado", "Teclado"),
        "Xbox stock icons (default)" => ("Ícones Xbox originais (padrão)", "Iconos Xbox originales (predet.)"),
        "Replaces the game's Xbox controller button icons with PlayStation symbols or keyboard key caps (VICTORY_PROMPTS)." => (
            "Substitui os ícones de botões Xbox do jogo por símbolos PlayStation (DualSense) ou teclas do teclado (VICTORY_PROMPTS).",
            "Reemplaza los iconos de botones Xbox del juego por símbolos PlayStation (DualSense) o teclas de teclado (VICTORY_PROMPTS).",
        ),
        "RAM almost full: Windows uses the disk" => (
            "RAM quase cheia: Windows usando o disco",
            "RAM casi llena: Windows usa el disco",
        ),
        "Skip starting intro" => ("Pular vídeo de abertura", "Saltar intro inicial"),
        "SKIP STARTING INTRO" => ("PULAR ABERTURA", "SALTAR INTRO INICIAL"),
        "Skips only the 4K startup intro movie." => (
            "Pula apenas o vídeo 4K de abertura do jogo.",
            "Salta solo el video 4K de inicio del juego.",
        ),
        "Auto-warm before playing" => ("Auto-aquecer antes de jogar", "Auto-calentar antes de jugar"),
        "AUTO-WARM BEFORE PLAYING" => ("AUTO-AQUECER CACHE", "AUTO-CALENTAR CACHÉ"),
        "Translates shaders & warms pipelines before launch." => (
            "Traduz shaders e aquece pipelines antes de iniciar.",
            "Traduce shaders y calienta pipelines antes de iniciar.",
        ),
        "SHADERS & PIPELINE CACHE" => ("CACHE DE SHADERS E PIPELINES", "CACHÉ DE SHADERS Y PIPELINES"),
        "TRANSLATED SHADERS" => ("SHADERS TRADUZIDOS", "SHADERS TRADUCIDOS"),
        "USED PIPELINES" => ("PIPELINES USADOS", "PIPELINES USADOS"),
        "Matches current renderer flags" => (
            "Compatível com as flags atuais do renderizador",
            "Compatible con las flags actuales del renderizador",
        ),
        "Ready for stutter-free launch" => (
            "Pronto para iniciar sem engasgos",
            "Listo para iniciar sin tirones",
        ),
        "Not translated" => ("Não traduzido", "Sin traducir"),
        "Run Translate Shaders first" => ("Execute Traduzir Shaders primeiro", "Ejecuta Traducir Shaders primero"),
        "None recorded" => ("Nenhum registrado", "Ninguno registrado"),
        "Populates after first play or Warm All" => (
            "Preenchido após a primeira partida ou Aquecer Tudo",
            "Se llena tras la primera partida o Calentar Todo",
        ),
        "TRANSLATE SHADERS" => ("TRADUZIR SHADERS", "TRADUCIR SHADERS"),
        "WARM USED" => ("AQUECER USADOS", "CALENTAR USADOS"),
        "WARM ALL" => ("AQUECER TUDO", "CALENTAR TODO"),
        "CLEAR CACHES" => ("LIMPAR CACHES", "LIMPIAR CACHÉS"),
        "CHECK FOR UPDATES" => ("VERIFICAR ATUALIZAÇÕES", "BUSCAR ACTUALIZACIONES"),
        "Cache empty — Translate & Warm needed" => (
            "Cache vazio — precisa Traduzir e Aquecer",
            "Caché vacía — necesita Traducir y Calentar",
        ),
        "Shaders out of date for current settings" => (
            "Shaders desatualizados para as configurações atuais",
            "Shaders desactualizados para los ajustes actuales",
        ),
        "Game executable missing" => ("Executável do jogo não encontrado", "Falta el ejecutable del juego"),
        "Restart Windows for pagefile" => ("Reinicie o Windows para aplicar o pagefile", "Reinicia Windows para aplicar el pagefile"),

        // ====================================================================
        // Launcher — Languages Submenu (NEW!)
        // ====================================================================
        "Interface language for Launcher, F1 menu & F3 telemetry overlay" => (
            "Idioma da interface para o Launcher, menu F1 e telemetria F3",
            "Idioma de la interfaz para el Launcher, menú F1 y telemetría F3",
        ),
        "Interface language" => ("Idioma da interface", "Idioma de la interfaz"),
        "INTERFACE LANGUAGE" => ("IDIOMA DA INTERFACE", "IDIOMA DE LA INTERFAZ"),
        "Select your preferred language. Changes apply immediately to the Launcher and sync automatically with the in-game F1 and F3 overlays." => (
            "Selecione o idioma desejado. As alterações são aplicadas na hora no Launcher e sincronizadas automaticamente com os overlays F1 e F3 dentro do jogo.",
            "Selecciona el idioma deseado. Los cambios se aplican al instante en el Launcher y se sincronizan automáticamente con los overlays F1 y F3 dentro del juego.",
        ),
        "ACTIVE LANGUAGE" => ("IDIOMA ATIVO", "IDIOMA ACTIVO"),
        "Applies live to Launcher + in-game F1 & F3 overlays" => (
            "Aplicado ao vivo no Launcher + overlays F1 e F3 no jogo",
            "Aplicado en vivo al Launcher + overlays F1 y F3 en el juego",
        ),
        "SYNCED WITH OVERLAYS" => ("SINCRONIZADO COM OVERLAYS", "SINCRONIZADO CON OVERLAYS"),
        "Saved automatically in launcher & overlay settings" => (
            "Salvo automaticamente nas configurações do launcher e overlay",
            "Guardado automáticamente en los ajustes del launcher y overlay",
        ),
        "Choose interface language (English, Português, Español, Français, Italiano, Deutsch, Русский) for Launcher and F1/F3 overlays." => (
            "Escolha o idioma da interface (English, Português, Español, Français, Italiano, Deutsch, Русский) para o Launcher e os overlays F1/F3.",
            "Elige el idioma de la interfaz (English, Português, Español, Français, Italiano, Deutsch, Русский) para el Launcher y los overlays F1/F3.",
        ),

        // ====================================================================
        // Launcher — Profiles Tab
        // ====================================================================
        "SAVE PROFILES" => ("PERFIS DE SAVE", "PERFILES DE GUARDADO"),
        "Isolated save folders for separate runs or testing \u{00b7} also switchable in-game via Account Picker (Y)" => (
            "Pastas de save isoladas para campanhas ou testes \u{00b7} também alternável no jogo pelo Seletor de Conta (Y)",
            "Carpetas de guardado aisladas para partidas o pruebas \u{00b7} también cambiable en juego con Selector de Cuenta (Y)",
        ),
        "Default" => ("Padrão", "Predeterminado"),
        "PROTECTED" => ("PROTEGIDO", "PROTEGIDO"),
        "SELECTED" => ("SELECIONADO", "SELECCIONADO"),
        "Legacy saves/ folder (protected)" => ("Pasta saves/ original (protegida)", "Carpeta saves/ original (protegida)"),
        "+ NEW PROFILE" => ("+ NOVO PERFIL", "+ NUEVO PERFIL"),
        "DUPLICATE" => ("DUPLICAR", "DUPLICAR"),
        "RENAME" => ("RENOMEAR", "RENOMBRAR"),
        "OPEN FOLDER" => ("ABRIR PASTA", "ABRIR CARPETA"),
        "DELETE" => ("EXCLUIR", "ELIMINAR"),
        // Top-bar, Play hub, sub-nav, and Profiles hover tooltips
        "Hero launch hub with quick profile switch, display summary, and launch controls." => (
            "Tela inicial com troca rápida de perfil, resumo de vídeo e controles de inicialização.",
            "Pantalla inicial con cambio rápido de perfil, resumen de video y controles de inicio.",
        ),
        "Display, upscaling, engine tuning, shader cache, and diagnostics." => (
            "Tela, upscaling, ajustes do motor, cache de shaders e diagnósticos.",
            "Pantalla, reescalado, ajustes del motor, caché de shaders y diagnósticos.",
        ),
        "Manage isolated save-game profiles for separate playthroughs or testing." => (
            "Gerencie perfis de save isolados para campanhas separadas ou testes.",
            "Gestiona perfiles de guardado aislados para partidas separadas o pruebas.",
        ),
        "Detected GPU (NVIDIA mode is set automatically; click to switch on multi-GPU PCs). NVIDIA support is work in progress and may have bugs." => (
            "GPU detectada (modo NVIDIA ativa automaticamente; clique para alternar em PCs multi-GPU). Suporte NVIDIA está em desenvolvimento.",
            "GPU detectada (modo NVIDIA se activa automáticamente; clic para cambiar en PCs multi-GPU). Soporte NVIDIA en desarrollo.",
        ),
        "Minimize launcher." => ("Minimizar o launcher.", "Minimizar el launcher."),
        "Save settings and close launcher." => ("Salvar configurações e fechar o launcher.", "Guardar ajustes y cerrar el launcher."),
        "Click to open the Save Profiles manager." => ("Clique para abrir o gerenciador de Perfis de Save.", "Clic para abrir el gestor de Perfiles de Guardado."),
        "Switch active save profile right from Play (also switchable in-game via Account Picker Y)." => (
            "Troque o perfil de save ativo direto da aba Jogar (também alternável no jogo com Y).",
            "Cambia el perfil de guardado activo desde Jugar (también cambiable en juego con Y).",
        ),
        "Click to configure resolution, ultrawide, upscaling, frame generation, and frame cap." => (
            "Clique para configurar resolução, ultrawide, upscaling, geração de quadros e limite de FPS.",
            "Clic para configurar resolución, ultrawide, reescalado, generación de fotogramas y límite de FPS.",
        ),
        "Click to inspect shader cache, game executable, or pagefile setup." => (
            "Clique para inspecionar cache de shaders, executável do jogo ou pagefile.",
            "Clic para inspeccionar caché de shaders, ejecutable del juego o pagefile.",
        ),
        "Click to inspect Game & Cache or fix any pending setup alerts." => (
            "Clique para abrir Jogo e Cache ou resolver alertas pendentes.",
            "Clic para abrir Juego y Caché o resolver alertas pendientes.",
        ),
        "Click to open Game & Cache or locate the game executable." => (
            "Clique para abrir Jogo e Cache ou localizar o executável do jogo.",
            "Clic para abrir Juego y Caché o ubicar el ejecutable del juego.",
        ),
        "Starts the game once warm; when showing WARM FIRST, click to translate shaders and warm used pipelines." => (
            "Inicia o jogo quando aquecido; se mostrar AQUECER CACHE, clique para traduzir shaders e aquecer pipelines.",
            "Inicia el juego si está calentado; si muestra CALENTAR CACHÉ, clic para traducir shaders y calentar pipelines.",
        ),
        "Output resolution, Hor+ ultrawide patch, frame cap, fullscreen, and console target." => (
            "Resolução de saída, patch ultrawide Hor+, limite de FPS, tela cheia e console alvo.",
            "Resolución de salida, parche ultrawide Hor+, límite de FPS, pantalla completa y consola objetivo.",
        ),
        "NVIDIA DLSS / AMD FSR tier, upscaler engine, frame generation, ray tracing, and PC High preset." => (
            "Qualidade NVIDIA DLSS / AMD FSR, motor de upscaling, geração de quadros, ray tracing e preset PC High.",
            "Nivel NVIDIA DLSS / AMD FSR, motor de reescalado, generación de fotogramas, ray tracing y preajuste PC Alto.",
        ),
        "Fast/Safe presets, worker threads, in-place memory, logs, pagefile, and overrides." => (
            "Presets Rápido/Seguro, threads de trabalho, memória in-place, logs, pagefile e overrides.",
            "Preajustes Rápido/Seguro, hilos de trabajo, memoria in-place, logs, pagefile y overrides.",
        ),
        "Game executable location, startup options, shader translation, and pipeline warming." => (
            "Local do executável do jogo, opções de início, tradução de shaders e aquecimento de pipelines.",
            "Ubicación del ejecutable, opciones de inicio, traducción de shaders y calentamiento de pipelines.",
        ),
        "Creates a new isolated save profile (empty for a fresh game, or copied from the active profile)." => (
            "Cria um novo perfil de save isolado (vazio para novo jogo ou copiado do perfil ativo).",
            "Crea un nuevo perfil de guardado aislado (vacío para partida nueva o copiado del perfil activo).",
        ),
        "Copies the active profile's saves into a new profile so you can test or branch safely." => (
            "Copia os saves do perfil ativo para um novo perfil para testar com segurança.",
            "Copia los guardados del perfil activo a un perfil nuevo para probar con seguridad.",
        ),
        "Renames the selected custom save profile without losing its saves. The Default profile is protected." => (
            "Renomeia o perfil personalizado selecionado sem perder os saves. O perfil Padrão é protegido.",
            "Renombra el perfil personalizado seleccionado sin perder guardados. El perfil Predeterminado está protegido.",
        ),
        "Opens the active save profile's folder in Explorer." => (
            "Abre a pasta do perfil de save ativo no Explorador de Arquivos.",
            "Abre la carpeta del perfil de guardado activo en el Explorador.",
        ),
        "Permanently deletes the selected custom save profile. The Default profile is protected." => (
            "Exclui permanentemente o perfil personalizado selecionado. O perfil Padrão é protegido.",
            "Elimina permanentemente el perfil personalizado seleccionado. El perfil Predeterminado está protegido.",
        ),

        // ====================================================================
        // Launcher — Sidebar Help Descriptions
        // ====================================================================
        "Locate game_scarlett_master.exe. Detected automatically when victory.exe is placed in the game's folder." => (
            "Localize o game_scarlett_master.exe. Detectado automaticamente quando o victory.exe está na pasta do jogo.",
            "Ubica game_scarlett_master.exe. Se detecta automáticamente cuando victory.exe está en la carpeta del juego.",
        ),
        "Skips only the game's 4K startup intro movie. In-game cutscenes, TVs, phone calls, and menu backgrounds still play normally." => (
            "Pula apenas o vídeo 4K inicial. Cutscenes, TVs, ligações e fundos de menu dentro do jogo continuam normais.",
            "Salta solo el video 4K inicial. Cinemáticas, TVs, llamadas y fondos de menú dentro del juego siguen normales.",
        ),
        "Automatically translates shaders and warms used pipelines before each launch. Quick when already up to date." => (
            "Traduz shaders e aquece pipelines usados automaticamente antes de cada partida. Rápido quando já está atualizado.",
            "Traduce shaders y calienta pipelines usados automáticamente antes de cada inicio. Rápido si ya está al día.",
        ),
        "Translates the game's shaders ahead of time. Run once after updates or renderer changes." => (
            "Traduz os shaders do jogo antecipadamente. Execute uma vez após atualizações ou mudanças no renderizador.",
            "Traduce los shaders del juego con anticipación. Ejecútalo una vez tras actualizaciones o cambios del renderizador.",
        ),
        "Compiles pipelines you have met so far so gameplay does not stutter next time." => (
            "Compila os pipelines já encontrados para evitar engasgos na próxima vez que jogar.",
            "Compila los pipelines ya encontrados para evitar tirones la próxima vez que juegues.",
        ),
        "Compiles every known pipeline. Long the first time; resumes where it stopped." => (
            "Compila todos os pipelines conhecidos. Demora na primeira vez; retoma de onde parou.",
            "Compila todos los pipelines conocidos. Tarda la primera vez; retoma donde se detuvo.",
        ),
        "Deletes translated shaders, compiled pipelines and cached images. Saves, settings and profiles stay; the next launch rebuilds them." => (
            "Apaga shaders traduzidos, pipelines compilados e imagens em cache. Saves, configurações e perfis são mantidos.",
            "Elimina shaders traducidos, pipelines compilados e imágenes en caché. Guardados, ajustes y perfiles se conservan.",
        ),
        "Asks GitHub for the newest release and opens its page when there is one newer than this build." => (
            "Verifica no GitHub se há uma versão mais recente e abre a página de lançamento.",
            "Comprueba en GitHub si hay una versión más reciente y abre su página de lanzamiento.",
        ),
        "Game presentation resolution (default 4K, native monitor, 16:9, 16:10, 21:9, or 32:9). Non-16:9 modes automatically enable the Hor+ ultrawide patch." => (
            "Resolução de exibição do jogo (4K padrão, nativa do monitor, 16:9, 16:10, 21:9 ou 32:9). Modos não-16:9 ativam o patch ultrawide Hor+ automaticamente.",
            "Resolución de pantalla del juego (4K por defecto, nativa del monitor, 16:9, 16:10, 21:9 o 32:9). Modos no 16:9 activan el parche ultrawide Hor+ automáticamente.",
        ),
        "Removes the console 16:9 aspect-ratio snap so the camera renders true Hor+ perspective for 16:10, 21:9, and 32:9 displays without stretching." => (
            "Remove a trava 16:9 do console para renderizar perspectiva Hor+ real em telas 16:10, 21:9 e 32:9 sem esticar a imagem.",
            "Quita el bloqueo 16:9 de consola para renderizar perspectiva Hor+ real en pantallas 16:10, 21:9 y 32:9 sin estirar.",
        ),
        "The game's frame rate limit. Synced live with the in-game F1 overlay." => (
            "Limite de taxa de quadros do jogo. Sincronizado ao vivo com o menu F1 dentro do jogo.",
            "Límite de fotogramas por segundo del juego. Sincronizado en vivo con el menú F1 dentro del juego.",
        ),
        "Fills the monitor without a window frame." => (
            "Preenche todo o monitor sem bordas de janela.",
            "Llena todo el monitor sin bordes de ventana.",
        ),
        "The console the game believes it runs on (picks internal resolution and memory profile)." => (
            "Console que o jogo acredita estar rodando (define resolução interna e perfil de memória).",
            "Consola en la que el juego cree ejecutarse (define resolución interna y perfil de memoria).",
        ),
        "PC upscaler in place of the game's own (NVIDIA DLSS or AMD FSR). Lower tiers reduce GPU load." => (
            "Upscaler de PC no lugar do original do jogo (NVIDIA DLSS ou AMD FSR). Níveis mais baixos reduzem a carga da GPU.",
            "Reescalador de PC en lugar del propio del juego (NVIDIA DLSS o AMD FSR). Niveles más bajos reducen la carga de GPU.",
        ),
        "NVIDIA DLSS (RTX GPUs via Streamline), AMD FSR 4 where supported, or AMD FSR 3.1. FSR versions can also switch in game (F1)." => (
            "NVIDIA DLSS (GPUs RTX via Streamline), AMD FSR 4 quando suportado, ou AMD FSR 3.1. Versões FSR também podem trocar no jogo (F1).",
            "NVIDIA DLSS (GPUs RTX vía Streamline), AMD FSR 4 si es compatible, o AMD FSR 3.1. Las versiones FSR también cambian en el juego (F1).",
        ),
        "Generated frames between real frames (NVIDIA DLSS FG + Reflex, or AMD FSR FG). Requires a PC upscaler." => (
            "Gera quadros intermediários entre quadros reais (NVIDIA DLSS FG + Reflex ou AMD FSR FG). Requer upscaler de PC ativo.",
            "Genera fotogramas intermedios entre reales (NVIDIA DLSS FG + Reflex o AMD FSR FG). Requiere reescalador de PC.",
        ),
        "NVIDIA DLSS Frame Generation (2x on RTX 40+, 3x/4x Multi Frame Gen on RTX 50+ with Reflex), or AMD FSR 4 / FSR 3.1." => (
            "NVIDIA DLSS Frame Generation (2× em RTX 40+, 3×/4× Multi Frame Gen em RTX 50+ com Reflex), ou AMD FSR 4 / FSR 3.1.",
            "NVIDIA DLSS Frame Generation (2× en RTX 40+, 3×/4× Multi Frame Gen en RTX 50+ con Reflex), o AMD FSR 4 / FSR 3.1.",
        ),
        "The game's own ray-traced indirect light: better lit interiors, about a third slower." => (
            "Iluminação indireta por Ray Tracing do jogo: interiores mais bonitos, cerca de 1/3 mais pesada.",
            "Iluminación indirecta por Ray Tracing del juego: interiores mejor iluminados, alrededor de un tercio más pesada.",
        ),
        "Applies tuned PC High quality levels (shadows, volumetrics, water, decals), small-object cull 1.35, and LOD scale 0.85 for higher native FPS." => (
            "Aplica níveis PC High otimizados (sombras, volumetria, água, decalques), cull 1.35 e LOD 0.85 para mais FPS nativos.",
            "Aplica niveles PC Alto optimizados (sombras, volumetría, agua, calcomanías), cull 1.35 y LOD 0.85 para más FPS nativos.",
        ),

        // ====================================================================
        // In-Game F1 Menu & F3 HUD Overlays
        // ====================================================================
        "Display" => ("Tela", "Pantalla"),
        "Graphics" => ("Gráficos", "Gráficos"),
        "Lighting" => ("Iluminação", "Iluminación"),
        "Overlay" => ("Overlay", "Overlay"),
        "Cheats" => ("Cheats", "Cheats"),
        "Dev" => ("Dev", "Dev"),
        "DISPLAY" => ("TELA", "PANTALLA"),
        "GRAPHICS" => ("GRÁFICOS", "GRÁFICOS"),
        "LIGHTING" => ("ILUMINAÇÃO", "ILUMINACIÓN"),
        "OVERLAY" => ("OVERLAY", "OVERLAY"),
        "CHEATS" => ("CHEATS", "CHEATS"),
        "DEV" => ("DEV", "DEV"),
        "Framerate Cap" => ("Limite de FPS", "Límite de FPS"),
        "Game Default (30 FPS)" => ("Padrão do Jogo (30 FPS)", "Predeterminado (30 FPS)"),
        "Uncapped" => ("Sem limite", "Sin límite"),
        "Game Default" => ("Padrão do Jogo", "Predeterminado"),
        "Upscaling" => ("Upscaling", "Reescalado"),
        "Frame Generation" => ("Geração de Quadros", "Generación de Fotogramas"),
        "Ray Tracing" => ("Ray Tracing", "Ray Tracing"),
        "HUD Style" => ("Estilo do HUD", "Estilo del HUD"),
        "HUD Corner" => ("Posição do HUD", "Esquina del HUD"),
        "HUD Opacity" => ("Opacidade do HUD", "Opacidad del HUD"),
        "Language" => ("Idioma", "Idioma"),
        "INTERFACE" => ("INTERFACE", "INTERFAZ"),
        "TELEMETRY HUD (F3)" => ("HUD DE TELEMETRIA (F3)", "HUD DE TELEMETRÍA (F3)"),
        "Show F3 HUD" => ("Mostrar HUD F3", "Mostrar HUD F3"),
        "F3 Performance HUD" => ("HUD de Desempenho F3", "HUD de Rendimiento F3"),
        "HUD layout" => ("Layout do HUD", "Diseño del HUD"),
        "Hotkey: F3 · Remembers state across restarts" => (
            "Atalho: F3 · Lembra o estado ao reiniciar",
            "Atajo: F3 · Recuerda el estado al reiniciar",
        ),
        "Frameless, Compact Bar, Telemetry Card, or Compact Badge" => (
            "Sem Moldura, Barra Compacta, Cartão ou Emblema",
            "Sin Marco, Barra Compacta, Tarjeta o Insignia",
        ),
        "LIVE" => ("TEMPO REAL", "TIEMPO REAL"),
        "Resolution & Framing" => ("Resolução e Enquadramento", "Resolución y Encuadre"),
        "Performance & Pacing" => ("Desempenho e Ritmo", "Rendimiento y Ritmo"),
        "Quality & Visuals" => ("Qualidade e Visuais", "Calidad y Visuales"),
        "World & Atmosphere" => ("Mundo e Atmosfera", "Mundo y Atmósfera"),
        "Interface & Language" => ("Interface e Idioma", "Interfaz e Idioma"),
        "Quit Game" => ("Sair do Jogo", "Salir del Juego"),
        "Quit game" => ("Sair do jogo", "Salir del juego"),
        "Restart" => ("Reiniciar", "Reiniciar"),
        "Restart game" => ("Reiniciar jogo", "Reiniciar juego"),
        "Close" => ("Fechar", "Cerrar"),
        "Reset" => ("Resetar", "Restablecer"),
        "Apply" => ("Aplicar", "Aplicar"),
        "Frameless" => ("Sem Moldura", "Sin Marco"),
        "Compact Bar" => ("Barra Compacta", "Barra Compacta"),
        "Telemetry Card" => ("Cartão de Telemetria", "Tarjeta de Telemetría"),
        "Compact Badge" => ("Emblema Compacto", "Insignia Compacta"),
        "Top Left" => ("Superior Esquerdo", "Superior Izquierda"),
        "Top Right" => ("Superior Direito", "Superior Derecha"),
        "Bottom Left" => ("Inferior Esquerdo", "Inferior Izquierda"),
        "Bottom Right" => ("Inferior Direito", "Inferior Derecha"),
        "Top-Left" => ("Superior Esquerdo", "Superior Izquierda"),
        "Top-Right" => ("Superior Direito", "Superior Derecha"),
        "Bottom-Left" => ("Inferior Esquerdo", "Inferior Izquierda"),
        "Bottom-Right" => ("Inferior Direito", "Inferior Derecha"),
        // F1 — Display Tab
        "Performance & Frame Pacing" => ("Desempenho e Ritmo de Quadros", "Rendimiento y Ritmo de Cuadros"),
        "Framerate cap" => ("Limite de FPS", "Límite de FPS"),
        "Applies immediately & saves across runs" => (
            "Aplica na hora e salva para próximas partidas",
            "Se aplica al instante y se guarda entre partidas",
        ),
        "Locks both ReVIctory's frame clock and the game's internal limiter to a single target rate — or Uncapped for maximum FPS. Remembered across launches." => (
            "Trava o relógio de quadros e o limitador interno do jogo em uma taxa alvo — ou Sem limite para FPS máximo. Salvo entre partidas.",
            "Bloquea el reloj de cuadros y el limitador interno del juego en una tasa objetivo — o Sin límite para FPS máximo. Se guarda entre partidas.",
        ),
        "Switches at the next frame (FFX's swap chain is in place)." => (
            "Alterna no próximo quadro (swap chain FFX ativo).",
            "Cambia en el siguiente cuadro (swap chain FFX activo).",
        ),
        "AMD FSR or NVIDIA DLSS frame generation: generated frames between each two of the game's, from the PC upscaler's depth and motion vectors. Live once the run started with it (FFX or Streamline swap chain); otherwise from the next start. The game's HUD is kept out of interpolation (VICTORY_FRAMEGEN_HUDLESS). Remembered for the next runs." => (
            "Geração de quadros AMD FSR ou NVIDIA DLSS: gera quadros extras usando profundidade e vetores de movimento do upscaler de PC. Alterna ao vivo se iniciado com FG ativo; senão na próxima partida. O HUD fica fora da interpolação.",
            "Generación de fotogramas AMD FSR o NVIDIA DLSS: genera cuadros extra usando profundidad y vectores de movimiento. Cambia en vivo si inició activo; si no, al reiniciar. El HUD queda fuera de la interpolación.",
        ),
        "Upscaler quality" => ("Qualidade do upscaler", "Calidad del reescalado"),
        "NEXT RUN" => ("REQUER INICIALIZ.", "REQ. REINICIO"),
        "Off (Console)" => ("Desligado (Console)", "Desactivado (Consola)"),
        "Native AA \u{00b7} 100%" => ("AA Nativo \u{00b7} 100%", "AA Nativo \u{00b7} 100%"),
        "Quality \u{00b7} 1440p" => ("Qualidade \u{00b7} 1440p", "Calidad \u{00b7} 1440p"),
        "Balanced \u{00b7} 1270p" => ("Balanceado \u{00b7} 1270p", "Equilibrado \u{00b7} 1270p"),
        "Performance \u{00b7} 1080p" => ("Desempenho \u{00b7} 1080p", "Rendimiento \u{00b7} 1080p"),
        "Ultra Perf \u{00b7} 720p" => ("Ultra Desemp. \u{00b7} 720p", "Ultra Rend. \u{00b7} 720p"),
        "Upscaler Quality Preset" => ("Preset de Qualidade do Upscaler", "Preajuste de Calidad del Reescalado"),
        "Selects the PC upscaling render preset (Quality / Balanced / Performance) used by NVIDIA DLSS or AMD FSR on the next launch." => (
            "Seleciona o preset de renderização do upscaler de PC (Qualidade / Balanceado / Desempenho) usado por NVIDIA DLSS ou AMD FSR na próxima partida.",
            "Selecciona el preajuste de reescalado de PC (Calidad / Equilibrado / Rendimiento) usado por NVIDIA DLSS o AMD FSR en el próximo inicio.",
        ),
        "FSR version" => ("Versão do FSR", "Versión de FSR"),
        "Live when PC FSR is active" => ("Ao vivo quando o FSR de PC está ativo", "En vivo cuando FSR de PC está activo"),
        "AMD FSR Version" => ("Versão do AMD FSR", "Versión de AMD FSR"),
        "Switches between FSR 3.1 and FSR 4 (where supported by the GPU). Applies immediately when running with the PC FSR upscaler." => (
            "Alterna entre FSR 3.1 e FSR 4 (quando suportado pela GPU). Aplica imediatamente ao rodar com o upscaler FSR de PC.",
            "Cambia entre FSR 3.1 y FSR 4 (cuando es compatible con la GPU). Se aplica al instante al usar el reescalador FSR de PC.",
        ),
        "Post-Processing" => ("Pós-Processamento", "Posprocesamiento"),
        "Vignette" => ("Vinheta", "Viñeta"),
        "Depth of field" => ("Profundidade de campo (DoF)", "Profundidad de campo (DoF)"),
        "Switches live on next frame" => ("Alterna ao vivo no próximo quadro", "Cambia en vivo en el siguiente cuadro"),
        "Darkens screen corners and edges via the game's PostFX vignette layers (TimeCycle and effect vignettes). Switches live on the next frame and is remembered for future runs." => (
            "Escurece os cantos e bordas da tela via camadas de vinheta PostFX do jogo. Alterna ao vivo no próximo quadro e fica salvo.",
            "Oscurece las esquinas y bordes de la pantalla mediante las capas de viñeta PostFX del juego. Cambia en vivo y se guarda.",
        ),
        "Blurs out-of-focus foreground and background areas in gameplay and cutscenes via the game's DoF pass. Turning off skips the DoF passes cleanly on the next frame and is remembered for future runs." => (
            "Desfoca áreas fora de foco no primeiro plano e fundo durante o jogo e cutscenes. Desligar pula o passe DoF no próximo quadro e fica salvo.",
            "Desenfoca áreas fuera de foco en primer plano y fondo durante el juego y cinemáticas. Desactivar omite el pase DoF y se guarda.",
        ),
        "Session Summary" => ("Resumo da Sessão", "Resumen de la Sesión"),
        "Output" => ("Saída", "Salida"),
        "Frame gen" => ("Geração de quadros", "Generación de cuadros"),
        "Adapter" => ("Placa de vídeo", "Adaptador"),
        // F1 — Graphics Tab
        "Quick Quality Preset" => ("Preset Rápido de Qualidade", "Preajuste Rápido de Calidad"),
        "Waiting for the game to publish its graphics quality settings..." => (
            "Aguardando o jogo publicar as configurações de qualidade gráfica...",
            "Esperando a que el juego publique los ajustes de calidad gráfica...",
        ),
        "Performance" => ("Desempenho", "Rendimiento"),
        "Balanced" => ("Balanceado", "Equilibrado"),
        "High" => ("Alto", "Alto"),
        "Ultra" => ("Ultra", "Ultra"),
        "Medium" => ("Médio", "Medio"),
        "Low" => ("Baixo", "Bajo"),
        "PENDING" => ("PENDENTE", "PENDIENTE"),
        "Shadows" => ("Sombras", "Sombras"),
        "Lighting & Reflections" => ("Iluminação e Reflexos", "Iluminación y Reflejos"),
        "World & Detail" => ("Mundo e Detalhes", "Mundo y Detalles"),
        "Water & Particles" => ("Água e Partículas", "Agua y Partículas"),
        "Other" => ("Outros", "Otros"),
        "Sun shadows" => ("Sombras do sol", "Sombras del sol"),
        "Local light shadows" => ("Sombras de luzes locais", "Sombras de luces locales"),
        "Terrain shadows" => ("Sombras do terreno", "Sombras del terreno"),
        "Ambient lighting" => ("Iluminação ambiente", "Iluminación ambiental"),
        "Global illumination" => ("Iluminação global (GI)", "Iluminación global (GI)"),
        "Mirrors" => ("Espelhos", "Espejos"),
        "Reflections" => ("Reflexos", "Reflejos"),
        "Volumetrics" => ("Volumetria", "Volumetría"),
        "Light scattering" => ("Dispersão de luz", "Dispersión de luz"),
        "Volumetric lighting" => ("Iluminação volumétrica", "Iluminación volumétrica"),
        "Hair" => ("Cabelos", "Cabello"),
        "Anti-aliasing" => ("Anti-aliasing", "Suavizado (AA)"),
        "Tessellation" => ("Tesselação", "Teselado"),
        "Textures" => ("Texturas", "Texturas"),
        "Decals" => ("Decalques", "Calcomanías"),
        "Terrain" => ("Terreno", "Terreno"),
        "Trees" => ("Árvores", "Árboles"),
        "Far trees" => ("Árvores distantes", "Árboles lejanos"),
        "Particles" => ("Partículas", "Partículas"),
        "Water" => ("Água", "Agua"),
        "Particle lighting" => ("Iluminação de partículas", "Iluminación de partículas"),
        "Water lighting" => ("Iluminação da água", "Iluminación del agua"),
        "Water reflections" => ("Reflexos na água", "Reflejos del agua"),
        "Water refraction" => ("Refração da água", "Refracción del agua"),
        "Water simulation" => ("Simulação da água", "Simulación del agua"),
        "Water tessellation" => ("Tesselação da água", "Teselado del agua"),
        "TAA High" => ("TAA Alto", "TAA Alto"),
        "Med \u{00b7} 1536" => ("Méd \u{00b7} 1536", "Med \u{00b7} 1536"),
        "Low \u{00b7} 1280" => ("Baixo \u{00b7} 1280", "Bajo \u{00b7} 1280"),
        "High \u{00b7} 2048" => ("Alto \u{00b7} 2048", "Alto \u{00b7} 2048"),
        "Ultra \u{00b7} 4096" => ("Ultra \u{00b7} 4096", "Ultra \u{00b7} 4096"),
        "Low \u{00b7} 384" => ("Baixo \u{00b7} 384", "Bajo \u{00b7} 384"),
        "Med \u{00b7} 512" => ("Méd \u{00b7} 512", "Med \u{00b7} 512"),
        "High \u{00b7} 512+" => ("Alto \u{00b7} 512+", "Alto \u{00b7} 512+"),
        "Ultra \u{00b7} 1024" => ("Ultra \u{00b7} 1024", "Ultra \u{00b7} 1024"),
        // F1 — Lighting Tab
        "Ambient & Crease Lighting" => ("Iluminação Ambiente e Oclusão", "Iluminación Ambiental y Oclusión"),
        "Indirect light" => ("Luz indireta", "Luz indirecta"),
        "Hotkeys: F6 / F7" => ("Atalhos: F6 / F7", "Atajos: F6 / F7"),
        "Crease shading" => ("Sombreamento de cantos (AO)", "Sombreado de pliegues (AO)"),
        "Depth contact AO \u{00b7} Hotkey: F8" => ("Oclusão de contato · Atalho: F8", "Oclusión de contacto · Atajo: F8"),
        "Crease strength" => ("Intensidade dos cantos", "Intensidad de pliegues"),
        "Indoor Reflections" => ("Reflexos Internos", "Reflejos Interiores"),
        "Reflection stand-in" => ("Substituto de reflexos", "Sustituto de reflejos"),
        "Prevents sky bleed on indoor floors when RT is off" => (
            "Evita vazamento do céu em pisos internos quando o RT está desligado",
            "Evita filtración del cielo en pisos interiores con RT desactivado",
        ),
        "Restore Launch Lighting (F9)" => ("Restaurar Iluminação Inicial (F9)", "Restaurar Iluminación Inicial (F9)"),
        "Enable Dev Tab" => ("Ativar Aba Dev", "Activar Pestaña Dev"),
        "Indirect light stand-in is inactive this run (ray tracing active or VICTORY_AMBIENT unset at launch)." => (
            "O substituto de luz indireta está inativo nesta partida (ray tracing ativo ou VICTORY_AMBIENT não definido).",
            "El sustituto de luz indirecta está inactivo (ray tracing activo o VICTORY_AMBIENT sin definir).",
        ),
        "17 advanced lighting stand-in parameters (probe settle, ray-miss bounds, glass/water gates, depth collisions) are kept in the opt-in Dev tab." => (
            "17 parâmetros avançados de iluminação (probes, ray-miss, vidro/água, colisões de profundidade) ficam na aba opcional Dev.",
            "17 parámetros avanzados de iluminación (probes, ray-miss, vidrio/agua, colisiones de profundidad) están en la pestaña opcional Dev.",
        ),
        "The stand-in for the traced indirect light: the estimate's share, or the constant. 0 leaves the title's own output. F6 / F7 step it." => (
            "Substituto para luz indireta por ray tracing. 0 mantém a saída original do jogo. Ajuste com F6 / F7.",
            "Sustituto para luz indirecta trazada. 0 mantiene la salida original del juego. Ajusta con F6 / F7.",
        ),
        "Darken the stand-in's light in corners and creases, from the scene's depth (F8)." => (
            "Escurece a luz substituta em cantos e frestas usando a profundidade da cena (F8).",
            "Oscurece la luz sustituta en esquinas y pliegues usando la profundidad de la escena (F8).",
        ),
        "How dark creases get." => ("Quão escuros os cantos e frestas ficam.", "Qué tan oscuros se ven los pliegues."),
        "Without traced rays reflections show the sky, indoors too. Above 0, what a surface reflects is held near the light the estimate has for the reflected direction (where that way is sky, the title's stays). 0 leaves the title's reflections. Needs the indirect light's estimate." => (
            "Sem ray tracing, reflexos internos podem mostrar o céu. Acima de 0, limita o reflexo à luz estimada do ambiente. 0 mantém o original.",
            "Sin ray tracing, los reflejos interiores pueden mostrar el cielo. Mayor a 0, limita el reflejo a la luz estimada. 0 deja el original.",
        ),
        // F1 — Overlay Tab
        "HUD position" => ("Posição do HUD", "Posición del HUD"),
        "HUD opacity" => ("Opacidade do HUD", "Opacidad del HUD"),
        "Overlay scale" => ("Escala do overlay", "Escala del overlay"),
        "F3 HUD Metrics" => ("Métricas do HUD F3", "Métricas del HUD F3"),
        "Frame-time graph" => ("Gráfico de frametime", "Gráfico de frametime"),
        "CPU & RAM" => ("CPU e RAM", "CPU y RAM"),
        "Developer HUD metrics" => ("Métricas de desenvolvedor no HUD", "Métricas de desarrollador en HUD"),
        "Submit ms & Late command lists" => ("Submit ms e filas atrasadas", "Submit ms y listas atrasadas"),
        "Interface & Extra Tabs" => ("Interface e Abas Extras", "Interfaz y Pestañas Extra"),
        "Startup card" => ("Card de inicialização", "Tarjeta de inicio"),
        "Cheats tab" => ("Aba Cheats", "Pestaña Cheats"),
        "Adds Cheats tab to F1 drawer" => ("Adiciona a aba Cheats ao menu F1", "Agrega la pestaña Cheats al menú F1"),
        "Developer Mode tab" => ("Aba Modo Desenvolvedor", "Pestaña Modo Desarrollador"),
        "Adds Dev telemetry, tools & deep tuning tab" => (
            "Adiciona a aba Dev com telemetria, ferramentas e ajustes avançados",
            "Agrega la pestaña Dev con telemetría, herramientas y ajustes avanzados",
        ),
        "Show F3 Performance HUD" => ("Mostrar HUD de Desempenho F3", "Mostrar HUD de Rendimiento F3"),
        "Toggles the in-game F3 telemetry overlay. Your open or closed choice is saved in overlay.txt and restored on the next launch." => (
            "Liga ou desliga o overlay de telemetria F3 no jogo. Sua escolha é salva em overlay.txt e restaurada na próxima partida.",
            "Activa o desactiva el overlay de telemetría F3 en el juego. Tu elección se guarda en overlay.txt para el próximo inicio.",
        ),
        "F3 HUD Layout" => ("Layout do HUD F3", "Diseño del HUD F3"),
        "Choose how the F3 performance overlay is drawn: Frameless (shadowed telemetry with no box), Compact Bar, Telemetry Card, or Compact Badge." => (
            "Escolha como o overlay F3 é desenhado: Sem Moldura, Barra Compacta, Cartão de Telemetria ou Emblema Compacto.",
            "Elige cómo se dibuja el overlay F3: Sin Marco, Barra Compacta, Tarjeta de Telemetría o Insignia Compacta.",
        ),
        "F3 HUD Position" => ("Posição do HUD F3", "Posición del HUD F3"),
        "Anchors the F3 overlay to any corner of the screen (Horizontal Ticker switches between top-center and bottom-center)." => (
            "Fixa o overlay F3 em qualquer canto da tela (Barra Compacta alterna entre topo e base central).",
            "Fija el overlay F3 en cualquier esquina de la pantalla (Barra Compacta alterna entre centro superior e inferior).",
        ),
        "Controls background opacity on boxed F3 HUD styles (Ticker, Card, Pill) and text scrim contrast on Frameless." => (
            "Controla a opacidade do fundo nos estilos com caixa do HUD F3 e o contraste do texto no modo Sem Moldura.",
            "Controla la opacidad del fondo en los estilos con caja del HUD F3 y el contraste del texto en Sin Marco.",
        ),
        "Scales both the F3 HUD and the F1 drawer (also follows display height). Remembered for future runs." => (
            "Redimensiona o HUD F3 e o menu F1 (também acompanha a altura da tela). Salvo para próximas partidas.",
            "Escala el HUD F3 y el menú F1 (también sigue la altura de pantalla). Se guarda para próximas partidas.",
        ),
        "Shows the live frame-time sparkline on the F3 HUD." => (
            "Mostra o gráfico ao vivo de frametime no HUD F3.",
            "Muestra el gráfico en vivo de frametime en el HUD F3.",
        ),
        "Shows overall CPU load and system memory usage on the F3 HUD." => (
            "Mostra o uso geral de CPU e memória RAM do sistema no HUD F3.",
            "Muestra la carga general de CPU y el uso de memoria RAM en el HUD F3.",
        ),
        "Shows translator timings (Submit ms and Late command lists) on the F3 HUD. Off by default to keep gameplay uncluttered." => (
            "Mostra tempos do tradutor (Submit ms e listas atrasadas) no HUD F3. Desligado por padrão para manter a tela limpa.",
            "Muestra tiempos del traductor (Submit ms y listas atrasadas) en el HUD F3. Desactivado por defecto.",
        ),
        "Shows the small progress card in the top-right corner while shaders and pipelines load at launch. Remembered for future runs." => (
            "Mostra o pequeno card de progresso no canto superior direito enquanto shaders e pipelines carregam ao iniciar.",
            "Muestra la tarjeta de progreso en la esquina superior derecha mientras cargan shaders y pipelines al iniciar.",
        ),
        "Shows the Cheats tab in the F1 drawer (story mode: God Mode, heal, cash, wanted level, vehicle repair, weather, time, vehicle spawn). Off by default." => (
            "Exibe a aba Cheats no menu F1 (Modo História: imortalidade, cura, dinheiro, procurado, veículos, clima, hora). Desligada por padrão.",
            "Muestra la pestaña Cheats en el menú F1 (Modo Historia: inmortalidad, cura, dinero, búsqueda, vehículos, clima, hora).",
        ),
        // Startup Card (top-right shader/pipeline loading card)
        "Starting the GPU" => ("Inicializando a GPU", "Iniciando la GPU"),
        "Loading the pipeline cache" => ("Carregando o cache de pipelines", "Cargando la caché de pipelines"),
        "The game is starting" => ("Iniciando o jogo", "Iniciando el juego"),
        "First start or a new translator: shaders and pipelines are being made, this can take a few minutes." => (
            "Primeira inicialização ou novo tradutor: shaders e pipelines estão sendo criados; isso pode levar alguns minutos.",
            "Primer inicio o traductor nuevo: se están creando shaders y pipelines; esto puede tardar unos minutos.",
        ),
        "Caches warm: shaders and pipelines from earlier runs." => (
            "Caches aquecidos: shaders e pipelines de execuções anteriores.",
            "Cachés calientes: shaders y pipelines de sesiones anteriores.",
        ),
        "Reading the caches." => ("Lendo os caches.", "Leyendo las cachés."),
        "Shows the Dev tab with full telemetry, translator & pipeline stats, diagnostic dumps, streaming switches, 17 internal lighting sliders, and VICTORY_* launch variables." => (
            "Exibe a aba Dev com telemetria completa, estatísticas de pipelines, dumps de diagnóstico, streaming e variáveis VICTORY_*.",
            "Muestra la pestaña Dev con telemetría completa, estadísticas de pipelines, diagnósticos, streaming y variables VICTORY_*.",
        ),
        "Hover any setting for details \u{00b7} Q / E switch tabs" => (
            "Passe o mouse sobre uma opção para detalhes \u{00b7} Q / E alterna abas",
            "Pasa el cursor sobre una opción para detalles \u{00b7} Q / E cambia pestañas",
        ),
        _ => return None,
    };
    Some(pick(lang, pair.0, pair.1))
}

fn translate_dynamic(text: &str, lang: Lang) -> Option<String> {
    match lang {
        Lang::Fr => return fr::dynamic(text),
        Lang::It => return it::dynamic(text),
        Lang::De => return de::dynamic(text),
        Lang::Ru => return ru::dynamic(text),
        Lang::En => return None,
        Lang::PtBr | Lang::EsLa => {}
    }
    // Must come BEFORE `strip_prefix("Warm · ")` because status lines combine both!
    // e.g. "Warm · 5,184 pipelines · F1 menu synced · 3 overrides"
    if text.contains("F1 menu synced") || text.contains("F1 overlay & F3 telemetry synced") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replace("Warm \u{00b7} ", "Aquecido \u{00b7} ");
                s = s.replace("F1 menu synced", "Menu F1 sincronizado");
                s = s.replace("F1 overlay & F3 telemetry synced", "Overlay F1 e telemetria F3 sincronizados");
            }
            Lang::EsLa => {
                s = s.replace("Warm \u{00b7} ", "Calentado \u{00b7} ");
                s = s.replace("F1 menu synced", "Menú F1 sincronizado");
                s = s.replace("F1 overlay & F3 telemetry synced", "Overlay F1 y telemetría F3 sincronizados");
            }
            _ => return None,
        }
        if s != text {
            return Some(s);
        }
    }
    // "Warm · 5,184 pipelines"
    if let Some(rest) = text.strip_prefix("Warm \u{00b7} ") {
        return Some(match lang {
            Lang::PtBr => format!("Aquecido \u{00b7} {rest}"),
            Lang::EsLa => format!("Calentado \u{00b7} {rest}"),
            _ => return None,
        });
    }
    // "Native (2560×1440)"
    if let Some(rest) = text.strip_prefix("Native (") {
        return Some(match lang {
            Lang::PtBr => format!("Nativo ({rest}"),
            Lang::EsLa => format!("Nativo ({rest}"),
            _ => return None,
        });
    }
    // "Selected GPU: NVIDIA GeForce RTX 5060 Ti (16 GB) — vendor defaults applied."
    if let Some(rest) = text.strip_prefix("Selected GPU: ") {
        let translated_rest = match lang {
            Lang::PtBr => rest.replace(" — vendor defaults applied.", " — padrões do fabricante aplicados."),
            Lang::EsLa => rest.replace(" — vendor defaults applied.", " — valores del fabricante aplicados."),
            _ => return None,
        };
        return Some(match lang {
            Lang::PtBr => format!("GPU selecionada: {translated_rest}"),
            Lang::EsLa => format!("GPU seleccionada: {translated_rest}"),
            _ => return None,
        });
    }
    // "Selected: Default"
    if let Some(name) = text.strip_prefix("Selected: ") {
        let translated_name = if name == "Default" {
            match lang {
                Lang::PtBr => "Padrão",
                Lang::EsLa => "Predeterminado",
                _ => name,
            }
        } else {
            name
        };
        return Some(match lang {
            Lang::PtBr => format!("Selecionado: {translated_name}"),
            Lang::EsLa => format!("Seleccionado: {translated_name}"),
            _ => return None,
        });
    }
    // "In-game: Player · 1.4 MB · 21 files"
    if text.starts_with("In-game: ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replacen("In-game: ", "No jogo: ", 1);
                s = s.replace("No jogo: Player", "No jogo: Jogador");
                if let Some(p) = s.strip_suffix(" files") {
                    s = format!("{p} arquivos");
                }
            }
            Lang::EsLa => {
                s = s.replacen("In-game: ", "En juego: ", 1);
                s = s.replace("En juego: Player", "En juego: Jugador");
                if let Some(p) = s.strip_suffix(" files") {
                    s = format!("{p} archivos");
                }
            }
            _ => return None,
        }
        return Some(s);
    }
    // Play hub Display card subtitle: "FSR 4 Quality · Frame Gen", "DLSS Balanced · FG 2x", etc.
    if text.starts_with("FSR ") || text.starts_with("DLSS ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replace("Ultra Performance", "Ultra Desempenho");
                s = s.replace("Performance", "Desempenho");
                s = s.replace("Balanced", "Balanceado");
                s = s.replace("Quality", "Qualidade");
                s = s.replace("Native", "Nativo");
            }
            Lang::EsLa => {
                s = s.replace("Ultra Performance", "Ultra Rendimiento");
                s = s.replace("Performance", "Rendimiento");
                s = s.replace("Balanced", "Balanceado");
                s = s.replace("Quality", "Calidad");
                s = s.replace("Native", "Nativo");
            }
            _ => return None,
        }
        if s != text {
            return Some(s);
        }
    }
    // "25,985 shaders up to date"
    if let Some(num) = text.strip_suffix(" shaders up to date") {
        return Some(match lang {
            Lang::PtBr => format!("{num} shaders atualizados"),
            Lang::EsLa => format!("{num} shaders al día"),
            _ => return None,
        });
    }
    // "Shaders stale · 5,184 used to warm"
    if let Some(rest) = text.strip_prefix("Shaders stale \u{00b7} ")
        && let Some(num) = rest.strip_suffix(" used to warm")
    {
        return Some(match lang {
            Lang::PtBr => format!("Shaders desatualizados \u{00b7} {num} usados p/ aquecer"),
            Lang::EsLa => format!("Shaders desactualizados \u{00b7} {num} usados p/ calentar"),
            _ => return None,
        });
    }
    // "5,184 to warm"
    if let Some(num) = text.strip_suffix(" to warm") {
        return Some(match lang {
            Lang::PtBr => format!("{num} para aquecer"),
            Lang::EsLa => format!("{num} por calentar"),
            _ => return None,
        });
    }
    // "5,184 total used pipelines recorded"
    if let Some(num) = text.strip_suffix(" total used pipelines recorded") {
        return Some(match lang {
            Lang::PtBr => format!("{num} pipelines usados registrados"),
            Lang::EsLa => format!("{num} pipelines usados registrados"),
            _ => return None,
        });
    }
    // "2 active overrides" / "1 active override"
    if let Some(num) = text.strip_suffix(" active overrides") {
        return Some(match lang {
            Lang::PtBr => format!("{num} overrides ativos"),
            Lang::EsLa => format!("{num} overrides activos"),
            _ => return None,
        });
    }
    if let Some(num) = text.strip_suffix(" active override") {
        return Some(match lang {
            Lang::PtBr => format!("{num} override ativo"),
            Lang::EsLa => format!("{num} override activo"),
            _ => return None,
        });
    }
    // Sidebar override count: "2 active"
    if let Some(num) = text.strip_suffix(" active")
        && num.chars().all(|c| c.is_ascii_digit())
    {
        let plural = num != "1";
        return Some(match lang {
            Lang::PtBr => format!("{num} {}", if plural { "ativos" } else { "ativo" }),
            Lang::EsLa => format!("{num} {}", if plural { "activos" } else { "activo" }),
            _ => return None,
        });
    }
    // Modal catalog default hint: "default: 1"
    if let Some(val) = text.strip_prefix("default: ") {
        return Some(match lang {
            Lang::PtBr => format!("padrão: {val}"),
            Lang::EsLa => format!("predet.: {val}"),
            _ => return None,
        });
    }
    // Modal catalog footer: "Showing 46 of 46 known flags"
    if let Some(rest) = text.strip_prefix("Showing ")
        && let Some(mid) = rest.strip_suffix(" known flags")
        && let Some((a, b)) = mid.split_once(" of ")
    {
        return Some(match lang {
            Lang::PtBr => format!("Mostrando {a} de {b} flags conhecidas"),
            Lang::EsLa => format!("Mostrando {a} de {b} flags conocidas"),
            _ => return None,
        });
    }
    // Status banner: "Added launch override: VICTORY_OWNED"
    if let Some(key) = text.strip_prefix("Added launch override: ") {
        return Some(match lang {
            Lang::PtBr => format!("Override adicionado: {key}"),
            Lang::EsLa => format!("Override añadido: {key}"),
            _ => return None,
        });
    }
    // Warm progress header: "STEP 1/2 · TRANSLATING SHADERS" / "STEP 2/2 · WARMING..."
    if text.starts_with("STEP ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replacen("STEP ", "ETAPA ", 1);
                s = s.replace("TRANSLATING SHADERS", "TRADUZINDO SHADERS");
                s = s.replace("WARMING USED PIPELINES", "AQUECENDO PIPELINES USADOS");
                s = s.replace("WARMING ALL PIPELINES", "AQUECENDO TODOS OS PIPELINES");
                s = s.replace("WARMING PIPELINES", "AQUECENDO PIPELINES");
            }
            Lang::EsLa => {
                s = s.replacen("STEP ", "PASO ", 1);
                s = s.replace("TRANSLATING SHADERS", "TRADUCIENDO SHADERS");
                s = s.replace("WARMING USED PIPELINES", "CALENTANDO PIPELINES USADOS");
                s = s.replace("WARMING ALL PIPELINES", "CALENTANDO TODOS LOS PIPELINES");
                s = s.replace("WARMING PIPELINES", "CALENTANDO PIPELINES");
            }
            _ => return None,
        }
        return Some(s);
    }
    // Warm progress detail: "29 shaders cached  ·  29 / 93 files  ·  1m 09s"
    if text.contains(" shaders cached  \u{00b7}  ") && text.contains(" files  \u{00b7}  ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replace(" shaders cached  \u{00b7}  ", " shaders em cache  \u{00b7}  ");
                s = s.replace(" files  \u{00b7}  ", " arquivos  \u{00b7}  ");
            }
            Lang::EsLa => {
                s = s.replace(" shaders cached  \u{00b7}  ", " shaders en caché  \u{00b7}  ");
                s = s.replace(" files  \u{00b7}  ", " archivos  \u{00b7}  ");
            }
            _ => return None,
        }
        return Some(s);
    }
    // Warm pipeline progress detail: "100 / 5,184  ·  90 cached, 10 compiled  ·  12s"
    if text.contains(" cached, ") && text.contains(" compiled  \u{00b7}  ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replace(" cached, ", " em cache, ");
                s = s.replace(" compiled  \u{00b7}  ", " compilados  \u{00b7}  ");
            }
            Lang::EsLa => {
                s = s.replace(" cached, ", " en caché, ");
                s = s.replace(" compiled  \u{00b7}  ", " compilados  \u{00b7}  ");
            }
            _ => return None,
        }
        return Some(s);
    }
    // "5,184 / 5,184 warm"
    if let Some(prefix) = text.strip_suffix(" warm")
        && prefix.contains('/')
    {
        return Some(match lang {
            Lang::PtBr => format!("{prefix} aquecidos"),
            Lang::EsLa => format!("{prefix} calentados"),
            _ => return None,
        });
    }
    // "SAVE: DEFAULT"
    if let Some(name) = text.strip_prefix("SAVE: ") {
        let translated_name = if name == "DEFAULT" {
            match lang {
                Lang::PtBr => "PADRÃO",
                Lang::EsLa => "PREDET.",
                _ => name,
            }
        } else {
            name
        };
        return Some(match lang {
            Lang::PtBr => format!("SAVE: {translated_name}"),
            Lang::EsLa => format!("GUARDADO: {translated_name}"),
            _ => return None,
        });
    }
    // "1.4 MB · 21 files"
    if let Some(prefix) = text.strip_suffix(" files")
        && prefix.contains('\u{00b7}')
    {
        return Some(match lang {
            Lang::PtBr => format!("{prefix} arquivos"),
            Lang::EsLa => format!("{prefix} archivos"),
            _ => return None,
        });
    }
    // "Active 48 GB · RAM 31.7 GB · Free 759.2 GB on C:"
    if text.starts_with("Active ") && text.contains("RAM ") && text.contains("Free ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replacen("Active ", "Ativo ", 1);
                s = s.replace("Free ", "Livre ");
                s = s.replace(" on ", " em ");
            }
            Lang::EsLa => {
                s = s.replacen("Active ", "Activo ", 1);
                s = s.replace("Free ", "Libre ");
                s = s.replace(" on ", " en ");
            }
            _ => return None,
        }
        return Some(s);
    }
    // Worker threads dropdown: "Auto/Low/Medium/High/Max (12 thin · 5 wide)"
    if text.contains(" thin \u{00b7} ") && text.ends_with(" wide)") {
        for (en, pt, es) in [
            ("Auto (", "Automático (", "Automático ("),
            ("Low (", "Baixo (", "Bajo ("),
            ("Medium (", "Médio (", "Medio ("),
            ("High (", "Alto (", "Alto ("),
            ("Max (", "Máximo (", "Máximo ("),
        ] {
            if let Some(rest) = text.strip_prefix(en) {
                return Some(match lang {
                    Lang::PtBr => format!("{pt}{rest}"),
                    Lang::EsLa => format!("{es}{rest}"),
                    _ => return None,
                });
            }
        }
    }
    // F1 Display: "Active: AMD FSR 4.1.2 (PC FidelityFX) · ..."
    if let Some(rest) = text.strip_prefix("Active: ") {
        return Some(match lang {
            Lang::PtBr => format!("Ativo: {rest}"),
            Lang::EsLa => format!("Activo: {rest}"),
            _ => return None,
        });
    }
    // F1 Footer: "60 FPS cap · F1/ESC close · Q/E tabs"
    if text.ends_with(" \u{00b7} F1/ESC close \u{00b7} Q/E tabs") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replace("FPS cap", "FPS máx.");
                s = s.replace("Game Default", "Padrão do Jogo");
                s = s.replace("Uncapped", "Sem limite");
                s = s.replace("F1/ESC close \u{00b7} Q/E tabs", "F1/ESC fechar \u{00b7} Q/E abas");
            }
            Lang::EsLa => {
                s = s.replace("FPS cap", "FPS máx.");
                s = s.replace("Game Default", "Predeterminado");
                s = s.replace("Uncapped", "Sin límite");
                s = s.replace("F1/ESC close \u{00b7} Q/E tabs", "F1/ESC cerrar \u{00b7} Q/E pestañas");
            }
            _ => return None,
        }
        return Some(s);
    }
    // F1 Graphics: "Apply (3)"
    if let Some(rest) = text.strip_prefix("Apply (") {
        return Some(match lang {
            Lang::PtBr => format!("Aplicar ({rest}"),
            Lang::EsLa => format!("Aplicar ({rest}"),
            _ => return None,
        });
    }
    // F1 Graphics sync status: "29 knobs · last sync 248s ago"
    if text.contains(" knobs \u{00b7} ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replace(" knobs \u{00b7} last sync ", " opções \u{00b7} última sincronia há ");
                s = s.replace(" knobs \u{00b7} sync active", " opções \u{00b7} sincronia ativa");
                s = s.replace(" knobs \u{00b7} ", " opções \u{00b7} há ");
                s = s.replace("s ago", "s");
            }
            Lang::EsLa => {
                s = s.replace(" knobs \u{00b7} last sync ", " opciones \u{00b7} última sincronía hace ");
                s = s.replace(" knobs \u{00b7} sync active", " opciones \u{00b7} sincronía activa");
                s = s.replace(" knobs \u{00b7} ", " opciones \u{00b7} hace ");
                s = s.replace("s ago", "s");
            }
            _ => return None,
        }
        return Some(s);
    }
    // F1 Graphics footer descriptions + " Current: ... / Pending: ..."
    if text.contains(" Current: ") || text.contains(" Pending: ") {
        let mut s = text.to_owned();
        let pairs: &[(&str, &str, &str)] = &[
            (
                "Sunlight shadow cascade resolution (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Lowering saves significant GPU shadow time.",
                "Resolução das cascatas de sombra solar (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Reduzir economiza bastante GPU.",
                "Resolución de cascadas de sombras solares (0: 1536 px, 1: 1280 px, 2: 2048 px, 3: 4096 px). Bajar ahorra bastante GPU.",
            ),
            (
                "Shadow map tile resolution for headlights, streetlamps, and indoor lights (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
                "Resolução de sombras para faróis, postes e luzes internas (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
                "Resolución de sombras para faros, farolas y luces interiores (0: 384 px, 1\u{2013}2: 512 px, 3: 1024 px).",
            ),
            (
                "Bounce-lighting fidelity across interiors and streets. High GPU cost in dense urban scenes.",
                "Fidelidade da iluminação indireta em interiores e ruas. Alto custo de GPU em áreas urbanas densas.",
                "Fidelidad de iluminación indirecta en interiores y calles. Alto costo de GPU en zonas urbanas densas.",
            ),
            (
                "Ambient sky and bounce fill quality across world geometry.",
                "Qualidade da iluminação ambiente do céu e preenchimento na geometria do mundo.",
                "Calidad de la iluminación ambiental del cielo y relleno en la geometría del mundo.",
            ),
            (
                "Reflection resolution and update fidelity on glass, water, and vehicles.",
                "Resolução e fidelidade de atualização de reflexos em vidros, água e veículos.",
                "Resolución y fidelidad de reflejos en cristales, agua y vehículos.",
            ),
            (
                "Built-in Temporal Anti-Aliasing and subpixel jitter. When DLSS or FSR is active, the upscaler handles temporal anti-aliasing.",
                "Anti-Aliasing Temporal nativo do jogo. Quando DLSS ou FSR está ativo, o upscaler cuida do TAA.",
                "Anti-Aliasing Temporal integrado. Cuando DLSS o FSR está activo, el reescalador maneja el TAA.",
            ),
            (
                "Streaming mip bias and surface detail resolution. Directly impacts VRAM usage.",
                "Viés de mips de streaming e resolução de detalhes das texturas. Impacta diretamente o uso de VRAM.",
                "Sesgo de mips de streaming y resolución de texturas. Impacta directamente el uso de VRAM.",
            ),
            (
                "Volumetric fog, clouds, and atmospheric light shafts.",
                "Névoa volumétrica, nuvens e feixes de luz atmosféricos.",
                "Niebla volumétrica, nubes y rayos de luz atmosféricos.",
            ),
            (
                "Near-field foliage density, branches, and leaf geometry detail.",
                "Densidade de vegetação próxima, galhos e detalhes geométricos das folhas.",
                "Densidad de vegetación cercana, ramas y detalle geométrico de hojas.",
            ),
            (
                "Distant tree and foliage billboard quality.",
                "Qualidade das árvores e vegetações à distância.",
                "Calidad de árboles y vegetación a distancia.",
            ),
            (
                "Ocean and water surface shading detail.",
                "Detalhe de sombreamento do oceano e superfícies de água.",
                "Detalle de sombreado del océano y superficies de agua.",
            ),
            (
                "Adjusts this in-game graphics tier. Stage changes, then click Apply in the footer to rebuild live.",
                "Ajusta este nível gráfico do jogo. Marque as alterações e clique em Aplicar no rodapé para aplicar ao vivo.",
                "Ajusta este nivel gráfico del juego. Marca los cambios y haz clic en Aplicar en el pie para aplicar en vivo.",
            ),
        ];
        for &(en, pt, es) in pairs {
            if s.contains(en) {
                s = s.replace(en, pick(lang, pt, es));
                break;
            }
        }
        match lang {
            Lang::PtBr => {
                s = s.replace(" Current: ", " Atual: ");
                s = s.replace(" Pending: ", " Pendente: ");
                s = s.replace(" (live: ", " (atual: ");
                s = s.replace("Level ", "Nível ");
            }
            Lang::EsLa => {
                s = s.replace(" Current: ", " Actual: ");
                s = s.replace(" Pending: ", " Pendiente: ");
                s = s.replace(" (live: ", " (actual: ");
                s = s.replace("Level ", "Nivel ");
            }
            _ => return None,
        }
        return Some(s);
    }
    // Startup Card dynamic lines
    if let Some(rest) = text.strip_prefix("Compiling pipelines: ")
        && let Some(n) = rest.strip_suffix(" left")
    {
        return Some(match lang {
            Lang::PtBr => format!("Compilando pipelines: {n} restantes"),
            Lang::EsLa => format!("Compilando pipelines: {n} restantes"),
            _ => return None,
        });
    }
    if text.starts_with("Preparing shaders: ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replacen("Preparing shaders: ", "Preparando shaders: ", 1);
                s = s.replace(" ready (", " prontos (");
                s = s.replace(" translated)", " traduzidos)");
                s = s.replace(" of ", " de ");
            }
            Lang::EsLa => {
                s = s.replacen("Preparing shaders: ", "Preparando shaders: ", 1);
                s = s.replace(" ready (", " listos (");
                s = s.replace(" translated)", " traducidos)");
                s = s.replace(" of ", " de ");
            }
            _ => return None,
        }
        return Some(s);
    }
    if text.starts_with("The game is loading its data: ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replacen("The game is loading its data: ", "Carregando dados do jogo: ", 1);
                s = s.replace(" MB read,", " MB lidos,");
            }
            Lang::EsLa => {
                s = s.replacen("The game is loading its data: ", "Cargando datos del juego: ", 1);
                s = s.replace(" MB read,", " MB leídos,");
            }
            _ => return None,
        }
        return Some(s);
    }
    if text.starts_with("shaders ") && text.contains(" ready \u{00b7} data ") {
        let mut s = text.to_owned();
        match lang {
            Lang::PtBr => {
                s = s.replace(" ready \u{00b7} data ", " prontos \u{00b7} dados ");
                s = s.replace(" GB read", " GB lidos");
            }
            Lang::EsLa => {
                s = s.replace(" ready \u{00b7} data ", " listos \u{00b7} datos ");
                s = s.replace(" GB read", " GB leídos");
            }
            _ => return None,
        }
        return Some(s);
    }
    // F3 memory warnings: "Card full: X.X GB went to the RAM"
    if let Some(rest) = text.strip_prefix("Card full: ")
        && let Some(gb) = rest.strip_suffix(" went to the RAM")
    {
        return Some(match lang {
            Lang::PtBr => format!("VRAM cheia: {gb} foram para a RAM"),
            Lang::EsLa => format!("VRAM llena: {gb} pasaron a la RAM"),
            _ => return None,
        });
    }
    // F3 memory warnings: "Other programs: XX% of the processor"
    if let Some(rest) = text.strip_prefix("Other programs: ")
        && let Some(pct) = rest.strip_suffix(" of the processor")
    {
        return Some(match lang {
            Lang::PtBr => format!("Outros programas: {pct} do processador"),
            Lang::EsLa => format!("Otros programas: {pct} del procesador"),
            _ => return None,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_translations() {
        assert_eq!(Lang::from_code("pt-BR"), Some(Lang::PtBr));
        assert_eq!(Lang::from_code("es-LA"), Some(Lang::EsLa));
        assert_eq!(Lang::from_code("fr"), Some(Lang::Fr));
        assert_eq!(Lang::from_code("it"), Some(Lang::It));
        assert_eq!(Lang::from_code("de"), Some(Lang::De));
        assert_eq!(Lang::from_code("ru"), Some(Lang::Ru));
        assert_eq!(Lang::from_code("en"), Some(Lang::En));

        set(Lang::PtBr);
        assert_eq!(tr("SETTINGS"), "CONFIGURAÇÕES");
        assert_eq!(tr("LAUNCH"), "INICIAR");
        assert_eq!(tr("Checking cache..."), "Analisando cache...");
        assert_eq!(tr("Windows pagefile"), "Paginação do Windows");
        assert_eq!(tr("Warm \u{00b7} 5,184 pipelines"), "Aquecido \u{00b7} 5,184 pipelines");

        set(Lang::EsLa);
        assert_eq!(tr("SETTINGS"), "AJUSTES");
        assert_eq!(tr("Game & Cache"), "Juego y Caché");
        assert_eq!(tr("25,985 shaders up to date"), "25,985 shaders al día");

        set(Lang::Fr);
        assert_eq!(tr("SETTINGS"), "PARAMÈTRES");
        assert_eq!(tr("LAUNCH"), "LANCER");

        set(Lang::It);
        assert_eq!(tr("SETTINGS"), "IMPOSTAZIONI");
        assert_eq!(tr("LAUNCH"), "AVVIA");

        set(Lang::De);
        assert_eq!(tr("SETTINGS"), "EINSTELLUNGEN");
        assert_eq!(tr("LAUNCH"), "STARTEN");

        set(Lang::Ru);
        assert_eq!(tr("SETTINGS"), "НАСТРОЙКИ");
        assert_eq!(tr("LAUNCH"), "ЗАПУСТИТЬ");

        set(Lang::En);
        assert_eq!(tr("SETTINGS"), "SETTINGS");
    }

    #[test]
    fn all_languages_have_full_key_parity() {
        let src = include_str!("mod.rs");
        let start = src.find("let pair: (&'static str, &'static str) = match text {").expect("match start");
        let end = src[start..].find("\n        _ => return None,").expect("match end") + start;
        let body = &src[start..end];

        let mut keys: Vec<String> = Vec::new();
        for line in body.lines() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with('"') {
                continue;
            }
            // Parse Rust string literal before `=>`
            let Some(arrow) = trimmed.rfind("=>") else { continue };
            let lhs = trimmed[..arrow].trim();
            if !lhs.starts_with('"') || !lhs.ends_with('"') {
                continue;
            }
            let inner = &lhs[1..lhs.len() - 1];
            let mut decoded = String::with_capacity(inner.len());
            let mut chars = inner.chars().peekable();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    match chars.next() {
                        Some('\\') => decoded.push('\\'),
                        Some('"') => decoded.push('"'),
                        Some('n') => decoded.push('\n'),
                        Some('r') => decoded.push('\r'),
                        Some('t') => decoded.push('\t'),
                        Some('u') => {
                            assert_eq!(chars.next(), Some('{'));
                            let mut hex = String::new();
                            while let Some(h) = chars.next() {
                                if h == '}' {
                                    break;
                                }
                                hex.push(h);
                            }
                            let code = u32::from_str_radix(&hex, 16).expect("valid unicode escape");
                            decoded.push(char::from_u32(code).expect("valid char"));
                        }
                        other => panic!("unexpected escape: \\{other:?} in {inner}"),
                    }
                } else {
                    decoded.push(ch);
                }
            }
            keys.push(decoded);
        }

        assert!(keys.len() >= 560, "expected >= 560 canonical keys, found {}", keys.len());

        for lang in [Lang::PtBr, Lang::EsLa, Lang::Fr, Lang::It, Lang::De, Lang::Ru] {
            let missing: Vec<&str> = keys
                .iter()
                .map(String::as_str)
                .filter(|k| lookup_exact(k, lang).is_none())
                .collect();
            assert!(
                missing.is_empty(),
                "language {:?} is missing {} keys (first 10: {:?})",
                lang,
                missing.len(),
                &missing[..missing.len().min(10)]
            );
            for dyn_sample in [
                "Showing 46 of 46 known flags",
                "Warm \u{00b7} 5,184 pipelines",
                "STEP 1/2 \u{00b7} TRANSLATING SHADERS",
                "Card full: 1.2 GB went to the RAM",
            ] {
                assert!(
                    translate_dynamic(dyn_sample, lang).is_some(),
                    "language {:?} failed to translate dynamic sample {:?}",
                    lang,
                    dyn_sample
                );
            }
        }
    }
}
