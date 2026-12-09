//! The wire format: one UDP datagram per message, little-endian, no
//! dependencies. Every datagram starts with [`MAGIC`] and a kind byte.
//!
//! Members talk only to a hub (a relay, or the host's own hub): the hub
//! forwards a member's [`Payload`] to the others in its room as
//! [`ToMember::Relayed`].

/// Start of every datagram: "RVC" and the protocol version. Version 2 added
/// the address check ([`ToMember::Challenge`]); version 1 peers are ignored.
pub const MAGIC: [u8; 4] = *b"RVC2";
/// The largest datagram either side sends or accepts.
pub const MAX_DATAGRAM: usize = 1200;
/// The longest player or lobby name, in bytes.
pub const MAX_NAME: usize = 24;
/// The longest chat line, in bytes.
pub const MAX_CHAT: usize = 200;
/// The most players a room takes.
pub const MAX_PLAYERS: u8 = 16;
/// The relay's default port.
pub const RELAY_PORT: u16 = 27019;
/// A host's hub (direct LAN / VPN / port forward).
pub const HOST_PORT: u16 = 7788;
/// LAN discovery (broadcast).
pub const DISCOVERY_PORT: u16 = 27016;

/// The requests a stranger may send a hub ([`ToHub::Create`],
/// [`ToHub::Join`], [`ToHub::List`]) are padded with zeros to at least these
/// lengths, and a shorter one is not read. Each is longer than everything
/// the hub can answer it with, so nobody can use a hub to flood a spoofed
/// address with more than they send it. ([`ToHub::Ping`]'s answer is
/// already the same size as the question.)
pub const CREATE_LEN: usize = 128;
/// See [`CREATE_LEN`]: a welcome plus a full room's member list fit.
pub const JOIN_LEN: usize = 512;
/// See [`CREATE_LEN`]: a full list of 24 rooms fits.
pub const LIST_LEN: usize = 900;
/// The LAN question is padded to this, longer than any [`LanHost`] answer.
pub const DISCOVER_LEN: usize = 64;

/// Proof that a [`ToHub::Create`] or [`ToHub::Join`] really comes from its
/// source address: the hub's [`ToMember::Challenge`], sent back. Zeros: none.
pub type Cookie = [u8; 8];

/// One player's place in the world, as the game reads it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pose {
    /// World position, metres.
    pub pos: [f32; 3],
    /// Unit forward vector.
    pub fwd: [f32; 3],
    /// The model hash of the vehicle the player is in, 0 on foot.
    pub vehicle: u32,
    /// The sender's clock, milliseconds since its session started.
    pub t_ms: u32,
}

/// What members send each other through the hub.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    Pose(Pose),
    /// A chat line, sent a few times: `seq` lets the others show it once.
    Chat {
        seq: u16,
        text: String,
    },
}

/// A room as the relay lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Lobby {
    pub code: String,
    pub name: String,
    pub players: u8,
    pub max: u8,
}

/// A member as the hub lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub id: u8,
    pub name: String,
    pub host: bool,
}

/// Member to hub.
#[derive(Debug, Clone, PartialEq)]
pub enum ToHub {
    /// Make a room and join it as its host. `build` is the first 8 bytes of
    /// the game executable's BLAKE3: only the same build may join.
    ///
    /// The hub acts on it only with a `cookie` it gave this address
    /// ([`ToMember::Challenge`]), so a forged source address gets nothing
    /// but that small challenge.
    Create {
        name: String,
        lobby: String,
        public: bool,
        max: u8,
        build: [u8; 8],
        cookie: Cookie,
    },
    /// Join the room with `code` (empty: a host's only room). Needs a
    /// `cookie` as [`ToHub::Create`] does.
    Join {
        code: String,
        name: String,
        build: [u8; 8],
        cookie: Cookie,
    },
    /// Ask for the public rooms.
    List,
    /// For the others in the room.
    Data(Payload),
    /// Keep-alive and round-trip time: `t` comes back in [`ToMember::Pong`].
    Ping {
        t: u32,
    },
    Leave,
    /// Host only: remove a member.
    Kick {
        id: u8,
    },
}

