//! Acoustic echo cancellation: removes the far-end voice that leaks from the
//! speakers back into the microphone, which otherwise comes back to the
//! talker as an echo and, with both sides on speakers, builds up into howling.

use crate::{FRAME_SAMPLES, apply_ramp};
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

/// Block length: one wire frame.
const B: usize = FRAME_SAMPLES;
/// FFT length (overlap-save with 50 % overlap).
const N: usize = 2 * B;
/// Frequency bins of a real FFT of length `N`.
const BINS: usize = N / 2 + 1;
/// Filter partitions; the filter covers `PARTITIONS * 10 ms` of echo path
/// (device buffers on both sides plus the room's reverberation).
const PARTITIONS: usize = 32;
/// Normalized adaptation step.
const STEP: f32 = 0.5;
/// Far-end frames quieter than this (mean square, about -50 dBFS) are
/// treated as silence: nothing to cancel, nothing to learn from.
const FAR_ACTIVE_POWER: f32 = 1e-5;
/// Once the filter has converged, near-end talk is assumed while the
/// microphone peak exceeds this fraction of the recent far-end peak (Geigel
/// detector) and the echo estimate does not explain the microphone.
const GEIGEL: f32 = 0.5;
/// Frames the double-talk decision is held after the last detection.
const DOUBLE_TALK_HOLD: u32 = 10;
/// After this many frames of uninterrupted "near-end talk" before the
/// filter has converged, the talk is assumed to be a loud echo (3 s).
const LOUD_ECHO_FRAMES: u32 = 300;
/// Attenuation applied to the microphone while only the far end talks
/// (about -20 dB), on top of the linear cancellation.
const SUPPRESS_GAIN: f32 = 0.1;

/// What the canceller saw in the last frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EchoActivity {
    /// The far end was talking and the near end was not: whatever the
    /// microphone holds is (residual) echo, so level control must not
    /// react to it.
    pub far_only: bool,
}

/// Partitioned-block frequency-domain adaptive filter (overlap-save NLMS)
/// followed by a residual echo suppressor.
pub struct EchoCanceller {
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    time: Vec<f32>,
    spec: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// Previous far-end block (first half of the overlap-save window).
    far_prev: Vec<f32>,
    /// Spectra of the last `PARTITIONS` far-end windows; `head` is newest.
    far_spec: Vec<Vec<Complex<f32>>>,
    head: usize,
    /// Filter partitions in the frequency domain.
    weights: Vec<Vec<Complex<f32>>>,
    /// Partition whose time-domain constraint is applied next.
    constrain_next: usize,
    /// Peak of each recent far-end block, for double-talk detection.
    far_peaks: [f32; PARTITIONS],
    /// Mean square of each recent far-end block.
    far_powers: [f32; PARTITIONS],
    double_talk_hold: u32,
    /// Consecutive frames detected as near-end talk.
    loud_frames: u32,
    /// The filter has cancelled at least 6 dB once.
    converged: bool,
    /// Smoothed microphone and error power, for the divergence guard.
    near_avg: f32,
    error_avg: f32,
    /// Residual echo suppressor gain at the end of the last frame.
    gain: f32,
}

impl Default for EchoCanceller {
    fn default() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let zero = Complex::new(0.0, 0.0);
        Self {
            fwd: planner.plan_fft_forward(N),
            inv: planner.plan_fft_inverse(N),
            time: vec![0.0; N],
            spec: vec![zero; BINS],
            scratch: vec![zero; BINS],
            far_prev: vec![0.0; B],
            far_spec: vec![vec![zero; BINS]; PARTITIONS],
            head: 0,
            weights: vec![vec![zero; BINS]; PARTITIONS],
            constrain_next: 0,
            far_peaks: [0.0; PARTITIONS],
            far_powers: [0.0; PARTITIONS],
            double_talk_hold: 0,
            loud_frames: 0,
            converged: false,
            near_avg: 0.0,
            error_avg: 0.0,
            gain: 1.0,
        }
    }
}

