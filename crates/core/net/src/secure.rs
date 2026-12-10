//! Encrypted sessions with friends: the Noise IK handshake, session lifetime,
//! retries and recovery.
//!
//! This is pure state. It never touches the socket or the clock: callers pass
//! `now` in and send the datagrams it returns, after releasing its lock.
//!
//! ```text
//! initiator                                    responder
//!   | -- Init(index i, e, s, timestamp) ------> |  checks s is a friend
//!   | <------------- Response(index r, e) ----- |  session (r -> i)
//!   |  session (i -> r)                         |
//!   | <=========== Transport(index, nonce) ===> |
//! ```
//!
//! * Packets sent while no session exists wait in a short queue (voice frames
//!   are dropped instead: they are stale by the time a session exists).
//! * Both sides may start a handshake at the same moment (both punch when a
//!   friend is added). The side with the smaller public key keeps its own
//!   attempt and ignores the other one.
//! * A session is replaced by a new handshake after [`REKEY_AFTER`]; the
//!   previous one still opens packets that were already in flight.
//! * A transport packet no session can open (the peer restarted, or lost our
//!   last response) starts a new handshake, at most once per [`RETRY`].
//! * A handshake init carries a timestamp that must grow; a recorded init
//!   sent again by an attacker is ignored.

use crate::crypto::{Identity, OpenError, PublicKey, Session, remote_key};
use audio_turbo_protocol::envelope::{self, Envelope};
use snow::HandshakeState;
use snow::resolvers::{CryptoResolver, DefaultResolver};
use snow::types::Random;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// An unanswered handshake init is sent again after this long.
pub(crate) const RETRY: Duration = Duration::from_secs(1);
/// A handshake (and the packets waiting for it) is abandoned after this long.
pub(crate) const GIVE_UP: Duration = Duration::from_secs(5);
/// A new handshake replaces a session this old.
pub(crate) const REKEY_AFTER: Duration = Duration::from_secs(120);
/// A session this old is no longer used at all.
pub(crate) const REJECT_AFTER: Duration = Duration::from_secs(180);
/// A friend counts as online while authenticated packets keep arriving; the
/// hole-punching keepalive alone arrives every
/// [`PUNCH_INTERVAL`](crate::punch::PUNCH_INTERVAL).
pub(crate) const ONLINE_FOR: Duration = Duration::from_secs(25);
/// Packets waiting for a handshake; older ones are dropped.
const QUEUE_MAX: usize = 64;
/// Largest handshake message handled.
const HANDSHAKE_MAX: usize = 256;

/// Datagrams to send, with their destination.
pub(crate) type Datagrams = Vec<(Vec<u8>, SocketAddr)>;

/// The result of [`Secure::open`].
#[derive(Default)]
pub(crate) struct Opened {
    /// Handshake answers and packets that were waiting for the session.
    pub(crate) send: Datagrams,
    /// The decrypted packet, if the datagram carried one.
    pub(crate) packet: Option<Vec<u8>>,
}

/// Our handshake in flight.
struct Pending {
    hs: HandshakeState,
    local: u32,
    to: SocketAddr,
    started: Instant,
    sent: Instant,
}

struct Friend {
    /// Address from the friend list.
    addr: SocketAddr,
    /// Where authenticated packets last came from.
    endpoint: Option<SocketAddr>,
    current: Option<Session>,
    previous: Option<Session>,
    pending: Option<Pending>,
    /// Encoded packets waiting for a session.
    queue: VecDeque<Vec<u8>>,
    /// Newest init timestamp accepted from this friend.
    last_timestamp: u64,
    /// Last recovery handshake, which is rate limited.
    last_recovery: Option<Instant>,
    /// When an authenticated packet last arrived.
    last_seen: Option<Instant>,
}

