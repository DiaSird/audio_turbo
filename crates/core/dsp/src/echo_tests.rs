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

/// Speech-like talker: voiced syllables of 120-280 ms whose pitch starts
/// anywhere within +-25 % of `f0` and glides, harmonics up to 4 kHz with a
/// formant-like hump, a little breath noise, and short pauses.
fn speech(level_db: f32, secs: usize, f0: f32, seed: u32) -> Vec<f32> {
    let mut s = seed.max(1);
    let mut rnd = move || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        s as f32 / u32::MAX as f32
    };
    let n = secs * 48_000;
    let mut x = Vec::with_capacity(n);
    let mut phase = 0.0_f32;
    while x.len() < n {
        let len = (rnd().mul_add(160.0, 120.0) * 48.0) as usize;
        let start = f0 * rnd().mul_add(0.5, 0.75);
        let end = start * rnd().mul_add(0.4, 0.8);
        let formant = rnd().mul_add(1_500.0, 500.0);
        for i in 0..len {
            let t = i as f32 / len as f32;
            let f = (end - start).mul_add(t, start);
            phase = (phase + f / 48_000.0).fract();
            let env = (std::f32::consts::PI * t).sin();
            let k_max = (4_000.0 / f) as usize;
            let v: f32 = (1..=k_max)
                .map(|k| {
                    let fk = f * k as f32;
                    let hump = 2.0_f32.mul_add((-((fk - formant) / 400.0).powi(2)).exp(), 1.0);
                    (std::f32::consts::TAU * phase * k as f32).sin() * hump / k as f32
                })
                .sum();
            x.push(env * rnd().mul_add(0.1, v - 0.05));
        }
        let pause = (rnd().mul_add(100.0, 30.0) * 48.0) as usize;
        x.extend(std::iter::repeat_n(0.0, pause));
    }
    x.truncate(n);
    let gain = 10_f32.powf((level_db - rms_db(&x)) / 20.0);
    for v in &mut x {
        *v *= gain;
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
    // -24.4 dB before the step control kept the filter from learning the
    // talk it missed.
    assert!(residual_db < -28.0, "residual echo {residual_db:+.1} dB");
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
    for (sec, worst) in worst.iter().enumerate().take(11) {
        let r = sec * 48_000..(sec + 1) * 48_000;
        eprintln!(
            "PROBE {sec:>2}s out-mic {:+.1} dB, worst frame {worst:+.1} dB",
            rms_db(&out[r.start + B..(r.end + B).min(out.len())]) - rms_db(&near[r])
        );
    }
}

/// A laptop-like room: loudspeaker distortion (optional), a direct path
/// after 60 ms and a reverberant tail decaying 60 dB in 300 ms, plus a
/// microphone noise floor. Returns the echo at the microphone.
fn room(far: &[f32], drive: f32) -> Vec<f32> {
    let mut seed = 12345_u32;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed as f32 / u32::MAX as f32).mul_add(2.0, -1.0)
    };
    let mut taps = vec![(2880_usize, 0.35_f32)];
    for k in 0..800 {
        let d = 3000 + k * 18;
        let g = 0.03 * 10_f32.powf(-3.0 * (d - 3000) as f32 / 14_400.0) * rnd();
        taps.push((d, g));
    }
    let x: Vec<f32> = far
        .iter()
        .map(|&x| {
            if drive > 0.0 {
                (drive * x).tanh() / drive
            } else {
                x
            }
        })
        .collect();
    let mut y: Vec<f32> = (0..x.len()).map(|_| rnd() * 3e-4).collect();
    for &(d, g) in &taps {
        for i in d..x.len() {
            y[i] = x[i - d].mul_add(g, y[i]);
        }
    }
    y
}

/// Speech at the far end, and after 10 s near-end talk over it, the case
/// in which the far end used to hear its own voice back almost unchanged:
/// a speech-like far end kept the filter from ever converging. Measured as
/// in [`suppresses_residual_echo_during_double_talk`]: the residual echo
/// relative to the echo at the microphone, how loud the near talk came
/// through, and how much of it was distorted (relative to the talk).
#[test]
fn cancels_speech_echo_during_double_talk() {
    let cases = [
        // (name, distortion, near talk, max residual, max distortion)
        ("linear", 0.0, speech(-20.0, 15, 190.0, 5), -17.0, -12.0),
        ("distorted", 2.0, speech(-20.0, 15, 190.0, 5), -12.0, -10.0),
        (
            "noisy talk",
            2.0,
            babble(-20.0, 1500, 7).concat(),
            -20.0,
            -11.0,
        ),
    ];
    let far = speech(-12.0, 15, 110.0, 3);
    for (name, drive, talk, max_residual, max_distortion) in cases {
        let echo = room(&far, drive);
        let with = |sign: f32| {
            let mut near = echo.clone();
            for (n, t) in near.iter_mut().zip(&talk).skip(10 * 48_000) {
                *n += sign * t;
            }
            run(&near, &far)
        };
        let (plus, minus) = (with(1.0), with(-1.0));
        let seg = 11 * 48_000..14 * 48_000;
        let (mut residual, mut kept, mut diff) = (Vec::new(), Vec::new(), Vec::new());
        for i in seg.clone() {
            let (p, m) = (plus[i + LATENCY], minus[i + LATENCY]);
            residual.push(0.5 * (p + m));
            kept.push(0.5 * (p - m));
            diff.push(0.5_f32.mul_add(p - m, -talk[i]));
        }
        let talk_db = rms_db(&talk[seg.clone()]);
        let residual_db = rms_db(&residual) - rms_db(&echo[seg]);
        let kept_db = rms_db(&kept) - talk_db;
        let distortion_db = rms_db(&diff) - talk_db;
        eprintln!(
            "{name}: residual echo {residual_db:+.1} dB, near talk {kept_db:+.1} dB, \
             near distortion {distortion_db:+.1} dB"
        );
        // Before the fix: -2 to -4 dB residual with speech at the far end.
        assert!(
            residual_db < max_residual,
            "{name}: residual echo {residual_db:+.1} dB"
        );
        assert!(kept_db.abs() < 2.0, "{name}: near talk {kept_db:+.1} dB");
        assert!(
            distortion_db < max_distortion,
            "{name}: near distortion {distortion_db:+.1} dB"
        );
    }
}

/// The echo path changes after the filter has converged (the laptop was
/// moved, the volume raised): the new echo must be learnt within seconds,
/// not taken for near-end talk. Prints the echo left per second.
#[test]
fn relearns_a_changed_echo_path() {
    let far = speech(-12.0, 20, 110.0, 3);
    let before = room(&far, 0.0);
    // +6 dB and 5 ms later from 10 s on.
    let mut near = before.clone();
    for i in 10 * 48_000..near.len() {
        near[i] = 2.0 * before[i - 240];
    }
    let out = run(&near, &far);
    let per_sec: Vec<f32> = (9..20)
        .map(|s| {
            let r = s * 48_000..(s + 1) * 48_000;
            rms_db(&out[r.start + LATENCY..r.end + LATENCY - B]) - rms_db(&near[r])
        })
        .collect();
    eprintln!("echo left per second from 9 s: {per_sec:.1?}");
    // Before the fixes the filter never got below -9 dB here.
    assert!(per_sec[0] < -30.0, "not converged before the change");
    assert!(per_sec[5] < -12.0, "after 4 s: {:+.1} dB", per_sec[5]);
    let late = per_sec[8..].iter().fold(f32::MIN, |m, &v| m.max(v));
    assert!(late < -22.0, "after 7 s: {late:+.1} dB");
}
