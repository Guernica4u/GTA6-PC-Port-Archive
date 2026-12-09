//! The client side: one background thread that talks to a hub, and the state
//! the game (local pose in, friends out) and the overlay (status, players,
//! chat) share with it. Nothing runs and no socket is open until [`start`].

use crate::hub::{self, Hub};
use crate::proto::{self, LanHost, Lobby, Member, Payload, Pose, ToHub, ToMember};
use std::collections::{BTreeMap, VecDeque};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How to get into a lobby.
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    /// Run a hub here on [`proto::HOST_PORT`] (LAN, VPN or a forwarded port),
    /// answering LAN discovery, and join it.
    Host { lobby: String, max: u8 },
    /// Make a room on a relay (`host:port`); friends join by its code.
    RelayHost {
        relay: String,
        lobby: String,
        public: bool,
        max: u8,
    },
    /// Join a host directly (`host` or `host:port`).
    Direct { addr: String },
    /// Join a room on a relay by its code.
    RelayJoin { relay: String, code: String },
}

#[derive(Debug, Clone)]
pub struct Config {
    pub mode: Mode,
    /// Shown to the others.
    pub name: String,
    /// The first 8 bytes of the game executable's BLAKE3.
    pub build: [u8; 8],
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Phase {
    #[default]
    Off,
    Connecting,
    Connected,
    /// Could not get in, or the lobby ended: the reason.
    Ended(String),
}

/// What the overlay shows about the session.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub phase: Phase,
    /// The room code to share (relay rooms).
    pub code: Option<String>,
    pub lobby: String,
    pub public: bool,
    pub max: u8,
    /// Our id in the room.
    pub you: Option<u8>,
    pub host: bool,
    /// Round trip to the hub, milliseconds.
    pub rtt_ms: Option<u32>,
    /// For a host: the address friends type to join directly.
    pub share: Option<String>,
}

/// A friend as the game and the overlay see them.
#[derive(Debug, Clone, PartialEq)]
pub struct Friend {
    pub id: u8,
    pub name: String,
    pub host: bool,
    /// Where they are now, smoothed ([`smooth`]); `None` before their first pose.
    pub pose: Option<Pose>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatLine {
    /// The sender's name; empty for a notice of ours.
    pub from: String,
    pub text: String,
    pub at: Instant,
}

/// The newest poses of one friend, with when they arrived.
#[derive(Debug, Clone, Default)]
struct Track {
    older: Option<(Pose, Instant)>,
    newer: Option<(Pose, Instant)>,
}

#[derive(Default)]
struct State {
    status: Status,
    members: Vec<Member>,
    tracks: BTreeMap<u8, Track>,
    chat: VecDeque<ChatLine>,
    /// The last [`CHAT_SEEN`] chat `seq`s from each sender, to show each
    /// line once: bounded however many a sender makes up.
    seen_chat: BTreeMap<u8, VecDeque<u16>>,
    outgoing_chat: VecDeque<(u16, String, u8)>,
    chat_seq: u16,
    local: Option<Pose>,
    local_fresh: bool,
    kick: Option<u8>,
    teleport_to: Option<u8>,
    lobbies: Option<Result<Vec<Lobby>, String>>,
    /// The [`request_lobbies`] whose answer [`lobbies`] waits for; an older
    /// one's late answer is dropped.
    lobby_request: u64,
    lan: Vec<(SocketAddr, LanHost)>,
    /// The current session's number (0: none). A session's thread changes
    /// this state only while it is still the current one, so one that is
    /// still winding down after [`stop`] or a new [`start`] cannot.
    session: u64,
}

/// The newest session's thread. [`stop`] only signals it; the next
/// [`start`]'s thread waits for it, so the host port is free again.
struct Running {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

static STATE: OnceLock<Mutex<State>> = OnceLock::new();
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
static NEXT_LOBBY_REQUEST: AtomicU64 = AtomicU64::new(1);
/// True while connected: the game's per-frame check, one load.
static CONNECTED: AtomicBool = AtomicBool::new(false);
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn state() -> MutexGuard<'static, State> {
    STATE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The shared state, if session `id` is still the current one.
fn ours(id: u64) -> Option<MutexGuard<'static, State>> {
    let s = state();
    (s.session == id).then_some(s)
}

/// Tests that start sessions share the one global state: one at a time.
#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Milliseconds since this process first asked.
pub fn clock_ms() -> u32 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u32
}

