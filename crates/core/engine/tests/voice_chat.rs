//! End-to-end voice chat tests over local IP (loopback UDP).
//!
//! Two complete engines run on virtual sound cards that are clocked in real
//! time (see `common`). Everything between the sound card and the wire is the
//! production code: capture resampling, gain, noise gate, 10 ms framing, UDP,
//! call signalling, jitter buffer, playback resampling and output gain.
//!
//! The cards run at the wire rate, so both resamplers are pass-through and the
//! received audio must be **bit exact** (after the i16 wire quantization):
//! every transmitted sample must arrive, in order, once, with nothing missing.
//! The WAV call at realistic device rates lives in `voice_call.rs`.
//!
//! Run with `cargo test --test voice_chat -- --nocapture` to see the
//! measurements.

// A failed setup step should abort the test with its message.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use audio_turbo_core::NetEvent;
use audio_turbo_core::dsp::WIRE_RATE;
use common::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const RATE: u32 = WIRE_RATE; // Resamplers are pass-through.

/// Speaks seeded white noise from `talker` and checks that `listener` heard
/// all of it, bit exact. `mark` is where the listener's recording starts.
fn check_noise(talker: &Peer, listener: &Peer, heard_from: usize, noise: &[f32], at: u64) {
    let heard = listener.heard();
    let start = assert_exact_delivery(&listener.name, &heard[heard_from..], noise);
    let latency_ms = (at as f64 / RATE as f64)
        .mul_add(-1000.0, (heard_from + start) as f64 / RATE as f64 * 1000.0);
    println!(
        "  {} -> {}: {} samples bit exact, mouth-to-ear latency {latency_ms:.0} ms",
        talker.name,
        listener.name,
        noise.len()
    );
    assert!(
        latency_ms < 300.0,
        "{} -> {}: latency {latency_ms:.0} ms",
        talker.name,
        listener.name
    );
}

#[test]
fn white_noise_one_way_is_received_bit_exact() {
    let _g = serial();
    let mut a = Peer::new("alice", RATE, RATE);
    let mut b = Peer::new("bob", RATE, RATE);
    befriend(&mut a, &mut b);
    connect(&a, &b, b.addr());
    sleep_ms(200);

    let noise = white_noise(1, RATE as usize * 3, 0.5);
    let at = a.speak(&noise);
    a.wait_spoken();
    sleep_ms(400);
    stop_talking(&a);
    stop_talking(&b);

    let (a_sent, a_recv) = a.packets();
    let (b_sent, b_recv) = b.packets();
    println!(
        "  packets alice sent {a_sent} / bob received {b_recv}; bob sent {b_sent} / alice received {a_recv}"
    );
    assert!(a_sent >= 300, "alice sent only {a_sent} voice packets");
    assert_eq!(a_sent, b_recv, "voice packets lost alice -> bob");
    assert_eq!(b_sent, a_recv, "voice packets lost bob -> alice");

    check_noise(&a, &b, 0, &noise, at);
    // Bob was silent: Alice must hear pure digital silence (no echo, no junk).
    assert!(a.heard().iter().all(|&s| s == 0.0), "alice heard noise");
    report_card(&a);
    report_card(&b);
    hang_up(&a, &b);
}

#[test]
fn white_noise_full_duplex_is_received_bit_exact() {
    let _g = serial();
    let mut a = Peer::new("alice", RATE, RATE);
    let mut b = Peer::new("bob", RATE, RATE);
    befriend(&mut a, &mut b);
    connect(&a, &b, b.addr());
    sleep_ms(200);

    let na = white_noise(11, RATE as usize * 3, 0.5);
    let nb = white_noise(22, RATE as usize * 3, 0.7);
    let at_a = a.speak(&na);
    let at_b = b.speak(&nb);
    a.wait_spoken();
    b.wait_spoken();
    sleep_ms(400);
    stop_talking(&a);
    stop_talking(&b);

    let (a_sent, a_recv) = a.packets();
    let (b_sent, b_recv) = b.packets();
    assert_eq!(a_sent, b_recv, "voice packets lost alice -> bob");
    assert_eq!(b_sent, a_recv, "voice packets lost bob -> alice");
    check_noise(&a, &b, 0, &na, at_a);
    check_noise(&b, &a, 0, &nb, at_b);
    report_card(&a);
    report_card(&b);
    hang_up(&b, &a);
}

#[test]
fn repeated_calls_with_swapped_roles_deliver_all_audio() {
    let _g = serial();
    let mut a = Peer::new("alice", RATE, RATE);
    let mut b = Peer::new("bob", RATE, RATE);
    befriend(&mut a, &mut b);
    let (aa, ba) = (a.addr(), b.addr());

    // alice -> bob, bob -> alice, alice -> bob.
    for (round, caller_is_a) in [true, false, true].into_iter().enumerate() {
        let (caller, callee, callee_addr) = if caller_is_a {
            (&a, &b, ba)
        } else {
            (&b, &a, aa)
        };
        println!("call {}: {} calls {}", round + 1, caller.name, callee.name);
        let (mark_a, mark_b) = (a.heard().len(), b.heard().len());
        a.engine.set_muted(false);
        b.engine.set_muted(false);
        connect(caller, callee, callee_addr);
        sleep_ms(200);

        let na = white_noise(100 + round as u64, RATE as usize * 2, 0.5);
        let nb = white_noise(200 + round as u64, RATE as usize * 2, 0.5);
        let at_a = a.speak(&na);
        let at_b = b.speak(&nb);
        a.wait_spoken();
        b.wait_spoken();
        sleep_ms(400);
        stop_talking(&a);
        stop_talking(&b);
        check_noise(&a, &b, mark_b, &na, at_a);
        check_noise(&b, &a, mark_a, &nb, at_b);
        hang_up(callee, caller);
        sleep_ms(100);
    }
    report_card(&a);
    report_card(&b);
}

