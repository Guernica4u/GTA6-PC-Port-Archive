//! The hub: rooms of members, and the forwarding between them. A relay runs
//! one for anyone ([`serve`] on [`crate::proto::RELAY_PORT`]); a host runs one
//! with a single room for its own lobby ([`Hub::single`] on
//! [`crate::proto::HOST_PORT`]). [`Hub::handle`] and [`Hub::tick`] are pure,
//! for tests; [`serve`] puts them on a socket.

use crate::proto::{self, LanHost, Lobby, Member, ToHub, ToMember, MAX_PLAYERS};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A member heard nothing from for this long is dropped.
pub const TIMEOUT: Duration = Duration::from_secs(15);
/// Datagrams a second one address may send before the rest are dropped.
pub const RATE: u32 = 1200;
/// Rooms one relay holds at most.
const MAX_ROOMS: usize = 4096;
/// Rooms one IP address may host at once on a relay, so that one machine
/// (with many ports) cannot fill it.
const MAX_ROOMS_PER_IP: usize = 4;
/// Addresses the hub keeps track of at most. When full, one that is in no
/// room is forgotten to make space; members are never forgotten this way.
const MAX_SEEN: usize = MAX_ROOMS * MAX_PLAYERS as usize;
/// An address in no room heard nothing from for this long is forgotten
/// (sooner than [`TIMEOUT`]: a joiner sends again every second).
const IDLE: Duration = Duration::from_secs(3);

/// Letters that cannot be mistaken for each other (no I, L, O, 0, 1).
const CODE_LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

struct Room {
    lobby: String,
    public: bool,
    max: u8,
    build: [u8; 8],
    /// Member ids by address; the host is the room's first member.
    members: Vec<(u8, SocketAddr, String)>,
    host: SocketAddr,
    next_id: u8,
}

struct Seen {
    room: Option<String>,
    last: Instant,
    window: Instant,
    count: u32,
}

pub struct Hub {
    rooms: HashMap<String, Room>,
    seen: HashMap<SocketAddr, Seen>,
    /// One room only, joined with any code (a host's own hub).
    single: bool,
    seed: std::collections::hash_map::RandomState,
    counter: u64,
}

/// What the hub sends, and to whom.
pub type Out = Vec<(SocketAddr, ToMember)>;

impl Hub {
    /// A relay's hub: any number of rooms, joined by code.
    pub fn relay() -> Self {
        Hub { rooms: HashMap::new(), seen: HashMap::new(), single: false, seed: Default::default(), counter: 0 }
    }

    /// A host's hub: one room, which `Join` with any code (or none) enters.
    pub fn single() -> Self {
        Hub { single: true, ..Hub::relay() }
    }

    fn new_code(&mut self) -> String {
        loop {
            self.counter += 1;
            let mut h = self.seed.build_hasher();
            h.write_u64(self.counter);
            let mut x = h.finish();
            let code: String = (0..6)
                .map(|_| {
                    let c = CODE_LETTERS[(x % CODE_LETTERS.len() as u64) as usize] as char;
                    x /= CODE_LETTERS.len() as u64;
                    c
                })
                .collect();
            if !self.rooms.contains_key(&code) {
                return code;
            }
        }
    }