/// True while in a lobby. Cheap: for the game's frame.
pub fn connected() -> bool {
    CONNECTED.load(Ordering::Relaxed)
}

const CHAT_KEEP: usize = 50;
/// Chat `seq`s remembered per sender. A line is sent three times, a tick
/// apart, so a short window is plenty.
const CHAT_SEEN: usize = 64;

/// True the first time `seq` comes from `from` (within the window).
fn first_time(s: &mut State, from: u8, seq: u16) -> bool {
    let w = s.seen_chat.entry(from).or_default();
    if w.contains(&seq) {
        return false;
    }
    w.push_back(seq);
    if w.len() > CHAT_SEEN {
        w.pop_front();
    }
    true
}

fn notice(s: &mut State, text: impl Into<String>) {
    s.chat.push_back(ChatLine {
        from: String::new(),
        text: text.into(),
        at: Instant::now(),
    });
    while s.chat.len() > CHAT_KEEP {
        s.chat.pop_front();
    }
}

fn resolve(addr: &str, default_port: u16) -> Result<SocketAddr, String> {
    let addr = addr.trim();
    if addr.is_empty() {
        return Err("no address".into());
    }
    let with_port = if addr.parse::<SocketAddr>().is_ok()
        || (addr.contains(':') && !addr.contains('[') && addr.matches(':').count() == 1)
    {
        addr.to_owned()
    } else if addr.starts_with('[') {
        format!("{addr}:{default_port}")
    } else if addr.matches(':').count() > 1 {
        format!("[{addr}]:{default_port}")
    } else {
        format!("{addr}:{default_port}")
    };
    with_port
        .to_socket_addrs()
        .map_err(|e| format!("{addr}: {e}"))?
        .next()
        .ok_or_else(|| format!("{addr}: no address found"))
}

/// The address this PC is reached at on its network, found by asking the
/// system which interface would carry traffic out (no packet is sent).
fn local_ip() -> Option<std::net::IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

/// Starts a session, ending one that runs. Returns at once, without waiting
/// for the network or name lookups (the overlay calls it while drawing);
/// [`status`] says how it goes, and a failure shows as [`Phase::Ended`].
/// Errs only if the session's thread cannot be made.
pub fn start(config: Config) -> Result<(), String> {
    let name = proto::clip(config.name.trim(), proto::MAX_NAME).to_owned();
    let name = if name.is_empty() {
        "Player".to_owned()
    } else {
        name
    };
    let id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let previous = running.take().map(|r| {
        r.stop.store(true, Ordering::Relaxed);
        r.thread
    });
    {
        let mut s = state();
        *s = State {
            chat: std::mem::take(&mut s.chat),
            lan: std::mem::take(&mut s.lan),
            lobbies: s.lobbies.take(),
            lobby_request: s.lobby_request,
            ..State::default()
        };
        s.session = id;
        s.status.phase = Phase::Connecting;
        CONNECTED.store(false, Ordering::Relaxed);
    }
    let stop = stop_flag.clone();
    let spawned = std::thread::Builder::new()
        .name("coop".into())
        .spawn(move || {
            // The last session lets go of its sockets (the host port) first.
            if let Some(p) = previous {
                let _ = p.join();
            }
            session(id, config.mode, name, config.build, &stop);
        });
    match spawned {
        Ok(thread) => {
            *running = Some(Running {
                stop: stop_flag,
                thread,
            });
            Ok(())
        }
        Err(e) => {
            if let Some(mut s) = ours(id) {
                s.status.phase = Phase::Ended(e.to_string());
            }
            Err(e.to_string())
        }
    }
}

/// Leaves the lobby. Returns at once: the session's thread sends the
/// goodbye and closes its sockets on its own, within a fraction of a second.
pub fn stop() {
    if let Some(r) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        r.stop.store(true, Ordering::Relaxed);
    }
    let mut s = state();
    s.session = 0;
    CONNECTED.store(false, Ordering::Relaxed);
    if matches!(s.status.phase, Phase::Connecting | Phase::Connected) {
        s.status.phase = Phase::Off;
    }
    s.members.clear();
    s.tracks.clear();
}