#[test]
fn white_noise_survives_jitter_reordering_and_duplicates() {
    let _g = serial();
    let mut a = Peer::new("alice", RATE, RATE);
    let mut b = Peer::new("bob", RATE, RATE);
    // A VPN-like path: 10 ms + up to 30 ms jitter (less than the 60 ms jitter
    // buffer), 5 % duplicated datagrams.
    let net = Relay::new(
        a.addr(),
        b.addr(),
        Impairment {
            base_delay: Duration::from_millis(10),
            jitter: Duration::from_millis(30),
            duplicate: 0.05,
        },
        Box::new(|_, _| true),
    );
    a.add_friend(&b, net.addr_for_a);
    b.add_friend(&a, net.addr_for_b);
    connect(&a, &b, net.addr_for_a);
    sleep_ms(200);

    let na = white_noise(5, RATE as usize * 4, 0.5);
    let nb = white_noise(6, RATE as usize * 4, 0.5);
    let at_a = a.speak(&na);
    let at_b = b.speak(&nb);
    a.wait_spoken();
    b.wait_spoken();
    sleep_ms(500);
    stop_talking(&a);
    stop_talking(&b);

    let s = &net.stats;
    let ld = |x: &std::sync::atomic::AtomicU64| x.load(std::sync::atomic::Ordering::Relaxed);
    println!(
        "  relay: forwarded {}, reordered {}, duplicated {}",
        ld(&s.forwarded),
        ld(&s.reordered),
        ld(&s.duplicated)
    );
    println!(
        "  relay scheduling error up to {:.1} ms; card late periods alice {} bob {}",
        ld(&s.max_late_us) as f64 / 1000.0,
        ld(&a.late_periods),
        ld(&b.late_periods)
    );
    assert!(ld(&s.reordered) > 10, "the relay did not reorder");
    assert!(ld(&s.duplicated) > 5, "the relay did not duplicate");
    check_noise(&a, &b, 0, &na, at_a);
    check_noise(&b, &a, 0, &nb, at_b);
    report_card(&a);
    report_card(&b);
}

/// Drops the first payload-less packet bob sends once `armed` is set. Bob
/// sends nothing else while ringing, so it is his answer to the invite.
fn lose_next_signal_from_b(armed: Arc<AtomicBool>) -> Filter {
    let mut dropped = false;
    Box::new(move |a_to_b, d| {
        let lose = !a_to_b && !dropped && armed.load(Ordering::Relaxed) && is_bare_signal(d);
        dropped |= lose;
        !lose
    })
}

#[test]
fn call_connects_when_the_accept_is_lost() {
    let _g = serial();
    let mut a = Peer::new("alice", RATE, RATE);
    let mut b = Peer::new("bob", RATE, RATE);
    let armed = Arc::new(AtomicBool::new(false));
    let net = Relay::new(
        a.addr(),
        b.addr(),
        Impairment::NONE,
        lose_next_signal_from_b(Arc::clone(&armed)),
    );
    a.add_friend(&b, net.addr_for_a);
    b.add_friend(&a, net.addr_for_b);

    a.engine.start_call(net.addr_for_a).unwrap();
    b.wait_event("invite", |e| matches!(e, NetEvent::Invite { .. }));
    armed.store(true, Ordering::Relaxed); // lose the Accept
    b.engine.accept_call().unwrap();
    b.wait_event("call start", |e| matches!(e, NetEvent::CallStarted(_)));
    a.wait_event("call start despite the lost Accept", |e| {
        matches!(e, NetEvent::CallStarted(_))
    });
    assert_eq!(
        net.stats.dropped.load(std::sync::atomic::Ordering::Relaxed),
        1
    );

    sleep_ms(200);
    let noise = white_noise(9, RATE as usize, 0.5);
    let at = a.speak(&noise);
    a.wait_spoken();
    sleep_ms(400);
    check_noise(&a, &b, 0, &noise, at);
}

#[test]
fn declined_call_does_not_ring_again_when_the_decline_is_lost() {
    let _g = serial();
    let a = Peer::new("alice", RATE, RATE);
    let b = Peer::new("bob", RATE, RATE);
    let armed = Arc::new(AtomicBool::new(false));
    let net = Relay::new(
        a.addr(),
        b.addr(),
        Impairment::NONE,
        lose_next_signal_from_b(Arc::clone(&armed)),
    );
    let (mut a, mut b) = (a, b);
    a.add_friend(&b, net.addr_for_a);
    b.add_friend(&a, net.addr_for_b);

    a.engine.start_call(net.addr_for_a).unwrap();
    b.wait_event("invite", |e| matches!(e, NetEvent::Invite { .. }));
    armed.store(true, Ordering::Relaxed); // lose the Decline
    b.engine.hangup(); // decline
    a.wait_event("declined despite the lost Decline", |e| {
        matches!(
            e,
            NetEvent::CallEnded {
                reason: audio_turbo_core::EndReason::Declined,
                ..
            }
        )
    });
    assert_eq!(
        net.stats.dropped.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    sleep_ms(1500);
    while let Ok(ev) = b.events.try_recv() {
        assert!(
            !matches!(ev, NetEvent::Invite { .. }),
            "bob rang again after declining"
        );
    }
    assert_eq!(b.engine.call_state(), audio_turbo_core::CallState::Idle);
}
