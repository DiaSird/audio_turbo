//! Noise gate and the microphone toggle beep.

use crate::WIRE_RATE;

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
            *s = ((2.0 * std::f32::consts::PI * self.freq * t).sin() * 0.15).mul_add(fade, *s);
            self.pos += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