/// A session's thread: finds the lobby (a name lookup can take seconds),
/// opens the sockets, runs the client, and for a host keeps its hub up until
/// [`stop`].
fn session(id: u64, mode: Mode, name: String, build: [u8; 8], stop: &Arc<AtomicBool>) {
    let fail = |why: String| {
        if let Some(mut s) = ours(id) {
            notice(&mut s, why.clone());
            s.status.phase = Phase::Ended(why);
        }
    };
    if stop.load(Ordering::Relaxed) {
        return;
    }
    let mut hub_thread = None;
    let found = match mode {
        Mode::Host { lobby, max } => (|| {
            let socket = UdpSocket::bind(("0.0.0.0", proto::HOST_PORT))
                .map_err(|e| format!("UDP port {} is in use or blocked ({e})", proto::HOST_PORT))?;
            let discovery = UdpSocket::bind(("0.0.0.0", proto::DISCOVERY_PORT)).ok();
            if discovery.is_none() {
                tracing::warn!(target: "coop", "LAN discovery port {} is in use: friends join by address", proto::DISCOVERY_PORT);
            }
            let hub_stop = stop.clone();
            hub_thread = Some(
                std::thread::Builder::new()
                    .name("coop-hub".into())
                    .spawn(move || {
                        if let Err(e) = hub::serve(socket, Hub::single(), discovery, hub_stop) {
                            tracing::warn!(target: "coop", "the lobby's hub stopped: {e}");
                        }
                    })
                    .map_err(|e| e.to_string())?,
            );
            let share = local_ip().map(|ip| format!("{ip}:{}", proto::HOST_PORT));
            if let Some(mut s) = ours(id) {
                s.status.share = share;
            }
            let hello = ToHub::Create {
                name: name.clone(),
                lobby,
                public: false,
                max,
                build,
                cookie: [0; 8],
            };
            Ok((SocketAddr::from(([127, 0, 0, 1], proto::HOST_PORT)), hello))
        })(),
        Mode::RelayHost {
            relay,
            lobby,
            public,
            max,
        } => resolve(&relay, proto::RELAY_PORT).map(|t| {
            (
                t,
                ToHub::Create {
                    name: name.clone(),
                    lobby,
                    public,
                    max,
                    build,
                    cookie: [0; 8],
                },
            )
        }),
        Mode::Direct { addr } => resolve(&addr, proto::HOST_PORT).map(|t| {
            (
                t,
                ToHub::Join {
                    code: String::new(),
                    name: name.clone(),
                    build,
                    cookie: [0; 8],
                },
            )
        }),
        Mode::RelayJoin { relay, code } => resolve(&relay, proto::RELAY_PORT).map(|t| {
            (
                t,
                ToHub::Join {
                    code: proto::normalise_code(&code),
                    name: name.clone(),
                    build,
                    cookie: [0; 8],
                },
            )
        }),
    };
    let opened = found.and_then(|(target, hello)| {
        let bind: SocketAddr = if target.is_ipv6() {
            "[::]:0".parse().expect("addr")
        } else {
            "0.0.0.0:0".parse().expect("addr")
        };
        let socket = UdpSocket::bind(bind).map_err(|e| e.to_string())?;
        socket
            .connect(target)
            .map_err(|e| format!("{target}: {e}"))?;
        Ok((socket, hello))
    });
    match opened {
        Ok((socket, hello)) => client(id, socket, hello, stop),
        Err(why) => {
            fail(why);
            stop.store(true, Ordering::Relaxed);
        }
    }
    if let Some(h) = hub_thread {
        let _ = h.join();
    }
}

