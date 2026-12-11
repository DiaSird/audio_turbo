//! Residual echo suppression per frequency bin.
//!
//! The adaptive filter removes the linear part of the echo, but loudspeaker
//! distortion, a slightly drifting echo path and the filter's own error leave
//! a residual that is still clearly audible to the far end as a noisy copy
//! of its own voice. While only the far end talks the whole frame can simply
//! be attenuated; during double talk that would also remove the near-end
//! voice. This stage therefore works per frequency bin: a bin is attenuated
//! only as far as the expected residual echo dominates it, so the bins that
//! carry the near-end voice pass almost untouched.
//!
//! The expected residual in a bin is the filter's echo estimate times a
//! leakage factor, learnt while only the far end talks (then everything the
//! filter left over is residual echo). A second estimate scales the echo
//! power the filter passes regardless of phase; it stays put where the
//! filter's own estimate drops out because its phase is off (onsets in
//! bins the far end has not excited for a while), and the larger of the two
//! is used.
//!
//! Analysis and synthesis use a square-root Hann window with 50 % overlap
//! (perfect reconstruction), which delays the signal by one frame (10 ms).

use crate::FRAME_SAMPLES;
use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

const B: usize = FRAME_SAMPLES;
const N: usize = 2 * B;
const BINS: usize = N / 2 + 1;
/// Latency added by the overlap-add, in samples.
pub(crate) const LATENCY: usize = B;
/// Leakage assumed before anything was learnt (-13 dB).
const INITIAL_LEAK: f32 = 0.05;
/// Learnt leakage is kept within these bounds (-40 dB .. 0 dB).
const LEAK_RANGE: (f32, f32) = (1e-4, 1.0);
/// Over-subtraction: suppress a bin once the residual may reach a third of it.
const OVER: f32 = 3.0;
/// Most a bin is attenuated (-26 dB); deeper cuts sound like dropouts.
const FLOOR: f32 = 0.05;
/// Smoothing of the power spectra per frame.
const POWER_SMOOTH: f32 = 0.5;
/// Learning rate of the leakage.
const LEAK_RATE: f32 = 0.05;
/// How fast a suppressed bin reopens per frame (closing is immediate).
const RELEASE: f32 = 0.5;

/// See the [module documentation](self).
pub(crate) struct ResidualSuppressor {
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    time: Vec<f32>,
    err_spec: Vec<Complex<f32>>,
    echo_spec: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    prev_err: Vec<f32>,
    prev_echo: Vec<f32>,
    /// Second half of the previous synthesis frame.
    overlap: Vec<f32>,
    err_power: Vec<f32>,
    echo_power: Vec<f32>,
    leak: Vec<f32>,
    psd_power: Vec<f32>,
    psd_leak: Vec<f32>,
    gain: Vec<f32>,
}

impl Default for ResidualSuppressor {
    fn default() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let zero = Complex::new(0.0, 0.0);
        let window = (0..N)
            .map(|i| (std::f32::consts::PI * i as f32 / N as f32).sin())
            .collect();

        Self {
            fwd: planner.plan_fft_forward(N),
            inv: planner.plan_fft_inverse(N),
            window,
            time: vec![0.0; N],
            err_spec: vec![zero; BINS],
            echo_spec: vec![zero; BINS],
            scratch: vec![zero; BINS],
            prev_err: vec![0.0; B],
            prev_echo: vec![0.0; B],
            overlap: vec![0.0; B],
            err_power: vec![0.0; BINS],
            echo_power: vec![0.0; BINS],
            leak: vec![INITIAL_LEAK; BINS],
            psd_power: vec![0.0; BINS],
            psd_leak: vec![0.0; BINS],
            gain: vec![1.0; BINS],
        }
    }
}

