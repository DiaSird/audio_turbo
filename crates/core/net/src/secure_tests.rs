//! The session state machine, driven by hand with a fake clock.

use super::*;

const A_ADDR: &str = "10.0.0.1:47015";
const B_ADDR: &str = "10.0.0.2:47015";

struct Node {
    s: Secure,
    addr: SocketAddr,
    /// Decrypted packets.
    got: Vec<Vec<u8>>,
}

/// Two friends `a` and `b`, with `a` holding the smaller public key.
fn pair() -> (Node, Node) {
    let (mut ia, mut ib) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    if ib.public_key() < ia.public_key() {
        std::mem::swap(&mut ia, &mut ib);
    }
    let (aa, ba): (SocketAddr, SocketAddr) = (A_ADDR.parse().unwrap(), B_ADDR.parse().unwrap());
    let mut a = Node {
        s: Secure::new(ia).unwrap(),
        addr: aa,
        got: Vec::new(),
    };
    let mut b = Node {
        s: Secure::new(ib).unwrap(),
        addr: ba,
        got: Vec::new(),
    };
    a.s.set_friends([(ba, b.s.public_key())]);
    b.s.set_friends([(aa, a.s.public_key())]);
    (a, b)
}

/// Delivers datagrams (each list from its node) until both sides are quiet.
fn pump(a: &mut Node, b: &mut Node, from_a: Datagrams, from_b: Datagrams, now: Instant) {
    let (mut to_b, mut to_a) = (from_a, from_b);
    while !to_a.is_empty() || !to_b.is_empty() {
        let mut next_a = Datagrams::new();
        for (d, _) in std::mem::take(&mut to_b) {
            let o = b.s.open(&d, a.addr, now);
            b.got.extend(o.packet);
            next_a.extend(o.send);
        }
        for (d, _) in std::mem::take(&mut to_a) {
            let o = a.s.open(&d, b.addr, now);
            a.got.extend(o.packet);
            to_b.extend(o.send);
        }
        to_a = next_a;
    }
}

fn send(from: &mut Node, to: &Node, msg: &[u8], now: Instant) -> Datagrams {
    from.s.seal(msg, to.addr, true, now).unwrap()
}

#[test]
fn handshake_then_both_directions() {
    let (mut a, mut b) = pair();
    let t = Instant::now();
    let out = send(&mut a, &b, b"hello", t);
    assert_eq!(out.len(), 1, "only the init; the packet waits");
    pump(&mut a, &mut b, out, Datagrams::new(), t);
    assert_eq!(b.got, [b"hello".to_vec()]);

    let out = send(&mut b, &a, b"hi", t);
    assert_eq!(out.len(), 1, "no second handshake");
    pump(&mut a, &mut b, Datagrams::new(), out, t);
    assert_eq!(a.got, [b"hi".to_vec()]);
}

#[test]
fn crossed_handshakes_agree_on_one_session() {
    let (mut a, mut b) = pair();
    let t = Instant::now();
    let from_a = send(&mut a, &b, b"from a", t);
    let from_b = send(&mut b, &a, b"from b", t);
    pump(&mut a, &mut b, from_a, from_b, t);
    assert_eq!(b.got, [b"from a".to_vec()]);
    assert_eq!(a.got, [b"from b".to_vec()]);
    for i in 0..5_u8 {
        let x = send(&mut a, &b, &[i], t);
        let y = send(&mut b, &a, &[i], t);
        assert_eq!(
            (x.len(), y.len()),
            (1, 1),
            "sessions match, no new handshake"
        );
        pump(&mut a, &mut b, x, y, t);
    }
    assert_eq!((a.got.len(), b.got.len()), (6, 6));
}

#[test]
fn tampered_replayed_and_foreign_packets_are_dropped() {
    let (mut a, mut b) = pair();
    let t = Instant::now();
    let out = send(&mut a, &b, b"x", t);
    pump(&mut a, &mut b, out, Datagrams::new(), t);
    let (d, _) = send(&mut a, &b, b"secret", t).remove(0);
    assert!(!d.windows(6).any(|w| w == b"secret"), "not encrypted");

    let mut bad = d.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert_eq!(b.s.open(&bad, a.addr, t).packet, None, "tampered");
    assert_eq!(
        b.s.open(&d, a.addr, t).packet.as_deref(),
        Some(&b"secret"[..])
    );
    let again = b.s.open(&d, a.addr, t);
    assert_eq!(again.packet, None, "replayed");
    assert!(
        again.send.is_empty(),
        "a duplicate does not restart the handshake"
    );

    // A stranger with its own key cannot get in.
    let mut eve = Secure::new(Identity::generate().unwrap()).unwrap();
    eve.set_friends([(b.addr, b.s.public_key())]);
    let init = eve.seal(b"hi", b.addr, true, t).unwrap().remove(0).0;
    let o = b.s.open(&init, a.addr, t);
    assert!(o.send.is_empty() && o.packet.is_none(), "stranger answered");
}

