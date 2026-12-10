//! Two real `Net` instances talking over loopback.

use super::*;
use audio_turbo_audio::hotkey::HotkeyState;
use std::sync::atomic::{AtomicBool, Ordering};

fn node(name: &str) -> (Net, Receiver<NetEvent>, Arc<Shared>, Sender<Vec<i16>>) {
    let shared = Arc::new(Shared::new(Arc::new(HotkeyState::default())));
    let (vtx, vrx) = crossbeam_channel::unbounded();
    let (etx, erx) = crossbeam_channel::unbounded();
    let net = Net::start(
        0,
        Arc::clone(&shared),
        vrx,
        etx,
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    net.set_display_name(name);
    (net, erx, shared, vtx)
}

fn addr(n: &Net) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], n.local_port().unwrap()))
}

#[test]
fn message_invite_accept_voice_hangup() {
    let t = Duration::from_secs(2);
    let (a, a_ev, _a_sh, a_voice) = node("alice");
    let (b, b_ev, b_sh, _b_voice) = node("bob");
    a.set_allowed([addr(&b)]);
    b.set_allowed([addr(&a)]);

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
    // `b` does not list `a` as a friend.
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
    a.set_allowed([addr(&b)]);
    b.set_allowed([relay]);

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
    a.set_allowed([addr(&b)]);
    b.set_allowed([addr(&a)]);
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
    a.set_allowed([friend.local_addr().unwrap()]);
    // Without any call or message, the friend list alone opens the path.
    let mut buf = [0_u8; 64];
    let (n, from) = friend.recv_from(&mut buf).unwrap();
    assert_eq!(
        from.port(),
        a.local_port().unwrap(),
        "sent from the main socket"
    );
    assert_eq!(Packet::decode(&buf[..n]), Some(Packet::Keepalive));
}
