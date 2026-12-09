//! The hub: rooms of members, and the forwarding between them. A relay runs
//! one for anyone ([`serve`] on [`crate::proto::RELAY_PORT`]); a host runs one
//! with a single room for its own lobby ([`Hub::single`] on
//! [`crate::proto::HOST_PORT`]). [`Hub::handle`] and [`Hub::tick`] are pure,
//! for tests; [`serve`] puts them on a socket.
//!
//! An address becomes a member only after it proved it is real: a Create or
//! Join without the cookie the hub gave that address ([`ToMember::Challenge`])
//! is answered with the challenge alone, which is smaller than the request.
//! So a request with a forged source address cannot make the hub send
//! anything else to that address, nor put it in a room.

use crate::proto::{self, Cookie, LanHost, Lobby, MAX_PLAYERS, Member, ToHub, ToMember};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hash, Hasher};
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
/// A cookie is good for one to two of these.
const COOKIE_EPOCH: Duration = Duration::from_secs(10);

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
    /// Addresses that became roomless, oldest first, so that making space
    /// in a full [`Hub::seen`] never scans it. Entries for an address that
    /// joined a room or was forgotten since are skipped when met.
    roomless: VecDeque<SocketAddr>,
    /// When the hub was made: cookies count epochs from here.
    born: Instant,
}

/// What the hub sends, and to whom.
pub type Out = Vec<(SocketAddr, ToMember)>;

impl Hub {
    /// A relay's hub: any number of rooms, joined by code.
    pub fn relay() -> Self {
        Hub {
            rooms: HashMap::new(),
            seen: HashMap::new(),
            single: false,
            seed: Default::default(),
            counter: 0,
            roomless: VecDeque::new(),
            born: Instant::now(),
        }
    }

    /// A host's hub: one room, which `Join` with any code (or none) enters.
    pub fn single() -> Self {
        Hub {
            single: true,
            ..Hub::relay()
        }
    }

    /// The cookie for `addr` in cookie epoch `epoch`: a keyed hash only this
    /// hub can make, never all zeros.
    fn cookie_for(&self, addr: SocketAddr, epoch: u64) -> Cookie {
        let mut h = self.seed.build_hasher();
        h.write_u8(0xC0);
        addr.hash(&mut h);
        h.write_u64(epoch);
        let c = h.finish().to_le_bytes();
        if c == [0; 8] { [1; 8] } else { c }
    }

