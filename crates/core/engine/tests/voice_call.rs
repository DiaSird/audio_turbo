//! End-to-end voice call with recorded speech at realistic device rates.
//!
//! The talker's virtual microphone runs at a typical laptop rate and the
//! listener's speaker at a typical headset rate, so both resamplers are active.
//! The received audio is compared against an offline reference built with the
//! same DSP. Set `AUDIO_TURBO_TEST_WAV=<path>` to use your own recording.
//!
//! Run with `cargo test --test voice_call -- --nocapture` to see the
//! measurements.

// A failed setup step should abort the test with its message.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use audio_turbo_core::NetEvent;
use audio_turbo_core::dsp::{Resampler, WIRE_RATE};
use common::*;
use std::time::Duration;

/// Loads a WAV file as mono f32 (channels averaged, as the capture callback
/// does). Returns `(samples, rate)`.
fn load_wav(path: &std::path::Path) -> (Vec<f32>, u32) {
    let mut r = hound::WavReader::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let spec = r.spec();
    let ch = spec.channels as usize;
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap()).collect(),
        hound::SampleFormat::Int => {
            let scale = (1_u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.unwrap() as f32 / scale)
                .collect()
        }
    };
    let mono = interleaved
        .chunks_exact(ch)
        .map(|f| f.iter().sum::<f32>() / ch as f32)
        .collect();
    (mono, spec.sample_rate)
}

