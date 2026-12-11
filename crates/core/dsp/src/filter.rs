//! Second-order IIR filter sections (RBJ audio EQ cookbook).

/// Second-order IIR section (RBJ cookbook), transposed direct form II.
#[derive(Clone, Debug)]
pub(crate) struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    /// Highpass filter with cutoff frequency `cutoff` and quality factor `q`.
    pub(crate) fn highpass(sample_rate: f32, cutoff: f32, q: f32) -> Self {
        let w0 = 2.0 * std::f32::consts::PI * cutoff / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;

        Self {
            b0: (1.0 + cos) / 2.0 / a0,
            b1: -(1.0 + cos) / a0,
            b2: (1.0 + cos) / 2.0 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// Peaking EQ (bell) boosting or cutting `gain_db` around `freq`.
    pub(crate) fn peaking(sample_rate: f32, freq: f32, q: f32, gain_db: f32) -> Self {
        let a = 10_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * freq / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha / a;

        // See https://webaudio.github.io/Audio-EQ-Cookbook/audio-eq-cookbook.html for the derivation of these coefficients.
        Self {
            b0: alpha.mul_add(a, 1.0) / a0,
            b1: -2.0 * cos / a0,
            b2: alpha.mul_add(-a, 1.0) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha / a) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    pub(crate) fn process(&mut self, x: f32) -> f32 {
        // Transposed direct form II.
        let y = self.b0.mul_add(x, self.z1);
        self.z1 = self.a1.mul_add(-y, self.b1 * x) + self.z2;
        self.z2 = self.a2.mul_add(-y, self.b2 * x);
        y
    }
}

/// Q factors of the two sections of a 4th-order Butterworth filter.
pub(crate) const BUTTERWORTH4_Q: [f32; 2] = [0.541_196_1, 1.306_563];