impl Friend {
    fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            endpoint: None,
            current: None,
            previous: None,
            pending: None,
            queue: VecDeque::new(),
            last_timestamp: 0,
            last_recovery: None,
            last_seen: None,
        }
    }

    /// Our indices of this friend's sessions and handshake.
    fn indices(&self) -> impl Iterator<Item = u32> + '_ {
        let sessions = [&self.current, &self.previous];
        sessions
            .into_iter()
            .flatten()
            .map(|s| s.local)
            .chain(self.pending.as_ref().map(|p| p.local))
    }

    fn matches(&self, a: SocketAddr) -> bool {
        self.addr == a || self.endpoint == Some(a)
    }

    fn same_ip(&self, a: SocketAddr) -> bool {
        self.addr.ip() == a.ip() || self.endpoint.is_some_and(|e| e.ip() == a.ip())
    }
}

/// All encrypted sessions of this node.
pub(crate) struct Secure {
    identity: Identity,
    friends: HashMap<PublicKey, Friend>,
    /// Our session and handshake indices, and whose they are.
    indices: HashMap<u32, PublicKey>,
    /// Newest timestamp we put in an init.
    last_timestamp: u64,
    rng: Box<dyn Random>,
}

impl Secure {
    pub(crate) fn new(identity: Identity) -> anyhow::Result<Self> {
        let rng = DefaultResolver
            .resolve_rng()
            .ok_or_else(|| anyhow::anyhow!("no random number generator"))?;
        Ok(Self {
            identity,
            friends: HashMap::new(),
            indices: HashMap::new(),
            last_timestamp: 0,
            rng,
        })
    }

    pub(crate) fn public_key(&self) -> PublicKey {
        self.identity.public_key()
    }

    /// Whether the friend with `key` was heard from in the last
    /// [`ONLINE_FOR`].
    pub(crate) fn is_online(&self, key: &PublicKey, now: Instant) -> bool {
        self.friends
            .get(key)
            .and_then(|f| f.last_seen)
            .is_some_and(|t| now.saturating_duration_since(t) < ONLINE_FOR)
    }

    /// Replaces the friend list. Sessions with friends that stay are kept.
    pub(crate) fn set_friends(&mut self, list: impl IntoIterator<Item = (SocketAddr, PublicKey)>) {
        let own = self.public_key();
        let mut next: HashMap<PublicKey, Friend> = HashMap::new();
        for (addr, key) in list {
            // Our own key would make both sides "win" crossed handshakes.
            if key == own {
                continue;
            }
            let mut f = self
                .friends
                .remove(&key)
                .unwrap_or_else(|| Friend::new(addr));
            f.addr = addr;
            next.insert(key, f);
        }
        for gone in self.friends.values() {
            for i in gone.indices() {
                self.indices.remove(&i);
            }
        }
        self.friends = next;
    }

    /// Encrypts an encoded packet for `to`. Without a session yet, starts a
    /// handshake, and the packet waits for it when `queue` is set.
    ///
    /// # Errors
    ///
    /// Fails when `to` is not a friend with a key.
    pub(crate) fn seal(
        &mut self,
        plain: &[u8],
        to: SocketAddr,
        queue: bool,
        now: Instant,
    ) -> anyhow::Result<Datagrams> {
        let key = self
            .friend_for(to)
            .ok_or_else(|| anyhow::anyhow!("{to} is not a friend with an encryption key"))?;
        self.expire(key, now);
        let mut out = Datagrams::new();
        let Some(f) = self.friends.get_mut(&key) else {
            return Ok(out);
        };
        let rekey = match &mut f.current {
            Some(s) => {
                if let Some(d) = s.seal(plain) {
                    out.push((d, to));
                }
                now.duration_since(s.created) >= REKEY_AFTER
            }
            None => {
                if queue {
                    if f.queue.len() == QUEUE_MAX {
                        f.queue.pop_front();
                    }
                    f.queue.push_back(plain.to_vec());
                }
                true
            }
        };
        if rekey && f.pending.is_none() {
            out.extend(self.start_handshake(key, to, now, now));
        }
        Ok(out)
    }

    /// Handles a received datagram.
    pub(crate) fn open(&mut self, d: &[u8], from: SocketAddr, now: Instant) -> Opened {
        match Envelope::parse(d) {
            Some(Envelope::Init { sender, noise }) => self.on_init(sender, noise, from, now),
            Some(Envelope::Response {
                sender,
                receiver,
                noise,
            }) => self.on_response(sender, receiver, noise, from, now),
            Some(Envelope::Transport {
                receiver,
                nonce,
                header,
                ciphertext,
            }) => self.on_transport(receiver, nonce, header, ciphertext, from, now),
            None => Opened::default(),
        }
    }

