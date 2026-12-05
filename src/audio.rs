//! Audio thread: capture, playback, device detection and mixing.
//!
//! * Streams are opened in WASAPI shared mode (the `cpal` default), so other
//!   applications such as Zoom or Teams can use the same microphone and
//!   speakers concurrently.
//! * `cpal::Stream` is `!Send`, so all streams are owned by one dedicated
//!   thread that is controlled through a command channel ([`AudioCmd`]).
//! * The `cpal` callbacks never lock or allocate; they only touch lock-free
//!   SPSC ring buffers and atomics.
//! * The device list and the Windows default devices are polled periodically.
//!   Streams are rebuilt automatically when a device is unplugged or the
//!   default device changes.

use crate::dsp::{self, Beep, FRAME_SAMPLES, Gate, Resampler, WIRE_RATE};
use crate::jitter::JitterBuffer;
use crate::settings::TransmitMode;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use crossbeam_channel::{Receiver, Sender};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the device list is refreshed.
const DEVICE_POLL: Duration = Duration::from_millis(1500);
/// Minimum delay between attempts to reopen a failed stream.
const REOPEN_RETRY: Duration = Duration::from_millis(500);

/// An `f32` stored in an [`AtomicU32`] (relaxed ordering).
#[derive(Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    /// Creates a new atomic holding `v`.
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }

    /// Loads the current value.
    pub fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    /// Stores a new value.
    pub fn store(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

/// Form factor of an audio endpoint, as reported by Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// Built-in or external speakers.
    Speaker,
    /// Headphones without a microphone.
    Headphones,
    /// Headset (headphones with a microphone), earpiece or handset.
    Headset,
    /// Stand-alone microphone.
    Microphone,
    /// Anything else (digital output, line in/out, unknown, ...).
    Other,
}

impl DeviceKind {
    /// Stable identifier, suitable as a translation key suffix.
    pub fn key(self) -> &'static str {
        match self {
            DeviceKind::Speaker => "speaker",
            DeviceKind::Headphones => "headphones",
            DeviceKind::Headset => "headset",
            DeviceKind::Microphone => "microphone",
            DeviceKind::Other => "other",
        }
    }
}

/// One detected audio endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// `cpal` device id string. Store this in [`Settings`](crate::Settings) to
    /// select the device.
    pub id: String,
    /// Human readable name, e.g. "Headset (Jabra Evolve2 65)".
    pub name: String,
    /// Detected form factor.
    pub kind: DeviceKind,
    /// Whether this is the current Windows default device.
    pub is_default: bool,
}

/// Snapshot of the detected devices and the currently opened streams.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceList {
    /// Capture devices.
    pub inputs: Vec<DeviceInfo>,
    /// Render devices.
    pub outputs: Vec<DeviceInfo>,
    /// Name of the capture device that is actually open.
    pub active_input: Option<String>,
    /// Name of the render device that is actually open.
    pub active_output: Option<String>,
    /// Last error while opening a stream, if any.
    pub last_error: Option<String>,
}

/// State shared between the audio thread, the network threads and the UI.
///
/// Every field is read by the audio thread on each processing tick, so changes
/// take effect in real time.
pub struct Shared {
    /// Linear microphone gain (1.0 = unity).
    pub input_gain: AtomicF32,
    /// Linear playback gain (1.0 = unity).
    pub output_gain: AtomicF32,
    /// Microphone level after gain, in dBFS.
    pub mic_level_db: AtomicF32,
    /// Level of the received voice, in dBFS.
    pub remote_level_db: AtomicF32,
    /// Gate threshold in dBFS. `NaN` disables the gate.
    pub threshold_db: AtomicF32,
    /// Gate hold time in milliseconds.
    pub gate_hold_ms: AtomicU32,
    /// Jitter buffer prefill in milliseconds.
    pub jitter_ms: AtomicU32,
    /// [`TransmitMode`] encoded as `u32`.
    pub mode: AtomicU32,
    /// Play a short beep when the microphone is toggled.
    pub beep_on_toggle: AtomicBool,
    /// Mute state used in open-mic mode.
    pub muted: AtomicBool,
    /// Microphone test (local loopback) is running.
    pub mic_test: AtomicBool,
    /// A call is active and voice frames should be sent and played.
    pub in_call: AtomicBool,
    /// Voice is currently being transmitted (for UI indicators).
    pub transmitting: AtomicBool,
    /// Voice packets sent to the peer (statistics).
    pub frames_sent: AtomicU64,
    /// Voice packets received from the peer (statistics).
    pub frames_received: AtomicU64,
    /// Detected devices.
    pub devices: Mutex<DeviceList>,
    /// Global hotkey state.
    pub hotkey: Arc<crate::hotkey::HotkeyState>,
    /// Received voice; filled by the network thread, drained by the audio thread.
    pub jitter: Mutex<JitterBuffer>,
}

