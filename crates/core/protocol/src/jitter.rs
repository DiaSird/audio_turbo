//! Jitter buffer for received voice frames.
//!
//! Absorbs reordering, duplication, late packets and loss.

use std::collections::BTreeMap;

/// Upper bound on buffered frames (one second).
const MAX_FRAMES: usize = (1000 / audio_turbo_dsp::FRAME_MS) as usize;

/// Reorders frames by sequence number and paces playback.
#[derive(Debug)]
pub struct JitterBuffer {
    frames: BTreeMap<u32, Vec<i16>>,
    next_seq: Option<u32>,
    prefill: usize,
    playing: bool,
}

impl JitterBuffer {
    /// `prefill` is the number of frames to buffer before playback starts.
    pub fn new(prefill: usize) -> Self {
        Self {
            frames: BTreeMap::new(),
            next_seq: None,
            prefill: prefill.max(1),
            playing: false,
        }
    }

    /// Changes the prefill (takes effect at the next (re)buffering).
    pub fn set_prefill(&mut self, prefill: usize) {
        self.prefill = prefill.max(1);
    }

    /// Drops all frames and forgets the stream position.
    pub fn reset(&mut self) {
        self.frames.clear();
        self.next_seq = None;
        self.playing = false;
    }

    /// Inserts a received frame.
    pub fn push(&mut self, seq: u32, samples: Vec<i16>) {
        // Far behind the playback position: the sender restarted its
        // sequence (new call or restart), so resynchronize.
        if self
            .next_seq
            .is_some_and(|n| n.saturating_sub(seq) > 10 * MAX_FRAMES as u32)
        {
            self.reset();
        }
        // Older than the playback position: too late.
        if self.next_seq.is_some_and(|n| seq < n) {
            return;
        }
        // Far ahead of the playback position (e.g. the sender restarted): resync.
        if let Some(n) = self.next_seq
            && seq > n + 10 * MAX_FRAMES as u32
        {
            self.reset();
        }
        self.frames.insert(seq, samples);
        while self.frames.len() > MAX_FRAMES {
            self.frames.pop_first();
            if let Some((&first, _)) = self.frames.first_key_value() {
                self.next_seq = Some(first);
            }
        }
    }

    /// Next frame. `None` means "play silence" (lost frame or buffering).
    pub fn pop(&mut self) -> Option<Vec<i16>> {
        if !self.playing {
            if self.frames.len() < self.prefill {
                return None;
            }
            self.playing = true;
            let first = *self.frames.keys().next()?;
            if self.next_seq.is_none_or(|n| first > n) {
                self.next_seq = Some(first);
            }
        }
        let next = self.next_seq?;
        if let Some(f) = self.frames.remove(&next) {
            self.next_seq = Some(next + 1);
            return Some(f);
        }
        if self.frames.is_empty() {
            // Underrun: buffer again before resuming.
            self.playing = false;
        } else {
            // Skip the lost frame.
            self.next_seq = Some(next + 1);
        }
        None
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

    #[test]
    fn reorders_and_drops_duplicates_and_late() {
        let mut j = JitterBuffer::new(3);
        j.push(1, f(1));
        j.push(0, f(0));
        assert_eq!(j.pop(), None); // buffering
        j.push(2, f(2));
        j.push(2, f(99)); // duplicate only overwrites
        assert_eq!(j.pop().unwrap()[0], 0);
        assert_eq!(j.pop().unwrap()[0], 1);
        j.push(0, f(0)); // late packet is dropped
        assert_eq!(j.pop().unwrap()[0], 99);
        assert!(j.is_empty());
    }

    #[test]
    fn resyncs_when_sender_restarts() {
        let mut j = JitterBuffer::new(1);
        for s in 1000..1003 {
            j.push(s, f(1));
            assert!(j.pop().is_some());
        }
        j.push(0, f(7));
        assert_eq!(j.pop().unwrap()[0], 7);
    }

    #[test]
    fn skips_lost_frame_and_rebuffers_on_underrun() {
        let mut j = JitterBuffer::new(2);
        j.push(0, f(0));
        j.push(2, f(2));
        assert_eq!(j.pop().unwrap()[0], 0);
        assert_eq!(j.pop(), None); // seq 1 lost
        assert_eq!(j.pop().unwrap()[0], 2);
        assert_eq!(j.pop(), None); // underrun
        j.push(3, f(3));
        assert_eq!(j.pop(), None); // rebuffering
        j.push(4, f(4));
        assert_eq!(j.pop().unwrap()[0], 3);
    }
}
