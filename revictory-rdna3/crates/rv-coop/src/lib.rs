//! ReVictory co-op: friends in one lobby see each other on the overlay's
//! radar and name tags, chat, teleport to each other, and see copies of each
//! other's cars.
//!
//! - [`proto`]: the wire format.
//! - [`hub`]: rooms and forwarding, run by a relay (`ReVictory-RDNA3.exe
//!   relay`) or by a host for its own lobby.
//! - [`session`]: the client thread and the state the game and the overlay
//!   share with it.
//!
//! Nothing here touches the game or opens a socket until a session or a
//! relay is started.

pub mod hub;
pub mod proto;
pub mod session;

pub use proto::Pose;
pub use session::{
    ChatLine, Config, Friend, Mode, Phase, Status, chat, clock_ms, connected, friends, kick,
    lan_hosts, lobbies, local_pose, publish_local, relay_running, request_lobbies,
    request_teleport_to, say, scan_lan, start, start_relay, status, stop, stop_relay,
    take_teleport,
};

/// Runs a relay on `bind` (`0.0.0.0:27019`, `[::]:27019`) until the process
/// ends: the `relay` command. `[::]` takes IPv6 only on Windows (the system
/// does not mix in IPv4 there), so a relay for IPv4 friends binds `0.0.0.0`.
pub fn run_relay(bind: &str) -> std::io::Result<()> {
    let socket = std::net::UdpSocket::bind(bind)?;
    tracing::info!(target: "coop", "relay listening on {}", socket.local_addr()?);
    hub::serve(
        socket,
        hub::Hub::relay(),
        None,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use proto::{Payload, ToHub, ToMember};
    use std::net::UdpSocket;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    fn wait(what: &str, mut ok: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !ok() {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A session makes a room on a relay over real UDP; a second member joins
    /// by its code, sends a pose and a chat line, and the session shows both.
    #[test]
    fn a_session_and_a_member_meet_through_a_relay() {
        let _one = session::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
        let relay_addr = relay.local_addr().unwrap();
        let stop_relay = Arc::new(AtomicBool::new(false));
        let s2 = stop_relay.clone();
        let relay_thread =
            std::thread::spawn(move || hub::serve(relay, hub::Hub::relay(), None, s2).unwrap());

        start(Config {
            mode: Mode::RelayHost {
                relay: relay_addr.to_string(),
                lobby: "Test".into(),
                public: true,
                max: 4,
            },
            name: "Host".into(),
            build: [5; 8],
        })
        .unwrap();
        wait("the room", || status().phase == Phase::Connected);
        let code = status().code.expect("a room code");
        assert!(status().host);

        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        other.connect(relay_addr).unwrap();
        other
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        // The relay first checks the guest gets its datagrams (a cookie).
        let join = ToHub::Join {
            code: proto::show_code(&code),
            name: "Guest".into(),
            build: [5; 8],
            cookie: [0; 8],
        };
        other.send(&join.encode()).unwrap();
        let mut buf = [0u8; 1500];
        let n = other.recv(&mut buf).unwrap();
        let Some(ToMember::Challenge { cookie }) = ToMember::decode(&buf[..n]) else {
            panic!("a challenge first")
        };
        other.send(&join.with_cookie(cookie).encode()).unwrap();
        let n = other.recv(&mut buf).unwrap();
        assert!(matches!(
            ToMember::decode(&buf[..n]),
            Some(ToMember::Welcome { .. })
        ));

        let pose = Pose {
            pos: [10.0, 20.0, 5.0],
            fwd: [0.0, 1.0, 0.0],
            vehicle: 42,
            t_ms: 1,
        };
        other
            .send(&ToHub::Data(Payload::Pose(pose)).encode())
            .unwrap();
        other
            .send(
                &ToHub::Data(Payload::Chat {
                    seq: 1,
                    text: "hello".into(),
                })
                .encode(),
            )
            .unwrap();
        other
            .send(
                &ToHub::Data(Payload::Chat {
                    seq: 1,
                    text: "hello".into(),
                })
                .encode(),
            )
            .unwrap();
        wait("the guest's pose", || {
            friends()
                .iter()
                .any(|f| f.name == "Guest" && f.pose.is_some_and(|p| p.vehicle == 42))
        });
        wait("the chat line", || {
            chat(10)
                .iter()
                .any(|c| c.from == "Guest" && c.text == "hello")
        });
        assert_eq!(
            chat(10).iter().filter(|c| c.text == "hello").count(),
            1,
            "a repeated line shows once"
        );

        // Our own pose reaches the guest.
        publish_local(Pose {
            pos: [1.0, 2.0, 3.0],
            fwd: [1.0, 0.0, 0.0],
            vehicle: 0,
            t_ms: 0,
        });
        let mut got_pose = false;
        let until = Instant::now() + Duration::from_secs(3);
        while !got_pose && Instant::now() < until {
            if let Ok(n) = other.recv(&mut buf)
                && let Some(ToMember::Relayed {
                    from: 0,
                    payload: Payload::Pose(p),
                }) = ToMember::decode(&buf[..n])
            {
                got_pose = p.pos == [1.0, 2.0, 3.0];
            }
        }
        assert!(got_pose, "the host's pose reached the guest");

        stop();
        assert!(!connected());
        stop_relay.store(true, std::sync::atomic::Ordering::Relaxed);
        relay_thread.join().unwrap();
    }
}