/// Hub to member.
#[derive(Debug, Clone, PartialEq)]
pub enum ToMember {
    /// You are in room `code` as `you`.
    Welcome {
        code: String,
        you: u8,
        lobby: String,
        public: bool,
        max: u8,
    },
    /// Who is in the room now (sent on every change).
    Members(Vec<Member>),
    Refused(String),
    Lobbies(Vec<Lobby>),
    Relayed {
        from: u8,
        payload: Payload,
    },
    Pong {
        t: u32,
    },
    /// The room is gone or you were removed.
    Closed(String),
    /// Send the Create or Join again with this cookie: it proves the request
    /// came from the address it says.
    Challenge {
        cookie: Cookie,
    },
}

/// A LAN discovery answer: a host's hub on the local network.
#[derive(Debug, Clone, PartialEq)]
pub struct LanHost {
    pub lobby: String,
    pub players: u8,
    pub max: u8,
    pub port: u16,
}

/// The discovery question, broadcast to [`DISCOVERY_PORT`]: "RVC2?LAN" and
/// zeros to [`DISCOVER_LEN`], so the answer is never bigger than it.
pub const DISCOVER: [u8; DISCOVER_LEN] = {
    let mut q = [0u8; DISCOVER_LEN];
    let head = *b"RVC2?LAN";
    let mut i = 0;
    while i < head.len() {
        q[i] = head[i];
        i += 1;
    }
    q
};

struct W(Vec<u8>);
impl W {
    fn new(kind: u8) -> Self {
        let mut v = Vec::with_capacity(64);
        v.extend_from_slice(&MAGIC);
        v.push(kind);
        W(v)
    }
    fn u8(&mut self, x: u8) -> &mut Self {
        self.0.push(x);
        self
    }
    fn u16(&mut self, x: u16) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn u32(&mut self, x: u32) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn f32(&mut self, x: f32) -> &mut Self {
        self.u32(x.to_bits())
    }
    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }
    /// A string, cut to `max` bytes on a character boundary.
    fn str(&mut self, s: &str, max: usize) -> &mut Self {
        let s = clip(s, max);
        self.u8(s.len().min(255) as u8);
        self.bytes(s.as_bytes())
    }
    fn done(self) -> Vec<u8> {
        self.0
    }
    /// Zeros added up to `len` bytes, for a padded request.
    fn padded(mut self, len: usize) -> Vec<u8> {
        if self.0.len() < len {
            self.0.resize(len, 0);
        }
        self.0
    }
}

/// `s` cut to at most `max` bytes, on a character boundary.
pub fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Text from the network, made safe to show: control characters dropped.
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

