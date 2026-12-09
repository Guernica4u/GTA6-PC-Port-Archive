//! Co-op (`rv_coop`) on the overlay: the drawer's Online tab ([`tab`]),
//! where a lobby is hosted, made on a relay or joined, and the HUD over the
//! game while in one and the drawer is shut ([`hud`]): the session bar, a
//! radar of friends, the last chat lines, name tags over friends and the
//! chat line (T). The camera, the chat line's keys and the sums are
//! `crate::rv::coop`'s.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, FontId, Key, Layout, Margin, Rect, RichText, Stroke, StrokeKind, pos2,
    vec2,
};
use rv_coop::proto::{self, DISCOVERY_PORT, HOST_PORT, RELAY_PORT};
use rv_coop::{Config, Friend, Mode, Phase, Pose, Status};

use super::{
    AMBER, BAD, BLUE_ACCENT, BORDER_GLASS, BORDER_SUBTLE, DIM, FAINT, GLASS_PANEL, GLASS_WELL,
    HUD_SCRIM_DARK, ORANGE, ROSE, ROSE_BORDER, ROSE_TEXT, TEAL, TEXT, VIOLET_ACCENT, chip_button,
    kv, note, pill_badge, section_label, tools_panel, vice_stepper, vice_toggle,
};
use crate::rv::coop;

/// The ways into a lobby the tab offers, as `rv_coop::Mode` has them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Way {
    #[default]
    Host,
    Room,
    Code,
    Address,
}

const WAYS: [(Way, &str); 4] = [
    (Way::Host, "Host on LAN / VPN"),
    (Way::Room, "Create room on relay"),
    (Way::Code, "Join by room code"),
    (Way::Address, "Join by address"),
];

/// The Online tab's fields between frames, and the HUD's chat line.
pub(crate) struct Online {
    /// The saved name and relay were read (once, when the tab first shows).
    loaded: bool,
    name: String,
    relay: String,
    lobby: String,
    max: u8,
    public: bool,
    code: String,
    addr: String,
    way: Way,
    /// Why the last start (or the local relay) failed.
    error: Option<String>,
    /// When the LAN was last asked.
    scanned: Option<Instant>,
    /// The relay the public lobbies were last asked of (`None`: not asked).
    /// The answer is that relay's: its rooms are joined there, and shown
    /// only while the Relay field still names it.
    browsed: Option<String>,
    /// The chat line being typed (the drawer's or the HUD's).
    chat: String,
}

impl Default for Online {
    fn default() -> Self {
        Self {
            loaded: false,
            name: "Player".to_owned(),
            relay: format!("127.0.0.1:{RELAY_PORT}"),
            lobby: String::new(),
            max: 8,
            public: false,
            code: String::new(),
            addr: String::new(),
            way: Way::default(),
            error: None,
            scanned: None,
            browsed: None,
            chat: String::new(),
        }
    }
}

impl Online {
    /// Reads the name and the relay saved by an earlier run (`overlay.txt`).
    fn load(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        if let Some(name) = crate::rv::saved("coop_name").filter(|v| !v.trim().is_empty()) {
            self.name = name;
        }
        if let Some(relay) = crate::rv::saved("coop_relay").filter(|v| !v.trim().is_empty()) {
            self.relay = relay;
        }
    }

    /// The lobby's name: what was typed, else the player's.
    fn lobby_name(&self) -> String {
        let typed = self.lobby.trim();
        if typed.is_empty() {
            format!("{}'s lobby", self.name.trim())
        } else {
            typed.to_owned()
        }
    }
}

/// Starts a session `mode`, keeping the name (and the relay, for a relay's
/// room) for the next run.
fn start(o: &mut Online, mode: Mode) {
    o.load();
    crate::rv::save("coop_name", o.name.trim());
    if matches!(mode, Mode::RelayHost { .. } | Mode::RelayJoin { .. }) {
        crate::rv::save("coop_relay", o.relay.trim());
    }
    o.error = rv_coop::start(Config {
        mode,
        name: o.name.trim().to_owned(),
        build: coop::build(),
    })
    .err();
}

