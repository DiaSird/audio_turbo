//! オーディオスレッド。
//!
//! - WASAPI 共有モード（cpal 既定）で開くので、Zoom / Teams など他アプリと同じ
//!   マイク・スピーカーを同時使用できる。
//! - `cpal::Stream` は `!Send` のため、ストリームは専用スレッドが所有し、
//!   コマンドチャネル経由で操作する。
//! - cpal コールバック内ではロック・アロケーションを行わず、SPSC リングバッファと
//!   アトミックのみ使う。
//! - デバイス一覧と既定デバイスを定期ポーリングし、抜き差し・既定変更時に自動再構築する。

use crate::dsp::{self, Beep, FRAME_SAMPLES, Gate, Resampler, WIRE_RATE};
use crate::jitter::JitterBuffer;
use crate::settings::TransmitMode;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use crossbeam_channel::{Receiver, Sender};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// f32 を格納するアトミック。
#[derive(Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    pub fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn store(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

/// デバイスの種類（自動認識結果の表示用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Speaker,
    Headphones,
    Headset,
    Microphone,
    Other,
}

impl DeviceKind {
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Speaker => "スピーカー",
            DeviceKind::Headphones => "ヘッドホン",
            DeviceKind::Headset => "ヘッドセット",
            DeviceKind::Microphone => "マイク",
            DeviceKind::Other => "その他",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// cpal の DeviceId 文字列（設定に保存する）
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub is_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceList {
    pub inputs: Vec<DeviceInfo>,
    pub outputs: Vec<DeviceInfo>,
    /// 実際に開いているデバイス名
    pub active_input: Option<String>,
    pub active_output: Option<String>,
    pub last_error: Option<String>,
}

/// UI・ネットワークと共有する状態。すべてリアルタイムに反映される。
pub struct Shared {
    pub input_gain: AtomicF32,
    pub output_gain: AtomicF32,
    /// 入力レベル（ゲイン適用後, dBFS）
    pub mic_level_db: AtomicF32,
    /// 受信音声レベル（dBFS）
    pub remote_level_db: AtomicF32,
    /// しきい値 dBFS。NaN = Off
    pub threshold_db: AtomicF32,
    pub gate_hold_ms: AtomicU32,
    pub jitter_ms: AtomicU32,
    /// TransmitMode を u32 で保持
    pub mode: AtomicU32,
    pub beep_on_toggle: AtomicBool,
    /// オープンマイク時のミュート状態
    pub muted: AtomicBool,
    pub mic_test: AtomicBool,
    pub in_call: AtomicBool,
    /// 現在送信中（UI のインジケータ用）
    pub transmitting: AtomicBool,
    /// 送信フレーム数（統計）
    pub frames_sent: AtomicU64,
    pub devices: Mutex<DeviceList>,
    pub hotkey: Arc<crate::hotkey::HotkeyState>,
    /// 受信音声（ネットワークスレッドが push、オーディオスレッドが pop）
    pub jitter: Mutex<JitterBuffer>,
}

impl Shared {
    pub fn new(hotkey: Arc<crate::hotkey::HotkeyState>) -> Self {
        Self {
            input_gain: AtomicF32::new(1.0),
            output_gain: AtomicF32::new(1.0),
            mic_level_db: AtomicF32::new(-100.0),
            remote_level_db: AtomicF32::new(-100.0),
            threshold_db: AtomicF32::new(f32::NAN),
            gate_hold_ms: AtomicU32::new(300),
            jitter_ms: AtomicU32::new(60),
            mode: AtomicU32::new(0),
            beep_on_toggle: AtomicBool::new(true),
            muted: AtomicBool::new(false),
            mic_test: AtomicBool::new(false),
            in_call: AtomicBool::new(false),
            transmitting: AtomicBool::new(false),
            frames_sent: AtomicU64::new(0),
            devices: Mutex::new(DeviceList::default()),
            hotkey,
            jitter: Mutex::new(JitterBuffer::new(3)),
        }
    }