struct R<'a>(&'a [u8]);
impl<'a> R<'a> {
    fn u8(&mut self) -> Option<u8> {
        let (&x, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(x)
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        let x = f32::from_bits(self.u32()?);
        x.is_finite().then_some(x)
    }
    fn str(&mut self, max: usize) -> Option<String> {
        let n = self.u8()? as usize;
        if n > max {
            return None;
        }
        Some(clean(std::str::from_utf8(self.take(n)?).ok()?))
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

fn head(b: &[u8]) -> Option<(u8, R<'_>)> {
    if b.len() > MAX_DATAGRAM || b.len() < 5 || b[..4] != MAGIC {
        return None;
    }
    Some((b[4], R(&b[5..])))
}

const PAYLOAD_POSE: u8 = 1;
const PAYLOAD_CHAT: u8 = 2;

fn put_payload(w: &mut W, p: &Payload) {
    match p {
        Payload::Pose(p) => {
            w.u8(PAYLOAD_POSE);
            for x in p.pos.iter().chain(&p.fwd) {
                w.f32(*x);
            }
            w.u32(p.vehicle).u32(p.t_ms);
        }
        Payload::Chat { seq, text } => {
            w.u8(PAYLOAD_CHAT).u16(*seq).str(text, MAX_CHAT);
        }
    }
}

fn get_payload(r: &mut R) -> Option<Payload> {
    Some(match r.u8()? {
        PAYLOAD_POSE => {
            let mut v = [0.0; 6];
            for x in &mut v {
                *x = r.f32()?;
            }
            Payload::Pose(Pose {
                pos: [v[0], v[1], v[2]],
                fwd: [v[3], v[4], v[5]],
                vehicle: r.u32()?,
                t_ms: r.u32()?,
            })
        }
        PAYLOAD_CHAT => Payload::Chat {
            seq: r.u16()?,
            text: r.str(MAX_CHAT)?,
        },
        _ => return None,
    })
}

impl ToHub {
    /// A Create or Join with `cookie` (see [`ToMember::Challenge`]); other
    /// messages unchanged.
    pub fn with_cookie(mut self, cookie: Cookie) -> Self {
        if let ToHub::Create { cookie: c, .. } | ToHub::Join { cookie: c, .. } = &mut self {
            *c = cookie;
        }
        self
    }

    pub fn encode(&self) -> Vec<u8> {
        match self {
            ToHub::Create {
                name,
                lobby,
                public,
                max,
                build,
                cookie,
            } => {
                let mut w = W::new(1);
                w.str(name, MAX_NAME)
                    .str(lobby, MAX_NAME)
                    .u8(*public as u8)
                    .u8(*max)
                    .bytes(build)
                    .bytes(cookie);
                w.padded(CREATE_LEN)
            }
            ToHub::Join {
                code,
                name,
                build,
                cookie,
            } => {
                let mut w = W::new(2);
                w.str(code, 8)
                    .str(name, MAX_NAME)
                    .bytes(build)
                    .bytes(cookie);
                w.padded(JOIN_LEN)
            }
            ToHub::List => W::new(3).padded(LIST_LEN),
            ToHub::Data(p) => {
                let mut w = W::new(4);
                put_payload(&mut w, p);
                w.done()
            }
            ToHub::Ping { t } => {
                let mut w = W::new(5);
                w.u32(*t);
                w.done()
            }
            ToHub::Leave => W::new(6).done(),
            ToHub::Kick { id } => {
                let mut w = W::new(7);
                w.u8(*id);
                w.done()
            }
        }
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        let (kind, mut r) = head(b)?;
        let m = match kind {
            1 => ToHub::Create {
                name: r.str(MAX_NAME)?,
                lobby: r.str(MAX_NAME)?,
                public: r.bool()?,
                max: r.u8()?.clamp(2, MAX_PLAYERS),
                build: r.take(8)?.try_into().ok()?,
                cookie: r.take(8)?.try_into().ok()?,
            },
            2 => ToHub::Join {
                code: r.str(8)?,
                name: r.str(MAX_NAME)?,
                build: r.take(8)?.try_into().ok()?,
                cookie: r.take(8)?.try_into().ok()?,
            },
            3 => ToHub::List,
            4 => ToHub::Data(get_payload(&mut r)?),
            5 => ToHub::Ping { t: r.u32()? },
            6 => ToHub::Leave,
            7 => ToHub::Kick { id: r.u8()? },
            _ => return None,
        };
        // A request a stranger may send must be padded with zeros to its
        // length (see [`CREATE_LEN`]); the rest end where their fields do.
        let pad = match kind {
            1 => CREATE_LEN,
            2 => JOIN_LEN,
            3 => LIST_LEN,
            _ => 0,
        };
        if pad > 0 {
            (b.len() >= pad && r.0.iter().all(|&x| x == 0)).then_some(())?;
        } else {
            r.end()?;
        }
        Some(m)
    }
}

impl ToMember {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ToMember::Welcome {
                code,
                you,
                lobby,
                public,
                max,
            } => {
                let mut w = W::new(101);
                w.str(code, 8)
                    .u8(*you)
                    .str(lobby, MAX_NAME)
                    .u8(*public as u8)
                    .u8(*max);
                w.done()
            }
            ToMember::Members(list) => {
                let mut w = W::new(102);
                w.u8(list.len().min(MAX_PLAYERS as usize) as u8);
                for m in list.iter().take(MAX_PLAYERS as usize) {
                    w.u8(m.id).str(&m.name, MAX_NAME).u8(m.host as u8);
                }
                w.done()
            }
            ToMember::Refused(why) => {
                let mut w = W::new(103);
                w.str(why, 120);
                w.done()
            }
            ToMember::Lobbies(list) => {
                let mut w = W::new(104);
                // 24 rooms of at most 37 bytes stay inside one datagram.
                let list = &list[..list.len().min(24)];
                w.u8(list.len() as u8);
                for l in list {
                    w.str(&l.code, 8)
                        .str(&l.name, MAX_NAME)
                        .u8(l.players)
                        .u8(l.max);
                }
                w.done()
            }
            ToMember::Relayed { from, payload } => {
                let mut w = W::new(105);
                w.u8(*from);
                put_payload(&mut w, payload);
                w.done()
            }
            ToMember::Pong { t } => {
                let mut w = W::new(106);
                w.u32(*t);
                w.done()
            }
            ToMember::Closed(why) => {
                let mut w = W::new(107);
                w.str(why, 120);
                w.done()
            }
            ToMember::Challenge { cookie } => {
                let mut w = W::new(108);
                w.bytes(cookie);
                w.done()
            }
        }
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        let (kind, mut r) = head(b)?;
        let m = match kind {
            101 => ToMember::Welcome {
                code: r.str(8)?,
                you: r.u8()?,
                lobby: r.str(MAX_NAME)?,
                public: r.bool()?,
                max: r.u8()?,
            },
            102 => {
                let n = r.u8()?.min(MAX_PLAYERS);
                let mut list = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    list.push(Member {
                        id: r.u8()?,
                        name: r.str(MAX_NAME)?,
                        host: r.bool()?,
                    });
                }
                ToMember::Members(list)
            }
            103 => ToMember::Refused(r.str(120)?),
            104 => {
                let n = r.u8()?;
                let mut list = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    list.push(Lobby {
                        code: r.str(8)?,
                        name: r.str(MAX_NAME)?,
                        players: r.u8()?,
                        max: r.u8()?,
                    });
                }
                ToMember::Lobbies(list)
            }
            105 => ToMember::Relayed {
                from: r.u8()?,
                payload: get_payload(&mut r)?,
            },
            106 => ToMember::Pong { t: r.u32()? },
            107 => ToMember::Closed(r.str(120)?),
            108 => ToMember::Challenge {
                cookie: r.take(8)?.try_into().ok()?,
            },
            _ => return None,
        };
        r.end()?;
        Some(m)
    }
}

