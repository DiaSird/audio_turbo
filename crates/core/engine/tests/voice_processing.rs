//! End-to-end tests of the voice processing over a real call (loopback UDP,
//! virtual sound cards clocked in real time): automatic volume, 500 % volume
//! with the limiter, and microphone clean-up.
//!
//! Run with `cargo test --test voice_processing -- --nocapture` to see the
//! measured levels.

// A failed setup step should abort the test with its message.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use audio_turbo_core::dsp::{Agc, Limiter, WIRE_RATE};
use audio_turbo_core::{Threshold, TransmitMode};
use common::*;

const RATE: u32 = WIRE_RATE;

#[test]
fn auto_volume_keeps_a_distant_talker_audible() {
    let _g = serial();
    // The sender's AGC does the work; the listener's is off. The threshold
    // (-45 dBFS) is above the distant voice (-50 dBFS): it must still pass,
    // because the gate looks at the level after automatic volume.
    let (a, b) = call(
        |s| {
            s.auto_volume = true;
            s.threshold = Threshold::Medium;
        },
        |_| {},
    );
    let far = babble(1, RATE, 3.0, -50.0);
    let near = babble(2, RATE, 3.0, -12.0);
    let at_far = a.speak(&far);
    let at_near = a.speak(&near);
    a.wait_spoken();
    sleep_ms(500);
    let far_db = heard_level(&b, at_far, 3.0, 1.5);
    let near_db = heard_level(&b, at_near, 3.0, 1.5);
    println!("  far talker  -50 dBFS -> {far_db:.1} dBFS at the listener");
    println!("  near talker -12 dBFS -> {near_db:.1} dBFS at the listener");
    assert!((far_db - Agc::TARGET_DB).abs() < 3.0, "far {far_db:.1}");
    assert!((near_db - Agc::TARGET_DB).abs() < 3.0, "near {near_db:.1}");
    assert!((far_db - near_db).abs() < 3.0);
}

#[test]
fn auto_volume_on_the_listener_side_lifts_a_quiet_caller() {
    let _g = serial();
    let (a, b) = call(|_| {}, |s| s.auto_volume = true);
    let quiet = babble(3, RATE, 4.0, -45.0);
    let at = a.speak(&quiet);
    a.wait_spoken();
    sleep_ms(500);
    let db = heard_level(&b, at, 4.0, 2.0);
    println!("  quiet caller -45 dBFS -> {db:.1} dBFS at the listener");
    assert!((db - Agc::TARGET_DB).abs() < 3.0, "{db:.1}");
}

#[test]
fn output_volume_goes_to_500_percent() {
    let _g = serial();
    let (a, b) = call(|_| {}, |s| s.output_gain = 5.0);
    // -26 dBFS RMS: five times louder still peaks below the limiter.
    let voice = babble(4, RATE, 2.0, -26.0);
    let at = a.speak(&voice);
    a.wait_spoken();
    sleep_ms(500);
    let db = heard_level(&b, at, 2.0, 0.2);
    let gain_db = db - active_level_db(&voice, RATE);
    println!("  output volume 500 %: +{gain_db:.2} dB");
    assert!(
        20.0_f32.mul_add(-5_f32.log10(), gain_db).abs() < 0.3,
        "{gain_db:.2} dB"
    );
}

#[test]
fn input_volume_500_percent_is_limited_not_clipped() {
    let _g = serial();
    let (a, b) = call(|s| s.input_gain = 5.0, |_| {});
    // Peaks at 0.5: 500 % would be 2.5, far beyond full scale.
    let voice = white_noise(5, RATE as usize * 2, 0.5);
    let at = a.speak(&voice);
    a.wait_spoken();
    sleep_ms(500);
    let heard = b.heard();
    let seg = &heard[at as usize..];
    let peak = seg.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    let db = heard_level(&b, at, 2.0, 0.2);
    let at_full = seg.iter().filter(|s| s.abs() >= 0.999).count();
    println!("  input volume 500 %: peak {peak:.3}, level {db:.1} dBFS");
    assert!(peak <= Limiter::CEILING + 1e-3, "peak {peak}");
    assert_eq!(at_full, 0, "samples hard-clipped at full scale");
    assert!(db > -8.0, "limited too much: {db:.1} dBFS");
}