fn client(id: u64, socket: UdpSocket, mut hello: ToHub, stop: &AtomicBool) {
    let _ = socket.set_read_timeout(Some(Duration::from_millis(20)));
    let mut buf = [0u8; proto::MAX_DATAGRAM + 1];
    let started = Instant::now();
    let mut last_hello = None::<Instant>;
    let mut last_heard = Instant::now();
    let mut last_ping = Instant::now() - Duration::from_secs(2);
    let mut last_pose = Instant::now();
    let mut welcomed = false;
    let send = |m: &ToHub| {
        let _ = socket.send(&m.encode());
    };
    let end = |why: String| {
        if let Some(mut s) = ours(id) {
            CONNECTED.store(false, Ordering::Relaxed);
            notice(&mut s, why.clone());
            s.status.phase = Phase::Ended(why);
            s.members.clear();
            s.tracks.clear();
        }
    };
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if !welcomed {
            if now.duration_since(started) > Duration::from_secs(10) {
                end(
                    "no answer from the lobby (check the address, the port and the firewall)"
                        .into(),
                );
                return;
            }
            if last_hello.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
                send(&hello);
                last_hello = Some(now);
            }
        } else {
            if now.duration_since(last_heard) > Duration::from_secs(10) {
                end("lost the connection to the lobby".into());
                return;
            }
            if now.duration_since(last_ping) >= Duration::from_secs(1) {
                send(&ToHub::Ping { t: clock_ms() });
                last_ping = now;
            }
            let (pose, chat, kick) = {
                let Some(mut s) = ours(id) else { break };
                let pose =
                    (s.local_fresh && now.duration_since(last_pose) >= POSE_EVERY).then(|| {
                        s.local_fresh = false;
                        s.local
                    });
                // Each chat line goes out three times, one a tick.
                let chat = s.outgoing_chat.pop_front().map(|(seq, text, left)| {
                    if left > 1 {
                        s.outgoing_chat.push_back((seq, text.clone(), left - 1));
                    }
                    (seq, text)
                });
                (pose.flatten(), chat, s.kick.take())
            };
            if let Some(p) = pose {
                send(&ToHub::Data(Payload::Pose(p)));
                last_pose = now;
            }
            if let Some((seq, text)) = chat {
                send(&ToHub::Data(Payload::Chat { seq, text }));
            }
            if let Some(who) = kick {
                send(&ToHub::Kick { id: who });
            }
        }
        let n = match socket.recv(&mut buf) {
            Ok(n) => n,
            Err(e) if hub::quiet_recv_error(&e) => continue,
            Err(e) => {
                end(format!("network error: {e}"));
                return;
            }
        };
        let Some(msg) = ToMember::decode(&buf[..n]) else {
            continue;
        };
        last_heard = Instant::now();
        let Some(mut s) = ours(id) else { break };
        match msg {
            ToMember::Welcome {
                code,
                you,
                lobby,
                public,
                max,
            } => {
                welcomed = true;
                s.status.code = (!code.is_empty()).then_some(code);
                s.status.you = Some(you);
                s.status.lobby = lobby.clone();
                s.status.public = public;
                s.status.max = max;
                s.status.phase = Phase::Connected;
                CONNECTED.store(true, Ordering::Relaxed);
                notice(&mut s, format!("joined {lobby}"));
            }
            ToMember::Members(list) => {
                let you = s.status.you;
                s.status.host = list.iter().any(|m| Some(m.id) == you && m.host);
                for m in &list {
                    if Some(m.id) != you && !s.members.iter().any(|o| o.id == m.id) {
                        notice(&mut s, format!("{} joined", m.name));
                    }
                }
                let gone: Vec<Member> = s
                    .members
                    .iter()
                    .filter(|o| !list.iter().any(|m| m.id == o.id))
                    .cloned()
                    .collect();
                for m in gone {
                    notice(&mut s, format!("{} left", m.name));
                    s.tracks.remove(&m.id);
                    s.seen_chat.remove(&m.id);
                }
                s.members = list;
            }
            ToMember::Refused(why) => {
                drop(s);
                end(why);
                return;
            }
            ToMember::Closed(why) => {
                drop(s);
                end(why);
                return;
            }
            ToMember::Lobbies(_) => {}
            // The hub checks we get its datagrams: the hello again, with the
            // cookie, straight away.
            ToMember::Challenge { cookie } if !welcomed => {
                hello = hello.with_cookie(cookie);
                drop(s);
                send(&hello);
                last_hello = Some(Instant::now());
            }
            ToMember::Challenge { .. } => {}
            ToMember::Pong { t } => s.status.rtt_ms = Some(clock_ms().wrapping_sub(t)),
            ToMember::Relayed { from, payload } => match payload {
                Payload::Pose(p) => {
                    let track = s.tracks.entry(from).or_default();
                    // Out of order: keep the newer.
                    if track
                        .newer
                        .is_none_or(|(n, _)| p.t_ms.wrapping_sub(n.t_ms) < u32::MAX / 2)
                    {
                        track.older = track.newer.take();
                        track.newer = Some((p, Instant::now()));
                    }
                }
                Payload::Chat { seq, text } => {
                    if first_time(&mut s, from, seq) {
                        let name = s
                            .members
                            .iter()
                            .find(|m| m.id == from)
                            .map_or_else(|| format!("#{from}"), |m| m.name.clone());
                        s.chat.push_back(ChatLine {
                            from: name,
                            text,
                            at: Instant::now(),
                        });
                        while s.chat.len() > CHAT_KEEP {
                            s.chat.pop_front();
                        }
                    }
                }
            },
        }
    }
    let _ = socket.send(&ToHub::Leave.encode());
}