impl LanHost {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = W::new(201);
        w.str(&self.lobby, MAX_NAME)
            .u8(self.players)
            .u8(self.max)
            .u16(self.port);
        w.done()
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        let (kind, mut r) = head(b)?;
        if kind != 201 {
            return None;
        }
        let h = LanHost {
            lobby: r.str(MAX_NAME)?,
            players: r.u8()?,
            max: r.u8()?,
            port: r.u16()?,
        };
        r.end()?;
        Some(h)
    }
}

/// A room code as people type it: `K7M-9P2` or `k7m9p2` both give `K7M9P2`.
pub fn normalise_code(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .take(6)
        .collect()
}

/// A room code as shown: `K7M9P2` gives `K7M-9P2`.
pub fn show_code(code: &str) -> String {
    if code.len() == 6 {
        format!("{}-{}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose() -> Pose {
        Pose {
            pos: [1.0, -2.5, 30.25],
            fwd: [0.0, 1.0, 0.0],
            vehicle: 0xdead_beef,
            t_ms: 1234,
        }
    }

    #[test]
    fn every_message_round_trips() {
        let hub = [
            ToHub::Create {
                name: "Ana".into(),
                lobby: "Cruise".into(),
                public: true,
                max: 8,
                build: [1; 8],
                cookie: [3; 8],
            },
            ToHub::Join {
                code: "K7M9P2".into(),
                name: "Bo".into(),
                build: [2; 8],
                cookie: [0; 8],
            },
            ToHub::List,
            ToHub::Data(Payload::Pose(pose())),
            ToHub::Data(Payload::Chat {
                seq: 3,
                text: "hi 你好".into(),
            }),
            ToHub::Ping { t: 7 },
            ToHub::Leave,
            ToHub::Kick { id: 3 },
        ];
        for m in hub {
            assert_eq!(ToHub::decode(&m.encode()), Some(m.clone()), "{m:?}");
        }
        let member = [
            ToMember::Welcome {
                code: "K7M9P2".into(),
                you: 2,
                lobby: "Cruise".into(),
                public: false,
                max: 4,
            },
            ToMember::Members(vec![Member {
                id: 0,
                name: "Ana".into(),
                host: true,
            }]),
            ToMember::Refused("full".into()),
            ToMember::Lobbies(vec![Lobby {
                code: "ABCDEF".into(),
                name: "x".into(),
                players: 1,
                max: 8,
            }]),
            ToMember::Relayed {
                from: 1,
                payload: Payload::Pose(pose()),
            },
            ToMember::Pong { t: 9 },
            ToMember::Closed("bye".into()),
            ToMember::Challenge { cookie: [9; 8] },
        ];
        for m in member {
            assert_eq!(ToMember::decode(&m.encode()), Some(m.clone()), "{m:?}");
        }
        let lan = LanHost {
            lobby: "LAN".into(),
            players: 2,
            max: 8,
            port: HOST_PORT,
        };
        assert_eq!(LanHost::decode(&lan.encode()), Some(lan));
    }

    #[test]
    fn bad_datagrams_are_refused() {
        let good = ToHub::Ping { t: 1 }.encode();
        assert!(ToHub::decode(&good[..good.len() - 1]).is_none(), "short");
        let mut long = good.clone();
        long.push(0);
        assert!(ToHub::decode(&long).is_none(), "trailing byte");
        let mut magic = good.clone();
        magic[3] = b'9';
        assert!(ToHub::decode(&magic).is_none(), "other version");
        assert!(
            ToHub::decode(&vec![0; MAX_DATAGRAM + 1]).is_none(),
            "too big"
        );
        let mut nan = ToHub::Data(Payload::Pose(pose())).encode();
        nan[6..10].copy_from_slice(&f32::NAN.to_bits().to_le_bytes());
        assert!(ToHub::decode(&nan).is_none(), "non-finite position");
    }

    /// Create, Join and List are read only when padded, so that a hub never
    /// answers a stranger with more bytes than it was sent.
    #[test]
    fn requests_a_stranger_may_send_must_be_padded() {
        let list = ToHub::List.encode();
        assert_eq!(list.len(), LIST_LEN);
        assert!(ToHub::decode(&list[..5]).is_none(), "an unpadded list");
        assert!(
            ToHub::decode(&list[..LIST_LEN - 1]).is_none(),
            "a short list"
        );
        let mut dirty = list.clone();
        dirty[LIST_LEN - 1] = 1;
        assert!(ToHub::decode(&dirty).is_none(), "padding that is not zeros");
        let join = ToHub::Join {
            code: "K7M9P2".into(),
            name: "Bo".into(),
            build: [2; 8],
            cookie: [0; 8],
        }
        .encode();
        assert_eq!(join.len(), JOIN_LEN);
        assert!(
            ToHub::decode(&join[..JOIN_LEN - 1]).is_none(),
            "a short join"
        );
        let create = ToHub::Create {
            name: "A".into(),
            lobby: "B".into(),
            public: true,
            max: 4,
            build: [1; 8],
            cookie: [0; 8],
        }
        .encode();
        assert_eq!(create.len(), CREATE_LEN);
        assert!(
            ToHub::decode(&create[..CREATE_LEN - 1]).is_none(),
            "a short create"
        );
        // The longest answers fit inside the padding.
        let full = ToMember::Lobbies(
            (0..30)
                .map(|_| Lobby {
                    code: "ABCDEF".into(),
                    name: "n".repeat(MAX_NAME),
                    players: 16,
                    max: 16,
                })
                .collect(),
        );
        assert!(full.encode().len() <= LIST_LEN);
        assert!(ToMember::Refused("x".repeat(200)).encode().len() <= CREATE_LEN);
        assert!(ToMember::Challenge { cookie: [1; 8] }.encode().len() <= CREATE_LEN.min(JOIN_LEN));
    }

    /// The LAN answer, at its longest, is no bigger than the question.
    #[test]
    fn the_lan_answer_is_no_bigger_than_the_question() {
        assert_eq!(&DISCOVER[..4], &MAGIC);
        let longest = LanHost {
            lobby: "n".repeat(MAX_NAME),
            players: 16,
            max: 16,
            port: HOST_PORT,
        };
        assert!(longest.encode().len() <= DISCOVER.len());
    }

    #[test]
    fn text_is_clipped_and_cleaned() {
        let long = "é".repeat(200);
        let m = ToHub::Data(Payload::Chat { seq: 0, text: long });
        let Some(ToHub::Data(Payload::Chat { text: s, .. })) = ToHub::decode(&m.encode()) else {
            panic!()
        };
        assert!(s.len() <= MAX_CHAT && s.chars().all(|c| c == 'é'));
        let m = ToHub::Data(Payload::Chat {
            seq: 1,
            text: "a\u{1b}[31mb\n".into(),
        });
        assert_eq!(
            ToHub::decode(&m.encode()),
            Some(ToHub::Data(Payload::Chat {
                seq: 1,
                text: "a[31mb".into()
            }))
        );
    }

    #[test]
    fn room_codes_read_either_way() {
        assert_eq!(normalise_code("k7m-9p2"), "K7M9P2");
        assert_eq!(show_code("K7M9P2"), "K7M-9P2");
    }
}