    /// Public rooms, or a host's one room, for a LAN answer or a list.
    pub fn lobbies(&self) -> Vec<Lobby> {
        let mut v: Vec<Lobby> = self
            .rooms
            .iter()
            .filter(|(_, r)| r.public || self.single)
            .map(|(code, r)| Lobby { code: code.clone(), name: r.lobby.clone(), players: r.members.len() as u8, max: r.max })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name).then(a.code.cmp(&b.code)));
        v
    }

    /// The LAN answer for a host's hub.
    pub fn lan(&self, port: u16) -> Option<LanHost> {
        let l = self.lobbies().into_iter().next()?;
        Some(LanHost { lobby: l.name, players: l.players, max: l.max, port })
    }

    fn members_of(room: &Room) -> Vec<Member> {
        room.members.iter().map(|(id, addr, name)| Member { id: *id, name: name.clone(), host: *addr == room.host }).collect()
    }

    fn tell_room(room: &Room, out: &mut Out) {
        let list = ToMember::Members(Self::members_of(room));
        for (_, addr, _) in &room.members {
            out.push((*addr, list.clone()));
        }
    }

    /// Takes `from` out of its room; the room closes when its host leaves.
    fn remove(&mut self, from: SocketAddr, why: &str, out: &mut Out) {
        let Some(code) = self.seen.get_mut(&from).and_then(|s| s.room.take()) else { return };
        let Some(room) = self.rooms.get_mut(&code) else { return };
        room.members.retain(|(_, a, _)| *a != from);
        if from == room.host || room.members.is_empty() {
            let room = self.rooms.remove(&code).expect("room");
            for (_, addr, _) in &room.members {
                out.push((*addr, ToMember::Closed(format!("the host left ({why})"))));
                if let Some(s) = self.seen.get_mut(addr) {
                    s.room = None;
                }
            }
        } else {
            Self::tell_room(room, out);
        }
    }

    /// Forgets one address that is in no room; false if every one is in a
    /// room.
    fn forget_one_roomless(&mut self) -> bool {
        let Some(addr) = self.seen.iter().find(|(_, s)| s.room.is_none()).map(|(a, _)| *a) else { return false };
        self.seen.remove(&addr);
        true
    }

    /// One datagram from `from`.
    pub fn handle(&mut self, now: Instant, from: SocketAddr, datagram: &[u8]) -> Out {
        let mut out = Vec::new();
        // Garbage leaves no trace: only a message we can read is remembered.
        let Some(msg) = ToHub::decode(datagram) else { return out };
        if !self.seen.contains_key(&from) && self.seen.len() >= MAX_SEEN && !self.forget_one_roomless() {
            return out;
        }
        let seen = self.seen.entry(from).or_insert(Seen { room: None, last: now, window: now, count: 0 });
        seen.last = now;
        if now.duration_since(seen.window) >= Duration::from_secs(1) {
            seen.window = now;
            seen.count = 0;
        }
        seen.count += 1;
        if seen.count > RATE {
            return out;
        }
        let current = seen.room.clone();
        match msg {
            ToHub::Ping { t } => out.push((from, ToMember::Pong { t })),
            ToHub::List => out.push((from, ToMember::Lobbies(self.lobbies()))),
            ToHub::Create { name, lobby, public, max, build } => {
                if current.is_some() {
                    self.remove(from, "made another room", &mut out);
                }
                if self.single && !self.rooms.is_empty() {
                    out.push((from, ToMember::Refused("this host already has a lobby".into())));
                } else if !self.single
                    && self.rooms.values().filter(|r| r.host.ip() == from.ip()).count() >= MAX_ROOMS_PER_IP
                {
                    out.push((from, ToMember::Refused("too many lobbies from your address".into())));
                } else if self.rooms.len() >= MAX_ROOMS {
                    out.push((from, ToMember::Refused("the relay is full".into())));
                } else {
                    let code = self.new_code();
                    let lobby = if lobby.trim().is_empty() { format!("{name}'s lobby") } else { lobby };
                    let room = Room {
                        lobby: proto::clip(&lobby, proto::MAX_NAME).to_owned(),
                        public,
                        max: max.clamp(2, MAX_PLAYERS),
                        build,
                        members: vec![(0, from, name)],
                        host: from,
                        next_id: 1,
                    };
                    out.push((from, ToMember::Welcome { code: code.clone(), you: 0, lobby: room.lobby.clone(), public, max: room.max }));
                    Self::tell_room(&room, &mut out);
                    self.rooms.insert(code.clone(), room);
                    self.seen.get_mut(&from).expect("seen").room = Some(code);
                }
            }
            ToHub::Join { code, name, build } => {
                if current.is_some() {
                    self.remove(from, "joined another room", &mut out);
                }
                let code = if self.single {
                    self.rooms.keys().next().cloned()
                } else {
                    let c = proto::normalise_code(&code);
                    self.rooms.contains_key(&c).then_some(c)
                };
                let Some(code) = code else {
                    out.push((from, ToMember::Refused("no lobby with that code".into())));
                    return out;
                };
                let room = self.rooms.get_mut(&code).expect("room");
                if room.build != build {
                    out.push((from, ToMember::Refused("a different game build: everyone needs the same game version".into())));
                } else if room.members.len() >= room.max as usize {
                    out.push((from, ToMember::Refused("the lobby is full".into())));
                } else {
                    // Ids are reused only after 255 joins, never while in use.
                    let mut id = room.next_id;
                    while room.members.iter().any(|(m, _, _)| *m == id) {
                        id = id.wrapping_add(1);
                    }
                    room.next_id = id.wrapping_add(1);
                    room.members.push((id, from, name));
                    out.push((from, ToMember::Welcome { code: code.clone(), you: id, lobby: room.lobby.clone(), public: room.public, max: room.max }));
                    Self::tell_room(room, &mut out);
                    self.seen.get_mut(&from).expect("seen").room = Some(code);
                }
            }
            ToHub::Data(payload) => {
                let Some(room) = current.as_ref().and_then(|c| self.rooms.get(c)) else { return out };
                let Some(&(id, _, _)) = room.members.iter().find(|(_, a, _)| *a == from) else { return out };
                for (_, addr, _) in room.members.iter().filter(|(_, a, _)| *a != from) {
                    out.push((*addr, ToMember::Relayed { from: id, payload: payload.clone() }));
                }
            }
            ToHub::Leave => self.remove(from, "left", &mut out),
            ToHub::Kick { id } => {
                let target = match current.as_ref().and_then(|c| self.rooms.get(c)) {
                    Some(room) if room.host == from => {
                        room.members.iter().find(|(m, a, _)| *m == id && *a != from).map(|(_, a, _)| *a)
                    }
                    _ => None,
                };
                if let Some(addr) = target {
                    out.push((addr, ToMember::Closed("the host removed you".into())));
                    self.remove(addr, "kicked", &mut out);
                }
            }
        }
        out
    }

    /// Drops members heard nothing from for [`TIMEOUT`], and addresses in no
    /// room after [`IDLE`].
    pub fn tick(&mut self, now: Instant) -> Out {
        let mut out = Vec::new();
        let gone: Vec<SocketAddr> = self
            .seen
            .iter()
            .filter(|(_, s)| now.duration_since(s.last) >= if s.room.is_some() { TIMEOUT } else { IDLE })
            .map(|(a, _)| *a)
            .collect();
        for addr in gone {
            self.remove(addr, "timed out", &mut out);
            self.seen.remove(&addr);
        }
        out
    }
}