impl Shared {
    /// Creates the shared state with default values.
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
            frames_received: AtomicU64::new(0),
            devices: Mutex::new(DeviceList::default()),
            hotkey,
            jitter: Mutex::new(JitterBuffer::new(3)),
        }
    }

    /// Current voice transmission mode.
    pub fn transmit_mode(&self) -> TransmitMode {
        match self.mode.load(Ordering::Relaxed) {
            1 => TransmitMode::PushToTalk,
            2 => TransmitMode::PushToMute,
            _ => TransmitMode::OpenMic,
        }
    }

    /// Sets the voice transmission mode.
    pub fn set_transmit_mode(&self, m: TransmitMode) {
        let v = match m {
            TransmitMode::OpenMic => 0,
            TransmitMode::PushToTalk => 1,
            TransmitMode::PushToMute => 2,
        };
        self.mode.store(v, Ordering::Relaxed);
    }
}

/// Commands accepted by the audio thread.
pub enum AudioCmd {
    /// Switch the capture device. `None` follows the Windows default.
    SetInputDevice(Option<String>),
    /// Switch the render device. `None` follows the Windows default.
    SetOutputDevice(Option<String>),
    /// Close all streams and exit the thread.
    Shutdown,
}

/// Sink for outgoing 20 ms voice frames (implemented by the network layer).
pub type VoiceTx = Sender<Vec<i16>>;

/// Spawns the audio thread.
///
/// `input` / `output` are the initially selected device ids (`None` = Windows
/// default).
pub fn spawn(
    shared: Arc<Shared>,
    cmd_rx: Receiver<AudioCmd>,
    voice_tx: VoiceTx,
    input: Option<String>,
    output: Option<String>,
) -> std::thread::JoinHandle<()> {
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
    /// Set by stream error callbacks to request a rebuild.
    broken: Arc<AtomicBool>,
    host: cpal::Host,
    // Capture side.
    cap_buf: Vec<f32>,
    cap_16k: Vec<f32>,
    gate: Gate,
    // Playback side.
    loopback: VecDeque<f32>,
    beep: Beep,
    last_key_ok: bool,
    out_tmp: Vec<f32>,
}

impl AudioThread {
    fn new(
        shared: Arc<Shared>,
        voice_tx: VoiceTx,
        want_input: Option<String>,
        want_output: Option<String>,
    ) -> Self {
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
        let mut last_poll = Instant::now() - DEVICE_POLL;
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
            if last_poll.elapsed() >= DEVICE_POLL {
                last_poll = Instant::now();
                self.poll_devices();
            }
            if self.broken.swap(false, Ordering::Relaxed) {
                self.input = None;
                self.output = None;
            }
            if (self.input.is_none() || self.output.is_none())
                && last_retry.elapsed() >= REOPEN_RETRY
            {
                last_retry = Instant::now();
                self.ensure_streams();
            }
            self.process();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Refreshes the device list and drops streams whose device disappeared or
    /// whose default changed while following the default.
    fn poll_devices(&mut self) {
        let default_in = self
            .host
            .default_input_device()
            .and_then(|d| d.id().ok())
            .map(|i| i.to_string());
        let default_out = self
            .host
            .default_output_device()
            .and_then(|d| d.id().ok())
            .map(|i| i.to_string());
        let collect = |devs: Option<Vec<cpal::Device>>,
                       default: &Option<String>,
                       is_input: bool|
         -> Vec<DeviceInfo> {
            devs.unwrap_or_default()
                .into_iter()
                .filter_map(|d| {
                    let id = d.id().ok()?.to_string();
                    let desc = d.description().ok();
                    let name = desc
                        .as_ref()
                        .map(|x| x.name().to_string())
                        .unwrap_or_else(|| d.to_string());
                    let kind = match desc.map(|x| x.device_type()) {
                        Some(cpal::DeviceType::Speaker) => DeviceKind::Speaker,
                        Some(cpal::DeviceType::Headphones) => DeviceKind::Headphones,
                        Some(
                            cpal::DeviceType::Headset
                            | cpal::DeviceType::Earpiece
                            | cpal::DeviceType::Handset,
                        ) => DeviceKind::Headset,
                        Some(cpal::DeviceType::Microphone) => DeviceKind::Microphone,
                        _ if is_input => DeviceKind::Microphone,
                        _ => DeviceKind::Other,
                    };
                    Some(DeviceInfo {
                        is_default: default.as_ref() == Some(&id),
                        id,
                        name,
                        kind,
                    })
                })
                .collect()
        };
        let inputs = collect(
            self.host.input_devices().ok().map(|i| i.collect()),
            &default_in,
            true,
        );
        let outputs = collect(
            self.host.output_devices().ok().map(|i| i.collect()),
            &default_out,
            false,
        );

        // Following the default device: reopen when the default changed.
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
        // Explicitly selected device was unplugged: reopen (falls back to default).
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
        if input {
            self.host.default_input_device()
        } else {
            self.host.default_output_device()
        }
    }

    fn ensure_streams(&mut self) {
        let mut err = None;
        if self.input.is_none() {
            match self.open_input() {
                Ok(i) => self.input = Some(i),
                Err(e) => {
                    self.shared.devices.lock().unwrap().active_input = None;
                    err = Some(format!("input device: {e}"));
                }
            }
        }
        if self.output.is_none() {
            match self.open_output() {
                Ok(o) => self.output = Some(o),
                Err(e) => {
                    self.shared.devices.lock().unwrap().active_output = None;
                    err = Some(format!("output device: {e}"));
                }
            }
        }
        self.shared.devices.lock().unwrap().last_error = err;
    }

    fn error_callback(&self) -> impl FnMut(cpal::Error) + Send + 'static {
        let broken = self.broken.clone();
        move |e: cpal::Error| {
            // `DeviceChanged` is already handled by cpal re-routing the stream.
            if e.kind() != cpal::ErrorKind::DeviceChanged {
                broken.store(true, Ordering::Relaxed);
            }
        }
    }