/// A friend's colour, by their id.
fn friend_colour(id: u8) -> Color32 {
    const COLOURS: [Color32; 5] = [TEAL, BLUE_ACCENT, VIOLET_ACCENT, ORANGE, ROSE];
    COLOURS[usize::from(id) % COLOURS.len()]
}

fn rtt_colour(ms: Option<u32>) -> Color32 {
    match ms {
        Some(ms) if ms <= 80 => TEAL,
        Some(ms) if ms <= 180 => AMBER,
        Some(_) => BAD,
        None => DIM,
    }
}

fn small(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(10.5).color(DIM));
}

/// A labelled one-line text field.
fn field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, limit: usize) {
    ui.horizontal(|ui| {
        ui.add_sized(
            vec2(96.0, 20.0),
            egui::Label::new(RichText::new(label).size(11.0).color(DIM)),
        );
        let width = (ui.available_width() - 4.0).max(120.0);
        ui.add(
            egui::TextEdit::singleline(value)
                .char_limit(limit)
                .hint_text(hint)
                .desired_width(width),
        );
    });
}

fn max_players(ui: &mut egui::Ui, max: &mut u8) {
    ui.horizontal(|ui| {
        ui.add_sized(
            vec2(96.0, 20.0),
            egui::Label::new(RichText::new("Max players").size(11.0).color(DIM)),
        );
        let delta = vice_stepper(ui, &max.to_string(), false, true);
        *max = (i32::from(*max) + delta).clamp(2, i32::from(proto::MAX_PLAYERS)) as u8;
    });
}

/// A row of a list: a title, a detail and buttons at its right (`add`,
/// right to left).
fn row(
    ui: &mut egui::Ui,
    title: &str,
    title_colour: Color32,
    detail: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(GLASS_PANEL)
        .stroke(Stroke::new(1.0f32, BORDER_SUBTLE))
        .corner_radius(2.0)
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 2.0).max(160.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).size(11.5).strong().color(title_colour));
                ui.label(RichText::new(detail).size(10.5).monospace().color(DIM));
                ui.with_layout(Layout::right_to_left(Align::Center), add);
            });
        });
}

// ============================================================================
// The Online tab
// ============================================================================

pub(super) fn tab(ui: &mut egui::Ui, o: &mut Online) {
    o.load();
    let status = rv_coop::status();

    section_label(ui, "Your name");
    ui.add(
        egui::TextEdit::singleline(&mut o.name)
            .char_limit(proto::MAX_NAME)
            .hint_text("Shown to the others")
            .desired_width(220.0),
    );
    if let Some(e) = &o.error {
        note(ui, e, BAD);
    }
    if matches!(status.phase, Phase::Connecting | Phase::Connected) {
        session(ui, o, &status);
    } else {
        if let Phase::Ended(why) = &status.phase {
            note(ui, &format!("The session ended: {why}"), BAD);
        }
        connect(ui, o);
        lan(ui, o);
        browse(ui, o);
    }
    local_relay(ui, o);
}

