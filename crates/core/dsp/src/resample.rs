//! Sample-rate conversion between sound cards and the wire.

/// Zero crossings of the interpolation kernel on each side. More means a
/// steeper anti-aliasing filter at a higher CPU cost.
const SINC_ZEROS: usize = 16;
/// Kernel table resolution (entries per unit of kernel time).
const SINC_RES: usize = 512;
/// Kaiser window shape (~90 dB stop-band attenuation).
const KAISER_BETA: f64 = 8.6;

/// Zeroth-order modified Bessel function of the first kind (series).
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    // Converges in ~30 terms for the arguments used here (x <= KAISER_BETA).
    for k in 1..=100 {
        term *= (x / (2.0 * f64::from(k))).powi(2);
        sum += term;
        if term <= 1e-12 * sum {
            break;
        }
    }
    sum
}

/// Streaming band-limited (Kaiser-windowed sinc) resampler.
///
/// Its low-pass cuts at 92 % of the lower of the two Nyquist frequencies, so
/// downsampling does not alias and upsampling does not create images (the
/// metallic "ringing" a linear interpolator adds). Equal rates pass samples
/// through untouched.
#[derive(Clone, Debug)]
pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Position of the next output sample, in input samples relative to
    /// `buf[0]`.
    pos: f64,
    /// Kernel scale: cutoff relative to the input Nyquist frequency.
    cutoff: f64,
    /// Kernel half width in input samples.
    half: usize,
    /// Kernel `h(x)` for `x = i / SINC_RES / cutoff`, `i = 0..`.
    table: Vec<f32>,
    /// Input history.
    buf: Vec<f32>,
    passthrough: bool,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let cutoff = (out_rate as f64 / in_rate as f64).min(1.0) * 0.92;
        let half = (SINC_ZEROS as f64 / cutoff).ceil() as usize;

        // Table over kernel time u = x * cutoff in [0, SINC_ZEROS].
        let n = SINC_ZEROS * SINC_RES + 2;
        let i0b = bessel_i0(KAISER_BETA);
        let table = (0..n)
            .map(|i| {
                let u = i as f64 / SINC_RES as f64;
                let sinc = if u == 0.0 {
                    1.0
                } else {
                    (std::f64::consts::PI * u).sin() / (std::f64::consts::PI * u)
                };
                let r = (u / SINC_ZEROS as f64).min(1.0);
                let w = bessel_i0(KAISER_BETA * r.mul_add(-r, 1.0).sqrt()) / i0b;
                (cutoff * sinc * w) as f32
            })
            .collect();

        Self {
            step: in_rate as f64 / out_rate as f64,
            // Start with `half` samples of silence before the first input,
            // so the first output is centred on the first input sample.
            pos: half as f64,
            cutoff,
            half,
            table,
            buf: vec![0.0; half],
            passthrough: in_rate == out_rate,
        }
    }

    #[inline]
    fn kernel(&self, x: f64) -> f32 {
        let t = x.abs() * self.cutoff * SINC_RES as f64;
        let i = t as usize;
        if i + 1 >= self.table.len() {
            return 0.0;
        }
        let f = (t - i as f64) as f32;
        (self.table[i + 1] - self.table[i]).mul_add(f, self.table[i])
    }

    /// Converts `input` and appends the result to `out`. State carries over
    /// between calls, so input may be fed in arbitrary chunk sizes and the
    /// output is the same as for one big chunk.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);

        let half = self.half as f64;
        #[allow(clippy::while_float)] // `pos` is a fractional read position.
        while self.pos + half < self.buf.len() as f64 {
            let center = self.pos.floor();
            let lo = (center - half + 1.0).max(0.0) as usize;
            let hi = (center + half) as usize;
            let mut acc = 0.0_f32;
            for i in lo..=hi {
                acc = self.buf[i].mul_add(self.kernel(i as f64 - self.pos), acc);
            }
            out.push(acc);
            self.pos += self.step;
        }

        // Drop history no future output needs.
        let keep_from = (self.pos.floor() - half).max(0.0) as usize;
        if keep_from > 0 {
            self.buf.drain(..keep_from);
            self.pos -= keep_from as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rms_db;
    use crate::test_util::*;

    #[test]
    fn resampler_output_length_matches_ratio() {
        for (inr, outr) in [
            (48_000, 16_000),
            (44_100, 16_000),
            (16_000, 48_000),
            (16_000, 44_100),
        ] {
            let mut r = Resampler::new(inr, outr);
            let mut out = Vec::new();
            let input = sine(inr, 440.0, inr as usize);
            for chunk in input.chunks(441) {
                r.process(chunk, &mut out);
            }

            // The kernel needs look-ahead: up to `half` input samples are
            // still pending at the end.
            let pending = (Resampler::new(inr, outr).half as f64 * outr as f64 / inr as f64) as i64;
            let diff = outr as i64 - out.len() as i64;
            assert!(
                (0..=pending + 2).contains(&diff),
                "{inr}->{outr}: got {}",
                out.len()
            );
        }
    }

    #[test]
    fn downsample_attenuates_above_nyquist() {
        // 12 kHz is above the new 8 kHz Nyquist limit and must be suppressed.
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        r.process(&sine(48_000, 12_000.0, 48_000), &mut out);
        assert!(
            rms_db(&out[1000..]) < -30.0,
            "alias level {}",
            rms_db(&out[1000..])
        );

        // 1 kHz passes.
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        r.process(&sine(48_000, 1_000.0, 48_000), &mut out);
        assert!(rms_db(&out[1000..]) > -4.0);
    }

    /// Level of `freq` in `x` (single-bin DFT), relative to full scale.
    #[test]
    fn upsample_is_flat_and_free_of_images() {
        // A 6 kHz tone at 16 kHz upsampled to 48 kHz: the tone must keep its
        // level and its image at 16 - 6 = 10 kHz must vanish.
        let mut r = Resampler::new(16_000, 48_000);
        let mut out = Vec::new();
        r.process(&sine(16_000, 6_000.0, 16_000), &mut out);

        let x = &out[4800..43200];
        let tone = tone_db(x, 48_000, 6_000.0);
        let image = tone_db(x, 48_000, 10_000.0);

        assert!(tone.abs() < 0.5, "tone {tone} dB");
        assert!(image < -60.0, "image {image} dB");
    }

    #[test]
    fn equal_rates_pass_through() {
        let mut r = Resampler::new(48_000, 48_000);
        let input = sine(48_000, 440.0, 1000);
        let mut out = Vec::new();

        r.process(&input, &mut out);
        assert_eq!(out, input);
    }
}
