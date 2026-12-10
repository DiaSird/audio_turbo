//! Adaptive jitter buffer for received voice frames.
//!
//! Absorbs reordering, duplication, late packets and loss, and adapts its
//! depth to the network: it grows quickly when frames arrive too late and
//! shrinks slowly while the network is calm. It also keeps the delay from
//! creeping up when the sender's sound card runs slightly faster than ours.

use std::collections::BTreeMap;

/// Upper bound on buffered frames (one second).
const MAX_FRAMES: usize = (1000 / audio_turbo_dsp::FRAME_MS) as usize;
/// Most frames the buffer adds on top of the configured prefill (200 ms).
const MAX_EXTRA: usize = 20;
/// Frames added each time a frame turned out to be late.
const GROW: usize = 2;
/// Calm frames (10 s) after which one extra frame is removed again.
const SHRINK_AFTER: u32 = 1000;
/// A buffer this many frames deeper than its target for `DRIFT_PATIENCE`
/// frames in a row drops one frame (sender clock faster than ours).
const DRIFT_MARGIN: usize = 4;
const DRIFT_PATIENCE: u32 = 200;
/// A frame arriving within this many frames (100 ms) after the buffer ran
/// dry was late, not the start of new speech after a pause.
const LATE_WINDOW: u32 = 10;

/// Result of [`JitterBuffer::pop`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pop {
    /// The next frame.
    Frame(Vec<i16>),
    /// The next frame is missing while later ones have arrived: conceal it.
    Lost,
    /// Nothing to play (buffering or the peer is silent).
    Silent,
}

/// Reorders frames by sequence number and paces playback.
#[derive(Debug)]
pub struct JitterBuffer {
    frames: BTreeMap<u32, Vec<i16>>,
    next_seq: Option<u32>,
    /// Configured prefill in frames.
    prefill: usize,
    /// Adaptive addition to `prefill`.
    extra: usize,
    playing: bool,
    /// Frames played without a late frame, for shrinking.
    calm: u32,
    /// Consecutive frames the buffer was deeper than needed.
    deep: u32,
    /// Frames since the buffer ran dry; `None` while playing or idle.
    starved: Option<u32>,
}

impl JitterBuffer {
    /// `prefill` is the number of frames to buffer before playback starts.
    pub fn new(prefill: usize) -> Self {
        Self {
            frames: BTreeMap::new(),
            next_seq: None,
            prefill: prefill.max(1),
            extra: 0,
            playing: false,
            calm: 0,
            deep: 0,
            starved: None,
        }
    }

    /// Changes the configured prefill (takes effect at the next buffering).
    pub fn set_prefill(&mut self, prefill: usize) {
        self.prefill = prefill.max(1);
    }

    /// Frames buffered before playback starts: the configured prefill plus
    /// what the network currently needs.
    pub fn target(&self) -> usize {
        self.prefill + self.extra
    }

    /// Drops all frames and forgets the stream position and the adaptation.
    pub fn reset(&mut self) {
        self.frames.clear();
        self.next_seq = None;
        self.playing = false;
        self.extra = 0;
        self.calm = 0;
        self.deep = 0;
        self.starved = None;
    }

    /// Inserts a received frame.
    pub fn push(&mut self, seq: u32, samples: Vec<i16>) {
        // Far behind or far ahead of the playback position: the sender
        // restarted its sequence (new call or restart), so resynchronize.
        if let Some(n) = self.next_seq {
            let far = 10 * MAX_FRAMES as u32;
            if n.saturating_sub(seq) > far || seq > n.saturating_add(far) {
                self.reset();
            }
        }
        // Older than the playback position: it arrived too late.
        if self.next_seq.is_some_and(|n| seq < n) {
            self.late();
            return;
        }
        // The buffer ran dry moments ago and the stream continues: the
        // frame was late (with a pause in speech it would come much later).
        if self.starved.take().is_some_and(|n| n <= LATE_WINDOW) {
            self.late();
        }
        self.frames.insert(seq, samples);
        while self.frames.len() > MAX_FRAMES {
            self.frames.pop_first();
            if let Some((&first, _)) = self.frames.first_key_value() {
                self.next_seq = Some(first);
            }
        }
    }

    /// Next frame, to be called once per frame period.
    pub fn pop(&mut self) -> Pop {
        if !self.playing {
            if let Some(n) = &mut self.starved {
                *n = n.saturating_add(1);
            }
            if self.frames.len() < self.target() {
                return Pop::Silent;
            }
            self.playing = true;
            self.starved = None;
            let Some(&first) = self.frames.keys().next() else {
                return Pop::Silent;
            };
            if self.next_seq.is_none_or(|n| first > n) {
                self.next_seq = Some(first);
            }
        }
        let Some(next) = self.next_seq else {
            return Pop::Silent;
        };
        if let Some(frame) = self.frames.remove(&next) {
            self.next_seq = Some(next.wrapping_add(1));
            self.adapt();
            return Pop::Frame(frame);
        }
        if self.frames.is_empty() {
            // Ran dry: usually the sender stopped (end of speech with a
            // threshold or push-to-talk), so play silence rather than
            // inventing audio. Buffer again before resuming.
            self.playing = false;
            self.starved = Some(0);
            return Pop::Silent;
        }
        // A frame is missing but later ones are here: it was lost.
        self.next_seq = Some(next.wrapping_add(1));
        Pop::Lost
    }

