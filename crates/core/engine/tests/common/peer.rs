//! A complete engine on a real-time clocked virtual sound card.

use super::active_level_db;
use audio_turbo_core::dsp::WIRE_RATE;
use audio_turbo_core::{
    Engine, Friend, Identity, NetEvent, Settings, Threshold, VirtualMic, VirtualSpeaker,
};
use crossbeam_channel::Receiver;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// State shared between a peer and its sound-card clock thread.
struct Card {
    /// Samples waiting to be "spoken" into the microphone.
    mic_queue: VecDeque<f32>,
    /// Microphone samples delivered so far.
    mic_pos: u64,
    /// Everything the speaker played since the peer started.
    speaker: Vec<f32>,
    /// Acoustic echo: the speaker output reaches the microphone after
    /// `echo_delay` samples, scaled by `echo_gain` (0 = no echo path).
    echo_gain: f32,
    echo_delay: usize,
    echo_line: VecDeque<f32>,
}

/// One user: an [`Engine`] on virtual devices.
pub struct Peer {
    pub name: String,
    pub engine: Engine,
    pub events: Receiver<NetEvent>,
    pub settings: Settings,
    pub mic_rate: u32,
    pub speaker_rate: u32,
    card: Arc<Mutex<Card>>,
    stop: Arc<AtomicBool>,
    /// Device periods that were serviced late (scheduling hiccups).
    pub late_periods: Arc<AtomicU64>,
    /// Microphone periods the engine had no room for (lost capture).
    pub mic_overflows: Arc<AtomicU64>,
}

/// Sound-card period.
const PERIOD: Duration = Duration::from_millis(10);

