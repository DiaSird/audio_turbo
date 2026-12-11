//! Call start / end chimes, synthesized (no sound files).

use crate::WIRE_RATE;
use std::f32::consts::TAU;

/// Which chime to play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChimeKind {
    /// Two notes rising a fifth: someone joined the voice chat.
    Join,
    /// The same two notes falling: the voice chat ended.
    Leave,
}

/// One bell-like note of a chime.
#[derive(Clone, Copy, Debug, Default)]
struct Note {
    freq: f32,
    /// Start offset in samples from the beginning of the chime.
    start: usize,
}

/// Soft two-note chime, mixed into the speaker output.
///
/// Each note is a sine with two quiet overtones, a 4 ms attack and an
/// exponential decay, which sounds like a small bell rather than a beep.
#[derive(Clone, Debug, Default)]
pub struct Chime {
    notes: [Note; 2],
    /// Samples played so far; `None` when idle.
    pos: Option<usize>,
}

/// E5 and B5: a perfect fifth, consonant and gentle.
const LOW: f32 = 659.26;
const HIGH: f32 = 987.77;
/// Second note starts this long after the first.
const GAP_MS: usize = 110;
/// Each note rings for this long.
const NOTE_MS: usize = 450;
const ATTACK_MS: f32 = 4.0;
/// Decay time constant.
const DECAY_MS: f32 = 140.0;
/// Peak level of one note (about -20 dBFS), so it never masks a voice.
const LEVEL: f32 = 0.1;

impl Chime {
    /// Starts (or restarts) a chime.
    pub fn trigger(&mut self, kind: ChimeKind) {
        let (first, second) = match kind {
            ChimeKind::Join => (LOW, HIGH),
            ChimeKind::Leave => (HIGH, LOW),
        };
        let gap = WIRE_RATE as usize * GAP_MS / 1000;
        self.notes = [
            Note {
                freq: first,
                start: 0,
            },
            Note {
                freq: second,
                start: gap,
            },
        ];
        self.pos = Some(0);
    }

    /// Whether a chime is still sounding.
    pub const fn is_playing(&self) -> bool {
        self.pos.is_some()
    }

    /// Mixes (adds) the next part of the chime into `buf` at [`WIRE_RATE`].
    pub fn mix_into(&mut self, buf: &mut [f32]) {
        let Some(mut pos) = self.pos else {
            return;
        };
        let rate = WIRE_RATE as f32;
        let note_len = WIRE_RATE as usize * NOTE_MS / 1000;
        let end = self.notes[1].start + note_len;
        for s in buf.iter_mut() {
            if pos >= end {
                self.pos = None;
                return;
            }
            for n in &self.notes {
                if let Some(i) = pos.checked_sub(n.start).filter(|&i| i < note_len) {
                    *s += note_sample(n.freq, i as f32 / rate);
                }
            }
            pos += 1;
        }
        self.pos = Some(pos);
    }
}

/// Sample of a bell-like note `t` seconds after its start.
fn note_sample(freq: f32, t: f32) -> f32 {
    let ms = t * 1000.0;
    let envelope = (ms / ATTACK_MS).min(1.0) * (-ms / DECAY_MS).exp();
    let phase = TAU * freq * t;
    let tone = 0.15_f32.mul_add(
        (3.0 * phase).sin(),
        0.3_f32.mul_add((2.0 * phase).sin(), phase.sin()),
    );
    LEVEL * envelope * tone / 1.45
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chime_plays_once_and_stays_quiet() {
        let mut c = Chime::default();
        let mut silent = vec![0.0; 480];
        c.mix_into(&mut silent);
        assert!(silent.iter().all(|&s| s == 0.0), "idle chime made sound");

        c.trigger(ChimeKind::Join);
        let mut out = vec![0.0; WIRE_RATE as usize];
        c.mix_into(&mut out);
        assert!(!c.is_playing(), "chime did not finish within a second");

        let peak = out.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.03 && peak < 0.15, "peak {peak}");

        // Starts and ends without a click.
        assert!(out[0].abs() < 1e-3);

        let tail = &out[out.len() - 100..];
        assert!(tail.iter().all(|s| s.abs() < 1e-3));
    }

    #[test]
    fn join_rises_and_leave_falls() {
        // The dominant frequency of the last part is the second note.
        let second_note = |kind| {
            let mut c = Chime::default();
            c.trigger(kind);

            let mut out = vec![0.0; WIRE_RATE as usize / 2];
            c.mix_into(&mut out);

            let start = WIRE_RATE as usize * 200 / 1000;
            let seg = &out[start..start + 4800];
            let crossings = seg.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
            crossings as f32 / 0.1
        };

        assert!(second_note(ChimeKind::Join) > 900.0);
        assert!(second_note(ChimeKind::Leave) < 750.0);
    }
}
