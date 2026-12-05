//! Signal processing: resampler, level metering, noise gate and toggle beep.

/// Sample rate used on the wire (16 kHz mono).
pub const WIRE_RATE: u32 = 16_000;
/// Samples per network frame (20 ms).
pub const FRAME_SAMPLES: usize = (WIRE_RATE as usize) / 50;

/// Second-order IIR low-pass section (RBJ cookbook).
#[derive(Clone, Debug)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn lowpass(sample_rate: f32, cutoff: f32, q: f32) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * cutoff / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 - cos) / 2.0 / a0,
            b1: (1.0 - cos) / a0,
            b2: (1.0 - cos) / 2.0 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        // Transposed direct form II.
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Q factors of the four sections of an 8th-order Butterworth filter.
const BUTTERWORTH8_Q: [f32; 4] = [0.509_795_6, 0.601_344_9, 0.899_976_1, 2.562_915_5];

/// Streaming linear-interpolation resampler.
///
/// When downsampling, the input first passes through an 8th-order Butterworth
/// low-pass at 42 % of the output rate to suppress aliasing.
#[derive(Clone, Debug)]
pub struct Resampler {
    step: f64,
    t: f64,
    prev: f32,
    lp: Vec<Biquad>,
}

impl Resampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let lp = if out_rate < in_rate {
            let fc = out_rate as f32 * 0.42;
            BUTTERWORTH8_Q
                .iter()
                .map(|&q| Biquad::lowpass(in_rate as f32, fc, q))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            step: in_rate as f64 / out_rate as f64,
            t: 0.0,
            prev: 0.0,
            lp,
        }
    }

    /// Converts `input` and appends the result to `out`. State carries over
    /// between calls, so input may be fed in arbitrary chunk sizes.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &raw in input {
            let x = self.lp.iter_mut().fold(raw, |s, bq| bq.process(s));
            while self.t < 1.0 {
                out.push(self.prev + (x - self.prev) * self.t as f32);
                self.t += self.step;
            }
            self.t -= 1.0;
            self.prev = x;
        }
    }
}

/// RMS level in dBFS (silence clamps to -100).
pub fn rms_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -100.0;
    }
    let ms = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    if ms <= 1e-10 {
        -100.0
    } else {
        (10.0 * ms.log10()).max(-100.0)
    }
}

/// Noise gate with threshold and hold time, evaluated once per frame.
#[derive(Clone, Debug, Default)]
pub struct Gate {
    hold_left_ms: u32,
}

impl Gate {
    /// Returns whether the gate is open. A `threshold_db` of `None` disables
    /// the gate (always open).
    pub fn update(
        &mut self,
        level_db: f32,
        threshold_db: Option<f32>,
        hold_ms: u32,
        frame_ms: u32,
    ) -> bool {
        let Some(th) = threshold_db else {
            return true;
        };
        if level_db >= th {
            self.hold_left_ms = hold_ms.max(frame_ms);
            true
        } else if self.hold_left_ms > 0 {
            self.hold_left_ms = self.hold_left_ms.saturating_sub(frame_ms);
            true
        } else {
            false
        }
    }
}

/// Short beep played when the microphone is toggled (high = on, low = off).
#[derive(Clone, Debug, Default)]
pub struct Beep {
    freq: f32,
    pos: usize,
    len: usize,
}

impl Beep {
    pub fn trigger(&mut self, on: bool) {
        self.freq = if on { 880.0 } else { 440.0 };
        self.pos = 0;
        self.len = WIRE_RATE as usize * 80 / 1000;
    }

    /// Mixes (adds) the remaining beep into `buf` at [`WIRE_RATE`].
    pub fn mix_into(&mut self, buf: &mut [f32]) {
        for s in buf.iter_mut() {
            if self.pos >= self.len {
                return;
            }
            let t = self.pos as f32 / WIRE_RATE as f32;
            // 5 ms fade in/out to avoid clicks.
            let fade = 80.0_f32
                .min(self.pos as f32)
                .min((self.len - self.pos) as f32)
                / 80.0;
            *s += (2.0 * std::f32::consts::PI * self.freq * t).sin() * 0.15 * fade;
            self.pos += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin())
            .collect()
    }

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
            let diff = (out.len() as i64 - outr as i64).abs();
            assert!(diff <= 2, "{inr}->{outr}: got {}", out.len());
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

    #[test]
    fn gate_holds_then_closes() {
        let mut g = Gate::default();
        assert!(g.update(-80.0, None, 300, 20));
        assert!(g.update(-20.0, Some(-40.0), 60, 20));
        assert!(g.update(-80.0, Some(-40.0), 60, 20));
        assert!(g.update(-80.0, Some(-40.0), 60, 20));
        assert!(g.update(-80.0, Some(-40.0), 60, 20));
        assert!(!g.update(-80.0, Some(-40.0), 60, 20));
    }

    #[test]
    fn rms_db_of_full_scale_sine() {
        let db = rms_db(&sine(16_000, 1000.0, 16_000));
        assert!((db + 3.01).abs() < 0.1, "{db}");
    }
}
