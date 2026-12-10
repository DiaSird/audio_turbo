//! Echo and howling over a real call: the listener's speaker leaks into its
//! own microphone (a laptop without a headset), as the virtual sound card's
//! echo path simulates.
//!
//! Run with `cargo test --test voice_echo -- --nocapture` to see the levels.

// A failed setup step should abort the test with its message.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use audio_turbo_core::dsp::{WIRE_RATE, rms_db};
use common::*;

const RATE: usize = WIRE_RATE as usize;

/// Level (dBFS) of what `p` heard between `from` and `to` seconds after `at`.
fn heard_db(p: &Peer, at: u64, from: f32, to: f32) -> f32 {
    let heard = p.heard();
    let a = at as usize + (from * RATE as f32) as usize;
    let b = (at as usize + (to * RATE as f32) as usize).min(heard.len());
    rms_db(&heard[a..b])
}

/// Alice talks to Bob, whose speaker leaks into his microphone (80 ms,
/// -6 dB). Returns how loud Alice hears her own voice coming back.
fn own_voice_returned(echo_cancel: bool) -> f32 {
    let (a, b) = call(
        |_| {},
        |s| {
            s.auto_volume = true;
            s.voice_enhance = true;
            s.echo_cancel = echo_cancel;
        },
    );
    b.set_echo(80, -6.0);
    let at = a.speak(&babble(3, WIRE_RATE, 6.0, -20.0));
    a.wait_spoken();
    sleep_ms(400);
    // Skip the first 2 s, in which the canceller learns the echo path.
    heard_db(&a, at, 2.0, 6.0)
}

#[test]
fn the_other_side_does_not_hear_its_own_voice_back() {
    let _g = serial();
    let off = own_voice_returned(false);
    let on = own_voice_returned(true);
    println!("  own voice returned: {off:.1} dBFS without, {on:.1} dBFS with echo cancellation");
    assert!(
        off > -35.0,
        "the echo path did not produce an echo ({off:.1})"
    );
    assert!(
        on < off - 25.0,
        "echo only reduced from {off:.1} to {on:.1} dBFS"
    );
}

/// Both sides on loud speakers with automatic volume: a short burst must die
/// away instead of circling between the two PCs and building up.
fn level_after_burst(echo_cancel: bool) -> (f32, f32) {
    let setup = |s: &mut audio_turbo_core::Settings| {
        s.auto_volume = true;
        s.voice_enhance = true;
        s.output_gain = 2.0;
        s.echo_cancel = echo_cancel;
    };
    let (a, b) = call(setup, setup);
    a.set_echo(60, -3.0);
    b.set_echo(90, -3.0);
    let at = a.speak(&babble(5, WIRE_RATE, 1.0, -20.0));
    a.wait_spoken();
    sleep_ms(6000);
    (heard_db(&a, at, 4.0, 6.5), heard_db(&b, at, 4.0, 6.5))
}

#[test]
fn speakers_on_both_sides_do_not_howl() {
    let _g = serial();
    let (a_off, b_off) = level_after_burst(false);
    let (a_on, b_on) = level_after_burst(true);
    println!(
        "  3-5.5 s after a 1 s burst: without {a_off:.1} / {b_off:.1} dBFS, \
         with echo cancellation {a_on:.1} / {b_on:.1} dBFS"
    );
    assert!(
        a_off.max(b_off) > -40.0,
        "the loop did not ring without cancellation"
    );
    assert!(
        a_on.max(b_on) < -55.0,
        "still ringing: {a_on:.1} / {b_on:.1} dBFS"
    );
}

/// Alice talks for 8 s; after 4 s Bob talks over her for 3 s while his
/// speaker leaks Alice's voice into his microphone. Returns how much of
/// Bob's voice reached Alice, and the level of everything else she heard
/// meanwhile (her own voice coming back), relative to her voice, in dB.
fn double_talk(echo_cancel: bool) -> (f64, f32) {
    // Processing off, so levels are comparable.
    let (a, b) = call(|_| {}, |s| s.echo_cancel = echo_cancel);
    b.set_echo(80, -6.0);
    let alice = babble(3, WIRE_RATE, 8.0, -20.0);
    let bob = babble(9, WIRE_RATE, 3.0, -20.0);
    let at = a.speak(&alice);
    let t0 = std::time::Instant::now();
    // Bob starts once his canceller has learned the echo path.
    sleep_ms(4000);
    let offset = (t0.elapsed().as_secs_f32() * RATE as f32) as usize;
    b.speak(&bob);
    a.wait_spoken();
    b.wait_spoken();
    sleep_ms(400);

    // Find Bob's voice in what Alice heard (over her own echo) and measure
    // how much of it arrived: the projection of the recording onto it.
    let heard = a.heard();
    let start = at as usize + offset;
    let probe = &bob[RATE / 2..RATE * 3 / 4];
    let (lag, _) = best_lag(&heard, probe, start + RATE / 2, start + RATE * 9 / 10);
    let begin = lag - RATE / 2;
    let got = &heard[begin..begin + bob.len()];
    let dot: f64 = got
        .iter()
        .zip(&bob)
        .map(|(&g, &x)| f64::from(g) * f64::from(x))
        .sum();
    let energy: f64 = bob.iter().map(|&x| f64::from(x).powi(2)).sum();
    let bob_db = 20.0 * (dot / energy).log10();

    // Alice's voice comes back with a fixed delay. Find it in the first
    // second, before Bob's canceller has learned the echo path.
    let probe = &alice[RATE / 5..RATE * 9 / 20];
    let (back_lag, _) = best_lag(&heard, probe, at as usize, at as usize + RATE);
    let delay = back_lag - at as usize - RATE / 5;
    // Then measure how much of her voice comes back while Bob talks: what
    // the far end hears of itself during double talk.
    let seg = offset + RATE / 2..offset + bob.len() - RATE / 2;
    let (mut dot, mut energy) = (0.0_f64, 0.0_f64);
    for i in seg {
        let x = f64::from(alice[i]);
        dot = f64::from(heard[at as usize + i + delay]).mul_add(x, dot);
        energy = x.mul_add(x, energy);
    }
    let back_db = (20.0 * (dot / energy).abs().max(1e-6).log10()) as f32;
    (bob_db, back_db)
}

#[test]
fn both_can_talk_at_once() {
    let _g = serial();
    let (_, back_off) = double_talk(false);
    let (gain_db, back_db) = double_talk(true);
    println!(
        "  during double talk: Bob's voice reached Alice at {gain_db:+.1} dB; \
         her own voice came back at {back_off:+.1} dB without, {back_db:+.1} dB with echo cancellation"
    );
    assert!(
        gain_db.abs() < 3.0,
        "Bob's voice changed by {gain_db:+.1} dB"
    );
    assert!(
        back_db < back_off - 20.0,
        "own voice came back at {back_db:+.1} dB (without: {back_off:+.1} dB)"
    );
}