/// The game's pose for this frame; sent about 20 times a second.
pub fn publish_local(pose: Pose) {
    if !connected() {
        return;
    }
    let mut s = state();
    s.local = Some(Pose {
        t_ms: clock_ms(),
        ..pose
    });
    s.local_fresh = true;
}

/// Our own pose as last published (for the overlay's radar).
pub fn local_pose() -> Option<Pose> {
    if !connected() {
        return None;
    }
    state().local
}

/// The overlay asks the game to move us next to friend `id`.
pub fn request_teleport_to(id: u8) {
    state().teleport_to = Some(id);
}

/// The game takes a teleport request: the friend's smoothed pose.
pub fn take_teleport() -> Option<Pose> {
    let id = state().teleport_to.take()?;
    friends().into_iter().find(|f| f.id == id)?.pose
}

/// Sends a chat line (and shows it here).
pub fn say(text: &str) {
    let text = proto::clean(proto::clip(text.trim(), proto::MAX_CHAT));
    if text.is_empty() || !connected() {
        return;
    }
    let mut s = state();
    s.chat_seq = s.chat_seq.wrapping_add(1);
    let seq = s.chat_seq;
    s.outgoing_chat.push_back((seq, text.clone(), 3));
    let you = s.status.you;
    let name = s
        .members
        .iter()
        .find(|m| Some(m.id) == you)
        .map_or_else(|| "you".to_owned(), |m| m.name.clone());
    s.chat.push_back(ChatLine {
        from: name,
        text,
        at: Instant::now(),
    });
    while s.chat.len() > CHAT_KEEP {
        s.chat.pop_front();
    }
}

/// Host only: removes a player.
pub fn kick(id: u8) {
    state().kick = Some(id);
}

pub fn status() -> Status {
    state().status.clone()
}

/// The newest chat lines, oldest first.
pub fn chat(last: usize) -> Vec<ChatLine> {
    let s = state();
    s.chat
        .iter()
        .skip(s.chat.len().saturating_sub(last))
        .cloned()
        .collect()
}

/// Friends in the lobby (not us), with their smoothed poses.
pub fn friends() -> Vec<Friend> {
    let now = Instant::now();
    let s = state();
    s.members
        .iter()
        .filter(|m| Some(m.id) != s.status.you)
        .map(|m| Friend {
            id: m.id,
            name: m.name.clone(),
            host: m.host,
            pose: s
                .tracks
                .get(&m.id)
                .and_then(|t| smooth(t.older, t.newer, now)),
        })
        .collect()
}

/// Shown this far behind the newest pose, so there are two to blend between.
const DELAY: Duration = Duration::from_millis(100);
/// Past the newest pose, carried on at most this long.
const AHEAD: Duration = Duration::from_millis(180);
/// A jump longer than this (a teleport) is not blended.
const SNAP_M: f32 = 50.0;
/// The client sends its pose at most this often.
const POSE_EVERY: Duration = Duration::from_millis(50);