/// The four ways into a lobby.
fn connect(ui: &mut egui::Ui, o: &mut Online) {
    section_label(ui, "Play together");
    ui.horizontal_wrapped(|ui| {
        for (way, label) in WAYS {
            if chip_button(ui, label, o.way == way, true).clicked() {
                o.way = way;
            }
        }
    });
    let way = o.way;
    tools_panel(ui, |ui| match way {
        Way::Host => {
            field(ui, "Lobby name", &mut o.lobby, "My lobby", proto::MAX_NAME);
            max_players(ui, &mut o.max);
            small(
                ui,
                &format!(
                    "Friends join by this PC's address, shown once hosting. On a LAN or VPN nothing needs \
                     setting up; over the internet forward UDP {HOST_PORT} on your router (LAN discovery \
                     uses UDP {DISCOVERY_PORT})."
                ),
            );
            if chip_button(ui, "Host", true, true).clicked() {
                let (lobby, max) = (o.lobby_name(), o.max);
                start(o, Mode::Host { lobby, max });
            }
        }
        Way::Room => {
            field(ui, "Relay", &mut o.relay, "host:27019", 64);
            field(ui, "Lobby name", &mut o.lobby, "My lobby", proto::MAX_NAME);
            ui.horizontal(|ui| {
                ui.add_sized(
                    vec2(96.0, 20.0),
                    egui::Label::new(RichText::new("Public").size(11.0).color(DIM)),
                );
                vice_toggle(ui, &mut o.public);
            });
            max_players(ui, &mut o.max);
            small(
                ui,
                "The relay gives the room a code; friends join with it. A public room is listed on the relay.",
            );
            if chip_button(ui, "Create room", true, !o.relay.trim().is_empty()).clicked() {
                let mode = Mode::RelayHost {
                    relay: o.relay.trim().to_owned(),
                    lobby: o.lobby_name(),
                    public: o.public,
                    max: o.max,
                };
                start(o, mode);
            }
        }
        Way::Code => {
            field(ui, "Relay", &mut o.relay, "host:27019", 64);
            field(ui, "Room code", &mut o.code, "K7M-9P2", 8);
            let ok = proto::normalise_code(&o.code).len() == 6 && !o.relay.trim().is_empty();
            if chip_button(ui, "Join", true, ok).clicked() {
                let mode = Mode::RelayJoin {
                    relay: o.relay.trim().to_owned(),
                    code: o.code.clone(),
                };
                start(o, mode);
            }
        }
        Way::Address => {
            field(
                ui,
                "Address",
                &mut o.addr,
                &format!("192.168.1.20 or host:{HOST_PORT}"),
                64,
            );
            small(
                ui,
                &format!(
                    "The host's address as their Online tab shows it (port {HOST_PORT} if left out)."
                ),
            );
            if chip_button(ui, "Join", true, !o.addr.trim().is_empty()).clicked() {
                let mode = Mode::Direct {
                    addr: o.addr.trim().to_owned(),
                };
                start(o, mode);
            }
        }
    });
}

/// Hosts on the local network (a broadcast for about a second).
fn lan(ui: &mut egui::Ui, o: &mut Online) {
    section_label(ui, "Nearby LAN hosts");
    let scanning = o
        .scanned
        .is_some_and(|t| t.elapsed() < Duration::from_millis(1400));
    ui.horizontal(|ui| {
        if chip_button(
            ui,
            if scanning { "Scanning..." } else { "Scan" },
            false,
            !scanning,
        )
        .clicked()
        {
            rv_coop::scan_lan();
            o.scanned = Some(Instant::now());
        }
    });
    if o.scanned.is_none() {
        return;
    }
    let hosts = rv_coop::lan_hosts();
    if hosts.is_empty() && !scanning {
        small(ui, "No host answered on this network.");
    }
    for (addr, h) in hosts {
        let detail = format!("{}/{}  ·  {addr}", h.players, h.max);
        let mut join = false;
        row(ui, &h.lobby, TEXT, &detail, |ui| {
            join = chip_button(ui, "Join", false, h.players < h.max).clicked();
        });
        if join {
            start(
                o,
                Mode::Direct {
                    addr: addr.to_string(),
                },
            );
        }
    }
}

/// The relay's public rooms.
fn browse(ui: &mut egui::Ui, o: &mut Online) {
    section_label(ui, "Browse public lobbies");
    field(ui, "Relay", &mut o.relay, "host:27019", 64);
    let answer = rv_coop::lobbies();
    // One question at a time: an earlier relay's late answer would
    // otherwise land over a later one's.
    let pending = o.browsed.is_some() && answer.is_none();
    if chip_button(ui, "Refresh", false, may_refresh(&o.relay, pending)).clicked() {
        let relay = o.relay.trim().to_owned();
        rv_coop::request_lobbies(&relay);
        o.browsed = Some(relay);
        return;
    }
    let Some(asked) = o.browsed.clone() else {
        return;
    };
    if !listed_for(&asked, &o.relay) {
        small(ui, "The relay changed: press Refresh for its rooms.");
        return;
    }
    match answer {
        None => small(ui, "Asking the relay..."),
        Some(Err(e)) => note(ui, &e, BAD),
        Some(Ok(list)) if list.is_empty() => small(ui, "No public rooms on this relay."),
        Some(Ok(list)) => {
            for l in list {
                let detail = format!("{}/{}  ·  {}", l.players, l.max, proto::show_code(&l.code));
                let mut join = false;
                row(ui, &l.name, TEXT, &detail, |ui| {
                    join = chip_button(ui, "Join", false, l.players < l.max).clicked();
                });
                if join {
                    // The room is the asked relay's: joined there.
                    let mode = Mode::RelayJoin {
                        relay: asked.clone(),
                        code: l.code.clone(),
                    };
                    start(o, mode);
                }
            }
        }
    }
}

