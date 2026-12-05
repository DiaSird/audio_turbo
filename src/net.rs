//! UDP によるメッセージ・ボイスチャット。
//!
//! 暗号化はしないので、インターネット越しは VPN（Tailscale / WireGuard 等）経由を推奨。
//! フレンド一覧に登録された IP 以外からのパケットは無視する。

use crate::audio::Shared;
use crate::protocol::Packet;
use crossbeam_channel::{Receiver, Sender};
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEEPALIVE: Duration = Duration::from_secs(1);
const PEER_TIMEOUT: Duration = Duration::from_secs(10);
const RING_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallState {
    Idle,
    /// 自分が発信中
    Outgoing(SocketAddr),
    /// 着信中（応答待ち）
    Incoming(SocketAddr, String),
    Active(SocketAddr),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetEvent {
    Message { from: SocketAddr, name: String, text: String },
    Invite { from: SocketAddr, name: String },
    CallStarted(SocketAddr),
    /// 通話終了・拒否・タイムアウト
    CallEnded { peer: SocketAddr, reason: String },
}

struct Inner {
    socket: UdpSocket,
    shared: Arc<Shared>,
    call: Mutex<(CallState, Instant)>,
    allowed: Mutex<HashSet<IpAddr>>,
    events: Sender<NetEvent>,
    stop: Arc<AtomicBool>,
    display_name: Mutex<String>,
}

#[derive(Clone)]
pub struct Net {
    inner: Arc<Inner>,
}

/// "IP:ポート" を解決。ポート省略時は既定ポート。
pub fn resolve(addr: &str) -> anyhow::Result<SocketAddr> {
    let addr = addr.trim();
    if let Ok(ip) = addr.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, crate::settings::DEFAULT_PORT));
    }
    addr.to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow::anyhow!("アドレスを解決できません: {addr}"))
}

impl Net {
    pub fn start(
        port: u16,
        shared: Arc<Shared>,
        voice_rx: Receiver<Vec<i16>>,
        events: Sender<NetEvent>,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", port))?;
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let inner = Arc::new(Inner {
            socket,
            shared,
            call: Mutex::new((CallState::Idle, Instant::now())),
            allowed: Mutex::new(HashSet::new()),
            events,
            stop,
            display_name: Mutex::new(String::new()),
        });
        let rx = inner.clone();
        std::thread::Builder::new().name("net-recv".into()).spawn(move || recv_loop(rx))?;
        let tx = inner.clone();
        std::thread::Builder::new().name("net-voice".into()).spawn(move || voice_loop(tx, voice_rx))?;
        Ok(Self { inner })
    }

    pub fn local_port(&self) -> Option<u16> {
        self.inner.socket.local_addr().ok().map(|a| a.port())
    }

    pub fn set_display_name(&self, name: &str) {
        *self.inner.display_name.lock().unwrap() = name.to_string();
    }

    /// 受信を許可するフレンドの IP 一覧を更新。
    pub fn set_allowed(&self, addrs: impl IntoIterator<Item = SocketAddr>) {
        *self.inner.allowed.lock().unwrap() = addrs.into_iter().map(|a| a.ip()).collect();
    }

    pub fn call_state(&self) -> CallState {
        self.inner.call.lock().unwrap().0.clone()
    }

    pub fn send_message(&self, to: SocketAddr, text: &str) -> anyhow::Result<()> {
        let from = self.inner.display_name.lock().unwrap().clone();
        self.inner.send(&Packet::Text { from, text: text.to_string() }, to)
    }

    /// ボイスチャット開始（招待送信）。
    pub fn start_call(&self, to: SocketAddr) -> anyhow::Result<()> {
        let mut c = self.inner.call.lock().unwrap();
        if c.0 != CallState::Idle {
            anyhow::bail!("すでに通話中です");
        }
        let from = self.inner.display_name.lock().unwrap().clone();
        self.inner.send(&Packet::Invite { from }, to)?;
        *c = (CallState::Outgoing(to), Instant::now());
        Ok(())
    }

    pub fn accept_call(&self) -> anyhow::Result<()> {
        let mut c = self.inner.call.lock().unwrap();
        let CallState::Incoming(peer, _) = c.0 else {
            anyhow::bail!("着信がありません");
        };
        self.inner.send(&Packet::Accept, peer)?;
        *c = (CallState::Active(peer), Instant::now());
        drop(c);
        self.inner.set_active(true);
        let _ = self.inner.events.send(NetEvent::CallStarted(peer));
        Ok(())
    }

    /// 発信取消・着信拒否・通話終了。
    pub fn hangup(&self) {
        let mut c = self.inner.call.lock().unwrap();
        let pkt_peer = match &c.0 {
            CallState::Idle => None,
            CallState::Incoming(p, _) => Some((Packet::Decline, *p)),
            CallState::Outgoing(p) | CallState::Active(p) => Some((Packet::Hangup, *p)),
        };
        *c = (CallState::Idle, Instant::now());
        drop(c);
        self.inner.set_active(false);
        if let Some((pkt, peer)) = pkt_peer {
            let _ = self.inner.send(&pkt, peer);
            let _ = self.inner.events.send(NetEvent::CallEnded { peer, reason: "通話を終了しました".into() });
        }
    }
}