    fn open_input(&mut self) -> anyhow::Result<InputSide> {
        let dev = self
            .find_device(&self.want_input, true)
            .ok_or_else(|| anyhow::anyhow!("not found"))?;
        let cfg = dev.default_input_config()?;
        let rate = cfg.sample_rate();
        let channels = cfg.channels() as usize;
        let (prod, cons) = HeapRb::<f32>::new(rate as usize).split(); // one second
        let stream_cfg = cfg.config();
        let errf = self.error_callback();
        let stream = match cfg.sample_format() {
            SampleFormat::F32 => build_input::<f32>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::I16 => build_input::<i16>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::I32 => build_input::<i32>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::U16 => build_input::<u16>(&dev, stream_cfg, channels, prod, errf)?,
            SampleFormat::U8 => build_input::<u8>(&dev, stream_cfg, channels, prod, errf)?,
            f => anyhow::bail!("unsupported sample format {f:?}"),
        };
        stream.play()?;
        let name = dev
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| dev.to_string());
        self.shared.devices.lock().unwrap().active_input = Some(name);
        Ok(InputSide {
            _stream: stream,
            cons,
            resampler: Resampler::new(rate, WIRE_RATE),
            device_id: dev.id().ok().map(|i| i.to_string()),
        })
    }

    fn open_output(&mut self) -> anyhow::Result<OutputSide> {
        let dev = self
            .find_device(&self.want_output, false)
            .ok_or_else(|| anyhow::anyhow!("not found"))?;
        let cfg = dev.default_output_config()?;
        let rate = cfg.sample_rate();
        let channels = cfg.channels() as usize;
        let (prod, cons) = HeapRb::<f32>::new(rate as usize).split();
        let stream_cfg = cfg.config();
        let errf = self.error_callback();
        let sh = self.shared.clone();
        let stream = match cfg.sample_format() {
            SampleFormat::F32 => build_output::<f32>(&dev, stream_cfg, channels, cons, sh, errf)?,
            SampleFormat::I16 => build_output::<i16>(&dev, stream_cfg, channels, cons, sh, errf)?,
            SampleFormat::I32 => build_output::<i32>(&dev, stream_cfg, channels, cons, sh, errf)?,
            SampleFormat::U16 => build_output::<u16>(&dev, stream_cfg, channels, cons, sh, errf)?,
            SampleFormat::U8 => build_output::<u8>(&dev, stream_cfg, channels, cons, sh, errf)?,
            f => anyhow::bail!("unsupported sample format {f:?}"),
        };
        stream.play()?;
        let name = dev
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| dev.to_string());
        self.shared.devices.lock().unwrap().active_output = Some(name);
        Ok(OutputSide {
            _stream: stream,
            prod,
            resampler: Resampler::new(WIRE_RATE, rate),
            rate,
            device_id: dev.id().ok().map(|i| i.to_string()),
        })
    }

    /// Whether the hotkey / mute state currently allows transmitting.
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

        // ---- Beep on transmit state change ----
        let key_ok = self.key_ok();
        if key_ok != self.last_key_ok {
            self.last_key_ok = key_ok;
            if sh.beep_on_toggle.load(Ordering::Relaxed) && (in_call || mic_test) {
                self.beep.trigger(key_ok);
            }
        }

        // ---- Capture: device rate -> 16 kHz, split into 20 ms frames ----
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
            sh.transmitting
                .store(tx && (in_call || mic_test), Ordering::Relaxed);
            if tx && in_call {
                let pcm: Vec<i16> = frame
                    .iter()
                    .map(|&s| (s * i16::MAX as f32) as i16)
                    .collect();
                let _ = self.voice_tx.try_send(pcm);
            }
            if mic_test {
                // Mic test: play back our own (gated) voice.
                if tx {
                    self.loopback.extend(frame.iter().copied());
                } else {
                    self.loopback
                        .extend(std::iter::repeat_n(0.0, FRAME_SAMPLES));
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

        // ---- Playback: top up the device buffer in 20 ms steps ----
        let Some(out) = &mut self.output else {
            // No output device: do not let received audio pile up.
            sh.jitter.lock().unwrap().reset();
            return;
        };
        let target = (out.rate as usize) * 60 / 1000; // 60 ms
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
            // Downmix to mono. Overflow is dropped instead of blocking.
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
            // Output gain is read on every callback, so the volume slider is
            // applied with device-buffer latency.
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