/// Whether Refresh may ask relay `field` (as typed) for its lobbies: one is
/// named, and no earlier question is still waiting for its answer.
fn may_refresh(field: &str, pending: bool) -> bool {
    !field.trim().is_empty() && !pending
}

/// Whether the rooms `asked` (the relay asked, trimmed) answered are shown
/// with the Relay field as it is now: only while it names the same relay,
/// so that Join never takes one relay's code to another.
fn listed_for(asked: &str, field: &str) -> bool {
    asked == field.trim()
}

/// A relay inside this game, for friends to make rooms on.
fn local_relay(ui: &mut egui::Ui, o: &mut Online) {
    section_label(ui, "Local relay");
    ui.horizontal(|ui| {
        let mut on = rv_coop::relay_running();
        ui.label(
            RichText::new(format!("Start / stop local relay :{RELAY_PORT}"))
                .size(11.0)
                .color(TEXT),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if vice_toggle(ui, &mut on).changed() {
                if on {
                    o.error = rv_coop::start_relay(RELAY_PORT).err();
                } else {
                    rv_coop::stop_relay();
                }
            }
        });
    });
    small(
        ui,
        &format!(
            "Friends use this PC's address with port {RELAY_PORT} as their relay (forward UDP {RELAY_PORT} \
             for players outside your LAN or VPN). It runs until stopped or the game ends."
        ),
    );
}

/// In a lobby (or getting in): its state, the players and the chat.
fn session(ui: &mut egui::Ui, o: &mut Online, s: &Status) {
    let connected = s.phase == Phase::Connected;
    let friends = rv_coop::friends();
    let me = rv_coop::local_pose();
    tools_panel(ui, |ui| {
        ui.horizontal(|ui| {
            let (word, colour) = if connected {
                ("CONNECTED", TEAL)
            } else {
                ("CONNECTING", AMBER)
            };
            pill_badge(ui, word, GLASS_WELL, colour);
            let lobby = if s.lobby.is_empty() {
                "..."
            } else {
                s.lobby.as_str()
            };
            ui.label(RichText::new(lobby).size(13.0).strong().color(TEXT));
            if s.host {
                pill_badge(ui, "HOST", GLASS_WELL, ROSE_TEXT);
            }
        });
        if let Some(code) = &s.code {
            ui.label(
                RichText::new(proto::show_code(code))
                    .size(28.0)
                    .strong()
                    .monospace()
                    .color(ROSE_TEXT),
            );
            small(
                ui,
                "The room code: friends pick \"Join by room code\" on the same relay.",
            );
        }
        if let Some(share) = &s.share {
            kv(ui, "Friends join at", share.as_str(), ROSE_TEXT);
            small(
                ui,
                &format!(
                    "On a LAN or VPN that is all; over the internet forward UDP {HOST_PORT} to this PC \
                     (LAN discovery: UDP {DISCOVERY_PORT})."
                ),
            );
        }
        if connected {
            kv(
                ui,
                "Players",
                format!("{}/{}", friends.len() + 1, s.max),
                TEXT,
            );
            kv(
                ui,
                "Round trip",
                s.rtt_ms
                    .map_or_else(|| "-".to_owned(), |ms| format!("{ms} ms")),
                rtt_colour(s.rtt_ms),
            );
            if s.code.is_some() {
                kv(
                    ui,
                    "Listed",
                    if s.public { "public" } else { "private" },
                    DIM,
                );
            }
        } else {
            small(ui, "Waiting for the lobby to answer...");
        }
        if chip_button(ui, if connected { "Leave" } else { "Cancel" }, false, true).clicked() {
            rv_coop::stop();
        }
    });
    if !connected {
        return;
    }

    section_label(ui, "Players");
    row(
        ui,
        &format!("{} (you)", o.name.trim()),
        ROSE_TEXT,
        if s.host { "host" } else { "" },
        |_| {},
    );
    for f in &friends {
        let mut detail = if f.host {
            "host  ·  ".to_owned()
        } else {
            String::new()
        };
        match (me, f.pose) {
            (Some(m), Some(p)) => {
                let _ = write!(detail, "{:.0} m", coop::distance(m.pos, p.pos));
            }
            (_, None) => detail.push_str("no position yet"),
            _ => {}
        }
        row(ui, &f.name, friend_colour(f.id), &detail, |ui| {
            if s.host && chip_button(ui, "Kick", false, true).clicked() {
                rv_coop::kick(f.id);
            }
            if chip_button(ui, "Teleport to", false, f.pose.is_some()).clicked() {
                rv_coop::request_teleport_to(f.id);
            }
        });
    }

    section_label(ui, "Chat");
    for line in rv_coop::chat(8) {
        let mut job = LayoutJob::default();
        chat_job(&mut job, &line, 1.0, 11.0);
        ui.label(job);
    }
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 70.0).max(120.0);
        let response = ui.add(
            egui::TextEdit::singleline(&mut o.chat)
                .char_limit(proto::MAX_CHAT)
                .hint_text("Say something (T in game)")
                .desired_width(width),
        );
        let entered = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if chip_button(ui, "Send", false, !o.chat.trim().is_empty()).clicked() || entered {
            rv_coop::say(&o.chat);
            o.chat.clear();
        }
    });
}

