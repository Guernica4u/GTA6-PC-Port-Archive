use crate::app::{App, Status, detect_fs4};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph},
    Frame,
};

const INSTRUCTIONS: &str =
    "j/k ↑/↓: navigate  space/enter: run  q: quit  F5: refresh";

// Dracula theme palette.
const DRACULA_BG: Color = Color::Rgb(40, 42, 54);
const DRACULA_FG: Color = Color::Rgb(248, 248, 242);
const DRACULA_CYAN: Color = Color::Rgb(139, 233, 253);
const DRACULA_GREEN: Color = Color::Rgb(80, 250, 123);
const DRACULA_RED: Color = Color::Rgb(255, 85, 85);
const DRACULA_YELLOW: Color = Color::Rgb(241, 250, 140);
const DRACULA_PURPLE: Color = Color::Rgb(189, 147, 249);
const DRACULA_PINK: Color = Color::Rgb(255, 121, 198);
const DRACULA_COMMENT: Color = Color::Rgb(98, 114, 164);
const DRACULA_SELECTION: Color = Color::Rgb(68, 71, 90);

pub fn draw(f: &mut Frame<'_>, app: &App) {
    draw_ui(f, app);
}

fn draw_ui(f: &mut Frame<'_>, app: &App) {
    // Clear the entire screen with the Dracula background color first so
    // nothing leaks from previous frames (this fixes the neon/flicker).
    f.render_widget(
        ratatui::widgets::Clear,
        f.size(),
    );

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // header
            Constraint::Min(0),    // item list
            Constraint::Length(12), // command output
            Constraint::Length(1), // footer
        ])
        .split(f.size());

    draw_header(f, chunks[0], app);
    draw_list(f, chunks[1], app);
    draw_command_panel(f, chunks[2], app);
    draw_footer(f, chunks[3]);
}

fn draw_header(f: &mut Frame<'_>, area: Rect, app: &App) {
    let chips = vec![
        ("Setup", app.setup_done),
        ("Build", app.build_done),
        ("Game", app.game_configured),
        ("GPU", app.gpu_amd),
    ];

    let spans: Vec<Span> = chips
        .into_iter()
        .map(|(label, status)| {
            let (sym, color) = match status {
                Status::Ok => ("✓", DRACULA_GREEN),
                Status::Missing => ("✗", DRACULA_RED),
                Status::Unknown => ("?", DRACULA_YELLOW),
            };
            Span::styled(
                format!(" {} {} ", sym, label),
                Style::default()
                    .fg(color)
                    .bg(DRACULA_BG)
                    .add_modifier(Modifier::BOLD),
            )
        })
        .collect();

    let title = Span::styled(
        " VIctory TUI ",
        Style::default()
            .fg(DRACULA_FG)
            .bg(DRACULA_PURPLE)
            .add_modifier(Modifier::BOLD),
    );

    let header_block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .style(Style::default().bg(DRACULA_BG));
    f.render_widget(&header_block, area);

    let inner = header_block.inner(area);
    let chips_width = spans.iter().map(|s| s.width()).sum::<usize>() + 1;
    let chips_area = Rect {
        x: inner.x.saturating_add(inner.width.saturating_sub(chips_width as u16)),
        y: inner.y,
        width: chips_width as u16,
        height: inner.height,
    };
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(DRACULA_BG)),
        chips_area,
    );
}

