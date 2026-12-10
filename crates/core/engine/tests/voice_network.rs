//! Choppy networks: packet loss and delay variation larger than the
//! configured jitter buffer. The voice must stay continuous: lost frames are
//! concealed and the buffer grows until late frames stop.
//!
//! Run with `cargo test --test voice_network -- --nocapture` to see the
//! counts.

// A failed setup step should abort the test with its message.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use audio_turbo_core::dsp::WIRE_RATE;
use common::*;
use std::time::Duration;

const RATE: usize = WIRE_RATE as usize;
const BLOCK: usize = RATE / 100;

/// 10 ms blocks of `x` that are (almost) silent.
fn silent_blocks(x: &[f32]) -> usize {
    x.as_chunks::<BLOCK>()
        .0
        .iter()
        .filter(|b| b.iter().all(|s| s.abs() < 1e-3))
        .count()
}

/// Alice talks continuously for `secs` through a relay that drops `loss` of
/// the voice packets and delays each by 10 ms + up to `jitter_ms`. Returns
/// the silent 10 ms blocks Bob heard after the first two seconds.
fn gaps_heard(loss: f32, jitter_ms: u64, secs: usize) -> usize {
    let mut a = Peer::new("alice", WIRE_RATE, WIRE_RATE);
    let mut b = Peer::new("bob", WIRE_RATE, WIRE_RATE);
    let mut rng = Rng::new(42);
    let net = Relay::new(
        a.addr(),
        b.addr(),
        Impairment {
            base_delay: Duration::from_millis(10),
            jitter: Duration::from_millis(jitter_ms),
            duplicate: 0.0,
        },
        Box::new(move |_, d| !is_voice(d) || rng.unit() >= loss),
    );
    a.add_friend(&b, net.addr_for_a);
    b.add_friend(&a, net.addr_for_b);
    connect(&a, &b, net.addr_for_a);
    sleep_ms(200);

    // A steady tone: any gap in it is a dropout.
    let tone: Vec<f32> = (0..RATE * secs)
        .map(|i| 0.3 * (std::f32::consts::TAU * 330.0 * i as f32 / RATE as f32).sin())
        .collect();
    let at = a.speak(&tone);
    a.wait_spoken();
    sleep_ms(600);
    let heard = b.heard();
    // From 2 s in (adaptation) to 0.5 s before the end.
    let from = at as usize + 2 * RATE;
    let to = (at as usize + secs * RATE).min(heard.len());
    let gaps = silent_blocks(&heard[from..to]);
    println!(
        "  loss {:.0} %, jitter {jitter_ms} ms: {gaps} silent 10 ms blocks in {:.1} s",
        loss * 100.0,
        (to - from) as f32 / RATE as f32
    );
    gaps
}

#[test]
fn voice_stays_continuous_on_a_lossy_network() {
    let _g = serial();
    // 3 % loss, delay variation within the 60 ms buffer: every loss is
    // concealed, nothing falls silent.
    assert_eq!(gaps_heard(0.03, 30, 8), 0);
}

#[test]
fn buffer_grows_when_the_delay_varies_more_than_configured() {
    let _g = serial();
    // Up to 120 ms of delay variation with a 60 ms buffer: after the buffer
    // has grown, the voice stays continuous.
    let gaps = gaps_heard(0.0, 120, 10);
    assert!(gaps <= 3, "{gaps} silent blocks");
}