/// A chat line as text: the sender in the accent, then what they said; our
/// own notices (no sender) dim.
fn chat_job(job: &mut LayoutJob, line: &rv_coop::ChatLine, alpha: f32, size: f32) {
    let font = FontId::proportional(size);
    if line.from.is_empty() {
        job.append(
            &line.text,
            0.0,
            TextFormat::simple(font, DIM.gamma_multiply(alpha)),
        );
    } else {
        job.append(
            &line.from,
            0.0,
            TextFormat::simple(font.clone(), ROSE_TEXT.gamma_multiply(alpha)),
        );
        job.append(
            ": ",
            0.0,
            TextFormat::simple(font.clone(), DIM.gamma_multiply(alpha)),
        );
        job.append(
            &line.text,
            0.0,
            TextFormat::simple(font, TEXT.gamma_multiply(alpha)),
        );
    }
}

// ============================================================================
// The HUD
// ============================================================================

/// The radar's reach, metres from us to its edge.
const RADAR_RANGE: f32 = 500.0;
/// A camera farther than this from our own pose is not the game's view of
/// us (a cutscene's, or not in world metres): no name tags then.
const CAMERA_NEAR_US: f32 = 200.0;

/// Draws the HUD (in a lobby, the drawer shut).
pub(super) fn hud(ctx: &egui::Context, o: &mut Online) {
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Background,
        egui::Id::new("coop hud"),
    ));
    let status = rv_coop::status();
    let friends = rv_coop::friends();
    let me = rv_coop::local_pose();
    session_bar(&painter, screen, &status, friends.len() + 1);
    radar(&painter, screen, me.as_ref(), &friends);
    name_tags(&painter, screen, me.as_ref(), &friends);
    let open = coop::chat_open();
    let bottom = chat_lines(&painter, screen, open);
    if open {
        chat_box(ctx, screen, bottom, o);
    }
}

/// Top centre: the lobby, the players and the round trip.
fn session_bar(p: &egui::Painter, screen: Rect, s: &Status, players: usize) {
    let mut text = if s.lobby.is_empty() {
        "Co-op".to_owned()
    } else {
        s.lobby.clone()
    };
    let _ = write!(text, "  ·  {players}/{}", s.max);
    if let Some(ms) = s.rtt_ms {
        let _ = write!(text, "  ·  {ms} ms");
    }
    if let Some(code) = &s.code {
        let _ = write!(text, "  ·  {}", proto::show_code(code));
    }
    let galley = p.layout_no_wrap(text, FontId::monospace(11.0), TEXT);
    let size = galley.size() + vec2(22.0, 8.0);
    let rect = Rect::from_center_size(
        pos2(screen.center().x, screen.top() + 10.0 + size.y / 2.0),
        size,
    );
    p.rect(
        rect,
        2.0,
        HUD_SCRIM_DARK,
        Stroke::new(1.0f32, BORDER_GLASS),
        StrokeKind::Inside,
    );
    p.rect_filled(
        Rect::from_min_size(rect.min, vec2(3.0, rect.height())),
        0.0,
        rtt_colour(s.rtt_ms),
    );
    p.galley(
        rect.center() - galley.size() / 2.0 + vec2(2.0, 0.0),
        galley,
        TEXT,
    );
}

