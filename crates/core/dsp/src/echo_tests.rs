//! The echo canceller on synthetic rooms.

use super::*;
use crate::rms_db;
use crate::test_util::babble;

const LATENCY: usize = EchoCanceller::LATENCY;

/// Room + device path: 70 ms delay, -8 dB, plus two reflections.
fn echo_path(far: &[f32]) -> Vec<f32> {
    let taps = [(3360, 0.4), (3840, 0.15), (5760, -0.08)];
    (0..far.len())
        .map(|i| {
            taps.iter()
                .filter(|(d, _)| i >= *d)
                .map(|(d, g)| far[i - d] * g)
                .sum()
        })
        .collect()
}

fn run(near: &[f32], far: &[f32]) -> Vec<f32> {
    let mut aec = EchoCanceller::default();
    let mut out = near.to_vec();
    for (n, f) in out
        .as_chunks_mut::<B>()
        .0
        .iter_mut()
        .zip(far.as_chunks::<B>().0)
    {
        aec.process(n, f);
    }
    out
}

#[test]
fn cancels_far_end_echo() {
    let far = babble(-20.0, 600, 1).concat();
    let near = echo_path(&far);
    let out = run(&near, &far);
    let tail = 3 * 48_000..6 * 48_000;
    let before = rms_db(&near[tail.clone()]);
    let after = rms_db(&out[tail]);
    assert!(after < before - 30.0, "echo {before:.1} -> {after:.1} dBFS");
}

#[test]
fn keeps_near_end_speech_during_double_talk() {
    let far = babble(-20.0, 600, 1).concat();
    let talk = babble(-20.0, 600, 7).concat();
    let mut near = echo_path(&far);
    // The near end starts talking after the filter has converged.
    for (n, t) in near.iter_mut().zip(&talk).skip(3 * 48_000) {
        *n += t;
    }
    let out = run(&near, &far);
    let seg = 4 * 48_000..6 * 48_000;
    let talk_db = rms_db(&talk[seg.clone()]);
    let out_db = rms_db(&out[seg]);
    assert!(
        (out_db - talk_db).abs() < 3.0,
        "talk {talk_db:.1}, out {out_db:.1}"
    );
}

/// A voiced talker: harmonics of `f0` up to 4 kHz falling 6 dB per
/// octave, in 200 ms syllables with 100 ms pauses. Unlike white babble it
/// leaves gaps between harmonics and above 4 kHz, as real speech does.
fn voiced(level_db: f32, secs: usize, f0: f32) -> Vec<f32> {
    let rate = 48_000.0;
    let mut x: Vec<f32> = (0..secs * 48_000)
        .map(|i| {
            let t = i as f32 / rate;
            let on = (i / 4_800) % 3 != 2;
            let k_max = (4_000.0 / f0) as usize;
            let v: f32 = (1..=k_max)
                .map(|k| (std::f32::consts::TAU * f0 * k as f32 * t).sin() / k as f32)
                .sum();
            if on { v } else { 0.0 }
        })
        .collect();
    let gain = 10_f32.powf((level_db - rms_db(&x)) / 20.0);
    for s in &mut x {
        *s *= gain;
    }
    x
}

/// Loudspeaker distortion: no linear filter can model it, so a
/// residual is left that only the suppressor can remove.
fn distorted(far: &[f32]) -> Vec<f32> {
    far.iter().map(|&x| (2.0 * x).tanh() / 2.0).collect()
}

/// Residual echo the far end hears while both talk, relative to the echo
/// at the microphone. Run once with the near-end talk and once with it
/// inverted: half the sum of the outputs is what remains of the echo,
/// half the difference is the near-end talk that got through.
#[test]
fn suppresses_residual_echo_during_double_talk() {
    let far = babble(-12.0, 800, 1).concat();
    let talk = voiced(-20.0, 8, 140.0);
    let echo = echo_path(&distorted(&far));
    let with = |sign: f32| {
        let mut near = echo.clone();
        for (n, t) in near.iter_mut().zip(&talk).skip(4 * 48_000) {
            *n += sign * t;
        }
        run(&near, &far)
    };
    let (plus, minus) = (with(1.0), with(-1.0));
    let seg = 5 * 48_000..7 * 48_000;
    let (mut residual, mut kept) = (Vec::new(), Vec::new());
    for i in seg.clone() {
        let (p, m) = (plus[i + LATENCY], minus[i + LATENCY]);
        residual.push(0.5 * (p + m));
        kept.push(0.5 * (p - m));
    }
    let residual_db = rms_db(&residual) - rms_db(&echo[seg.clone()]);
    let kept_db = rms_db(&kept) - rms_db(&talk[seg]);
    eprintln!("residual echo {residual_db:+.1} dB, near talk kept {kept_db:+.1} dB");
    // Without the per-bin suppressor -19.6 dB; before the double-talk
    // detector tracked the residual, the near-end talk was cut as well.
    assert!(residual_db < -24.0, "residual echo {residual_db:+.1} dB");
    assert!(kept_db.abs() < 2.0, "near talk {kept_db:+.1} dB");
}

#[test]
fn passes_the_microphone_when_nothing_is_played() {
    let talk = babble(-20.0, 200, 7).concat();
    let far = vec![0.0; talk.len()];
    let out = run(&talk, &far);
    for (o, t) in out[LATENCY..].iter().zip(&talk) {
        assert!((o - t).abs() < 1e-4, "{o} vs {t}");
    }
}

/// A howl (a pure tone) through the echo path, then speech. Prints, per
/// second, the output relative to the microphone and the worst frame.
#[test]
fn probe_tone_then_speech() {
    let rate = 48_000.0;
    let tone: Vec<f32> = (0..3 * 48_000)
        .map(|i| 0.3 * (std::f32::consts::TAU * 1_200.0 * i as f32 / rate).sin())
        .collect();
    let mut far = tone;
    far.extend(babble(-12.0, 800, 1).concat());
    let near = echo_path(&far);
    let mut aec = EchoCanceller::default();
    let mut out = near.clone();
    let mut worst = [f32::MIN; 12];
    for (i, (n, f)) in out
        .as_chunks_mut::<B>()
        .0
        .iter_mut()
        .zip(far.as_chunks::<B>().0)
        .enumerate()
    {
        let before = rms_db(n);
        aec.process(n, f);
        if i % 50 == 0 && i >= 250 {
            let wn: f32 = aec.weights.iter().flatten().map(|w| w.norm_sqr()).sum();
            let fgn: f32 = aec.fg.iter().flatten().map(|w| w.norm_sqr()).sum();
            eprintln!(
                "DBG {:.1}s conv {} dt_hold {} ratio {:.4} fg_avg {:.2e} bg_avg {:.2e} near_avg {:.2e} err_avg {:.2e} |bg| {wn:.2e} |fg| {fgn:.2e}",
                i as f32 / 100.0,
                aec.converged,
                aec.double_talk_hold,
                aec.residual_ratio,
                aec.fg_avg,
                aec.bg_avg,
                aec.near_avg,
                aec.error_avg
            );
        }
        let sec = i / 100;
        if before > -60.0 {
            worst[sec] = worst[sec].max(rms_db(n) - before);
        }
    }
    for sec in 0..11 {
        let r = sec * 48_000..(sec + 1) * 48_000;
        eprintln!(
            "PROBE {sec:>2}s out-mic {:+.1} dB, worst frame {:+.1} dB",
            rms_db(&out[r.start + B..(r.end + B).min(out.len())]) - rms_db(&near[r.clone()]),
            worst[sec]
        );
    }
}