    pub fn transmit_mode(&self) -> TransmitMode {
        match self.mode.load(Ordering::Relaxed) {
            1 => TransmitMode::PushToTalk,
            2 => TransmitMode::PushToMute,
            _ => TransmitMode::OpenMic,
        }
    }

    pub fn set_transmit_mode(&self, m: TransmitMode) {
        let v = match m {
            TransmitMode::OpenMic => 0,
            TransmitMode::PushToTalk => 1,
            TransmitMode::PushToMute => 2,
        };
        self.mode.store(v, Ordering::Relaxed);
    }
}

pub enum AudioCmd {
    /// None = 既定デバイス
    SetInputDevice(Option<String>),
    SetOutputDevice(Option<String>),
    Shutdown,
}

/// 送信フレームの受け口（ネットワーク層が実装）。
pub type VoiceTx = Sender<Vec<i16>>;

pub fn spawn(shared: Arc<Shared>, cmd_rx: Receiver<AudioCmd>, voice_tx: VoiceTx, input: Option<String>, output: Option<String>) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("audio".into())
        .spawn(move || AudioThread::new(shared, voice_tx, input, output).run(cmd_rx))
        .expect("spawn audio thread")
}

struct InputSide {
    _stream: cpal::Stream,
    cons: ringbuf::HeapCons<f32>,
    resampler: Resampler,
    device_id: Option<String>,
}

struct OutputSide {
    _stream: cpal::Stream,
    prod: ringbuf::HeapProd<f32>,
    resampler: Resampler,
    rate: u32,
    device_id: Option<String>,
}

struct AudioThread {
    shared: Arc<Shared>,
    voice_tx: VoiceTx,
    want_input: Option<String>,
    want_output: Option<String>,
    input: Option<InputSide>,
    output: Option<OutputSide>,
    /// ストリームのエラーコールバックが立てる再構築要求
    broken: Arc<AtomicBool>,
    host: cpal::Host,
    // 送信側
    cap_buf: Vec<f32>,
    cap_16k: Vec<f32>,
    gate: Gate,
    // 受信・再生側
    loopback: VecDeque<f32>,
    beep: Beep,
    last_key_ok: bool,
    out_tmp: Vec<f32>,
}

impl AudioThread {
    fn new(shared: Arc<Shared>, voice_tx: VoiceTx, want_input: Option<String>, want_output: Option<String>) -> Self {
        Self {
            shared,
            voice_tx,
            want_input,
            want_output,
            input: None,
            output: None,
            broken: Arc::new(AtomicBool::new(false)),
            host: cpal::default_host(),
            cap_buf: vec![0.0; 4096],
            cap_16k: Vec::with_capacity(4096),
            gate: Gate::default(),
            loopback: VecDeque::new(),
            beep: Beep::default(),
            last_key_ok: true,
            out_tmp: Vec::with_capacity(4096),
        }
    }