fn draw_list(f: &mut Frame<'_>, area: Rect, app: &App) {
    // Each item: label + description
    let items = [
        (
            "Setup",
            "./setup.sh — deps, dlls, mesa, vkd3d, wine, prefix, victory",
            app.setup_done,
        ),
        (
            "Build",
            "./build.sh — cargo build --release",
            app.build_done,
        ),
        (
            "Game",
            "run.conf configured (GAME=path)",
            app.game_configured,
        ),
        (
            "GPU",
            "AMD card detected",
            app.gpu_amd,
        ),
        (
            "FSR4",
            "./setup.sh fsr4 — optional",
            detect_fs4(&app.root),
        ),
        (
            "Play",
            "./run.sh play — launch the game",
            Status::Unknown,
        ),
    ];

    let list_items: Vec<ListItem> = items
        .iter()
        .enumerate()
        .map(|(_i, (label, desc, status))| {
            let (sym, color) = match status {
                Status::Ok => ("✓", DRACULA_GREEN),
                Status::Missing => ("✗", DRACULA_RED),
                Status::Unknown => ("?", DRACULA_YELLOW),
            };

            let lines = vec![Line::from(vec![
                Span::styled(
                    format!(" {sym} {label:<10} "),
                    Style::default()
                        .fg(color)
                        .bg(DRACULA_BG)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    *desc,
                    Style::default().fg(DRACULA_COMMENT).bg(DRACULA_BG),
                ),
            ])];

            ListItem::new(lines).style(Style::default().bg(DRACULA_BG))
        })
        .collect();

    let mut state = ListState::default();
    state.select(Some(app.list_selected));

    let list = List::new(list_items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(Span::styled(
                    "Commands (j/k ↑/↓ navigate, space/enter run)",
                    Style::default().fg(DRACULA_CYAN).bg(DRACULA_BG),
                )),
        )
        .style(Style::default().fg(DRACULA_FG).bg(DRACULA_BG))
        .highlight_style(Style::default().bg(DRACULA_SELECTION))
        .highlight_symbol("▶ ");

    f.render_stateful_widget(list, area, &mut state);
}

fn draw_command_panel(f: &mut Frame<'_>, area: Rect, app: &App) {
    let pending = app.pending.as_ref();
    let running = pending.map_or(false, |p| p.running);

    let title = if running {
        "Output (running…)".to_string()
    } else if let Some(p) = pending {
        let label = match p.status {
            crate::commands::CommandStatus::Success => "ok",
            crate::commands::CommandStatus::Failure => "failed",
            crate::commands::CommandStatus::Running => "running",
        };
        format!("Output ({label})")
    } else {
        "Output".to_string()
    };

    let visible_height = (area.height as usize).saturating_sub(2);
    let total = app.log_lines.len();
    let max_scroll = total.saturating_sub(visible_height);
    let scroll = app.command_scroll.min(max_scroll);

    let visible: Vec<ListItem> = app
        .log_lines
        .iter()
        .skip(scroll)
        .take(visible_height)
        .map(|l| ListItem::new(Line::from(Span::styled(
            l,
            Style::default().fg(DRACULA_FG).bg(DRACULA_BG),
        ))))
        .collect();

    let list = List::new(visible)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(Span::styled(
                    title,
                    Style::default().fg(DRACULA_CYAN).bg(DRACULA_BG),
                )),
        )
        .style(Style::default().fg(DRACULA_FG).bg(DRACULA_BG));
    f.render_widget(list, area);

    if running {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let spinner = match (ms / 200) % 8 {
            0 => "⠋", 1 => "⠙", 2 => "⠹", 3 => "⠸",
            4 => "⠼", 5 => "⠴", 6 => "⠦", _ => "⠇",
        };
        let spin_area = Rect {
            x: area.x.saturating_add(area.width.saturating_sub(14)),
            y: area.y.saturating_add(area.height.saturating_sub(1)),
            width: 14,
            height: 1,
        };
        if spin_area.width > 0 && spin_area.height > 0 && spin_area.x < f.size().width && spin_area.y < f.size().height {
            let spin = Paragraph::new(Span::styled(
                format!("{spinner} running"),
                Style::default()
                    .fg(DRACULA_PINK)
                    .bg(DRACULA_BG)
                    .add_modifier(Modifier::BOLD),
            ));
            f.render_widget(spin, spin_area);
        }
    }
}

fn draw_footer(f: &mut Frame<'_>, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .style(Style::default().bg(DRACULA_BG));
    f.render_widget(&block, area);
    let inner = block.inner(area);
    f.render_widget(
        Paragraph::new(INSTRUCTIONS).style(Style::default().bg(DRACULA_BG)),
        inner,
    );
}