/// Where a friend is shown at `now`: between their last two poses, delayed
/// by [`DELAY`], carried on for at most [`AHEAD`] when poses stop.
///
/// The time between the two poses is the longest of the sender's clock, the
/// arrival times and [`POSE_EVERY`]: poses that queued up in a stall arrive
/// microseconds apart, and blending over that would make the friend look
/// thousands of times faster than they are and carry them kilometres on.
fn smooth(
    older: Option<(Pose, Instant)>,
    newer: Option<(Pose, Instant)>,
    now: Instant,
) -> Option<Pose> {
    let (b, tb) = newer?;
    let Some((a, ta)) = older else { return Some(b) };
    let sent = b.t_ms.wrapping_sub(a.t_ms);
    let sent = if sent < u32::MAX / 2 {
        sent as f32 / 1000.0
    } else {
        0.0
    };
    let span = sent
        .max(tb.duration_since(ta).as_secs_f32())
        .max(POSE_EVERY.as_secs_f32());
    let dist = (0..3)
        .map(|i| (b.pos[i] - a.pos[i]).powi(2))
        .sum::<f32>()
        .sqrt();
    if dist > SNAP_M {
        return Some(b);
    }
    let show = now.checked_sub(DELAY).unwrap_or(now);
    let x = if show <= ta {
        0.0
    } else {
        show.duration_since(ta).as_secs_f32() / span
    };
    let x = x.min(1.0 + AHEAD.as_secs_f32() / span);
    let lerp = |p: f32, q: f32| p + (q - p) * x;
    let mut fwd = [
        lerp(a.fwd[0], b.fwd[0]),
        lerp(a.fwd[1], b.fwd[1]),
        lerp(a.fwd[2], b.fwd[2]),
    ];
    let len = fwd.iter().map(|v| v * v).sum::<f32>().sqrt();
    if len > 1e-4 {
        fwd.iter_mut().for_each(|v| *v /= len);
    } else {
        fwd = b.fwd;
    }
    Some(Pose {
        pos: [
            lerp(a.pos[0], b.pos[0]),
            lerp(a.pos[1], b.pos[1]),
            lerp(a.pos[2], b.pos[2]),
        ],
        fwd,
        vehicle: if x < 0.5 { a.vehicle } else { b.vehicle },
        t_ms: b.t_ms,
    })
}

/// Asks a relay for its public lobbies; [`lobbies`] has the answer. A newer
/// request replaces an older one: the older one's answer, however late, is
/// never shown.
pub fn request_lobbies(relay: &str) {
    let relay = relay.to_owned();
    let id = NEXT_LOBBY_REQUEST.fetch_add(1, Ordering::Relaxed);
    {
        let mut s = state();
        s.lobbies = None;
        s.lobby_request = id;
    }
    std::thread::spawn(move || {
        let got = (|| {
            let target = resolve(&relay, proto::RELAY_PORT)?;
            let bind = if target.is_ipv6() {
                "[::]:0"
            } else {
                "0.0.0.0:0"
            };
            let s = UdpSocket::bind(bind).map_err(|e| e.to_string())?;
            s.connect(target).map_err(|e| e.to_string())?;
            s.set_read_timeout(Some(Duration::from_millis(500)))
                .map_err(|e| e.to_string())?;
            let mut buf = [0u8; proto::MAX_DATAGRAM + 1];
            for _ in 0..4 {
                let _ = s.send(&ToHub::List.encode());
                if let Ok(n) = s.recv(&mut buf)
                    && let Some(ToMember::Lobbies(list)) = ToMember::decode(&buf[..n])
                {
                    return Ok(list);
                }
            }
            Err(format!("no answer from the relay at {target}"))
        })();
        answer_lobbies(&mut state(), id, got);
    });
}

/// Keeps the answer to lobby request `id` if it is still the newest one.
fn answer_lobbies(s: &mut State, id: u64, got: Result<Vec<Lobby>, String>) {
    if s.lobby_request == id {
        s.lobbies = Some(got);
    }
}

/// The relay's answer to [`request_lobbies`]; `None` while waiting.
pub fn lobbies() -> Option<Result<Vec<Lobby>, String>> {
    state().lobbies.clone()
}

/// Asks the local network for hosts for about a second; [`lan_hosts`] has
/// the answers.
pub fn scan_lan() {
    std::thread::spawn(|| {
        let found = (|| -> std::io::Result<Vec<(SocketAddr, LanHost)>> {
            let s = UdpSocket::bind("0.0.0.0:0")?;
            s.set_broadcast(true)?;
            s.set_read_timeout(Some(Duration::from_millis(100)))?;
            let mut found: Vec<(SocketAddr, LanHost)> = Vec::new();
            let mut buf = [0u8; proto::MAX_DATAGRAM + 1];
            let until = Instant::now() + Duration::from_millis(1200);
            let mut sent = 0;
            while Instant::now() < until {
                if sent < 3 {
                    let _ = s.send_to(&proto::DISCOVER, ("255.255.255.255", proto::DISCOVERY_PORT));
                    sent += 1;
                }
                if let Ok((n, from)) = s.recv_from(&mut buf)
                    && let Some(h) = LanHost::decode(&buf[..n])
                {
                    let at = SocketAddr::new(from.ip(), h.port);
                    if !found.iter().any(|(a, _)| *a == at) {
                        found.push((at, h));
                    }
                }
            }
            Ok(found)
        })()
        .unwrap_or_default();
        state().lan = found;
    });
}