    fn run(mut self, cmd_rx: Receiver<AudioCmd>) {
        let mut last_poll = Instant::now() - Duration::from_secs(10);
        let mut last_retry = Instant::now();
        loop {
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    AudioCmd::SetInputDevice(id) => {
                        self.want_input = id;
                        self.input = None;
                    }
                    AudioCmd::SetOutputDevice(id) => {
                        self.want_output = id;
                        self.output = None;
                    }
                    AudioCmd::Shutdown => return,
                }
            }
            if last_poll.elapsed() >= Duration::from_millis(1500) {
                last_poll = Instant::now();
                self.poll_devices();
            }
            if self.broken.swap(false, Ordering::Relaxed) {
                self.input = None;
                self.output = None;
            }
            if (self.input.is_none() || self.output.is_none()) && last_retry.elapsed() >= Duration::from_millis(500) {
                last_retry = Instant::now();
                self.ensure_streams();
            }
            self.process();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// デバイス一覧更新。既定デバイス追従中で既定が変わったら再構築。
    fn poll_devices(&mut self) {
        let default_in = self.host.default_input_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
        let default_out = self.host.default_output_device().and_then(|d| d.id().ok()).map(|i| i.to_string());
        let collect = |devs: Option<Vec<cpal::Device>>, default: &Option<String>, is_input: bool| -> Vec<DeviceInfo> {
            devs.unwrap_or_default()
                .into_iter()
                .filter_map(|d| {
                    let id = d.id().ok()?.to_string();
                    let desc = d.description().ok();
                    let name = desc.as_ref().map(|x| x.name().to_string()).unwrap_or_else(|| d.to_string());
                    let kind = match desc.map(|x| x.device_type()) {
                        Some(cpal::DeviceType::Speaker) => DeviceKind::Speaker,
                        Some(cpal::DeviceType::Headphones) => DeviceKind::Headphones,
                        Some(cpal::DeviceType::Headset | cpal::DeviceType::Earpiece | cpal::DeviceType::Handset) => DeviceKind::Headset,
                        Some(cpal::DeviceType::Microphone) => DeviceKind::Microphone,
                        _ if is_input => DeviceKind::Microphone,
                        _ => DeviceKind::Other,
                    };
                    Some(DeviceInfo { is_default: default.as_ref() == Some(&id), id, name, kind })
                })
                .collect()
        };
        let inputs = collect(self.host.input_devices().ok().map(|i| i.collect()), &default_in, true);
        let outputs = collect(self.host.output_devices().ok().map(|i| i.collect()), &default_out, false);

        // 既定追従中: 既定デバイスが変わったら開き直す
        if let Some(inp) = &self.input
            && self.want_input.is_none()
            && inp.device_id != default_in
        {
            self.input = None;
        }
        if let Some(out) = &self.output
            && self.want_output.is_none()
            && out.device_id != default_out
        {
            self.output = None;
        }
        // 指定デバイスが抜かれた → 一覧から消えたら開き直し（既定にフォールバック）
        if let Some(id) = &self.want_input
            && !inputs.iter().any(|d| &d.id == id)
        {
            self.input = None;
        }
        if let Some(id) = &self.want_output
            && !outputs.iter().any(|d| &d.id == id)
        {
            self.output = None;
        }

        let mut list = self.shared.devices.lock().unwrap();
        list.inputs = inputs;
        list.outputs = outputs;
    }

    fn find_device(&self, want: &Option<String>, input: bool) -> Option<cpal::Device> {
        if let Some(id) = want
            && let Ok(id) = id.parse::<cpal::DeviceId>()
            && let Some(d) = self.host.device_by_id(&id)
        {
            return Some(d);
        }
        if input { self.host.default_input_device() } else { self.host.default_output_device() }
    }

    fn ensure_streams(&mut self) {
        let mut err = None;
        if self.input.is_none() {
            match self.open_input() {
                Ok(i) => self.input = Some(i),
                Err(e) => err = Some(format!("入力デバイス: {e}")),
            }
        }
        if self.output.is_none() {
            match self.open_output() {
                Ok(o) => self.output = Some(o),
                Err(e) => err = Some(format!("出力デバイス: {e}")),
            }
        }
        let mut list = self.shared.devices.lock().unwrap();
        list.last_error = err;
    }

