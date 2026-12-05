//! 外部から使うためのファサード。GUI もこの API だけを使う。

use crate::audio::{self, AudioCmd, DeviceList, Shared};
use crate::hotkey::{self, HotkeyState};
use crate::net::{self, CallState, Net, NetEvent};
use crate::settings::{Settings, TransmitMode};
use crossbeam_channel::{Receiver, Sender};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Engine {
    shared: Arc<Shared>,
    audio_cmd: Sender<AudioCmd>,
    net: Net,
    stop: Arc<AtomicBool>,
    applied: Option<Settings>,
}

impl Engine {
    /// オーディオ・ネットワーク・ホットキーの各スレッドを起動。
    /// 戻り値の Receiver でメッセージ・着信などのイベントを受け取る。
    pub fn start(settings: &Settings) -> anyhow::Result<(Self, Receiver<NetEvent>)> {
        let stop = Arc::new(AtomicBool::new(false));
        let hk = Arc::new(HotkeyState::default());
        hotkey::spawn(hk.clone(), stop.clone());
        let shared = Arc::new(Shared::new(hk));

        let (voice_tx, voice_rx) = crossbeam_channel::bounded(50);
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let net = Net::start(settings.listen_port, shared.clone(), voice_rx, ev_tx, stop.clone())?;

        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        audio::spawn(shared.clone(), cmd_rx, voice_tx, settings.input_device.clone(), settings.output_device.clone());

        let mut engine = Self { shared, audio_cmd: cmd_tx, net, stop, applied: None };
        engine.apply(settings);
        Ok((engine, ev_rx))
    }

    /// 設定を即時反映（差分のみ）。毎フレーム呼んでも軽量。
    pub fn apply(&mut self, s: &Settings) {
        if self.applied.as_ref() == Some(s) {
            return;
        }
        let sh = &self.shared;
        sh.input_gain.store(s.input_gain);
        sh.output_gain.store(s.output_gain);
        sh.threshold_db.store(s.threshold_db().unwrap_or(f32::NAN));
        sh.gate_hold_ms.store(s.gate_hold_ms, Ordering::Relaxed);
        sh.jitter_ms.store(s.jitter_ms, Ordering::Relaxed);
        sh.set_transmit_mode(s.mode);
        sh.beep_on_toggle.store(s.beep_on_toggle, Ordering::Relaxed);
        let key = match s.mode {
            TransmitMode::OpenMic => s.mute_toggle_key,
            _ => s.ptt_key,
        };
        sh.hotkey.watch_key.store(key.unwrap_or(0), Ordering::Relaxed);

        let prev = self.applied.as_ref();
        if prev.map(|p| &p.input_device) != Some(&s.input_device) && prev.is_some() {
            let _ = self.audio_cmd.send(AudioCmd::SetInputDevice(s.input_device.clone()));
        }
        if prev.map(|p| &p.output_device) != Some(&s.output_device) && prev.is_some() {
            let _ = self.audio_cmd.send(AudioCmd::SetOutputDevice(s.output_device.clone()));
        }
        if prev.map(|p| (&p.friends, &p.display_name)) != Some((&s.friends, &s.display_name)) {
            self.net.set_display_name(&s.display_name);
            self.net.set_allowed(s.friends.iter().filter_map(|f| net::resolve(&f.addr).ok()));
        }
        self.applied = Some(s.clone());
    }

    pub fn devices(&self) -> DeviceList {
        self.shared.devices.lock().unwrap().clone()
    }

    pub fn mic_level_db(&self) -> f32 {
        self.shared.mic_level_db.load()
    }

    pub fn remote_level_db(&self) -> f32 {
        self.shared.remote_level_db.load()
    }

    pub fn is_transmitting(&self) -> bool {
        self.shared.transmitting.load(Ordering::Relaxed)
    }

    pub fn set_mic_test(&self, on: bool) {
        self.shared.mic_test.store(on, Ordering::Relaxed);
    }

    pub fn mic_test(&self) -> bool {
        self.shared.mic_test.load(Ordering::Relaxed)
    }

    /// オープンマイク時のミュート（ホットキー押下でもトグル）。
    pub fn is_muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }

    pub fn set_muted(&self, m: bool) {
        self.shared.muted.store(m, Ordering::Relaxed);
    }

    /// ホットキー押下回数を消費し、オープンマイク時はミュートをトグル。
    /// UI のフレーム毎に呼ぶ。
    pub fn poll_hotkey(&self, last_count: &mut u32) {
        let c = self.shared.hotkey.press_count.load(Ordering::Relaxed);
        if c != *last_count {
            let presses = c.wrapping_sub(*last_count);
            *last_count = c;
            if self.shared.transmit_mode() == TransmitMode::OpenMic && presses % 2 == 1 {
                self.set_muted(!self.is_muted());
            }
        }
    }

    pub fn hotkey_count(&self) -> u32 {
        self.shared.hotkey.press_count.load(Ordering::Relaxed)
    }

    /// キー割当を開始。結果は `poll_captured_key` で取得。
    pub fn begin_key_capture(&self) {
        self.shared.hotkey.captured.store(0, Ordering::Relaxed);
        self.shared.hotkey.capturing.store(true, Ordering::Relaxed);
    }

    pub fn is_capturing_key(&self) -> bool {
        self.shared.hotkey.capturing.load(Ordering::Relaxed)
    }

    /// Some(Some(vk)) = 割当, Some(None) = Esc でキャンセル, None = 未入力
    pub fn poll_captured_key(&self) -> Option<Option<u32>> {
        match self.shared.hotkey.captured.swap(0, Ordering::Relaxed) {
            0 => None,
            hotkey::CAPTURE_CANCELLED => Some(None),
            vk => Some(Some(vk)),
        }
    }

    pub fn local_port(&self) -> Option<u16> {
        self.net.local_port()
    }

    pub fn call_state(&self) -> CallState {
        self.net.call_state()
    }

    pub fn send_message(&self, to: SocketAddr, text: &str) -> anyhow::Result<()> {
        self.net.send_message(to, text)
    }

    pub fn start_call(&self, to: SocketAddr) -> anyhow::Result<()> {
        self.net.start_call(to)
    }

    pub fn accept_call(&self) -> anyhow::Result<()> {
        self.net.accept_call()
    }

    pub fn hangup(&self) {
        self.net.hangup()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.net.hangup();
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.audio_cmd.send(AudioCmd::Shutdown);
    }
}