pub fn lan_hosts() -> Vec<(SocketAddr, LanHost)> {
    state().lan.clone()
}

/// A relay inside this program (the launcher's or the overlay's "local
/// relay"), until [`stop_relay`].
/// [`stop_relay`] only signals the thread and leaves it here, so the next
/// [`start_relay`] can wait for it to let go of the port.
static LOCAL_RELAY: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>> = Mutex::new(None);

/// Starts the local relay on `port`, ending one that runs. Returns at once
/// (the overlay calls it while drawing). When no earlier relay is still
/// closing, the port is opened here and a port in use is an error; otherwise
/// the relay's thread opens it once the old one has let go, and a failure
/// there is logged and makes [`relay_running`] false.
pub fn start_relay(port: u16) -> Result<(), String> {
    let mut slot = LOCAL_RELAY.lock().unwrap_or_else(|e| e.into_inner());
    let previous = slot.take().and_then(|(stop, h)| {
        stop.store(true, Ordering::Relaxed);
        (!h.is_finished()).then_some(h)
    });
    let socket = match previous {
        None => {
            Some(UdpSocket::bind(("0.0.0.0", port)).map_err(|e| format!("UDP port {port}: {e}"))?)
        }
        Some(_) => None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let h = std::thread::Builder::new()
        .name("coop-relay".into())
        .spawn(move || {
            let socket = match socket {
                Some(s) => s,
                None => {
                    if let Some(p) = previous {
                        let _ = p.join();
                    }
                    if s2.load(Ordering::Relaxed) {
                        return;
                    }
                    match UdpSocket::bind(("0.0.0.0", port)) {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::warn!(target: "coop", "the local relay could not open UDP port {port}: {e}");
                            return;
                        }
                    }
                }
            };
            if let Err(e) = hub::serve(socket, Hub::relay(), None, s2) {
                tracing::warn!(target: "coop", "the local relay stopped: {e}");
            }
        })
        .map_err(|e| e.to_string())?;
    *slot = Some((stop, h));
    Ok(())
}

/// Stops the local relay. Returns at once; its thread closes the port
/// within a fraction of a second.
pub fn stop_relay() {
    if let Some((stop, _)) = LOCAL_RELAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        stop.store(true, Ordering::Relaxed);
    }
}