/// Right side: a north-up radar of friends around us.
fn radar(p: &egui::Painter, screen: Rect, me: Option<&Pose>, friends: &[Friend]) {
    let side = 128.0;
    let top = screen.top() + (screen.height() * 0.18).max(48.0);
    let rect = Rect::from_min_size(pos2(screen.right() - side - 16.0, top), vec2(side, side));
    let c = rect.center();
    let r = side * 0.44;
    let line = Color32::from_rgba_unmultiplied(80, 140, 160, 46);
    p.rect(
        rect,
        3.0,
        HUD_SCRIM_DARK,
        Stroke::new(1.0f32, BORDER_SUBTLE),
        StrokeKind::Inside,
    );
    p.circle_stroke(c, r * 0.5, Stroke::new(0.8f32, line));
    p.circle_stroke(c, r, Stroke::new(0.8f32, line));
    p.line_segment(
        [pos2(c.x - r, c.y), pos2(c.x + r, c.y)],
        Stroke::new(0.7f32, line),
    );
    p.line_segment(
        [pos2(c.x, c.y - r), pos2(c.x, c.y + r)],
        Stroke::new(0.7f32, line),
    );
    p.text(
        pos2(c.x, rect.top() + 6.0),
        Align2::CENTER_CENTER,
        "N",
        FontId::proportional(9.0),
        TEAL,
    );
    p.text(
        rect.right_bottom() - vec2(4.0, 3.0),
        Align2::RIGHT_BOTTOM,
        format!("{RADAR_RANGE:.0} m"),
        FontId::monospace(8.5),
        FAINT,
    );
    let Some(me) = me else {
        p.circle_filled(c, 3.0, DIM);
        return;
    };
    for f in friends {
        let Some(pose) = f.pose else { continue };
        let ([x, y], outside) = coop::radar_offset(me.pos, pose.pos, RADAR_RANGE, r);
        let at = c + vec2(x, y);
        let colour = friend_colour(f.id);
        if outside {
            p.circle_stroke(at, 3.5, Stroke::new(1.5f32, colour));
        } else {
            p.circle_filled(at, 3.5, colour);
        }
        let initial: String = f.name.chars().take(1).collect();
        p.text(
            at - vec2(0.0, 8.0),
            Align2::CENTER_CENTER,
            initial,
            FontId::proportional(9.0),
            colour,
        );
    }
    let [hx, hy] = coop::radar_heading(me.fwd);
    let fwd = vec2(hx, hy);
    let right = vec2(-hy, hx);
    let tip = c + fwd * 8.0;
    let back = c - fwd * 5.0;
    p.add(egui::Shape::convex_polygon(
        vec![tip, back + right * 5.0, back - right * 5.0],
        if me.vehicle != 0 { AMBER } else { TEXT },
        Stroke::new(1.0f32, HUD_SCRIM_DARK),
    ));
}