    fn epoch(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.born).as_secs() / COOKIE_EPOCH.as_secs()
    }

    /// Whether `cookie` is one this hub gave `addr`, this epoch or the last.
    fn cookie_ok(&self, addr: SocketAddr, cookie: &Cookie, now: Instant) -> bool {
        let e = self.epoch(now);
        *cookie != [0; 8]
            && (*cookie == self.cookie_for(addr, e)
                || (e > 0 && *cookie == self.cookie_for(addr, e - 1)))
    }

    /// Notes that `addr` is in no room now (see [`Hub::roomless`]).
    fn note_roomless(&mut self, addr: SocketAddr) {
        self.roomless.push_back(addr);
        if self.roomless.len() > 2 * MAX_SEEN {
            let seen = &self.seen;
            let mut kept = HashSet::new();
            self.roomless
                .retain(|a| seen.get(a).is_some_and(|s| s.room.is_none()) && kept.insert(*a));
        }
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
            .map(|(code, r)| Lobby {
                code: code.clone(),
                name: r.lobby.clone(),
                players: r.members.len() as u8,
                max: r.max,
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name).then(a.code.cmp(&b.code)));
        v
    }

    /// The LAN answer for a host's hub.
    pub fn lan(&self, port: u16) -> Option<LanHost> {
        let l = self.lobbies().into_iter().next()?;
        Some(LanHost {
            lobby: l.name,
            players: l.players,
            max: l.max,
            port,
        })
    }

    fn members_of(room: &Room) -> Vec<Member> {
        room.members
            .iter()
            .map(|(id, addr, name)| Member {
                id: *id,
                name: name.clone(),
                host: *addr == room.host,
            })
            .collect()
    }

    fn tell_room(room: &Room, out: &mut Out) {
        let list = ToMember::Members(Self::members_of(room));
        for (_, addr, _) in &room.members {
            out.push((*addr, list.clone()));
        }
    }

    /// Takes `from` out of its room; the room closes when its host leaves.
    fn remove(&mut self, from: SocketAddr, why: &str, out: &mut Out) {
        let Some(code) = self.seen.get_mut(&from).and_then(|s| s.room.take()) else {
            return;
        };
        self.note_roomless(from);
        let Some(room) = self.rooms.get_mut(&code) else {
            return;
        };
        room.members.retain(|(_, a, _)| *a != from);
        if from == room.host || room.members.is_empty() {
            let room = self.rooms.remove(&code).expect("room");
            for (_, addr, _) in &room.members {
                out.push((*addr, ToMember::Closed(format!("the host left ({why})"))));
                if let Some(s) = self.seen.get_mut(addr) {
                    s.room = None;
                    self.note_roomless(*addr);
                }
            }
        } else {
            Self::tell_room(room, out);
        }
    }

    /// Forgets the address that has been in no room longest; false if every
    /// one is in a room. Never scans [`Hub::seen`]: stale queue entries are
    /// dropped as met, and each was pushed by one event.
    fn forget_one_roomless(&mut self) -> bool {
        while let Some(addr) = self.roomless.pop_front() {
            if self.seen.get(&addr).is_some_and(|s| s.room.is_none()) {
                self.seen.remove(&addr);
                return true;
            }
        }
        false
    }

    /// One datagram from `from`.
    pub fn handle(&mut self, now: Instant, from: SocketAddr, datagram: &[u8]) -> Out {
        let mut out = Vec::new();
        // Garbage leaves no trace: only a message we can read is remembered.
        let Some(msg) = ToHub::decode(datagram) else {
            return out;
        };
        if !self.seen.contains_key(&from)
            && self.seen.len() >= MAX_SEEN
            && !self.forget_one_roomless()
        {
            return out;
        }
        let fresh = !self.seen.contains_key(&from);
        if fresh {
            self.seen.insert(
                from,
                Seen {
                    room: None,
                    last: now,
                    window: now,
                    count: 0,
                },
            );
            self.note_roomless(from);
        }
        let seen = self.seen.get_mut(&from).expect("seen");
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
        // A Create or Join is acted on only from an address that proved it
        // gets our datagrams; anyone else gets the (smaller) challenge.
        if let ToHub::Create { cookie, .. } | ToHub::Join { cookie, .. } = &msg
            && !self.cookie_ok(from, cookie, now)
        {
            out.push((
                from,
                ToMember::Challenge {
                    cookie: self.cookie_for(from, self.epoch(now)),
                },
            ));
            return out;
        }
        match msg {
            ToHub::Ping { t } => out.push((from, ToMember::Pong { t })),
            ToHub::List => out.push((from, ToMember::Lobbies(self.lobbies()))),
            ToHub::Create {
                name,
                lobby,
                public,
                max,
                build,
                ..
            } => {
                if current.is_some() {
                    self.remove(from, "made another room", &mut out);
                }
                if self.single && !self.rooms.is_empty() {
                    out.push((
                        from,
                        ToMember::Refused("this host already has a lobby".into()),
                    ));
                } else if !self.single
                    && self
                        .rooms
                        .values()
                        .filter(|r| r.host.ip() == from.ip())
                        .count()
                        >= MAX_ROOMS_PER_IP
                {
                    out.push((
                        from,
                        ToMember::Refused("too many lobbies from your address".into()),
                    ));
                } else if self.rooms.len() >= MAX_ROOMS {
                    out.push((from, ToMember::Refused("the relay is full".into())));
                } else {
                    let code = self.new_code();
                    let lobby = if lobby.trim().is_empty() {
                        format!("{name}'s lobby")
                    } else {
                        lobby
                    };
                    let room = Room {
                        lobby: proto::clip(&lobby, proto::MAX_NAME).to_owned(),
                        public,
                        max: max.clamp(2, MAX_PLAYERS),
                        build,
                        members: vec![(0, from, name)],
                        host: from,
                        next_id: 1,
                    };
                    out.push((
                        from,
                        ToMember::Welcome {
                            code: code.clone(),
                            you: 0,
                            lobby: room.lobby.clone(),
                            public,
                            max: room.max,
                        },
                    ));
                    Self::tell_room(&room, &mut out);
                    self.rooms.insert(code.clone(), room);
                    self.seen.get_mut(&from).expect("seen").room = Some(code);
                }
            }
            ToHub::Join {
                code, name, build, ..
            } => {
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
                    out.push((
                        from,
                        ToMember::Refused(
                            "a different game build: everyone needs the same game version".into(),
                        ),
                    ));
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
                    out.push((
                        from,
                        ToMember::Welcome {
                            code: code.clone(),
                            you: id,
                            lobby: room.lobby.clone(),
                            public: room.public,
                            max: room.max,
                        },
                    ));
                    Self::tell_room(room, &mut out);
                    self.seen.get_mut(&from).expect("seen").room = Some(code);
                }
            }
            ToHub::Data(payload) => {
                let Some(room) = current.as_ref().and_then(|c| self.rooms.get(c)) else {
                    return out;
                };
                let Some(&(id, _, _)) = room.members.iter().find(|(_, a, _)| *a == from) else {
                    return out;
                };
                for (_, addr, _) in room.members.iter().filter(|(_, a, _)| *a != from) {
                    out.push((
                        *addr,
                        ToMember::Relayed {
                            from: id,
                            payload: payload.clone(),
                        },
                    ));
                }
            }
            ToHub::Leave => self.remove(from, "left", &mut out),
            ToHub::Kick { id } => {
                let target = match current.as_ref().and_then(|c| self.rooms.get(c)) {
                    Some(room) if room.host == from => room
                        .members
                        .iter()
                        .find(|(m, a, _)| *m == id && *a != from)
                        .map(|(_, a, _)| *a),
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
            .filter(|(_, s)| {
                now.duration_since(s.last) >= if s.room.is_some() { TIMEOUT } else { IDLE }
            })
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
        std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::ConnectionReset
    ) || e.raw_os_error() == Some(10040)
}

/// Runs `hub` on `socket` until `stop` is set: forwards, drops the silent,
/// and, with `discovery`, answers LAN questions for a host's hub.
pub fn serve(
    socket: UdpSocket,
    mut hub: Hub,
    discovery: Option<UdpSocket>,
    stop: Arc<AtomicBool>,
) -> std::io::Result<()> {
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

    /// Sends `msg` from `from` as a real client does: once, and again
    /// with the cookie if the hub answers with a challenge.
    fn ask(hub: &mut Hub, now: Instant, from: SocketAddr, msg: ToHub) -> Out {
        let out = hub.handle(now, from, &msg.encode());
        let [(to, ToMember::Challenge { cookie })] = out.as_slice() else {
            return out;
        };
        assert_eq!(*to, from);
        hub.handle(now, from, &msg.with_cookie(*cookie).encode())
    }

    fn create(hub: &mut Hub, now: Instant, who: u16, public: bool) -> String {
        let out = ask(
            hub,
            now,
            addr(who),
            ToHub::Create {
                name: format!("p{who}"),
                lobby: "L".into(),
                public,
                max: 3,
                build: [7; 8],
                cookie: [0; 8],
            },
        );
        match &out[0].1 {
            ToMember::Welcome { code, you: 0, .. } => code.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn join(hub: &mut Hub, now: Instant, who: u16, code: &str, build: u8) -> Out {
        ask(
            hub,
            now,
            addr(who),
            ToHub::Join {
                code: code.into(),
                name: format!("p{who}"),
                build: [build; 8],
                cookie: [0; 8],
            },
        )
    }

    #[test]
    fn members_join_by_code_and_get_each_others_data() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        assert_eq!(code.len(), 6);
        let out = join(&mut hub, now, 2, &proto::show_code(&code).to_lowercase(), 7);
        assert!(matches!(out[0], (a, ToMember::Welcome { you: 1, .. }) if a == addr(2)));
        assert_eq!(
            out.iter()
                .filter(|(_, m)| matches!(m, ToMember::Members(l) if l.len() == 2))
                .count(),
            2
        );
        let pose = Payload::Pose(Pose {
            pos: [1.0, 2.0, 3.0],
            ..Default::default()
        });
        let out = hub.handle(now, addr(2), &ToHub::Data(pose.clone()).encode());
        assert_eq!(
            out,
            vec![(
                addr(1),
                ToMember::Relayed {
                    from: 1,
                    payload: pose
                }
            )]
        );
    }

    #[test]
    fn wrong_build_full_room_and_unknown_code_are_refused() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, false);
        assert!(
            matches!(&join(&mut hub, now, 2, &code, 9)[0].1, ToMember::Refused(w) if w.contains("build"))
        );
        assert!(matches!(
            &join(&mut hub, now, 2, "ZZZZZZ", 7)[0].1,
            ToMember::Refused(_)
        ));
        join(&mut hub, now, 2, &code, 7);
        join(&mut hub, now, 3, &code, 7);
        assert!(
            matches!(&join(&mut hub, now, 4, &code, 7)[0].1, ToMember::Refused(w) if w.contains("full"))
        );
        assert!(hub.lobbies().is_empty(), "a private room is not listed");
    }

    #[test]
    fn the_room_closes_when_the_host_leaves_or_times_out() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        let out = hub.handle(now, addr(1), &ToHub::Leave.encode());
        assert!(
            out.iter()
                .any(|(a, m)| *a == addr(2) && matches!(m, ToMember::Closed(_)))
        );
        assert!(hub.lobbies().is_empty());

        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        let later = now + TIMEOUT;
        hub.handle(later, addr(2), &ToHub::Ping { t: 1 }.encode());
        let out = hub.tick(later);
        assert!(
            out.iter()
                .any(|(a, m)| *a == addr(2) && matches!(m, ToMember::Closed(_))),
            "{out:?}"
        );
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
        assert!(
            out.iter()
                .all(|(_, m)| matches!(m, ToMember::Members(l) if l.len() == 2))
        );
    }

    #[test]
    fn only_the_host_kicks() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        join(&mut hub, now, 3, &code, 7);
        assert!(
            hub.handle(now, addr(2), &ToHub::Kick { id: 2 }.encode())
                .is_empty()
        );
        let out = hub.handle(now, addr(1), &ToHub::Kick { id: 2 }.encode());
        assert!(
            out.iter()
                .any(|(a, m)| *a == addr(3) && matches!(m, ToMember::Closed(_)))
        );
    }

    #[test]
    fn a_host_hub_has_one_room_any_code_enters() {
        let now = Instant::now();
        let mut hub = Hub::single();
        create(&mut hub, now, 1, false);
        assert!(matches!(
            &join(&mut hub, now, 2, "", 7)[0].1,
            ToMember::Welcome { you: 1, .. }
        ));
        let other = ask(
            &mut hub,
            now,
            addr(3),
            ToHub::Create {
                name: "x".into(),
                lobby: "y".into(),
                public: true,
                max: 4,
                build: [7; 8],
                cookie: [0; 8],
            },
        );
        assert!(matches!(&other[0].1, ToMember::Refused(_)));
        assert_eq!(hub.lan(proto::HOST_PORT).map(|l| l.players), Some(2));
    }

    #[test]
    fn floods_are_cut_at_the_rate() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let ping = ToHub::Ping { t: 0 }.encode();
        let answered = (0..RATE + 50)
            .filter(|_| !hub.handle(now, addr(9), &ping).is_empty())
            .count();
        assert_eq!(answered, RATE as usize);
        assert_eq!(
            hub.handle(now + Duration::from_secs(1), addr(9), &ping)
                .len(),
            1
        );
    }

    fn from_ip(ip: u8, port: u16) -> SocketAddr {
        SocketAddr::from(([10, 0, 1, ip], port))
    }

    fn create_from(
        hub: &mut Hub,
        now: Instant,
        from: SocketAddr,
        public: bool,
        max: u8,
    ) -> ToMember {
        let name = "n".repeat(proto::MAX_NAME);
        ask(
            hub,
            now,
            from,
            ToHub::Create {
                name: name.clone(),
                lobby: name,
                public,
                max,
                build: [7; 8],
                cookie: [0; 8],
            },
        )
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
            assert!(matches!(
                create_from(&mut hub, now, from_ip(1, port), true, 4),
                ToMember::Welcome { .. }
            ));
        }
        let more = create_from(&mut hub, now, from_ip(1, 999), true, 4);
        assert!(
            matches!(&more, ToMember::Refused(w) if w.contains("too many")),
            "{more:?}"
        );
        assert!(matches!(
            create_from(&mut hub, now, from_ip(2, 1), true, 4),
            ToMember::Welcome { .. }
        ));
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
            ask(
                &mut hub,
                now,
                from_ip(100, port),
                ToHub::Join {
                    code: code.clone(),
                    name: name.clone(),
                    build: [7; 8],
                    cookie: [0; 8],
                },
            );
        }
        let stranger = from_ip(200, 1);
        let mut check = |what: &str, m: ToHub| {
            let asked = m.encode();
            let sent: usize = hub
                .handle(now, stranger, &asked)
                .iter()
                .filter(|(a, _)| *a == stranger)
                .map(|(_, m)| m.encode().len())
                .sum();
            assert!(
                sent > 0 && sent <= asked.len(),
                "{what}: {sent} bytes for {}",
                asked.len()
            );
        };
        check("list", ToHub::List);
        check("ping", ToHub::Ping { t: 1 });
        check(
            "join without a cookie",
            ToHub::Join {
                code: code.clone(),
                name: name.clone(),
                build: [7; 8],
                cookie: [0; 8],
            },
        );
        check(
            "join with a made-up cookie",
            ToHub::Join {
                code: code.clone(),
                name: name.clone(),
                build: [7; 8],
                cookie: [5; 8],
            },
        );
        check(
            "create without a cookie",
            ToHub::Create {
                name: name.clone(),
                lobby: String::new(),
                public: true,
                max: 16,
                build: [7; 8],
                cookie: [0; 8],
            },
        );
        // With its cookie (an address that gets our datagrams) the answers
        // still fit: a refused join, and a welcome into a 16-player room.
        let real = from_ip(201, 1);
        let mut with_cookie = |what: &str, m: ToHub| {
            let asked = m.encode().len();
            let sent: usize = ask(&mut hub, now, real, m)
                .iter()
                .filter(|(a, _)| *a == real)
                .map(|(_, m)| m.encode().len())
                .sum();
            assert!(
                sent > 0 && sent <= asked,
                "{what}: {sent} bytes for {asked}"
            );
        };
        with_cookie(
            "refused join",
            ToHub::Join {
                code: "ZZZZZZ".into(),
                name: name.clone(),
                build: [7; 8],
                cookie: [0; 8],
            },
        );
        with_cookie(
            "join into a 16-player room",
            ToHub::Join {
                code,
                name,
                build: [7; 8],
                cookie: [0; 8],
            },
        );
    }

    /// A Join with a forged source address (no cookie, or another address's)
    /// makes no member: the victim gets one small challenge and none of the
    /// room's traffic, and the room's players hear of nobody.
    #[test]
    fn a_forged_join_makes_no_member_and_draws_no_traffic() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        let victim = addr(66);
        let forged = ToHub::Join {
            code: code.clone(),
            name: "x".into(),
            build: [7; 8],
            cookie: [0; 8],
        };
        let out = hub.handle(now, victim, &forged.encode());
        assert!(
            matches!(out.as_slice(), [(a, ToMember::Challenge { .. })] if *a == victim),
            "{out:?}"
        );
        // Another address's cookie does not do either.
        let ToMember::Challenge { cookie } =
            hub.handle(now, addr(3), &forged.encode()).swap_remove(0).1
        else {
            panic!()
        };
        let out = hub.handle(now, victim, &forged.clone().with_cookie(cookie).encode());
        assert!(
            matches!(out.as_slice(), [(_, ToMember::Challenge { .. })]),
            "{out:?}"
        );
        assert_eq!(hub.rooms[&code].members.len(), 2);
        let pose = ToHub::Data(Payload::Pose(Pose::default())).encode();
        assert!(
            hub.handle(now, addr(1), &pose)
                .iter()
                .all(|(a, _)| *a != victim)
        );
    }

    /// A cookie is good for its epoch and the next, then no more.
    #[test]
    fn cookies_expire() {
        let mut hub = Hub::relay();
        // Late in epoch 0, so that `fine` below is in epoch 1 and uses the
        // previous-epoch path, and `stale` in epoch 2 is refused.
        let now = hub.born + COOKIE_EPOCH - Duration::from_secs(1);
        let code = create(&mut hub, now, 1, true);
        let join = ToHub::Join {
            code,
            name: "p".into(),
            build: [7; 8],
            cookie: [0; 8],
        };
        let ToMember::Challenge { cookie } =
            hub.handle(now, addr(2), &join.encode()).swap_remove(0).1
        else {
            panic!()
        };
        assert_eq!(hub.epoch(now), 0);
        let stale = now + 2 * COOKIE_EPOCH;
        assert_eq!(hub.epoch(stale), 2);
        let out = hub.handle(stale, addr(2), &join.clone().with_cookie(cookie).encode());
        assert!(
            matches!(out.as_slice(), [(_, ToMember::Challenge { .. })]),
            "{out:?}"
        );
        let fine = now + COOKIE_EPOCH;
        assert_eq!(hub.epoch(fine), 1);
        let out = hub.handle(fine, addr(2), &join.with_cookie(cookie).encode());
        assert!(matches!(out[0].1, ToMember::Welcome { .. }), "{out:?}");
    }

    /// A Create from a forged source address (no cookie, or another
    /// address's) makes no room, so forged Creates from many addresses can
    /// neither fill the relay nor get around MAX_ROOMS_PER_IP.
    #[test]
    fn a_forged_create_makes_no_room() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let create = ToHub::Create {
            name: "x".into(),
            lobby: "y".into(),
            public: true,
            max: 4,
            build: [7; 8],
            cookie: [0; 8],
        };
        for port in 0..(MAX_ROOMS_PER_IP as u16 + 5) {
            let out = hub.handle(now, from_ip(9, port), &create.encode());
            assert!(
                matches!(out.as_slice(), [(_, ToMember::Challenge { .. })]),
                "{out:?}"
            );
        }
        let ToMember::Challenge { cookie } = hub
            .handle(now, from_ip(8, 1), &create.encode())
            .swap_remove(0)
            .1
        else {
            panic!()
        };
        let out = hub.handle(
            now,
            from_ip(9, 1),
            &create.clone().with_cookie(cookie).encode(),
        );
        assert!(
            matches!(out.as_slice(), [(_, ToMember::Challenge { .. })]),
            "{out:?}"
        );
        assert!(hub.rooms.is_empty());
        assert!(hub.seen.values().all(|s| s.room.is_none()));
    }

    /// Making space never forgets a member, and finds a roomless address
    /// without looking through the members (the queue).
    #[test]
    fn making_space_takes_the_oldest_roomless_address() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        let code = create(&mut hub, now, 1, true);
        join(&mut hub, now, 2, &code, 7);
        assert!(!hub.forget_one_roomless(), "only members");
        hub.handle(now, addr(2), &ToHub::Leave.encode());
        hub.handle(now, addr(3), &ToHub::Ping { t: 0 }.encode());
        assert!(hub.forget_one_roomless());
        assert!(
            !hub.seen.contains_key(&addr(2)),
            "the one roomless longest goes first"
        );
        assert!(hub.seen.contains_key(&addr(3)) && hub.seen.contains_key(&addr(1)));
        assert!(hub.roomless.len() <= 2 * MAX_SEEN);
    }

    /// Datagrams that do not decode leave nothing behind, and the addresses
    /// the hub remembers stay bounded: roomless ones make way, members stay.
    #[test]
    fn strangers_cannot_grow_the_hubs_memory() {
        let now = Instant::now();
        let mut hub = Hub::relay();
        for port in 0..1000 {
            hub.handle(
                now,
                from_ip(1, port),
                &[&proto::MAGIC[..], b"\x05ju"].concat(),
            );
        }
        assert!(
            hub.seen.is_empty(),
            "garbage made {} entries",
            hub.seen.len()
        );

        let code = create(&mut hub, now, 1, true);
        let ping = ToHub::Ping { t: 0 }.encode();
        for i in 0..MAX_SEEN + 100 {
            let a = SocketAddr::from(([10, 1, (i >> 16) as u8, (i >> 8) as u8], i as u16));
            hub.handle(now, a, &ping);
        }
        assert_eq!(hub.seen.len(), MAX_SEEN);
        assert_eq!(
            hub.seen[&addr(1)].room.as_deref(),
            Some(code.as_str()),
            "the host is kept"
        );
        assert!(
            matches!(
                join(&mut hub, now, 2, &code, 7)[0].1,
                ToMember::Welcome { .. }
            ),
            "a new joiner still gets in"
        );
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
        me.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        me.send_to(&[0u8; 1500], at).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        me.send_to(&ToHub::Ping { t: 5 }.encode(), at).unwrap();
        let mut buf = [0u8; 64];
        let (n, _) = me
            .recv_from(&mut buf)
            .expect("a pong after the big datagram");
        assert_eq!(ToMember::decode(&buf[..n]), Some(ToMember::Pong { t: 5 }));
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap().unwrap();
    }
}
