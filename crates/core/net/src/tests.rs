//! Two real `Net` instances talking over loopback.

use super::*;
use audio_turbo_audio::hotkey::HotkeyState;
use std::sync::atomic::{AtomicBool, Ordering};

type Node = (Net, Receiver<NetEvent>, Arc<Shared>, Sender<Vec<i16>>);

fn node(name: &str) -> Node {
    let id = Identity::generate().unwrap();
    node_with(name, id, 0, Arc::new(AtomicBool::new(false)))
}

fn node_with(name: &str, id: Identity, port: u16, stop: Arc<AtomicBool>) -> Node {
    let shared = Arc::new(Shared::new(Arc::new(HotkeyState::default())));
    let (vtx, vrx) = crossbeam_channel::unbounded();
    let (etx, erx) = crossbeam_channel::unbounded();
    let net = Net::start(port, id, Arc::clone(&shared), vrx, etx, stop).unwrap();
    net.set_display_name(name);
    (net, erx, shared, vtx)
}

fn addr(n: &Net) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], n.local_port().unwrap()))
}

/// Makes `a` and `b` friends that reach each other directly.
fn befriend(a: &Net, b: &Net) {
    a.set_friends([(addr(b), b.public_key())]);
    b.set_friends([(addr(a), a.public_key())]);
}

#[test]
fn message_invite_accept_voice_hangup() {
    let t = Duration::from_secs(2);
    let (a, a_ev, _a_sh, a_voice) = node("alice");
    let (b, b_ev, b_sh, _b_voice) = node("bob");
    befriend(&a, &b);

    a.send_message(addr(&b), "hello").unwrap();
    let NetEvent::Message { name, text, .. } = b_ev.recv_timeout(t).unwrap() else {
        panic!()
    };
    assert_eq!((name.as_str(), text.as_str()), ("alice", "hello"));

    a.start_call(addr(&b)).unwrap();
    assert!(matches!(
        b_ev.recv_timeout(t).unwrap(),
        NetEvent::Invite { .. }
    ));
    b.accept_call().unwrap();
    assert_eq!(
        b_ev.recv_timeout(t).unwrap(),
        NetEvent::CallStarted(addr(&a))
    );
    assert_eq!(
        a_ev.recv_timeout(t).unwrap(),
        NetEvent::CallStarted(addr(&b))
    );

    a_voice
        .send(vec![7; audio_turbo_dsp::FRAME_SAMPLES])
        .unwrap();
    let deadline = Instant::now() + t;
    while b_sh.jitter.lock().is_empty() {
        assert!(Instant::now() < deadline, "voice frame not received");
        std::thread::sleep(Duration::from_millis(10));
    }

    b.hangup();
    assert_eq!(
        a_ev.recv_timeout(t).unwrap(),
        NetEvent::CallEnded {
            peer: addr(&b),
            reason: EndReason::RemoteHangup
        }
    );
    assert_eq!(a.call_state(), CallState::Idle);
}

#[test]
fn ignores_strangers() {
    let (a, _a_ev, _, _) = node("alice");
    let (b, b_ev, _, _) = node("bob");
    // Without a key nothing can be sent at all.
    assert!(a.send_message(addr(&b), "spam").is_err());
    // `a` knows `b`, but `b` does not list `a`: the handshake is refused.
    a.set_friends([(addr(&b), b.public_key())]);
    a.send_message(addr(&b), "spam").unwrap();
    assert!(b_ev.recv_timeout(Duration::from_millis(400)).is_err());
    // A friend entry with the wrong key is refused too.
    let (c, _c_ev, _, _) = node("carol");
    b.set_friends([(addr(&a), c.public_key())]);
    a.send_message(addr(&b), "spam").unwrap();
    assert!(b_ev.recv_timeout(Duration::from_millis(400)).is_err());
}

/// Forwards datagrams arriving at the returned address to `target`,
/// sending them from a different port: what a port-rewriting NAT or VPN
/// does to the path `b -> a`.
fn port_rewriting_relay(target: SocketAddr) -> SocketAddr {
    let inbound = UdpSocket::bind("127.0.0.1:0").unwrap();
    let outbound = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = inbound.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0_u8; 2048];
        while let Ok((n, _)) = inbound.recv_from(&mut buf) {
            let _ = outbound.send_to(&buf[..n], target);
        }
    });
    addr
}