fn save_wav(path: &std::path::Path, samples: &[f32], rate: u32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for &s in samples {
        w.write_sample((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
            .unwrap();
    }
    w.finalize().unwrap();
}

/// Writes a 44.1 kHz stereo 16-bit WAV with speech-like content: voiced
/// syllables (glottal harmonics shaped by moving vowel formants), unvoiced
/// fricatives and pauses.
fn generate_speech_wav(path: &std::path::Path) {
    let rate = 44_100_u32;
    let secs = 5.0_f32;
    let n = (rate as f32 * secs) as usize;
    let mut rng = Rng::new(42);
    let vowels = [
        (700.0, 1200.0),
        (300.0, 2300.0),
        (500.0, 900.0),
        (400.0, 2000.0),
    ];
    let mut phase = 0.0_f32;
    let mut hp_prev = 0.0_f32;
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..n {
        let t = i as f32 / rate as f32;
        let syl = (t * 4.0) as usize; // 250 ms syllables
        let in_syl = (t * 4.0).fract();
        let env = (std::f32::consts::PI * in_syl).sin().powi(2);
        let sample = match syl % 5 {
            // Pause.
            4 => 0.0,
            // Fricative ("s"/"sh"): high-passed noise.
            3 => {
                let x = rng.unit().mul_add(2.0, -1.0);
                let y = x - hp_prev;
                hp_prev = x;
                0.15 * env * y
            }
            // Voiced: f0 glides 110-190 Hz, harmonics weighted by formants.
            v => {
                let f0 = 80.0_f32.mul_add((t * 0.7).sin().abs(), 110.0);
                phase = (phase + f0 / rate as f32).fract();
                let (f1, f2) = vowels[(v + syl / 5) % vowels.len()];
                let mut s = 0.0;
                for k in 1..=30 {
                    let f = f0 * k as f32;
                    let g = 0.6_f32.mul_add(
                        (-((f - f2) / 200.0).powi(2)).exp(),
                        (-((f - f1) / 150.0).powi(2)).exp(),
                    ) + 0.02;
                    s = g.mul_add((std::f32::consts::TAU * phase * k as f32).sin(), s);
                }
                0.12 * env * s
            }
        };
        let s = (sample.clamp(-0.95, 0.95) * i16::MAX as f32) as i16;
        w.write_sample(s).unwrap();
        w.write_sample(s).unwrap();
    }
    w.finalize().unwrap();
}

#[test]
fn wav_voice_call_at_device_rates() {
    let _g = serial();
    let out_dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("voice_chat");
    std::fs::create_dir_all(&out_dir).unwrap();
    let wav_path = match std::env::var_os("AUDIO_TURBO_TEST_WAV") {
        Some(p) => p.into(),
        None => {
            let p = out_dir.join("speech_like_44k1_stereo.wav");
            generate_speech_wav(&p);
            p
        }
    };
    let (mut voice, wav_rate) = load_wav(&wav_path);
    voice.truncate(wav_rate as usize * 10); // keep the test short
    // Stay below the limiter ceiling so the comparison is linear.
    let peak = voice.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    if peak > 0.8 {
        for s in voice.iter_mut() {
            *s *= 0.8 / peak;
        }
    }
    println!(
        "  input {} ({} Hz, {:.1} s)",
        wav_path.display(),
        wav_rate,
        voice.len() as f32 / wav_rate as f32
    );

    // The talker's mic runs at the file's rate, both speakers at 48 kHz.
    let spk_rate = 48_000;
    let mut a = Peer::new("alice", wav_rate, spk_rate);
    let mut b = Peer::new("bob", spk_rate, spk_rate);
    befriend(&mut a, &mut b);
    connect(&a, &b, b.addr());
    sleep_ms(200);
    let at = a.speak(&voice);
    a.wait_spoken();
    sleep_ms(500);
    stop_talking(&a);
    let heard = b.heard();
    save_wav(&out_dir.join("received_by_bob_48k.wav"), &heard, spk_rate);

    // Offline reference through the same DSP: the mic stream (silence, then
    // the voice) -> wire rate -> i16 wire format -> speaker rate.
    let mut mic_stream = vec![0.0_f32; at as usize];
    mic_stream.extend_from_slice(&voice);
    let mut wire = Vec::new();
    Resampler::new(wav_rate, WIRE_RATE).process(&mic_stream, &mut wire);
    for s in wire.iter_mut() {
        *s = wire_quantize(s.clamp(-1.0, 1.0));
    }
    let first_wire = wire.iter().position(|&s| s != 0.0).expect("silent wav");
    let mut reference = Vec::new();
    Resampler::new(WIRE_RATE, spk_rate).process(&wire[first_wire..], &mut reference);

    // Align: coarse by the first audible sample, then by cross-correlation.
    let first_heard = heard
        .iter()
        .position(|&s| s != 0.0)
        .expect("bob heard nothing");
    let probe = &reference[..reference.len().min(spk_rate as usize)];
    let (lag, corr) = best_lag(
        &heard,
        probe,
        first_heard.saturating_sub(48),
        first_heard + 48,
    );
    assert!(lag + reference.len() <= heard.len(), "recording too short");
    let got = &heard[lag..lag + reference.len()];
    let snr = snr_db(&reference, got);
    // `first_wire` counts from the start of the mic stream, like `lag` does
    // for the speaker.
    let latency_ms = (lag as f64 / spk_rate as f64 - first_wire as f64 / WIRE_RATE as f64) * 1000.0;
    println!(
        "  received {:.1} s, correlation {corr:.6}, SNR {snr:.1} dB, latency {latency_ms:.0} ms",
        reference.len() as f32 / spk_rate as f32
    );
    println!(
        "  wrote {}",
        out_dir.join("received_by_bob_48k.wav").display()
    );
    // A single dropped or repeated 10 ms frame destroys the alignment of
    // everything after it and pulls the SNR far below this bound.
    assert!(snr > 40.0, "SNR {snr:.1} dB: received voice does not match");
    assert!(latency_ms < 300.0, "latency {latency_ms:.0} ms");
    report_card(&a);
    report_card(&b);
    hang_up(&a, &b);
}

/// Smoke test on the real sound cards of this machine: two engines on the
/// default devices calling each other over loopback. Needs audio hardware,
/// so it is ignored by default:
/// `cargo test --test voice_chat -- --ignored --nocapture`
#[test]
#[ignore]
fn real_devices_call_over_loopback() {
    let _g = serial();
    let base = audio_turbo_core::Settings {
        listen_port: 0,
        beep_on_toggle: false,
        mute_toggle_key: None,
        ptt_key: None,
        ..Default::default()
    };
    let id = || audio_turbo_core::Identity::generate().unwrap();
    let (mut a, a_ev) = audio_turbo_core::Engine::start(&base, id()).unwrap();
    let (mut b, b_ev) = audio_turbo_core::Engine::start(&base, id()).unwrap();
    let pa = std::net::SocketAddr::from(([127, 0, 0, 1], a.local_port().unwrap()));
    let pb = std::net::SocketAddr::from(([127, 0, 0, 1], b.local_port().unwrap()));
    let mut sa = base.clone();
    sa.friends.push(audio_turbo_core::Friend {
        name: "b".into(),
        addr: pb.to_string(),
        public_key: b.public_key().to_code(),
    });
    let mut sb = base;
    sb.friends.push(audio_turbo_core::Friend {
        name: "a".into(),
        addr: pa.to_string(),
        public_key: a.public_key().to_code(),
    });
    a.apply(&sa);
    b.apply(&sb);
    sleep_ms(1000); // let the streams open
    a.start_call(pb).unwrap();
    let t = Duration::from_secs(3);
    while !matches!(b_ev.recv_timeout(t).unwrap(), NetEvent::Invite { .. }) {}
    b.accept_call().unwrap();
    while !matches!(a_ev.recv_timeout(t).unwrap(), NetEvent::CallStarted(_)) {}
    sleep_ms(3000);
    for (n, e) in [("a", &a), ("b", &b)] {
        let d = e.devices();
        println!(
            "  {n}: in {:?} out {:?} error {:?} packets {:?} mic {:.1} dB remote {:.1} dB",
            d.active_input,
            d.active_output,
            d.last_error,
            e.voice_packets(),
            e.mic_level_db(),
            e.remote_level_db()
        );
        assert!(d.last_error.is_none(), "{n}: {:?}", d.last_error);
    }
    let (a_sent, _) = a.voice_packets();
    let (_, b_recv) = b.voice_packets();
    assert!(a_sent > 100, "a sent {a_sent} packets in 3 s");
    assert!(b_recv + 5 >= a_sent, "b received {b_recv} of {a_sent}");
    a.hangup();
}