    /// A frame came too late: buffer more.
    fn late(&mut self) {
        self.extra = (self.extra + GROW).min(MAX_EXTRA);
        self.calm = 0;
    }

    /// Slowly gives back unneeded depth and corrects clock drift.
    fn adapt(&mut self) {
        self.calm += 1;
        if self.calm >= SHRINK_AFTER {
            self.calm = 0;
            self.extra = self.extra.saturating_sub(1);
        }
        if self.frames.len() > self.target() + DRIFT_MARGIN {
            self.deep += 1;
            if self.deep >= DRIFT_PATIENCE {
                self.deep = 0;
                // Drop the oldest buffered frame (one 10 ms skip).
                if let Some((seq, _)) = self.frames.pop_first() {
                    self.next_seq = Some(seq.wrapping_add(1));
                }
            }
        } else {
            self.deep = 0;
        }
    }

    /// Number of buffered frames.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Whether no frame is buffered.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(v: i16) -> Vec<i16> {
        vec![v; 4]
    }

    fn frame(p: Pop) -> i16 {
        match p {
            Pop::Frame(f) => f[0],
            other => panic!("expected a frame, got {other:?}"),
        }
    }

    #[test]
    fn reorders_and_drops_duplicates_and_late() {
        let mut j = JitterBuffer::new(3);
        j.push(1, f(1));
        j.push(0, f(0));
        assert_eq!(j.pop(), Pop::Silent); // buffering
        j.push(2, f(2));
        j.push(2, f(99)); // duplicate only overwrites
        assert_eq!(frame(j.pop()), 0);
        assert_eq!(frame(j.pop()), 1);
        j.push(0, f(0)); // late packet is dropped
        assert_eq!(frame(j.pop()), 99);
        assert!(j.is_empty());
    }

    #[test]
    fn resyncs_when_sender_restarts() {
        let mut j = JitterBuffer::new(1);
        for s in 1000..1003 {
            j.push(s, f(1));
            assert!(matches!(j.pop(), Pop::Frame(_)));
        }
        j.push(0, f(7));
        assert_eq!(frame(j.pop()), 7);
    }

    #[test]
    fn reports_lost_frames_and_rebuffers_on_underrun() {
        let mut j = JitterBuffer::new(2);
        j.push(0, f(0));
        j.push(2, f(2));
        assert_eq!(frame(j.pop()), 0);
        assert_eq!(j.pop(), Pop::Lost); // seq 1 lost
        assert_eq!(frame(j.pop()), 2);
        assert_eq!(j.pop(), Pop::Silent); // ran dry: end of stream, no concealment
        assert_eq!(j.pop(), Pop::Silent);
    }

    #[test]
    fn grows_when_frames_are_late_and_shrinks_when_calm() {
        let mut j = JitterBuffer::new(2);
        j.push(0, f(0));
        j.push(1, f(1));
        assert_eq!(frame(j.pop()), 0);
        assert_eq!(frame(j.pop()), 1);
        assert_eq!(j.pop(), Pop::Silent); // ran dry...
        j.push(2, f(2)); // ...because frame 2 was late
        assert_eq!(j.target(), 2 + GROW);

        // A calm stream gives the extra depth back, one frame per 10 s.
        let frames = SHRINK_AFTER * GROW as u32 + 50;
        for seq in 3..3 + frames {
            j.push(seq, f(0));
            let _ = j.pop();
        }
        assert_eq!(j.target(), 2);
    }

    #[test]
    fn a_pause_in_speech_does_not_grow_the_buffer() {
        let mut j = JitterBuffer::new(2);
        j.push(0, f(0));
        j.push(1, f(1));
        let _ = (j.pop(), j.pop(), j.pop()); // played, then ran dry
        for _ in 0..50 {
            assert_eq!(j.pop(), Pop::Silent); // 500 ms of silence
        }
        j.push(2, f(2));
        assert_eq!(j.target(), 2);
    }

    #[test]
    fn drops_a_frame_when_the_sender_runs_fast() {
        let mut j = JitterBuffer::new(2);
        let mut seq = 0;
        // Two frames arrive per pop for a while: the buffer gets deep.
        for _ in 0..10 {
            j.push(seq, f(0));
            seq += 1;
        }
        for _ in 0..DRIFT_PATIENCE {
            j.push(seq, f(0));
            seq += 1;
            let _ = j.pop();
        }
        assert!(j.len() < 10, "{} frames buffered", j.len());
    }
}