    /// Retries and expiry; call a few times per second.
    pub(crate) fn tick(&mut self, now: Instant) -> Datagrams {
        let keys: Vec<PublicKey> = self.friends.keys().copied().collect();
        let mut out = Datagrams::new();
        for key in keys {
            self.expire(key, now);
            let Some(f) = self.friends.get_mut(&key) else {
                continue;
            };
            let Some(p) = &f.pending else { continue };
            let (local, to, started, sent) = (p.local, p.to, p.started, p.sent);
            if now.duration_since(started) >= GIVE_UP {
                f.pending = None;
                f.queue.clear();
                self.indices.remove(&local);
            } else if now.duration_since(sent) >= RETRY {
                // A fresh init: the old one cannot be sent twice.
                self.indices.remove(&local);
                out.extend(self.start_handshake(key, to, started, now));
            }
        }
        out
    }

    /// The friend `to` belongs to: an exact address first, then the same IP
    /// (the peer's router or VPN may have changed its port).
    fn friend_for(&self, to: SocketAddr) -> Option<PublicKey> {
        let find = |pred: &dyn Fn(&Friend) -> bool| {
            self.friends.iter().find(|(_, f)| pred(f)).map(|(k, _)| *k)
        };
        find(&|f| f.matches(to)).or_else(|| find(&|f| f.same_ip(to)))
    }

    /// Drops sessions older than [`REJECT_AFTER`].
    fn expire(&mut self, key: PublicKey, now: Instant) {
        let Some(f) = self.friends.get_mut(&key) else {
            return;
        };
        for slot in [&mut f.current, &mut f.previous] {
            if slot
                .as_ref()
                .is_some_and(|s| now.duration_since(s.created) >= REJECT_AFTER)
            {
                if let Some(s) = slot.take() {
                    self.indices.remove(&s.local);
                }
            }
        }
    }

    fn new_index(&mut self, key: PublicKey) -> u32 {
        loop {
            let mut b = [0_u8; 4];
            // A failing system RNG also fails the handshake right after.
            let _ = self.rng.try_fill_bytes(&mut b);
            let i = u32::from_le_bytes(b);
            if let Entry::Vacant(e) = self.indices.entry(i) {
                e.insert(key);
                return i;
            }
        }
    }