impl EchoCanceller {
    /// Removes the echo of `far` (what was sent to the speaker) from `near`
    /// (one microphone frame of [`FRAME_SAMPLES`] samples), in place.
    pub fn process(&mut self, near: &mut [f32], far: &[f32]) -> EchoActivity {
        debug_assert_eq!(near.len(), B);
        debug_assert_eq!(far.len(), B);
        self.push_far(far);
        // Echo of anything played within the filter span may still arrive.
        let far_active = self.far_powers.iter().any(|&p| p > FAR_ACTIVE_POWER);

        // Echo estimate: sum over partitions of W_p * X_(head - p).
        let mut echo = [0.0_f32; B];
        self.estimate_echo(&mut echo);
        let near_power = mean_square(near);
        let mut error = [0.0_f32; B];
        for ((e, &n), &y) in error.iter_mut().zip(near.iter()).zip(&echo) {
            *e = n - y;
        }
        let error_power = mean_square(&error);

        let double_talk = self.detect_double_talk(near, near_power, error_power);
        if far_active && !double_talk {
            // Short-term the error may exceed the microphone (in pauses the
            // filter still rings); only a sustained excess means divergence.
            self.near_avg = (near_power - self.near_avg).mul_add(0.05, self.near_avg);
            self.error_avg = (error_power - self.error_avg).mul_add(0.05, self.error_avg);
            if self.error_avg > 2.0_f32.mul_add(self.near_avg, 1e-9) {
                // Diverged (made things worse): start over.
                self.reset_weights();
                error.copy_from_slice(near);
            } else {
                self.adapt(&error);
                if error_power < 0.25 * near_power {
                    self.converged = true;
                }
            }
        }

        // Residual echo suppression: while only the far end talks, the
        // microphone holds nothing the other side should hear.
        // Only when the filter has learned an echo path and its estimate
        // explains most of the microphone. With a headset there is no echo,
        // the filter never converges, and the microphone is never touched.
        let echo_dominant = self.converged && error_power < 0.5 * near_power;
        let far_only = far_active && !double_talk;
        let target = if far_only && echo_dominant {
            SUPPRESS_GAIN
        } else {
            1.0
        };
        // Close within one frame, reopen over about three.
        let gain = if target < self.gain {
            target
        } else {
            (target - self.gain).mul_add(0.35, self.gain)
        };
        near.copy_from_slice(&error);
        apply_ramp(near, self.gain, gain);
        self.gain = gain;
        EchoActivity { far_only }
    }

    /// Adds the newest far-end block to the partition history.
    fn push_far(&mut self, far: &[f32]) {
        self.time[..B].copy_from_slice(&self.far_prev);
        self.time[B..].copy_from_slice(far);
        self.far_prev.copy_from_slice(far);
        self.head = (self.head + 1) % PARTITIONS;
        // Errors only occur for wrongly sized buffers, which are fixed here.
        let _ = self.fwd.process_with_scratch(
            &mut self.time,
            &mut self.far_spec[self.head],
            &mut self.scratch,
        );
        self.far_peaks[self.head] = peak(far);
        self.far_powers[self.head] = mean_square(far);
    }

    fn partition(&self, p: usize) -> &[Complex<f32>] {
        &self.far_spec[(self.head + PARTITIONS - p) % PARTITIONS]
    }

    fn estimate_echo(&mut self, echo: &mut [f32]) {
        let mut acc = std::mem::take(&mut self.spec);
        acc.fill(Complex::new(0.0, 0.0));
        for p in 0..PARTITIONS {
            for ((a, &w), &x) in acc.iter_mut().zip(&self.weights[p]).zip(self.partition(p)) {
                *a += w * x;
            }
        }
        self.inverse(&mut acc);
        self.spec = acc;
        for (e, &t) in echo.iter_mut().zip(&self.time[B..]) {
            *e = t / N as f32;
        }
    }