    fn error_callback(&self) -> impl FnMut(cpal::Error) + Send + 'static {
        let broken = self.broken.clone();
        move |e: cpal::Error| {
            // DeviceChanged は cpal が自動で付け替え済み
            if e.kind() != cpal::ErrorKind::DeviceChanged {
                broken.store(true, Ordering::Relaxed);
            }
        }
    }

    fn open_input(&mut self) -> anyhow::Result<InputSide> {
        let dev = self.find_device(&self.want_input, true).ok_or_else(|| anyhow::anyhow!("見つかりません"))?;
        let cfg = dev.default_input_config()?;
        let rate = cfg.sample_rate();
        let channels = cfg.channels() as usize;
        let (prod, cons) = HeapRb::<f32>::new(rate as usize).split(); // 1 秒分
        let stream_cfg = cfg.config();
        let errf = self.error_callback();
        let stream = match cfg.sample_format() {
            SampleFormat::F32 => build_input::<f32>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::I16 => build_input::<i16>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::I32 => build_input::<i32>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::U16 => build_input::<u16>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::U8 => build_input::<u8>(&dev, stream_cfg, channels, prod, errf)?,
            f => anyhow::bail!("未対応のサンプル形式 {f:?}"),
        };
        stream.play()?;
        let name = dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| dev.to_string());
        self.shared.devices.lock().unwrap().active_input = Some(name);
        Ok(InputSide {
            _stream: stream,
            cons,
            resampler: Resampler::new(rate, WIRE_RATE),
            device_id: dev.id().ok().map(|i| i.to_string()),
        })
    }

    fn open_output(&mut self) -> anyhow::Result<OutputSide> {
        let dev = self.find_device(&self.want_output, false).ok_or_else(|| anyhow::anyhow!("見つかりません"))?;
        let cfg = dev.default_output_config()?;
        let rate = cfg.sample_rate();
        let channels = cfg.channels() as usize;
        let (prod, cons) = HeapRb::<f32>::new(rate as usize).split();
        let stream_cfg = cfg.config();
        let errf = self.error_callback();
        let gain = self.shared.clone();
        let stream = match cfg.sample_format() {
            SampleFormat::F32 => build_output::<f32>(&dev, stream_cfg, channels, cons, gain, errf)?,
            SampleFormat::I16 => build_output::<i16>(&dev, stream_cfg, channels, cons, gain, errf)?,
            SampleFormat::I32 => build_output::<i32>(&dev, stream_cfg, channels, cons, gain, errf)?,
            SampleFormat::U16 => build_output::<u16>(&dev, stream_cfg, channels, cons, gain, errf)?,
            SampleFormat::U8 => build_output::<u8>(&dev, stream_cfg, channels, cons, gain, errf)?,
            f => anyhow::bail!("未対応のサンプル形式 {f:?}"),
        };
        stream.play()?;
        let name = dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| dev.to_string());
        self.shared.devices.lock().unwrap().active_output = Some(name);
        Ok(OutputSide {
            _stream: stream,
            prod,
            resampler: Resampler::new(WIRE_RATE, rate),
            rate,
            device_id: dev.id().ok().map(|i| i.to_string()),
        })
    }

    /// 送信可否（ホットキー・ミュート状態）。
    fn key_ok(&self) -> bool {
        let hk = &self.shared.hotkey;
        match self.shared.transmit_mode() {
            TransmitMode::OpenMic => !self.shared.muted.load(Ordering::Relaxed),
            TransmitMode::PushToTalk => hk.down.load(Ordering::Relaxed),
            TransmitMode::PushToMute => !hk.down.load(Ordering::Relaxed),
        }
    }

    fn process(&mut self) {
        let sh = self.shared.clone();
        let in_call = sh.in_call.load(Ordering::Relaxed);
        let mic_test = sh.mic_test.load(Ordering::Relaxed);

        // ---- キー状態変化でビープ ----
        let key_ok = self.key_ok();
        if key_ok != self.last_key_ok {
            self.last_key_ok = key_ok;
            if sh.beep_on_toggle.load(Ordering::Relaxed) && (in_call || mic_test) {
                self.beep.trigger(key_ok);
            }
        }

        // ---- 入力: デバイスレート → 16kHz、20ms フレーム化 ----
        if let Some(inp) = &mut self.input {
            loop {
                let n = inp.cons.pop_slice(&mut self.cap_buf);
                if n == 0 {
                    break;
                }
                inp.resampler.process(&self.cap_buf[..n], &mut self.cap_16k);
            }
        }
        let gain = sh.input_gain.load();
        let th = sh.threshold_db.load();
        let threshold = (!th.is_nan()).then_some(th);
        let hold = sh.gate_hold_ms.load(Ordering::Relaxed);
        let mut consumed = 0;
        while self.cap_16k.len() - consumed >= FRAME_SAMPLES {
            let frame = &mut self.cap_16k[consumed..consumed + FRAME_SAMPLES];
            consumed += FRAME_SAMPLES;
            for s in frame.iter_mut() {
                *s = (*s * gain).clamp(-1.0, 1.0);
            }
            let level = dsp::rms_db(frame);
            sh.mic_level_db.store(level);
            let gate_open = self.gate.update(level, threshold, hold, 20);
            let tx = key_ok && gate_open;
            sh.transmitting.store(tx && (in_call || mic_test), Ordering::Relaxed);
            if tx && in_call {
                let pcm: Vec<i16> = frame.iter().map(|&s| (s * i16::MAX as f32) as i16).collect();
                if self.voice_tx.try_send(pcm).is_ok() {
                    sh.frames_sent.fetch_add(1, Ordering::Relaxed);
                }
            }
            if mic_test {
                // マイクテスト: 自分の声をそのまま返す（ゲート適用後）
                if tx {
                    self.loopback.extend(frame.iter().copied());
                } else {
                    self.loopback.extend(std::iter::repeat_n(0.0, FRAME_SAMPLES));
                }
            }
        }
        self.cap_16k.drain(..consumed);
        if !mic_test {
            self.loopback.clear();
        }
        if self.loopback.len() > FRAME_SAMPLES * 10 {
            let excess = self.loopback.len() - FRAME_SAMPLES * 5;
            self.loopback.drain(..excess);
        }
        if self.input.is_none() {
            sh.mic_level_db.store(-100.0);
        }

        // ---- 出力: 再生バッファを目標量まで 20ms 単位で補充 ----
        let Some(out) = &mut self.output else {
            // 出力デバイスが無い間も受信バッファは溜めない
            sh.jitter.lock().unwrap().reset();
            return;
        };
        let target = (out.rate as usize) * 60 / 1000; // 60ms
        let prefill = (sh.jitter_ms.load(Ordering::Relaxed) / 20).max(1) as usize;
        while out.prod.occupied_len() < target {
            let mut mix = [0.0f32; FRAME_SAMPLES];
            if in_call {
                let mut jb = sh.jitter.lock().unwrap();
                jb.set_prefill(prefill);
                if let Some(pcm) = jb.pop() {
                    for (m, s) in mix.iter_mut().zip(pcm) {
                        *m = s as f32 / i16::MAX as f32;
                    }
                }
                drop(jb);
                sh.remote_level_db.store(dsp::rms_db(&mix));
            } else {
                sh.jitter.lock().unwrap().reset();
                sh.remote_level_db.store(-100.0);
            }
            if mic_test {
                for m in mix.iter_mut() {
                    *m += self.loopback.pop_front().unwrap_or(0.0);
                }
            }
            self.beep.mix_into(&mut mix);
            self.out_tmp.clear();
            out.resampler.process(&mix, &mut self.out_tmp);
            out.prod.push_slice(&self.out_tmp);
        }
    }
}

fn build_input<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    channels: usize,
    mut prod: ringbuf::HeapProd<f32>,
    err: impl FnMut(cpal::Error) + Send + 'static,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let inv = 1.0 / channels as f32;
    let stream = dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], _| {
            // ダウンミックスしてモノラル化。溢れた分は捨てる（ブロックしない）
            for frame in data.chunks_exact(channels) {
                let s: f32 = frame.iter().map(|x| x.to_sample::<f32>()).sum::<f32>() * inv;
                let _ = prod.try_push(s);
            }
        },
        err,
        None,
    )?;
    Ok(stream)
}

fn build_output<T>(
    dev: &cpal::Device,
    cfg: cpal::StreamConfig,
    channels: usize,
    mut cons: ringbuf::HeapCons<f32>,
    shared: Arc<Shared>,
    err: impl FnMut(cpal::Error) + Send + 'static,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let stream = dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _| {
            let gain = shared.output_gain.load();
            for frame in data.chunks_exact_mut(channels) {
                let s = (cons.try_pop().unwrap_or(0.0) * gain).clamp(-1.0, 1.0);
                let v = T::from_sample(s);
                for o in frame.iter_mut() {
                    *o = v;
                }
            }
        },
        err,
        None,
    )?;
    Ok(stream)
}