impl Peer {
    pub fn new(name: &str, mic_rate: u32, speaker_rate: u32) -> Self {
        let settings = Settings {
            display_name: name.into(),
            listen_port: 0,
            beep_on_toggle: false,
            threshold: Threshold::Off,
            mute_toggle_key: None,
            ptt_key: None,
            link_previews: false,
            // Signal processing changes the audio on purpose; the bit-exact
            // tests turn it off and the processing tests turn it on.
            auto_volume: false,
            voice_enhance: false,
            echo_cancel: false,
            // A chime in the recording would break the bit-exact checks.
            call_sounds: false,
            ..Settings::default()
        };
        let (engine, events, mic, speaker) =
            // A fresh key pair per peer, never the user's own identity file.
            Engine::start_virtual(&settings, Identity::generate().unwrap(), mic_rate, speaker_rate)
                .expect("engine start");
        let card = Arc::new(Mutex::new(Card {
            mic_queue: VecDeque::new(),
            mic_pos: 0,
            speaker: Vec::new(),
            echo_gain: 0.0,
            echo_delay: 0,
            echo_line: VecDeque::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let late_periods = Arc::new(AtomicU64::new(0));
        let mic_overflows = Arc::new(AtomicU64::new(0));
        spawn_card_clock(
            mic,
            speaker,
            Arc::clone(&card),
            Arc::clone(&stop),
            Arc::clone(&late_periods),
            Arc::clone(&mic_overflows),
        );
        Self {
            name: name.into(),
            engine,
            events,
            settings,
            mic_rate,
            speaker_rate,
            card,
            stop,
            late_periods,
            mic_overflows,
        }
    }

    /// Lets the speaker leak into the microphone like a laptop without a
    /// headset: after `delay_ms`, at `gain_db` relative to what is played.
    pub fn set_echo(&self, delay_ms: u32, gain_db: f32) {
        assert_eq!(self.mic_rate, self.speaker_rate, "echo needs equal rates");
        let mut c = self.card.lock();
        c.echo_gain = 10_f32.powf(gain_db / 20.0);
        c.echo_delay = (self.mic_rate * delay_ms / 1000) as usize;
        c.echo_line.clear();
    }

    /// Changes settings and applies them live, as the settings UI does.
    pub fn configure(&mut self, f: impl FnOnce(&mut Settings)) {
        f(&mut self.settings);
        self.engine.apply(&self.settings);
    }

    /// Loopback address other peers use to reach this one.
    pub fn addr(&self) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], self.engine.local_port().unwrap()))
    }

    /// Adds `other` as a friend reachable at `addr` (with its public key) and
    /// applies the settings live.
    pub fn add_friend(&mut self, other: &Self, addr: SocketAddr) {
        self.settings.friends.push(Friend {
            name: other.name.clone(),
            addr: addr.to_string(),
            public_key: other.engine.public_key().to_code(),
        });
        self.engine.apply(&self.settings);
    }

    /// Queues samples to be captured by the microphone in real time. Returns
    /// the microphone sample index at which they start.
    pub fn speak(&self, samples: &[f32]) -> u64 {
        let mut c = self.card.lock();
        let start = c.mic_pos + c.mic_queue.len() as u64;
        c.mic_queue.extend(samples.iter().copied());
        start
    }

    /// Waits until everything queued with [`Peer::speak`] was captured.
    pub fn wait_spoken(&self) {
        let deadline = Instant::now() + Duration::from_secs(120);
        while !self.card.lock().mic_queue.is_empty() {
            assert!(Instant::now() < deadline, "microphone queue stuck");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Copy of everything the speaker played so far.
    pub fn heard(&self) -> Vec<f32> {
        self.card.lock().speaker.clone()
    }

    /// Waits for an event matching `pred`, skipping others.
    pub fn wait_event(&self, what: &str, mut pred: impl FnMut(&NetEvent) -> bool) -> NetEvent {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(ev) if pred(&ev) => return ev,
                Ok(_) => {}
                Err(e) => panic!("{}: waiting for {what}: {e}", self.name),
            }
        }
    }

    /// Voice packets `(sent, received)`.
    pub fn packets(&self) -> (u64, u64) {
        self.engine.voice_packets()
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Behaves like a sound card: every 10 ms period it captures one period of
/// microphone samples (silence when nothing is queued) and plays one period.
/// Periods are scheduled from the start time, so OS sleep jitter does not
/// accumulate; late periods are caught up, as WASAPI does.
fn spawn_card_clock(
    mut mic: VirtualMic,
    mut speaker: VirtualSpeaker,
    card: Arc<Mutex<Card>>,
    stop: Arc<AtomicBool>,
    late: Arc<AtomicU64>,
    overflow: Arc<AtomicU64>,
) {
    std::thread::Builder::new()
        .name("virtual-card".into())
        .spawn(move || {
            let mic_period = (mic.rate() / 100) as usize;
            let spk_period = (speaker.rate() / 100) as usize;
            let mut mic_buf = vec![0.0_f32; mic_period];
            let mut spk_buf = vec![0.0_f32; spk_period];
            let start = Instant::now();
            let mut periods: u64 = 0;
            while !stop.load(Ordering::Relaxed) {
                let due = (start.elapsed().as_nanos() / PERIOD.as_nanos()) as u64;
                if due > periods + 1 {
                    late.fetch_add(due - periods - 1, Ordering::Relaxed);
                }
                while periods < due {
                    periods += 1;
                    let mut c = card.lock();
                    for s in mic_buf.iter_mut() {
                        *s = c.mic_queue.pop_front().unwrap_or(0.0);
                        if c.echo_gain > 0.0 && c.echo_line.len() > c.echo_delay {
                            let echo = c.echo_line.pop_front().unwrap_or(0.0);
                            *s = echo.mul_add(c.echo_gain, *s);
                        }
                    }
                    c.mic_pos += mic_period as u64;
                    if mic.write(&mic_buf) < mic_period {
                        // The engine stopped draining the microphone.
                        overflow.fetch_add(1, Ordering::Relaxed);
                    }
                    speaker.read(&mut spk_buf);
                    c.speaker.extend_from_slice(&spk_buf);
                    if c.echo_gain > 0.0 {
                        c.echo_line.extend(spk_buf.iter().copied());
                    }
                }
                let next = start + PERIOD * (periods as u32 + 1);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        })
        .expect("spawn card clock");
}

/// Makes `a` and `b` friends directly over loopback.
pub fn befriend(a: &mut Peer, b: &mut Peer) {
    let (aa, ba) = (a.addr(), b.addr());
    a.add_friend(b, ba);
    b.add_friend(a, aa);
}

/// `caller` dials `callee_addr`, `callee` accepts; waits until both sides
/// report the call as started.
pub fn connect(caller: &Peer, callee: &Peer, callee_addr: SocketAddr) {
    caller.engine.start_call(callee_addr).unwrap();
    callee.wait_event("invite", |e| matches!(e, NetEvent::Invite { .. }));
    callee.engine.accept_call().unwrap();
    callee.wait_event("call start", |e| matches!(e, NetEvent::CallStarted(_)));
    caller.wait_event("call start", |e| matches!(e, NetEvent::CallStarted(_)));
}

/// Ends the call from `who` and waits until `other` sees it ended.
pub fn hang_up(who: &Peer, other: &Peer) {
    who.engine.hangup();
    other.wait_event("hangup", |e| matches!(e, NetEvent::CallEnded { .. }));
}

/// What a wire-rate path delivers for `x`: the float -> i16 conversion done
/// before sending (truncation toward zero) and back.
pub fn wire_quantize(x: f32) -> f32 {
    ((x * i16::MAX as f32) as i16) as f32 / i16::MAX as f32
}

/// Checks that `heard` contains `sent` (after wire quantization) exactly
/// once, surrounded only by digital silence. Returns the index in `heard`
/// where `sent` starts.
pub fn assert_exact_delivery(who: &str, heard: &[f32], sent: &[f32]) -> usize {
    let expected: Vec<f32> = sent.iter().copied().map(wire_quantize).collect();
    let first_heard = heard
        .iter()
        .position(|&s| s != 0.0)
        .unwrap_or_else(|| panic!("{who}: heard only silence"));
    let first_sent = expected
        .iter()
        .position(|&s| s != 0.0)
        .expect("test signal is silent");
    assert!(
        first_heard >= first_sent,
        "{who}: audio before the signal started"
    );
    let start = first_heard - first_sent;
    assert!(
        start + expected.len() <= heard.len(),
        "{who}: recording ends {} samples before the signal does",
        start + expected.len() - heard.len()
    );
    let got = &heard[start..start + expected.len()];
    let bad: Vec<usize> = (0..expected.len())
        .filter(|&i| (got[i] - expected[i]).abs() > 1e-6)
        .collect();
    if let Some(&i) = bad.first() {
        let zeros = bad.iter().filter(|&&j| got[j] == 0.0).count();
        panic!(
            "{who}: {} of {} samples differ (first at sample {i} = {:.1} ms into the signal; \
             {zeros} of them are dropouts (silence)); expected {} got {}",
            bad.len(),
            expected.len(),
            i as f64 * 1000.0 / audio_turbo_core::dsp::WIRE_RATE as f64,
            expected[i],
            got[i]
        );
    }
    let tail = &heard[start + expected.len()..];
    if let Some(j) = tail.iter().position(|&s| s != 0.0) {
        panic!("{who}: unexpected audio {j} samples after the signal ended");
    }
    start
}

pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// Mutes `p` (stops sending) and waits until the network is quiet.
pub fn stop_talking(p: &Peer) {
    p.engine.set_muted(true);
    sleep_ms(300);
}

pub fn report_card(p: &Peer) {
    let late = p.late_periods.load(Ordering::Relaxed);
    let over = p.mic_overflows.load(Ordering::Relaxed);
    println!(
        "  {}: late card periods {late}, mic overflows {over}",
        p.name
    );
    assert_eq!(
        over, 0,
        "{}: the engine stopped reading the microphone",
        p.name
    );
}

/// Starts a call between two fresh peers configured by `fa` / `fb`.
pub fn call(fa: impl FnOnce(&mut Settings), fb: impl FnOnce(&mut Settings)) -> (Peer, Peer) {
    let mut a = Peer::new("alice", WIRE_RATE, WIRE_RATE);
    let mut b = Peer::new("bob", WIRE_RATE, WIRE_RATE);
    a.configure(fa);
    b.configure(fb);
    befriend(&mut a, &mut b);
    connect(&a, &b, b.addr());
    sleep_ms(200);
    (a, b)
}

/// Received level of what `a` said starting at microphone sample `start`,
/// over `secs` seconds, skipping the first `settle` seconds of the segment.
/// The path latency is well below 0.3 s.
pub fn heard_level(b: &Peer, start: u64, secs: f32, settle: f32) -> f32 {
    let heard = b.heard();
    let from = start as usize + (WIRE_RATE as f32 * (settle + 0.3)) as usize;
    let to = (start as usize + (WIRE_RATE as f32 * (secs + 0.3)) as usize).min(heard.len());
    active_level_db(&heard[from..to], WIRE_RATE)
}
