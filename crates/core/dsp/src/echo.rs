//! Acoustic echo cancellation: removes the far-end voice that leaks from the
//! speakers back into the microphone, which otherwise comes back to the
//! talker as an echo and, with both sides on speakers, builds up into howling.

use crate::residual::ResidualSuppressor;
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
/// Step while near-end talk is detected: slow enough not to fit the talk,
/// fast enough that a filter that mistakes an unknown echo for talk still
/// learns the path within seconds.
const STEP_TALK: f32 = 0.1;
/// Smoothing of the per-bin powers behind the step control.
const STEP_RATE_SMOOTH: f32 = 0.3;
/// Least share of the step a bin keeps, so a changed echo path is still
/// learnt while it looks like talk.
const STEP_RATE_MIN: f32 = 0.01;
/// How proportionate the step is: -1 is plain NLMS, 1 fully proportionate.
const PROPORTION: f32 = -1.0;
/// Far-end frames quieter than this (mean square, about -50 dBFS) are
/// treated as silence: nothing to cancel, nothing to learn from.
const FAR_ACTIVE_POWER: f32 = 1e-5;
/// Once the filter has converged, near-end talk is assumed while the error
/// exceeds the residual echo expected from the echo estimate by this factor
/// (9 dB, above the frame-to-frame spread of the residual): the filter
/// cannot explain it, so someone is talking.
const TALK_MARGIN: f32 = 8.0;
/// Expected residual (error / echo estimate power) before it is measured.
const INITIAL_RESIDUAL: f32 = 0.1;
/// The measured residual is kept within these bounds (-40 dB .. 0 dB).
const RESIDUAL_RANGE: (f32, f32) = (1e-4, 1.0);
/// Quantile of the per-frame residual that counts as the expected one.
const RESIDUAL_QUANTILE: f32 = 0.75;
/// Share of the microphone power the echo estimate must reach for a frame
/// to update the residual (-10 dB).
const RESIDUAL_FRAME_SHARE: f32 = 0.1;
/// Smoothing of the expected residual per frame while only the far end
/// talks, and while "talk" is detected. The second keeps a residual that
/// grew for good (the echo path changed) from being taken for talk forever.
const RESIDUAL_RATE: f32 = 0.05;
const RESIDUAL_RATE_TALK: f32 = 0.002;
/// Smoothing of the share of frames with detected talk (about 1 s).
const TALK_ACTIVITY_SMOOTH: f32 = 0.01;
/// Above this share of recent frames with talk, the residual and the
/// suppressor's leakage are not learnt at full speed.
const TALK_ACTIVITY_MAX: f32 = 0.1;
/// Frames the double-talk decision is held after the last detection.
const DOUBLE_TALK_HOLD: u32 = 10;
/// After this many frames of uninterrupted "near-end talk" before the
/// filter has converged, the talk is assumed to be a loud echo (3 s).
const LOUD_ECHO_FRAMES: u32 = 300;
/// Smoothing of the filter error powers compared by the two-filter logic.
const FILTER_SMOOTH: f32 = 0.1;
/// The background filter replaces the foreground once its error is this
/// much lower (-1 dB).
const BG_BETTER: f32 = 0.8;
/// While talk is detected the background filter must be clearly better
/// (-3 dB) before it replaces the foreground.
const BG_BETTER_TALK: f32 = 0.5;
/// The background filter is reset to the foreground once its error is this
/// much higher (+6 dB).
const BG_LOST: f32 = 4.0;
/// Smoothing of the output and microphone powers for the divergence guard
/// (about 0.5 s). Over a shorter window the misfit at the start and end of
/// every syllable of real speech looks like divergence, and the filter is
/// reset before it ever converges.
const DIVERGE_SMOOTH: f32 = 0.02;
/// The filter is reset once its output stays this much louder than the
/// microphone (+1 dB).
const DIVERGE_RATIO: f32 = 1.25;
/// Frames in a row the filter must remove 6 dB (over the divergence guard's
/// smoothed powers, so speech pauses do not break the run) before it
/// counts as converged.
const CONVERGED_FRAMES: u32 = 30;
/// Share of the far-end energy in its three strongest bins above which the
/// block counts as a tone.
const TONAL_SHARE: f32 = 0.8;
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
    /// Background filter partitions in the frequency domain: adapted every
    /// frame the far end plays.
    weights: Vec<Vec<Complex<f32>>>,
    /// Foreground filter: produces the output. A copy of the background
    /// filter, taken only while that one cancels better. Near-end talk the
    /// double-talk detector misses disturbs the background filter, but never
    /// reaches the output.
    fg: Vec<Vec<Complex<f32>>>,
    /// Smoothed error power of the foreground and background filters.
    fg_avg: f32,
    bg_avg: f32,
    /// Partition whose time-domain constraint is applied next.
    constrain_next: usize,
    /// Peak of each recent far-end block, for double-talk detection.
    far_peaks: [f32; PARTITIONS],
    /// Mean square of each recent far-end block.
    far_powers: [f32; PARTITIONS],
    /// Which recent far-end blocks were a single tone (a howl, a beep).
    far_tonal: [bool; PARTITIONS],
    /// Consecutive frames in which the filter removed most of the echo.
    good_frames: u32,
    double_talk_hold: u32,
    /// Consecutive frames detected as near-end talk.
    loud_frames: u32,
    /// The filter has cancelled at least 6 dB once.
    converged: bool,
    /// Error power relative to the echo estimate while only the far end
    /// talks: the residual the filter leaves.
    residual_ratio: f32,
    /// Smoothed microphone and error power, for the divergence guard.
    near_avg: f32,
    error_avg: f32,
    /// Per-bin suppression of what the filter could not cancel.
    residual: ResidualSuppressor,
    /// Far-end-only gain at the end of the last frame.
    gain: f32,
    /// Share of recent frames in which near-end talk was detected.
    talk_activity: f32,
    /// Smoothed error and echo power per bin for the step control.
    step_err: Vec<f32>,
    step_echo: Vec<f32>,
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
            fg: vec![vec![zero; BINS]; PARTITIONS],
            fg_avg: 0.0,
            bg_avg: 0.0,
            residual_ratio: INITIAL_RESIDUAL,
            constrain_next: 0,
            far_peaks: [0.0; PARTITIONS],
            far_powers: [0.0; PARTITIONS],
            far_tonal: [false; PARTITIONS],
            good_frames: 0,
            double_talk_hold: 0,
            loud_frames: 0,
            converged: false,
            near_avg: 0.0,
            error_avg: 0.0,
            residual: ResidualSuppressor::default(),
            gain: 1.0,
            talk_activity: 0.0,
            step_err: vec![0.0; BINS],
            step_echo: vec![0.0; BINS],
        }
    }
}

