//! 受信音声のジッタバッファ。順序入替・重複・遅延パケットを吸収する。

use std::collections::BTreeMap;

const MAX_FRAMES: usize = 50; // 1 秒分

#[derive(Debug)]
pub struct JitterBuffer {
    frames: BTreeMap<u32, Vec<i16>>,
    next_seq: Option<u32>,
    prefill: usize,
    playing: bool,
}

impl JitterBuffer {
    /// `prefill`: 再生開始前に溜めるフレーム数
    pub fn new(prefill: usize) -> Self {
        Self { frames: BTreeMap::new(), next_seq: None, prefill: prefill.max(1), playing: false }
    }

    pub fn set_prefill(&mut self, prefill: usize) {
        self.prefill = prefill.max(1);
    }

    pub fn reset(&mut self) {
        self.frames.clear();
        self.next_seq = None;
        self.playing = false;
    }

    pub fn push(&mut self, seq: u32, samples: Vec<i16>) {
        // 再生済み位置より古いものは破棄
        if self.next_seq.is_some_and(|n| seq < n) {
            return;
        }
        // 送信側が再起動した（seq が大きく戻った）場合に備え、極端に先のものはリセット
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

    /// 次の 20ms フレーム。None = 無音を出す（欠落 or 充填中）。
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
            // アンダーラン: 再度事前充填してから再生
            self.playing = false;
        } else {
            // 欠落フレームを飛ばす
            self.next_seq = Some(next + 1);
        }
        None
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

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
        assert_eq!(j.pop(), None); // 充填中
        j.push(2, f(2));
        j.push(2, f(99)); // 重複は上書きのみ
        assert_eq!(j.pop().unwrap()[0], 0);
        assert_eq!(j.pop().unwrap()[0], 1);
        j.push(0, f(0)); // 遅延パケットは破棄
        assert_eq!(j.pop().unwrap()[0], 99);
        assert!(j.is_empty());
    }

    #[test]
    fn skips_lost_frame_and_rebuffers_on_underrun() {
        let mut j = JitterBuffer::new(2);
        j.push(0, f(0));
        j.push(2, f(2));
        assert_eq!(j.pop().unwrap()[0], 0);
        assert_eq!(j.pop(), None); // seq 1 欠落
        assert_eq!(j.pop().unwrap()[0], 2);
        assert_eq!(j.pop(), None); // アンダーラン
        j.push(3, f(3));
        assert_eq!(j.pop(), None); // 再充填中
        j.push(4, f(4));
        assert_eq!(j.pop().unwrap()[0], 3);
    }
}
