use crate::commands::{CommandHandle, CommandStatus, is_run_active};
use anyhow::Result;
use crossterm::event::KeyCode;
use std::path::{Path, PathBuf};

/// One of the top-level screens.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Dashboard,
    Setup,
    Run,
    Settings,
    Logs,
}

/// Status of a detected prerequisite.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Ok,
    Missing,
    Unknown,
}

/// Result of spawning a setup/build/run command.
#[derive(Default)]
pub struct PendingCommand {
    pub handle: Option<CommandHandle>,
    pub kind: CommandKind,
    pub running: bool,
    pub finished: bool,
    pub status: CommandStatus,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum CommandKind {
    #[default]
    None,
    Setup,
    Build,
    Run,
    #[allow(dead_code)]
    Update,
}

pub struct App {
    pub root: PathBuf,
    #[allow(dead_code)]
    pub screen: Screen,
    pub pending: Option<PendingCommand>,

    /// Cached environment detection.
    pub setup_done: Status,
    pub build_done: Status,
    pub game_configured: Status,
    pub gpu_amd: Status,
    pub run_active: bool,
    pub needs_refresh: bool,

    /// Scrolled log text for the command output pane.
    pub log_lines: Vec<String>,
    pub command_scroll: usize,

    /// Index of the selected item in the command list.
    pub list_selected: usize,
}

impl App {
    pub fn new() -> Result<Self> {
        let root = std::env::current_dir()?;

        let mut app = Self {
            root,
            screen: Screen::Dashboard,
            pending: None,
            setup_done: Status::Unknown,
            build_done: Status::Unknown,
            game_configured: Status::Unknown,
            gpu_amd: Status::Unknown,
            run_active: false,
            needs_refresh: true,
            log_lines: Vec::new(),
            command_scroll: 0,
            list_selected: 0,
        };
        app.refresh_status()?;
        Ok(app)
    }

    /// Re-read environment state from disk/processes.
    pub fn refresh_status(&mut self) -> Result<()> {
        self.setup_done = detect_setup(&self.root);
        self.build_done = detect_build(&self.root);
        self.game_configured = detect_game(&self.root);
        self.gpu_amd = detect_gpu();
        self.run_active = is_run_active();
        self.needs_refresh = false;
        Ok(())
    }

    pub fn handle_key(&mut self, code: KeyCode) -> Result<bool> {
        // If a command is running, only allow quitting to cancel it.
        if self.pending.as_ref().map_or(false, |p| p.running) {
            match code {
                KeyCode::Char('q') | KeyCode::Esc => {
                    self.pending = None;
                    self.refresh_status()?;
                }
                _ => {}
            }
            return Ok(false);
        }

        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') => return Ok(true),
            KeyCode::Char('j') | KeyCode::Down => {
                self.list_selected = self.list_selected.saturating_add(1);
                if self.list_selected >= 6 {
                    self.list_selected = 5;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.list_selected = self.list_selected.saturating_sub(1);
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                self.trigger_selected()?;
            }
            KeyCode::F(5) => self.refresh_status()?,
            _ => {}
        }
        Ok(false)
    }

    fn trigger_selected(&mut self) -> Result<()> {
        match self.list_selected {
            0 => self.start_command(CommandKind::Setup),
            1 => self.start_command(CommandKind::Build),
            2 => {
                // Game: just refresh status (run.conf editing is manual)
                self.refresh_status()?;
                Ok(())
            }
            3 => {
                // GPU: just refresh status
                self.refresh_status()?;
                Ok(())
            }
            4 => {
                // FSR4: run setup.sh fsr4
                self.start_command(CommandKind::Setup)
            }
            5 => self.start_command(CommandKind::Run),
            _ => Ok(()),
        }
    }

    fn start_command(&mut self, kind: CommandKind) -> Result<()> {
        let script = match kind {
            CommandKind::Setup => "./setup.sh",
            CommandKind::Build => "./build.sh",
            CommandKind::Run => "./run.sh play",
            CommandKind::Update => "./update.sh",
            CommandKind::None => return Ok(()),
        };

        self.pending = Some(PendingCommand {
            handle: Some(CommandHandle::new(kind, &self.root, script)),
            kind,
            running: true,
            finished: false,
            status: CommandStatus::Running,
        });
        Ok(())
    }

    /// Called each frame to check whether a spawned command has finished and
    /// to drain any newly produced log lines into the app's log.
    pub fn poll_command(&mut self) {
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        let Some(handle) = pending.handle.as_mut() else {
            return;
        };

        // Drain any newly produced output lines into the log so the UI shows
        // them in real time while the command is still running.
        if let Ok(mut out) = handle.output.try_lock() {
            let new_lines: Vec<String> = out.drain(..).collect();
            drop(out);
            if !new_lines.is_empty() {
                self.log_lines.extend(new_lines);
                // Auto-follow the bottom of the command panel when new output arrives.
                self.command_scroll = 0;
            }
        }

        if !pending.running {
            return;
        }
        if let Some(status) = handle.try_recv() {
            pending.running = false;
            pending.finished = true;
            pending.status = status;
            self.needs_refresh = true;

            // Auto-refresh status after a setup/build/update so the dashboard
            // reflects the new state.
            match pending.kind {
                CommandKind::Setup | CommandKind::Build | CommandKind::Update => {
                    let _ = self.refresh_status();
                }
                _ => {}
            }
        }
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new().expect("failed to create app")
    }
}

/* ------------------------------------------------------------------ */
/* Environment detection                                              */
/* ------------------------------------------------------------------ */

fn detect_setup(root: &Path) -> Status {
    // Mesa install dir is a strong signal that setup has completed.
    if root.join("deps/mesa-inst").exists()
        && root.join("deps/vkd3d/build").exists()
        && root.join("deps/wineserver").exists()
    {
        return Status::Ok;
    }
    Status::Missing
}

fn detect_build(root: &Path) -> Status {
    let exe = root.join("target/x86_64-pc-windows-msvc/release/victory.exe");
    if exe.exists() {
        return Status::Ok;
    }
    Status::Missing
}

fn detect_game(root: &Path) -> Status {
    if root.join("run.conf").exists() {
        return Status::Ok;
    }
    Status::Missing
}

fn detect_gpu() -> Status {
    // Look for an AMD (0x1002) GPU in sysfs.
    if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let device = entry.path().join("device");
            if let Ok(vendor) = std::fs::read_to_string(device.join("vendor")) {
                if vendor.trim() == "0x1002" {
                    return Status::Ok;
                }
            }
        }
    }
    Status::Missing
}

pub fn detect_fs4(root: &Path) -> Status {
    if root.join("deps/fsr4/system32/amdxcffx64.dll").exists() {
        return Status::Ok;
    }
    Status::Missing
}
