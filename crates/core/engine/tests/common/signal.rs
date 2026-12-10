//! Signal generators and measurements used by the assertions.

use super::Rng;

/// Signal-to-noise ratio of `got` against `reference`, in dB.
pub fn snr_db(reference: &[f32], got: &[f32]) -> f64 {
    let (mut sig, mut err) = (0.0_f64, 0.0_f64);
    for (&r, &g) in reference.iter().zip(got) {
        sig += (r as f64).powi(2);
        err += (r as f64 - g as f64).powi(2);
    }
    10.0 * (sig / err.max(1e-20)).log10()
}

/// Lag in `0..=max_lag` at which `needle` best matches `hay` (normalized
/// cross-correlation), with the correlation coefficient.
pub fn best_lag(hay: &[f32], needle: &[f32], lo: usize, hi: usize) -> (usize, f64) {
    let ne: f64 = needle.iter().map(|&x| (x as f64).powi(2)).sum();
    let mut best = (lo, f64::MIN);
    for lag in lo..=hi {
        if lag + needle.len() > hay.len() {
            break;
        }
        let w = &hay[lag..lag + needle.len()];
        let (mut dot, mut he) = (0.0_f64, 0.0_f64);
        for (&h, &n) in w.iter().zip(needle) {
            dot = (h as f64).mul_add(n as f64, dot);
            he += (h as f64).powi(2);
        }
        let c = dot / (ne * he).sqrt().max(1e-20);
        if c > best.1 {
            best = (lag, c);
        }
    }
    best
}

/// Speech-like test signal at `rate`: 150 ms noise "syllables" whose RMS is
/// `level_db` dBFS, with every fourth syllable silent.
pub fn babble(seed: u64, rate: u32, secs: f32, level_db: f32) -> Vec<f32> {
    let amp = 10_f32.powf(level_db / 20.0) * 3_f32.sqrt();
    let syllable = (rate as f32 * 0.15) as usize;
    let mut r = Rng::new(seed);
    (0..(rate as f32 * secs) as usize)
        .map(|i| {
            if (i / syllable) % 4 == 3 {
                0.0
            } else {
                r.unit().mul_add(2.0, -1.0) * amp
            }
        })
        .collect()
}

/// Average RMS (dBFS) of the 10 ms blocks in `x` that are not silent.
pub fn active_level_db(x: &[f32], rate: u32) -> f32 {
    let block = (rate / 100) as usize;
    let levels: Vec<f32> = x
        .chunks_exact(block)
        .map(audio_turbo_core::dsp::rms_db)
        .filter(|&db| db > -60.0)
        .collect();
    assert!(!levels.is_empty(), "no audible blocks");
    levels.iter().sum::<f32>() / levels.len() as f32
}