/// Over each friend on screen: their name and how far they are.
fn name_tags(p: &egui::Painter, screen: Rect, me: Option<&Pose>, friends: &[Friend]) {
    let Some(shot) = coop::camera() else { return };
    if me.is_some_and(|m| coop::distance(shot.at, m.pos) > CAMERA_NEAR_US) {
        return;
    }
    let size = [screen.width(), screen.height()];
    for f in friends {
        let Some(pose) = f.pose else { continue };
        let lift = if pose.vehicle != 0 { 2.2 } else { 1.25 };
        let head = [pose.pos[0], pose.pos[1], pose.pos[2] + lift];
        let Some((x, y)) = coop::world_to_screen(head, size) else {
            continue;
        };
        let at = screen.min + vec2(x, y);
        let dist = coop::distance(shot.at, pose.pos);
        let alpha = (1.0 - (dist - 150.0) / 1500.0).clamp(0.45, 1.0);
        let colour = friend_colour(f.id);
        let galley = p.layout_no_wrap(
            format!("{}  {dist:.0} m", f.name),
            FontId::proportional(12.0),
            TEXT.gamma_multiply(alpha),
        );
        let tag = Rect::from_center_size(
            at - vec2(0.0, galley.size().y / 2.0 + 9.0),
            galley.size() + vec2(12.0, 4.0),
        );
        p.rect_filled(tag, 2.0, HUD_SCRIM_DARK.gamma_multiply(0.8 * alpha));
        p.rect_filled(
            Rect::from_min_max(pos2(tag.left(), tag.bottom() - 2.0), tag.max),
            0.0,
            colour.gamma_multiply(alpha),
        );
        p.galley(tag.center() - galley.size() / 2.0, galley, TEXT);
        p.add(egui::Shape::convex_polygon(
            vec![at, at + vec2(4.0, -6.0), at + vec2(-4.0, -6.0)],
            colour.gamma_multiply(alpha),
            Stroke::NONE,
        ));
    }
}

/// Left side: the last chat lines, newest at the bottom, fading out after
/// about 10 seconds (all shown while the chat line is open). Returns the
/// bottom they stack up from.
fn chat_lines(p: &egui::Painter, screen: Rect, open: bool) -> f32 {
    let left = screen.left() + 18.0;
    let bottom = screen.top() + screen.height() * 0.64;
    let mut y = bottom;
    for line in rv_coop::chat(if open { 10 } else { 6 }).iter().rev() {
        let alpha = if open {
            1.0
        } else {
            coop::chat_alpha(line.at.elapsed().as_secs_f32())
        };
        if alpha <= 0.0 {
            // The older ones are gone too.
            break;
        }
        let mut job = LayoutJob::default();
        job.wrap.max_width = 440.0;
        chat_job(&mut job, line, alpha, 12.5);
        let galley = p.layout_job(job);
        y -= galley.size().y + 5.0;
        let back = Rect::from_min_size(pos2(left, y - 1.0), galley.size() + vec2(12.0, 3.0));
        p.rect_filled(back, 2.0, HUD_SCRIM_DARK.gamma_multiply(0.7 * alpha));
        p.galley(pos2(left + 6.0, y), galley, TEXT);
    }
    bottom
}

/// The chat line (T): Enter sends, Esc cancels (`crate::rv::input`).
fn chat_box(ctx: &egui::Context, screen: Rect, top: f32, o: &mut Online) {
    egui::Area::new(egui::Id::new("coop chat line"))
        .fixed_pos(pos2(screen.left() + 18.0, top + 6.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(HUD_SCRIM_DARK)
                .stroke(Stroke::new(1.0f32, ROSE_BORDER))
                .corner_radius(2.0)
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("SAY")
                                .size(10.0)
                                .strong()
                                .monospace()
                                .color(ROSE_TEXT),
                        );
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut o.chat)
                                .char_limit(proto::MAX_CHAT)
                                .hint_text("Enter sends · Esc cancels")
                                .desired_width(400.0),
                        );
                        // The line keeps the keyboard while it is open.
                        response.request_focus();
                    });
                });
        });
    if ctx.input(|i| i.key_pressed(Key::Enter)) {
        rv_coop::say(&o.chat);
        o.chat.clear();
        // The Enter is still down: the title is not to take it as A.
        const VK_RETURN: u16 = 0x0D;
        crate::rv::input::hold_until_released(VK_RETURN);
        coop::close_chat();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_waits_for_the_answer_it_asked_for() {
        assert!(may_refresh("relay.example:27019", false));
        // A question still out: a second one could be overtaken by it.
        assert!(!may_refresh("relay.example:27019", true));
        assert!(!may_refresh("   ", false));
    }

    #[test]
    fn rooms_show_only_for_the_relay_asked() {
        assert!(listed_for("a.example:27019", " a.example:27019 "));
        // The field now names relay B: A's codes are not offered for it.
        assert!(!listed_for("a.example:27019", "b.example:27019"));
    }
}