#[test]
fn voice_survives_port_rewriting() {
    let t = Duration::from_secs(2);
    let (a, a_ev, a_sh, _a_voice) = node("alice");
    let (b, b_ev, _b_sh, b_voice) = node("bob");
    // `b` reaches `a` only through the relay, so `a` sees `b` from a port
    // that differs from the one `a` dials.
    let relay = port_rewriting_relay(addr(&a));
    a.set_friends([(addr(&b), b.public_key())]);
    b.set_friends([(relay, a.public_key())]);

    a.start_call(addr(&b)).unwrap();
    let NetEvent::Invite { .. } = b_ev.recv_timeout(t).unwrap() else {
        panic!()
    };
    // `b` answers to where the invite came from (a's real port), but its
    // replies to `a` go through the relay.
    b.accept_call().unwrap();
    assert!(matches!(
        b_ev.recv_timeout(t).unwrap(),
        NetEvent::CallStarted(_)
    ));
    assert!(matches!(
        a_ev.recv_timeout(t).unwrap(),
        NetEvent::CallStarted(_)
    ));

    let CallState::Active(peer_b) = b.call_state() else {
        panic!()
    };
    assert_eq!(peer_b, addr(&a));
    // Re-point b's peer at the relay, as if a's packets arrived via NAT.
    b.inner.follow_peer(relay);

    for _ in 0..3 {
        b_voice
            .send(vec![7; audio_turbo_dsp::FRAME_SAMPLES])
            .unwrap();
    }
    let deadline = Instant::now() + t;
    while a_sh.frames_received.load(Ordering::Relaxed) == 0 {
        assert!(
            Instant::now() < deadline,
            "voice dropped after port rewrite"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(a.call_state(), CallState::Active(_)));
}

#[test]
fn image_roundtrip() {
    let t = Duration::from_secs(5);
    let (a, a_ev, _, _) = node("alice");
    let (b, b_ev, _, _) = node("bob");
    befriend(&a, &b);
    let image: Vec<u8> = (0..300_000_u32).map(|i| (i * 7) as u8).collect();
    let id = a.send_image(addr(&b), image.clone()).unwrap();
    let NetEvent::Image { data, .. } = b_ev.recv_timeout(t).unwrap() else {
        panic!()
    };
    assert_eq!(data, image);
    assert_eq!(
        a_ev.recv_timeout(t).unwrap(),
        NetEvent::ImageSent { id, ok: true }
    );
}

#[test]
fn friends_are_sent_hole_punching_packets() {
    // A "friend" behind a router: just a socket that records what arrives.
    let friend = UdpSocket::bind("127.0.0.1:0").unwrap();
    friend
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let (a, _ev, _sh, _voice) = node("alice");
    let key = Identity::generate().unwrap().public_key();
    a.set_friends([(friend.local_addr().unwrap(), key)]);
    // Without any call or message, the friend list alone opens the path.
    let mut buf = [0_u8; 256];
    let (n, from) = friend.recv_from(&mut buf).unwrap();
    assert_eq!(
        from.port(),
        a.local_port().unwrap(),
        "sent from the main socket"
    );
    // The punch starts the encrypted session: a handshake init.
    assert!(matches!(
        audio_turbo_protocol::Envelope::parse(&buf[..n]),
        Some(audio_turbo_protocol::Envelope::Init { .. })
    ));
}

#[test]
fn messages_flow_again_after_a_peer_restarts() {
    let (a, _a_ev, _, _) = node("alice");
    let id = Identity::generate().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let (b, b_ev, _, _) = node_with("bob", id.clone(), 0, Arc::clone(&stop));
    befriend(&a, &b);
    a.send_message(addr(&b), "before").unwrap();
    assert!(matches!(
        b_ev.recv_timeout(Duration::from_secs(2)).unwrap(),
        NetEvent::Message { .. }
    ));

    // Bob restarts on the same port with the same key; Alice still holds the
    // old session, which the new Bob cannot open.
    let port = b.local_port().unwrap();
    stop.store(true, Ordering::Relaxed);
    drop((b, b_ev));
    // The threads notice `stop` within 200 ms and release the port.
    std::thread::sleep(Duration::from_millis(500));
    let (b, b_ev, _, _) = node_with("bob", id, port, Arc::new(AtomicBool::new(false)));
    b.set_friends([(addr(&a), a.public_key())]);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "no message after the restart");
        a.send_message(addr(&b), "after").unwrap();
        if let Ok(NetEvent::Message { text, .. }) = b_ev.recv_timeout(Duration::from_millis(300)) {
            assert_eq!(text, "after");
            break;
        }
    }
}

#[test]
fn friends_show_online_and_strangers_do_not() {
    let (a, _a_ev, _, _) = node("alice");
    let (b, _b_ev, _, _) = node("bob");
    befriend(&a, &b);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !(a.is_online(&b.public_key()) && b.is_online(&a.public_key())) {
        assert!(Instant::now() < deadline, "friends never showed online");
        std::thread::sleep(Duration::from_millis(20));
    }
    let (c, _c_ev, _, _) = node("carol");
    c.set_friends([(addr(&a), a.public_key())]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !a.is_online(&c.public_key()),
        "a stranger counted as online"
    );
}