impl EchoCanceller {
    /// Delay the canceller adds to the microphone signal (10 ms).
    pub const LATENCY: usize = crate::residual::LATENCY;

    /// Removes the echo of `far` (what was sent to the speaker) from `near`
    /// (one microphone frame of [`FRAME_SAMPLES`] samples), in place. The
    /// output is delayed by [`EchoCanceller::LATENCY`] samples.
    pub fn process(&mut self, near: &mut [f32], far: &[f32]) -> EchoActivity {
        debug_assert_eq!(near.len(), B);
        debug_assert_eq!(far.len(), B);
        self.push_far(far);

        // Echo of anything played within the filter span may still arrive.
        let far_active = self.far_powers.iter().any(|&p| p > FAR_ACTIVE_POWER);

        // Echo estimates: sum over partitions of W_p * X_(head - p).
        let (mut echo, mut echo_bg) = ([0.0_f32; B], [0.0_f32; B]);
        self.estimate_echo(true, &mut echo);
        self.estimate_echo(false, &mut echo_bg);

        let near_power = mean_square(near);
        let (mut error, mut error_bg) = ([0.0_f32; B], [0.0_f32; B]);

        for i in 0..B {
            error[i] = near[i] - echo[i];
            error_bg[i] = near[i] - echo_bg[i];
        }

        let error_power = mean_square(&error);
        let echo_power = mean_square(&echo);
        // What leaves the canceller: a frame the filter would make louder
        // passes unchanged (see below), so its excess is no residual and no
        // sign of talk, just a misfit estimate where the microphone is quiet.
        let out_power = error_power.min(near_power);
        let double_talk = self.detect_double_talk(near, out_power, echo_power);
        // Talk is rarely caught in every frame (quiet onsets and endings of
        // syllables slip through). While it was heard recently, frames that
        // look like echo only may still hold some, so nothing learns from
        // them at full speed.
        self.talk_activity = (f32::from(u8::from(double_talk)) - self.talk_activity)
            .mul_add(TALK_ACTIVITY_SMOOTH, self.talk_activity);
        let talk_nearby = double_talk || self.talk_activity > TALK_ACTIVITY_MAX;
        if far_active {
            self.pick_filter(error_power, mean_square(&error_bg), double_talk);
        }

        // A tone excites a single frequency: cancelling it says nothing about
        // the echo path, so it must not set what counts as converged or as
        // normal residual. Otherwise speech after a howl, which the filter
        // does not know yet, is taken for talk and never learnt.
        let tonal = self
            .far_tonal
            .iter()
            .zip(&self.far_powers)
            .any(|(&t, &p)| t && p > FAR_ACTIVE_POWER);
        let learn_levels = far_active && !tonal;

        // Only frames whose microphone the echo estimate explains in good
        // part say anything about the residual: in pauses and echo tails the
        // estimate is tiny and the quotient meaningless. Speech makes the
        // per-frame residual heavy-tailed (onsets the filter has not seen in
        // a while), so a quantile is tracked rather than a mean, which those
        // frames would dominate.
        if learn_levels && self.converged && echo_power > RESIDUAL_FRAME_SHARE * near_power {
            let ratio = (out_power / echo_power).clamp(RESIDUAL_RANGE.0, RESIDUAL_RANGE.1);
            let rate = if talk_nearby {
                RESIDUAL_RATE_TALK
            } else {
                RESIDUAL_RATE
            };
            let step = if ratio > self.residual_ratio {
                RESIDUAL_QUANTILE
            } else {
                RESIDUAL_QUANTILE - 1.0
            };
            self.residual_ratio = (self.residual_ratio * (rate * step).exp())
                .clamp(RESIDUAL_RANGE.0, RESIDUAL_RANGE.1);
        }
        if far_active {
            // A sustained excess of the output over the microphone means the
            // filter adds echo instead of removing it (it diverged, or a howl
            // taught it a wrong path). Checked whether or not someone seems
            // to talk: a wrong filter also looks like talk to the detector.
            self.near_avg = (near_power - self.near_avg).mul_add(DIVERGE_SMOOTH, self.near_avg);
            self.error_avg = (error_power - self.error_avg).mul_add(DIVERGE_SMOOTH, self.error_avg);

            if self.error_avg > DIVERGE_RATIO.mul_add(self.near_avg, 1e-9) {
                self.reset_weights();
                error.copy_from_slice(near);
            } else {
                // The background filter adapts even while "talk" is
                // detected: the output only takes it over once it cancels
                // better, so real talk cannot spoil the output, while a
                // filter that does not know the echo path yet (after a howl,
                // a moved microphone) is never stuck believing it hears talk.
                self.adapt(&error_bg, if double_talk { STEP_TALK } else { STEP });
                if learn_levels && self.error_avg < 0.25 * self.near_avg {
                    self.good_frames += 1;
                    self.converged |= self.good_frames >= CONVERGED_FRAMES;
                } else {
                    self.good_frames = 0;
                }
            }
        }

        // Never add energy: a frame the filter made louder passes unchanged.
        if error_power > near_power {
            error.copy_from_slice(near);
        }

        // The filter has learned an echo path and its estimate explains
        // most of the microphone. With a headset there is no echo, the
        // filter never converges, and the microphone is never touched.
        let echo_dominant = self.converged && error_power < 0.5 * near_power;
        let far_only = far_active && !double_talk;

        // What the linear filter left over, removed bin by bin; this is what
        // keeps the far end from hearing itself while both talk.
        let echo_psd = self.echo_power_spectrum(true);
        self.residual.process(
            &mut error,
            &echo,
            &echo_psd,
            far_only && echo_dominant && !talk_nearby,
        );

        // While only the far end talks, the microphone holds nothing the
        // other side should hear: attenuate the whole frame on top.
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

    /// Echo power per bin as the sum of what each partition of the filter
    /// passes, ignoring phase: unlike the filter's own estimate it does not
    /// vanish where the filter has the right magnitude but a wrong phase
    /// (bins the far end has not excited in a while, a drifting path), so
    /// it is the safer measure of how much echo may be in a bin.
    fn echo_power_spectrum(&self, foreground: bool) -> [f32; BINS] {
        let mut psd = [0.0_f32; BINS];
        let weights = if foreground { &self.fg } else { &self.weights };
        for (p, w) in weights.iter().enumerate() {
            for ((d, w), x) in psd.iter_mut().zip(w).zip(self.partition(p)) {
                *d = w.norm_sqr().mul_add(x.norm_sqr(), *d);
            }
        }
        psd
    }

    /// Per-bin share of the step (Valin, "On adjusting the learning rate in
    /// frequency domain echo cancellation with double-talk", 2007): the
    /// optimal NLMS step is the part of the error that is residual echo.
    /// Where the near end talks, the error grows while the expected
    /// residual does not, so that bin all but stops learning on its own,
    /// whether or not the double-talk detector noticed the talk. Before the
    /// filter has converged the residual is not known: full steps.
    fn step_rates(&mut self, err: &[Complex<f32>]) -> [f32; BINS] {
        let mut rate = [1.0_f32; BINS];
        let q = self.echo_power_spectrum(false);
        for k in 0..BINS {
            // `err` is the transform of one zero-padded block, `q` of two.
            let e = err[k].norm_sqr();
            self.step_err[k] = (e - self.step_err[k]).mul_add(STEP_RATE_SMOOTH, self.step_err[k]);
            self.step_echo[k] = 0.5_f32
                .mul_add(q[k], -self.step_echo[k])
                .mul_add(STEP_RATE_SMOOTH, self.step_echo[k]);
            if self.converged {
                let residual = self.residual_ratio * self.step_echo[k];
                rate[k] = (residual / (self.step_err[k] + 1e-12)).clamp(STEP_RATE_MIN, 1.0);
            }
        }
        rate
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
        self.far_tonal[self.head] = is_tonal(&self.far_spec[self.head]);
        self.far_powers[self.head] = mean_square(far);
    }

    fn partition(&self, p: usize) -> &[Complex<f32>] {
        &self.far_spec[(self.head + PARTITIONS - p) % PARTITIONS]
    }

    /// Compares the two filters over the last frames. Both errors contain
    /// the same near-end talk, so the comparison stays fair during double
    /// talk: only the echo each filter leaves differs.
    fn pick_filter(&mut self, fg_power: f32, bg_power: f32, talk: bool) {
        self.fg_avg = (fg_power - self.fg_avg).mul_add(FILTER_SMOOTH, self.fg_avg);
        self.bg_avg = (bg_power - self.bg_avg).mul_add(FILTER_SMOOTH, self.bg_avg);
        let better = if talk { BG_BETTER_TALK } else { BG_BETTER };

        if self.bg_avg < better * self.fg_avg {
            for (f, b) in self.fg.iter_mut().zip(&self.weights) {
                f.copy_from_slice(b);
            }
            self.fg_avg = self.bg_avg;
        } else if self.bg_avg > BG_LOST * self.fg_avg {
            // Near-end talk pulled the background filter away: restart it
            // from the foreground.
            for (b, f) in self.weights.iter_mut().zip(&self.fg) {
                b.copy_from_slice(f);
            }
            self.bg_avg = self.fg_avg;
        }
    }

    fn estimate_echo(&mut self, foreground: bool, echo: &mut [f32]) {
        let mut acc = std::mem::take(&mut self.spec);
        acc.fill(Complex::new(0.0, 0.0));

        let weights = if foreground { &self.fg } else { &self.weights };

        // Convolution: W_p * X_(head - p)
        for (p, w) in weights.iter().enumerate() {
            for ((a, &w), &x) in acc.iter_mut().zip(w).zip(self.partition(p)) {
                *a += w * x;
            }
        }

        self.inverse(&mut acc);
        self.spec = acc;

        // The inverse FFT is unnormalized, so divide by `N` to get the actual
        for (e, &t) in echo.iter_mut().zip(&self.time[B..]) {
            *e = t / N as f32;
        }
    }

    /// One NLMS step for every partition, normalized per bin by the far-end
    /// power over the whole filter length.
    fn adapt(&mut self, error: &[f32], step: f32) {
        self.time[..B].fill(0.0);
        self.time[B..].copy_from_slice(error);
        let mut err = std::mem::take(&mut self.spec);
        let _ = self
            .fwd
            .process_with_scratch(&mut self.time, &mut err, &mut self.scratch);

        // Proportionate step (IPNLMS): partitions that already hold much of
        // the echo path learn faster. Echo paths are sparse in time (nothing
        // before the device delay), so this converges several times faster
        // than a uniform step. Uniform weights give plain NLMS.
        let energy: [f32; PARTITIONS] = std::array::from_fn(|p| {
            self.weights[p]
                .iter()
                .map(|w| w.norm_sqr())
                .sum::<f32>()
                .sqrt()
        });
        let total: f32 = energy.iter().sum();
        let share: [f32; PARTITIONS] = std::array::from_fn(|p| {
            let uniform = (1.0 - PROPORTION) / (2.0 * PARTITIONS as f32);
            let prop = (1.0 + PROPORTION) * energy[p] / 2.0_f32.mul_add(total, 1e-12);
            if total > 0.0 {
                uniform + prop
            } else {
                1.0 / PARTITIONS as f32
            }
        });
        let mut norm = [0.0_f32; BINS];
        for (p, g) in share.iter().enumerate() {
            for (n, x) in norm.iter_mut().zip(self.partition(p)) {
                *n += g * x.norm_sqr();
            }
        }
        // Regularization: keeps near-silent bins from getting huge steps.
        let floor = (norm.iter().sum::<f32>() / BINS as f32).mul_add(1e-3, 1e-9);
        let rate = self.step_rates(&err);
        for (p, g) in share.iter().enumerate() {
            let slot = (self.head + PARTITIONS - p) % PARTITIONS;
            let (x, w) = (&self.far_spec[slot], &mut self.weights[p]);
            for k in 0..BINS {
                w[k] += x[k].conj() * err[k] * (step * rate[k] * g / (norm[k] + floor));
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
        for w in self.weights.iter_mut().chain(&mut self.fg) {
            w.fill(Complex::new(0.0, 0.0));
        }
        self.fg_avg = 0.0;
        self.bg_avg = 0.0;
        self.residual_ratio = INITIAL_RESIDUAL;
        self.converged = false;
        self.near_avg = 0.0;
        self.error_avg = 0.0;
    }

    /// Whether the near end is talking (possibly over the far end).
    fn detect_double_talk(&mut self, near: &[f32], error_power: f32, echo_power: f32) -> bool {
        let far_max = self.far_peaks.iter().fold(0.0_f32, |m, &p| m.max(p));
        // Before the filter has learned the echo path, only a microphone
        // louder than anything played can be a person. Afterwards the echo
        // estimate tells: talk is what the filter cannot explain.
        let talk = if self.converged {
            error_power > (TALK_MARGIN * self.residual_ratio).mul_add(echo_power, 1e-9)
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

/// Whether the three strongest bins hold most of the energy: a pure tone,
/// not speech, whose energy spreads over many harmonics.
fn is_tonal(spec: &[Complex<f32>]) -> bool {
    let mut top = [0.0_f32; 3];
    let mut total = 0.0;
    for p in spec.iter().map(Complex::norm_sqr) {
        total += p;
        if p > top[2] {
            top[2] = p;
            top.sort_by(|a, b| b.total_cmp(a));
        }
    }
    total > 0.0 && top.iter().sum::<f32>() > TONAL_SHARE * total
}

fn mean_square(x: &[f32]) -> f32 {
    x.iter().map(|s| s * s).sum::<f32>() / x.len().max(1) as f32
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0_f32, |m, s| m.max(s.abs()))
}

#[cfg(test)]
#[path = "echo_tests.rs"]
mod tests;