impl Inner {
    fn send(&self, p: &Packet, to: SocketAddr) -> anyhow::Result<()> {
        self.socket.send_to(&p.encode(), to)?;
        Ok(())
    }

    fn set_active(&self, on: bool) {
        self.shared.jitter.lock().unwrap().reset();
        self.shared.in_call.store(on, Ordering::Relaxed);
    }

    fn end_call(&self, peer: SocketAddr, reason: &str) {
        *self.call.lock().unwrap() = (CallState::Idle, Instant::now());
        self.set_active(false);
        let _ = self.events.send(NetEvent::CallEnded { peer, reason: reason.into() });
    }

    fn handle(&self, pkt: Packet, from: SocketAddr) {
        let state = self.call.lock().unwrap().0.clone();
        match pkt {
            Packet::Text { from: name, text } => {
                let _ = self.events.send(NetEvent::Message { from, name, text });
            }
            Packet::Invite { from: name } => match state {
                CallState::Idle => {
                    *self.call.lock().unwrap() = (CallState::Incoming(from, name.clone()), Instant::now());
                    let _ = self.events.send(NetEvent::Invite { from, name });
                }
                // 互いに同時発信した場合は即接続
                CallState::Outgoing(p) if p == from => {
                    let _ = self.send(&Packet::Accept, from);
                    *self.call.lock().unwrap() = (CallState::Active(from), Instant::now());
                    self.set_active(true);
                    let _ = self.events.send(NetEvent::CallStarted(from));
                }
                CallState::Active(p) if p == from => {
                    let _ = self.send(&Packet::Accept, from);
                }
                _ => {
                    let _ = self.send(&Packet::Decline, from);
                }
            },
            Packet::Accept => {
                if state == CallState::Outgoing(from) {
                    *self.call.lock().unwrap() = (CallState::Active(from), Instant::now());
                    self.set_active(true);
                    let _ = self.events.send(NetEvent::CallStarted(from));
                }
            }
            Packet::Decline => {
                if state == CallState::Outgoing(from) {
                    self.end_call(from, "相手がボイスチャットを拒否しました");
                }
            }
            Packet::Hangup => match state {
                CallState::Active(p) | CallState::Outgoing(p) | CallState::Incoming(p, _) if p == from => {
                    self.end_call(from, "相手が通話を終了しました");
                }
                _ => {}
            },
            Packet::Keepalive => {
                if state == CallState::Active(from) {
                    self.call.lock().unwrap().1 = Instant::now();
                }
            }
            Packet::Voice { seq, samples } => {
                if state == CallState::Active(from) {
                    self.call.lock().unwrap().1 = Instant::now();
                    self.shared.jitter.lock().unwrap().push(seq, samples);
                }
            }
        }
    }

    /// タイムアウト・キープアライブ。
    fn tick(&self, last_keepalive: &mut Instant) {
        let (state, since) = self.call.lock().unwrap().clone();
        match state {
            CallState::Active(p) => {
                if since.elapsed() > PEER_TIMEOUT {
                    let _ = self.send(&Packet::Hangup, p);
                    self.end_call(p, "接続がタイムアウトしました");
                } else if last_keepalive.elapsed() >= KEEPALIVE {
                    *last_keepalive = Instant::now();
                    let _ = self.send(&Packet::Keepalive, p);
                }
            }
            CallState::Outgoing(p) if since.elapsed() > RING_TIMEOUT => {
                let _ = self.send(&Packet::Hangup, p);
                self.end_call(p, "相手が応答しませんでした");
            }
            CallState::Incoming(p, _) if since.elapsed() > RING_TIMEOUT => {
                self.end_call(p, "不在着信");
            }
            _ => {}
        }
    }
}

fn recv_loop(inner: Arc<Inner>) {
    let mut buf = [0u8; 2048];
    let mut last_keepalive = Instant::now();
    while !inner.stop.load(Ordering::Relaxed) {
        match inner.socket.recv_from(&mut buf) {
            Ok((n, from)) => {
                if inner.allowed.lock().unwrap().contains(&from.ip())
                    && let Some(pkt) = Packet::decode(&buf[..n])
                {
                    inner.handle(pkt, from);
                }
            }
            // タイムアウト、または Windows の ICMP 到達不能（WSAECONNRESET）は無視
            Err(_) => {}
        }
        inner.tick(&mut last_keepalive);
    }
}

fn voice_loop(inner: Arc<Inner>, voice_rx: Receiver<Vec<i16>>) {
    let mut seq: u32 = 0;
    let mut current_peer = None;
    while !inner.stop.load(Ordering::Relaxed) {
        let Ok(samples) = voice_rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        let peer = match inner.call.lock().unwrap().0 {
            CallState::Active(p) => p,
            _ => continue,
        };
        if current_peer != Some(peer) {
            current_peer = Some(peer);
            seq = 0;
        }
        let _ = inner.send(&Packet::Voice { seq, samples }, peer);
        seq = seq.wrapping_add(1);
    }
}