/// Receive errors that say nothing is wrong with the socket: a timeout, an
/// earlier send to a closed port (Windows reports it on the next receive,
/// WSAECONNRESET), or a datagram bigger than the buffer (Windows,
/// WSAEMSGSIZE: it is dropped, and too big to be ours anyway).
pub(crate) fn quiet_recv_error(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::ConnectionReset
    ) || e.raw_os_error() == Some(10040)
}

/// Runs `hub` on `socket` until `stop` is set: forwards, drops the silent,
/// and, with `discovery`, answers LAN questions for a host's hub.
pub fn serve(socket: UdpSocket, mut hub: Hub, discovery: Option<UdpSocket>, stop: Arc<AtomicBool>) -> std::io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;
    let port = socket.local_addr()?.port();
    if let Some(d) = &discovery {
        d.set_nonblocking(true)?;
    }
    let mut buf = [0u8; proto::MAX_DATAGRAM + 1];
    let mut last_tick = Instant::now();
    // Unexpected receive errors in a row; many mean the socket is broken.
    let mut errors = 0u32;
    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                errors = 0;
                for (to, msg) in hub.handle(Instant::now(), from, &buf[..n]) {
                    let _ = socket.send_to(&msg.encode(), to);
                }
            }
            Err(e) if quiet_recv_error(&e) => {}
            // Anything else is skipped too, so no sender can end the hub;
            // only a socket that keeps failing (about a second) does.
            Err(e) => {
                errors += 1;
                if errors >= 100 {
                    return Err(e);
                }
                tracing::debug!(target: "coop", "hub receive error, skipped: {e}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if let Some(d) = &discovery {
            while let Ok((n, from)) = d.recv_from(&mut buf) {
                if buf[..n] == proto::DISCOVER
                    && let Some(lan) = hub.lan(port)
                {
                    let _ = d.send_to(&lan.encode(), from);
                }
            }
        }
        if last_tick.elapsed() >= Duration::from_secs(1) {
            last_tick = Instant::now();
            for (to, msg) in hub.tick(last_tick) {
                let _ = socket.send_to(&msg.encode(), to);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Payload, Pose};

    fn addr(n: u16) -> SocketAddr {
        SocketAddr::from(([10, 0, 0, 1], 5000 + n))
    }

    fn create(hub: &mut Hub, now: Instant, who: u16, public: bool) -> String {
        let out = hub.handle(
            now,
            addr(who),
            &ToHub::Create { name: format!("p{who}"), lobby: "L".into(), public, max: 3, build: [7; 8] }.encode(),
        );
        match &out[0].1 {
            ToMember::Welcome { code, you: 0, .. } => code.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn join(hub: &mut Hub, now: Instant, who: u16, code: &str, build: u8) -> Out {
        hub.handle(now, addr(who), &ToHub::Join { code: code.into(), name: format!("p{who}"), build: [build; 8] }.encode())
    }

    #[test]
    fn members_join_by_code_and_get_each_others_data() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        assert_eq!(code.len(), 6);
        let out = join(&mut hub, now, 2, &proto::show_code(&code).to_lowercase(), 7);
        assert!(matches!(out[0], (a, ToMember::Welcome { you: 1, .. }) if a == addr(2)));
        assert_eq!(out.iter().filter(|(_, m)| matches!(m, ToMember::Members(l) if l.len() == 2)).count(), 2);
        let pose = Payload::Pose(Pose { pos: [1.0, 2.0, 3.0], ..Default::default() });
        let out = hub.handle(now, addr(2), &ToHub::Data(pose.clone()).encode());
        assert_eq!(out, vec![(addr(1), ToMember::Relayed { from: 1, payload: pose })]);
    }

    #[test]
    fn wrong_build_full_room_and_unknown_code_are_refused() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, false);
        assert!(matches!(&join(&mut hub, now, 2, &code, 9)[0].1, ToMember::Refused(w) if w.contains("build")));
        assert!(matches!(&join(&mut hub, now, 2, "ZZZZZZ", 7)[0].1, ToMember::Refused(_)));
        join(&mut hub, now, 2, &code, 7);
        join(&mut hub, now, 3, &code, 7);
        assert!(matches!(&join(&mut hub, now, 4, &code, 7)[0].1, ToMember::Refused(w) if w.contains("full")));
        assert!(hub.lobbies().is_empty(), "a private room is not listed");
    }

    #[test]
    fn the_room_closes_when_the_host_leaves_or_times_out() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        let out = hub.handle(now, addr(1), &ToHub::Leave.encode());
        assert!(out.iter().any(|(a, m)| *a == addr(2) && matches!(m, ToMember::Closed(_))));
        assert!(hub.lobbies().is_empty());

        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        let later = now + TIMEOUT;
        hub.handle(later, addr(2), &ToHub::Ping { t: 1 }.encode());
        let out = hub.tick(later);
        assert!(out.iter().any(|(a, m)| *a == addr(2) && matches!(m, ToMember::Closed(_))), "{out:?}");
    }

    #[test]
    fn a_member_leaving_tells_the_rest() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        join(&mut hub, now, 3, &code, 7);
        let out = hub.handle(now, addr(3), &ToHub::Leave.encode());
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|(_, m)| matches!(m, ToMember::Members(l) if l.len() == 2)));
    }

    #[test]
    fn only_the_host_kicks() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        join(&mut hub, now, 3, &code, 7);
        assert!(hub.handle(now, addr(2), &ToHub::Kick { id: 2 }.encode()).is_empty());
        let out = hub.handle(now, addr(1), &ToHub::Kick { id: 2 }.encode());
        assert!(out.iter().any(|(a, m)| *a == addr(3) && matches!(m, ToMember::Closed(_))));
    }

    #[test]
    fn a_host_hub_has_one_room_any_code_enters() {
        let now = Instant::now();
        let mut hub = Hub::single();
        create(&mut hub, now, 1, false);
        assert!(matches!(&join(&mut hub, now, 2, "", 7)[0].1, ToMember::Welcome { you: 1, .. }));
        let other = hub.handle(now, addr(3), &ToHub::Create { name: "x".into(), lobby: "y".into(), public: true, max: 4, build: [7; 8] }.encode());
        assert!(matches!(&other[0].1, ToMember::Refused(_)));
        assert_eq!(hub.lan(proto::HOST_PORT).map(|l| l.players), Some(2));
    }

    #[test]
    fn floods_are_cut_at_the_rate() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let ping = ToHub::Ping { t: 0 }.encode();
        let answered = (0..RATE + 50).filter(|_| !hub.handle(now, addr(9), &ping).is_empty()).count();
        assert_eq!(answered, RATE as usize);
        assert_eq!(hub.handle(now + Duration::from_secs(1), addr(9), &ping).len(), 1);
    }

    fn from_ip(ip: u8, port: u16) -> SocketAddr {
        SocketAddr::from(([10, 0, 1, ip], port))
    }

    fn create_from(hub: &mut Hub, now: Instant, from: SocketAddr, public: bool, max: u8) -> ToMember {
        let name = "n".repeat(proto::MAX_NAME);
        hub.handle(now, from, &ToHub::Create { name: name.clone(), lobby: name, public, max, build: [7; 8] }.encode())
            .swap_remove(0)
            .1
    }

    /// One machine, from as many ports as it likes, hosts only a few rooms on
    /// a relay; another address still gets in.
    #[test]
    fn one_address_cannot_fill_the_relay() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        for port in 0..MAX_ROOMS_PER_IP as u16 {
            assert!(matches!(create_from(&mut hub, now, from_ip(1, port), true, 4), ToMember::Welcome { .. }));
        }
        let more = create_from(&mut hub, now, from_ip(1, 999), true, 4);
        assert!(matches!(&more, ToMember::Refused(w) if w.contains("too many")), "{more:?}");
        assert!(matches!(create_from(&mut hub, now, from_ip(2, 1), true, 4), ToMember::Welcome { .. }));
    }

    /// Everything a hub sends a stranger in answer to one datagram is no
    /// bigger than that datagram, even for the longest answers.
    #[test]
    fn answers_to_strangers_are_no_bigger_than_their_questions() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        for ip in 0..30u8 {
            create_from(&mut hub, now, from_ip(ip, 1), true, MAX_PLAYERS);
        }
        let code = hub.rooms.keys().next().cloned().expect("a room");
        let name = "n".repeat(proto::MAX_NAME);
        for port in 2..MAX_PLAYERS as u16 {
            hub.handle(now, from_ip(100, port), &ToHub::Join { code: code.clone(), name: name.clone(), build: [7; 8] }.encode());
        }
        let stranger = from_ip(200, 1);
        let mut check = |what: &str, m: ToHub| {
            let asked = m.encode();
            let sent: usize = hub.handle(now, stranger, &asked).iter().filter(|(a, _)| *a == stranger).map(|(_, m)| m.encode().len()).sum();
            assert!(sent > 0 && sent <= asked.len(), "{what}: {sent} bytes for {}", asked.len());
        };
        check("list", ToHub::List);
        check("ping", ToHub::Ping { t: 1 });
        check("refused join", ToHub::Join { code: "ZZZZZZ".into(), name: name.clone(), build: [7; 8] });
        check("join into a 16-player room", ToHub::Join { code: code.clone(), name: name.clone(), build: [7; 8] });
        check("create", ToHub::Create { name: name.clone(), lobby: String::new(), public: true, max: 16, build: [7; 8] });
    }

    /// Datagrams that do not decode leave nothing behind, and the addresses
    /// the hub remembers stay bounded: roomless ones make way, members stay.
    #[test]
    fn strangers_cannot_grow_the_hubs_memory() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        for port in 0..1000 {
            hub.handle(now, from_ip(1, port), b"RVC1\x05ju");
        }
        assert!(hub.seen.is_empty(), "garbage made {} entries", hub.seen.len());

        let code = create(&mut hub, now, 1, true);
        let ping = ToHub::Ping { t: 0 }.encode();
        for i in 0..MAX_SEEN + 100 {
            let a = SocketAddr::from(([10, 1, (i >> 16) as u8, (i >> 8) as u8], i as u16));
            hub.handle(now, a, &ping);
        }
        assert_eq!(hub.seen.len(), MAX_SEEN);
        assert_eq!(hub.seen[&addr(1)].room.as_deref(), Some(code.as_str()), "the host is kept");
        assert!(matches!(join(&mut hub, now, 2, &code, 7)[0].1, ToMember::Welcome { .. }), "a new joiner still gets in");
        // Roomless addresses go after IDLE; the host stays until TIMEOUT.
        hub.handle(now + IDLE, addr(1), &ping);
        hub.handle(now + IDLE, addr(2), &ping);
        hub.tick(now + IDLE);
        assert_eq!(hub.seen.len(), 2);
    }

    /// A datagram bigger than the hub's buffer (an error on Windows) is
    /// dropped and the hub keeps answering.
    #[test]
    fn an_oversized_datagram_does_not_stop_the_hub() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = socket.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let t = std::thread::spawn(move || serve(socket, Hub::relay(), None, s2));
        let me = UdpSocket::bind("127.0.0.1:0").unwrap();
        me.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        me.send_to(&[0u8; 1500], at).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        me.send_to(&ToHub::Ping { t: 5 }.encode(), at).unwrap();
        let mut buf = [0u8; 64];
        let (n, _) = me.recv_from(&mut buf).expect("a pong after the big datagram");
        assert_eq!(ToMember::decode(&buf[..n]), Some(ToMember::Pong { t: 5 }));
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap().unwrap();
    }
}
