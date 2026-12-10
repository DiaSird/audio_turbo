//! Signals shared by the unit tests.

use crate::FRAME_SAMPLES;

pub fn sine(rate: u32, freq: f32, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin())
        .collect()
}

pub fn tone_db(x: &[f32], rate: u32, freq: f32) -> f32 {
    let w = 2.0 * std::f64::consts::PI * freq as f64 / rate as f64;
    let (mut re, mut im) = (0.0_f64, 0.0_f64);
    for (i, &s) in x.iter().enumerate() {
        re = (s as f64).mul_add((w * i as f64).cos(), re);
        im = (s as f64).mul_add((w * i as f64).sin(), im);
    }
    (20.0 * (re.hypot(im) * 2.0 / x.len() as f64).log10()) as f32
}

pub fn babble(level_db: f32, frames: usize, seed: u32) -> Vec<Vec<f32>> {
    let amp = 10_f32.powf(level_db / 20.0) * 3_f32.sqrt();
    let mut x = seed.max(1);
    (0..frames)
        .map(|i| {
            let on = (i / 15) % 4 != 3; // 150 ms on, every 4th syllable off
            (0..FRAME_SAMPLES)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    if on {
                        (x as f32 / u32::MAX as f32).mul_add(2.0, -1.0) * amp
                    } else {
                        0.0
                    }
                })
                .collect()
        })
        .collect()
}