#[test]
fn voice_enhancement_removes_rumble_and_hiss_in_a_call() {
    let _g = serial();
    let (a, b) = call(|s| s.voice_enhance = true, |_| {});
    // 40 Hz rumble plus steady hiss and no voice: what a cheap earphone
    // microphone picks up from cable rubbing and the room.
    let mut r = Rng::new(6);
    let noise: Vec<f32> = (0..RATE as usize * 3)
        .map(|i| {
            r.unit().mul_add(2.0, -1.0).mul_add(
                0.01,
                0.1 * (std::f32::consts::TAU * 40.0 * i as f32 / RATE as f32).sin(),
            )
        })
        .collect();
    let at = a.speak(&noise);
    a.wait_spoken();
    sleep_ms(500);
    let heard = b.heard();
    let from = at as usize + RATE as usize; // after the suppressor adapted
    let to = at as usize + RATE as usize * 3;
    let before = audio_turbo_core::dsp::rms_db(&noise[RATE as usize..]);
    let after = audio_turbo_core::dsp::rms_db(&heard[from..to]);
    println!("  rumble + hiss: {before:.1} dBFS sent -> {after:.1} dBFS heard");
    assert!(after < before - 20.0, "{before:.1} -> {after:.1}");
}

#[test]
fn speech_ends_cleanly_with_a_threshold() {
    let _g = serial();
    // The user's setup that produced a muffled buzz after every sentence:
    // a threshold with no hold time. The gate closes while the voice is
    // still fading out; the listener must hear that end, then silence, not
    // a repetition of the last 10 ms.
    let (a, b) = call(
        |s| {
            s.threshold = Threshold::Medium;
            s.gate_hold_ms = 0;
        },
        |_| {},
    );
    let rate = RATE as usize;
    let mut words = Vec::new();
    for seed in 0..5 {
        words.extend(babble(seed, RATE, 0.2, -20.0)); // the word
        words.extend(babble(seed + 50, RATE, 0.15, -52.0)); // fading end, below threshold
        words.extend(vec![0.0; rate * 35 / 100]); // pause
    }
    let at = a.speak(&words);
    a.wait_spoken();
    sleep_ms(500);
    let heard = b.heard();
    let tail = &heard[at as usize..];
    let audible = tail
        .chunks_exact(rate / 100)
        .filter(|blk| audio_turbo_core::dsp::rms_db(blk) > -65.0)
        .count();
    // Per word: 20 blocks of word, at most 10 blocks of fading end within
    // the 100 ms minimum hold, and the one faded-out closing frame.
    println!("  audible 10 ms blocks heard: {audible} (5 words)");
    assert!(
        audible <= 5 * 32,
        "{audible} audible blocks: something was added"
    );
    assert!(
        audible >= 5 * 20,
        "{audible} audible blocks: words were cut"
    );
}

/// The mute button works in every transmission mode, not only with an open mic.
#[test]
fn mute_silences_push_to_mute_mode() {
    let (a, b) = call(|s| s.mode = TransmitMode::PushToMute, |_| {});
    let noise = white_noise(7, WIRE_RATE as usize, 0.5);
    let peak_heard = || {
        let from = b.heard().len();
        a.speak(&noise);
        a.wait_spoken();
        sleep_ms(300);
        b.heard()[from..]
            .iter()
            .fold(0.0_f32, |m, x| m.max(x.abs()))
    };
    assert!(peak_heard() > 0.1, "no key held: the microphone is open");
    a.engine.set_muted(true);
    sleep_ms(300);
    assert!(peak_heard() < 1e-3, "muted: nothing is transmitted");
}