/// True while the local relay is on: started, not stopped, and still
/// serving (it ends if its port could not be opened or the socket failed).
pub fn relay_running() -> bool {
    LOCAL_RELAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|(stop, h)| !stop.load(Ordering::Relaxed) && !h.is_finished())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, t: Instant) -> Option<(Pose, Instant)> {
        Some((
            Pose {
                pos: [x, 0.0, 0.0],
                fwd: [1.0, 0.0, 0.0],
                vehicle: 0,
                t_ms: 0,
            },
            t,
        ))
    }

    #[test]
    fn smoothing_blends_delayed_and_caps_the_carry_on() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(50);
        // 100 ms behind t1 + 25 ms is t0 - 25 ms: still at the older pose.
        assert_eq!(
            smooth(at(0.0, t0), at(10.0, t1), t1 + Duration::from_millis(25))
                .unwrap()
                .pos[0],
            0.0
        );
        // Halfway between.
        let mid = smooth(at(0.0, t0), at(10.0, t1), t0 + Duration::from_millis(125))
            .unwrap()
            .pos[0];
        assert!((mid - 5.0).abs() < 0.01, "{mid}");
        // Long after: at most 180 ms past the newer (10 + 10 * 180 / 50 = 46).
        let far = smooth(at(0.0, t0), at(10.0, t1), t1 + Duration::from_secs(5))
            .unwrap()
            .pos[0];
        assert!((far - 46.0).abs() < 0.01, "{far}");
        // A teleport is not blended.
        assert_eq!(
            smooth(at(0.0, t0), at(500.0, t1), t1).unwrap().pos[0],
            500.0
        );
    }

    /// Two poses that queued in a stall arrive microseconds apart; the friend
    /// is still carried on no further than their real speed allows.
    #[test]
    fn a_burst_of_poses_does_not_throw_the_friend_away() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_micros(20);
        let pose = |x: f32, t_ms: u32| {
            Some((
                Pose {
                    pos: [x, 0.0, 0.0],
                    fwd: [1.0, 0.0, 0.0],
                    vehicle: 0,
                    t_ms,
                },
                t0,
            ))
        };
        let late = t1 + Duration::from_secs(5);
        // Sent 50 ms apart, 1.4 m apart: at most 1.4 * (1 + 180 / 50) past the older.
        let a = pose(0.0, 1000);
        let b = Some((pose(1.4, 1050).unwrap().0, t1));
        let far = smooth(a, b, late).unwrap().pos[0];
        assert!(far <= 1.4 * 4.6 + 0.01, "{far}");
        // No usable sender times either: the floor holds it the same way.
        let b = Some((pose(1.4, 1000).unwrap().0, t1));
        let far = smooth(pose(0.0, 1000), b, late).unwrap().pos[0];
        assert!(far <= 1.4 * 4.6 + 0.01, "{far}");
    }

    /// Each chat line shows once, and however many `seq`s a sender makes up,
    /// at most [`CHAT_SEEN`] are remembered for it.
    #[test]
    fn seen_chat_stays_small() {
        let mut s = State::default();
        assert!(first_time(&mut s, 3, 7));
        assert!(!first_time(&mut s, 3, 7));
        assert!(first_time(&mut s, 4, 7), "another sender");
        for seq in 0..=u16::MAX {
            first_time(&mut s, 3, seq);
        }
        assert_eq!(s.seen_chat[&3].len(), CHAT_SEEN);
    }

    /// A late answer to an older lobby request does not replace the newest.
    #[test]
    fn a_late_lobby_answer_is_dropped() {
        let mut s = State {
            lobby_request: 2,
            ..State::default()
        };
        answer_lobbies(&mut s, 2, Ok(vec![]));
        answer_lobbies(&mut s, 1, Err("no answer from the relay at A".into()));
        assert_eq!(s.lobbies, Some(Ok(vec![])));
    }

    /// start() returns at once and reports a bad address through the status,
    /// since name lookups happen on the session's thread.
    #[test]
    fn start_reports_a_bad_address_through_the_status() {
        let _one = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        start(Config {
            mode: Mode::Direct { addr: "  ".into() },
            name: "Me".into(),
            build: [0; 8],
        })
        .expect("start returns Ok");
        let until = Instant::now() + Duration::from_secs(5);
        while status().phase == Phase::Connecting {
            assert!(Instant::now() < until, "still connecting");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(status().phase, Phase::Ended("no address".into()));
        stop();
    }

    /// Stopping the local relay does not wait for its thread, and it can be
    /// started again straight after.
    #[test]
    fn the_local_relay_stops_without_waiting() {
        start_relay(0).unwrap();
        assert!(relay_running());
        let t = Instant::now();
        stop_relay();
        assert!(t.elapsed() < Duration::from_millis(50), "{:?}", t.elapsed());
        assert!(!relay_running());
        start_relay(0).unwrap();
        assert!(relay_running());
        let t = Instant::now();
        start_relay(0).unwrap();
        assert!(t.elapsed() < Duration::from_millis(50), "{:?}", t.elapsed());
        stop_relay();
        assert!(!relay_running());
    }

    #[test]
    fn addresses_take_a_default_port() {
        assert_eq!(
            resolve("127.0.0.1", 7788).unwrap(),
            "127.0.0.1:7788".parse().unwrap()
        );
        assert_eq!(
            resolve("127.0.0.1:9", 7788).unwrap(),
            "127.0.0.1:9".parse().unwrap()
        );
        assert_eq!(resolve("::1", 7788).unwrap(), "[::1]:7788".parse().unwrap());
        assert_eq!(
            resolve("[::1]:5", 7788).unwrap(),
            "[::1]:5".parse().unwrap()
        );
        assert!(resolve("  ", 7788).is_err());
    }
}