    /// One NLMS step for every partition, normalized per bin by the far-end
    /// power over the whole filter length.
    fn adapt(&mut self, error: &[f32]) {
        self.time[..B].fill(0.0);
        self.time[B..].copy_from_slice(error);
        let mut err = std::mem::take(&mut self.spec);
        let _ = self
            .fwd
            .process_with_scratch(&mut self.time, &mut err, &mut self.scratch);

        let mut norm = [0.0_f32; BINS];
        for p in 0..PARTITIONS {
            for (n, x) in norm.iter_mut().zip(self.partition(p)) {
                *n += x.norm_sqr();
            }
        }
        // Regularization: keeps near-silent bins from getting huge steps.
        let floor = (norm.iter().sum::<f32>() / BINS as f32).mul_add(1e-3, 1e-6);
        for p in 0..PARTITIONS {
            let slot = (self.head + PARTITIONS - p) % PARTITIONS;
            let (x, w) = (&self.far_spec[slot], &mut self.weights[p]);
            for k in 0..BINS {
                w[k] += x[k].conj() * err[k] * (STEP / (norm[k] + floor));
            }
        }
        self.spec = err;
        self.constrain(self.constrain_next);
        self.constrain_next = (self.constrain_next + 1) % PARTITIONS;
    }

    /// Keeps partition `p` a causal `B`-tap filter (zeroes the circular
    /// wrap-around half). Applied to one partition per frame, round robin.
    fn constrain(&mut self, p: usize) {
        let mut w = std::mem::take(&mut self.weights[p]);
        self.inverse(&mut w);
        self.time[B..].fill(0.0);
        for t in &mut self.time[..B] {
            *t /= N as f32;
        }
        let _ = self
            .fwd
            .process_with_scratch(&mut self.time, &mut w, &mut self.scratch);
        self.weights[p] = w;
    }

    /// Inverse FFT of `spec` into `self.time` (unnormalized).
    fn inverse(&mut self, spec: &mut [Complex<f32>]) {
        // A real signal's DC and Nyquist bins are real.
        spec[0].im = 0.0;
        spec[BINS - 1].im = 0.0;
        let _ = self
            .inv
            .process_with_scratch(spec, &mut self.time, &mut self.scratch);
    }

    fn reset_weights(&mut self) {
        for w in &mut self.weights {
            w.fill(Complex::new(0.0, 0.0));
        }
        self.converged = false;
        self.near_avg = 0.0;
        self.error_avg = 0.0;
    }

    /// Whether the near end is talking (possibly over the far end).
    fn detect_double_talk(&mut self, near: &[f32], near_power: f32, error_power: f32) -> bool {
        let far_max = self.far_peaks.iter().fold(0.0_f32, |m, &p| m.max(p));
        // Before the filter has learned the echo path, only a microphone
        // louder than anything played can be a person. Afterwards the echo
        // estimate tells: talk is what the filter cannot explain.
        let talk = if self.converged {
            peak(near) > GEIGEL * far_max && error_power > 0.5 * near_power
        } else {
            peak(near) > far_max
        };
        if talk {
            self.loud_frames += 1;
            // Seconds of "talk" that never stops while the far end plays is
            // a very loud echo path, not a person: learn it anyway.
            if self.converged || self.loud_frames < LOUD_ECHO_FRAMES {
                self.double_talk_hold = DOUBLE_TALK_HOLD;
            }
        } else {
            self.loud_frames = 0;
        }
        if self.double_talk_hold > 0 {
            self.double_talk_hold -= 1;
            return true;
        }
        false
    }
}

fn mean_square(x: &[f32]) -> f32 {
    x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0_f32, |m, s| m.max(s.abs()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rms_db;
    use crate::test_util::babble;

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

    #[test]
    fn passes_the_microphone_when_nothing_is_played() {
        let talk = babble(-20.0, 200, 7).concat();
        let far = vec![0.0; talk.len()];
        let out = run(&talk, &far);
        assert_eq!(out, talk);
    }
}