#[test]
fn a_recorded_init_cannot_be_replayed() {
    let (mut a, mut b) = pair();
    let t = Instant::now();
    let init = send(&mut a, &b, b"x", t);
    let recorded = init[0].0.clone();
    pump(&mut a, &mut b, init, Datagrams::new(), t);
    let o = b.s.open(&recorded, a.addr, t);
    assert!(o.send.is_empty(), "answered a replayed init");
    // The real session still works.
    let out = send(&mut a, &b, b"still", t);
    pump(&mut a, &mut b, out, Datagrams::new(), t);
    assert_eq!(b.got.last().unwrap(), b"still");
}

#[test]
fn recovers_when_the_peer_restarts() {
    let (mut a, mut b) = pair();
    let t = Instant::now();
    let out = send(&mut a, &b, b"before", t);
    pump(&mut a, &mut b, out, Datagrams::new(), t);
    // `b` restarts with the same key and forgets every session.
    let id = b.s.identity.clone();
    b.s = Secure::new(id).unwrap();
    b.s.set_friends([(a.addr, a.s.public_key())]);

    // `a` still uses the old session; `b` answers with a new handshake.
    let stale = send(&mut a, &b, b"lost", t);
    assert_eq!(stale.len(), 1);
    pump(&mut a, &mut b, stale, Datagrams::new(), t);
    let out = send(&mut a, &b, b"after", t);
    pump(&mut a, &mut b, out, Datagrams::new(), t);
    assert_eq!(b.got.last().unwrap(), b"after");
}

#[test]
fn rekeys_and_still_opens_packets_in_flight() {
    let (mut a, mut b) = pair();
    let t = Instant::now();
    let out = send(&mut a, &b, b"x", t);
    pump(&mut a, &mut b, out, Datagrams::new(), t);
    let late = send(&mut a, &b, b"late", t);
    let t2 = t + REKEY_AFTER;
    let out = send(&mut a, &b, b"rekey", t2);
    assert_eq!(out.len(), 2, "packet plus a new init");
    pump(&mut a, &mut b, out, Datagrams::new(), t2);
    pump(&mut a, &mut b, late, Datagrams::new(), t2);
    assert_eq!(b.got[1..], [b"rekey".to_vec(), b"late".to_vec()]);
    let out = send(&mut a, &b, b"new", t2);
    assert_eq!(out.len(), 1);
    pump(&mut a, &mut b, out, Datagrams::new(), t2);
    assert_eq!(b.got.last().unwrap(), b"new");
}

#[test]
fn retries_then_gives_up_on_an_offline_friend() {
    let (mut a, b) = pair();
    let t = Instant::now();
    assert_eq!(send(&mut a, &b, b"x", t).len(), 1);
    assert!(a.s.tick(t + RETRY / 2).is_empty());
    assert_eq!(a.s.tick(t + RETRY).len(), 1, "init sent again");
    let mut sent = 0;
    let mut now = t + RETRY;
    while now < t + 3 * GIVE_UP {
        now += RETRY;
        sent += a.s.tick(now).len();
    }
    assert!(sent < 5, "kept retrying: {sent}");
    assert!(a.s.indices.is_empty(), "abandoned handshake indices freed");
}

#[test]
fn voice_does_not_wait_for_a_handshake_and_strangers_are_refused() {
    let (mut a, b) = pair();
    let t = Instant::now();
    a.s.seal(b"voice", b.addr, false, t).unwrap();
    assert!(a.s.friends.values().all(|f| f.queue.is_empty()));
    let stranger: SocketAddr = "10.9.9.9:1".parse().unwrap();
    assert!(a.s.seal(b"x", stranger, true, t).is_err());
}

#[test]
fn online_while_packets_arrive() {
    let (mut a, mut b) = pair();
    let t = Instant::now();
    let bk = b.s.public_key();
    assert!(!a.s.is_online(&bk, t), "never heard from");
    let out = send(&mut b, &a, b"ping", t);
    pump(&mut a, &mut b, Datagrams::new(), out, t);
    assert!(a.s.is_online(&bk, t));
    assert!(a.s.is_online(&bk, t + ONLINE_FOR / 2));
    assert!(!a.s.is_online(&bk, t + ONLINE_FOR), "went quiet");
}