    /// Nanoseconds since 1970, strictly growing.
    fn next_timestamp(&mut self) -> u64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        self.last_timestamp = now.max(self.last_timestamp + 1);
        self.last_timestamp
    }

    /// Builds an init for `key` and records it as pending.
    fn start_handshake(
        &mut self,
        key: PublicKey,
        to: SocketAddr,
        started: Instant,
        now: Instant,
    ) -> Option<(Vec<u8>, SocketAddr)> {
        let mut hs = self.identity.initiator(&key).ok()?;
        let timestamp = self.next_timestamp();
        let mut msg = [0_u8; HANDSHAKE_MAX];
        let n = hs.write_message(&timestamp.to_le_bytes(), &mut msg).ok()?;
        let local = self.new_index(key);
        let f = self.friends.get_mut(&key)?;
        f.pending = Some(Pending {
            hs,
            local,
            to,
            started,
            sent: now,
        });
        Some((envelope::init(local, &msg[..n]), to))
    }

    fn on_init(&mut self, sender: u32, noise: &[u8], from: SocketAddr, now: Instant) -> Opened {
        let mut out = Opened::default();
        let Ok(mut hs) = self.identity.responder() else {
            return out;
        };
        let mut payload = [0_u8; HANDSHAKE_MAX];
        let Ok(n) = hs.read_message(noise, &mut payload) else {
            return out;
        };
        let Some(key) = remote_key(&hs) else {
            return out;
        };
        let we_win = self.public_key() < key;
        let Some(f) = self.friends.get_mut(&key) else {
            return out; // A stranger.
        };
        let timestamp = payload[..n].try_into().map_or(0, u64::from_le_bytes);
        // From an unexpected IP, a replayed init, or a crossed init we win.
        if f.addr.ip() != from.ip() || timestamp <= f.last_timestamp {
            return out;
        }
        if f.pending.is_some() && we_win {
            return out;
        }
        f.last_timestamp = timestamp;
        if let Some(p) = f.pending.take() {
            self.indices.remove(&p.local);
        }
        let mut msg = [0_u8; HANDSHAKE_MAX];
        let Ok(n) = hs.write_message(&[], &mut msg) else {
            return out;
        };
        let local = self.new_index(key);
        out.send
            .push((envelope::response(local, sender, &msg[..n]), from));
        match Session::new(hs, local, sender, now) {
            Some(s) => out.send.extend(self.install(key, s, from)),
            None => {
                self.indices.remove(&local);
            }
        }
        out
    }

    fn on_response(
        &mut self,
        sender: u32,
        receiver: u32,
        noise: &[u8],
        from: SocketAddr,
        now: Instant,
    ) -> Opened {
        let mut out = Opened::default();
        let Some(&key) = self.indices.get(&receiver) else {
            return out;
        };
        let Some(f) = self.friends.get_mut(&key) else {
            return out;
        };
        let Some(mut p) = f.pending.take_if(|p| p.local == receiver) else {
            return out;
        };
        let mut payload = [0_u8; HANDSHAKE_MAX];
        if p.hs.read_message(noise, &mut payload).is_err() {
            f.pending = Some(p); // A forgery; keep waiting for the real one.
            return out;
        }
        match Session::new(p.hs, receiver, sender, now) {
            Some(s) => out.send = self.install(key, s, from),
            None => {
                self.indices.remove(&receiver);
            }
        }
        out
    }

    fn on_transport(
        &mut self,
        receiver: u32,
        nonce: u64,
        header: &[u8],
        ciphertext: &[u8],
        from: SocketAddr,
        now: Instant,
    ) -> Opened {
        let mut out = Opened::default();
        if let Some(&key) = self.indices.get(&receiver) {
            self.expire(key, now);
            if let Some(f) = self.friends.get_mut(&key) {
                let session = [&mut f.current, &mut f.previous]
                    .into_iter()
                    .flatten()
                    .find(|s| s.local == receiver);
                match session.map(|s| s.open(nonce, header, ciphertext)) {
                    Some(Ok(plain)) => {
                        f.endpoint = Some(from);
                        f.last_seen = Some(now);
                        out.packet = Some(plain);
                        return out;
                    }
                    Some(Err(OpenError::Replayed)) => return out,
                    Some(Err(OpenError::Forged)) | None => {}
                }
            }
        }
        out.send.extend(self.recover(from, now));
        out
    }

    /// Starts a handshake with the friend at `from` after a packet no
    /// session could open.
    fn recover(&mut self, from: SocketAddr, now: Instant) -> Option<(Vec<u8>, SocketAddr)> {
        let key = self.friend_for(from)?;
        let f = self.friends.get_mut(&key)?;
        let recent = f
            .last_recovery
            .is_some_and(|t| now.duration_since(t) < RETRY);
        if f.pending.is_some() || recent {
            return None;
        }
        f.last_recovery = Some(now);
        self.start_handshake(key, from, now, now)
    }

    /// Makes `s` the current session and sends what was waiting for it.
    fn install(&mut self, key: PublicKey, s: Session, to: SocketAddr) -> Datagrams {
        let Some(f) = self.friends.get_mut(&key) else {
            return Datagrams::new();
        };
        if let Some(old) = f.previous.take() {
            self.indices.remove(&old.local);
        }
        f.last_seen = Some(s.created);
        f.previous = f.current.replace(s);
        f.endpoint = Some(to);
        let queued: Vec<Vec<u8>> = f.queue.drain(..).collect();
        let Some(s) = f.current.as_mut() else {
            return Datagrams::new();
        };
        queued
            .iter()
            .filter_map(|p| s.seal(p))
            .map(|d| (d, to))
            .collect()
    }
}

#[cfg(test)]
#[path = "secure_tests.rs"]
mod tests;