impl ResidualSuppressor {
    /// Suppresses residual echo in `error` (the filter output) in place,
    /// delayed by [`LATENCY`]. `echo` is the filter's echo estimate for the
    /// same frame, `psd` its phase-free echo power per bin (see the
    /// [module documentation](self)). `learn`: only the far end talks and
    /// the filter has converged, so `error` is pure residual echo.
    pub(crate) fn process(&mut self, error: &mut [f32], echo: &[f32], psd: &[f32], learn: bool) {
        self.analyze(error, echo);
        for k in 0..BINS {
            self.psd_power[k] =
                (psd[k] - self.psd_power[k]).mul_add(POWER_SMOOTH, self.psd_power[k]);
            let pe = self.err_spec[k].norm_sqr();
            let py = self.echo_spec[k].norm_sqr();

            self.err_power[k] = (pe - self.err_power[k]).mul_add(POWER_SMOOTH, self.err_power[k]);
            self.echo_power[k] =
                (py - self.echo_power[k]).mul_add(POWER_SMOOTH, self.echo_power[k]);

            let (e, y) = (self.err_power[k], self.echo_power[k]);
            let q = self.psd_power[k];
            if learn && y > 1e-9 {
                let ratio = (e / y).clamp(LEAK_RANGE.0, LEAK_RANGE.1);
                self.leak[k] = (ratio - self.leak[k]).mul_add(LEAK_RATE, self.leak[k]);
            }
            if learn && q > 1e-12 {
                let ratio = (e / q).clamp(1e-6, 1e3);
                self.psd_leak[k] = (ratio - self.psd_leak[k]).mul_add(LEAK_RATE, self.psd_leak[k]);
            }
            let residual = (self.leak[k] * y).max(self.psd_leak[k] * q);
            let target = OVER.mul_add(-residual / (e + 1e-12), 1.0).max(FLOOR);

            let g = &mut self.gain[k];
            *g = if target < *g {
                target
            } else {
                (target - *g).mul_add(RELEASE, *g)
            };
            self.err_spec[k] *= *g;
        }
        self.synthesize(error);
    }

    /// Windowed spectra of the last two frames of `error` and `echo`.
    fn analyze(&mut self, error: &[f32], echo: &[f32]) {
        for (prev, cur, out) in [
            (&mut self.prev_err, error, &mut self.err_spec),
            (&mut self.prev_echo, echo, &mut self.echo_spec),
        ] {
            for (i, t) in self.time.iter_mut().enumerate() {
                let x = if i < B { prev[i] } else { cur[i - B] };
                *t = x * self.window[i];
            }
            prev.copy_from_slice(cur);

            // Errors only occur for wrongly sized buffers, which are fixed here.
            let _ = self
                .fwd
                .process_with_scratch(&mut self.time, out, &mut self.scratch);
        }
    }

    /// Inverse transform, synthesis window and overlap-add into `out`.
    fn synthesize(&mut self, out: &mut [f32]) {
        // A real signal's DC and Nyquist bins are real.
        self.err_spec[0].im = 0.0;
        self.err_spec[BINS - 1].im = 0.0;
        let _ =
            self.inv
                .process_with_scratch(&mut self.err_spec, &mut self.time, &mut self.scratch);
        for (i, t) in self.time.iter_mut().enumerate() {
            *t *= self.window[i] / N as f32;
        }
        for (i, o) in out.iter_mut().enumerate() {
            *o = self.time[i] + self.overlap[i];
        }
        self.overlap.copy_from_slice(&self.time[B..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::babble;

    #[test]
    fn transparent_without_echo() {
        let talk = babble(-20.0, 50, 3).concat();
        let mut out = talk.clone();
        let mut r = ResidualSuppressor::default();
        let silence = [0.0; B];

        for f in out.as_chunks_mut::<B>().0 {
            r.process(f, &silence, &[0.0; BINS], false);
        }
        for (o, t) in out[LATENCY..].iter().zip(&talk) {
            assert!((o - t).abs() < 1e-4, "{o} vs {t}");
        }
    }
}
