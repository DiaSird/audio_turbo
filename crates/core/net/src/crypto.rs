//! Keys and the encryption of one session (Noise protocol, as in WireGuard).
//!
//! * [`Identity`]: this installation's long-term key pair. The private half
//!   never leaves the machine; the public half is shared with friends as a
//!   short text code.
//! * [`Session`]: the keys of one handshake, used to seal and open transport
//!   envelopes with an explicit nonce and a replay window.

use anyhow::{Context, bail};
use audio_turbo_protocol::envelope::{self, TAG_LEN};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use snow::params::{DHChoice, NoiseParams};
use snow::resolvers::{CryptoResolver, DefaultResolver};
use snow::{Builder, HandshakeState, StatelessTransportState};
use std::fmt;
use std::time::Instant;

/// Handshake pattern and primitives. IK: the initiator already knows the
/// responder's public key (from the friend list), so one round trip both
/// authenticates the two sides and agrees on fresh session keys.
const NOISE_PARAMS: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
/// Mixed into every handshake, so peers of other protocols or versions
/// cannot complete one with us.
const PROLOGUE: &[u8] = b"audio_turbo protocol 3";
/// Length of a Curve25519 key.
pub const KEY_LEN: usize = 32;

fn params() -> NoiseParams {
    // A constant string that is known to parse.
    #[allow(clippy::unwrap_used)]
    NOISE_PARAMS.parse().unwrap()
}

/// A friend's public key, shown to users as 44 base64 characters.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKey([u8; KEY_LEN]);

impl PublicKey {
    /// Parses a key code; surrounding whitespace is ignored.
    ///
    /// # Errors
    ///
    /// Fails when the code is not base64 of exactly 32 bytes.
    pub fn from_code(code: &str) -> anyhow::Result<Self> {
        let bytes = BASE64
            .decode(code.trim())
            .context("the key is not valid base64")?;
        Self::from_slice(&bytes)
    }

    fn from_slice(b: &[u8]) -> anyhow::Result<Self> {
        let Ok(key) = b.try_into() else {
            bail!("a key has {KEY_LEN} bytes, not {}", b.len());
        };
        Ok(Self(key))
    }

    /// The code users copy and paste.
    pub fn to_code(&self) -> String {
        BASE64.encode(self.0)
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_code())
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.to_code())
    }
}

/// This installation's long-term key pair.
#[derive(Clone)]
pub struct Identity {
    private: [u8; KEY_LEN],
    public: PublicKey,
}

impl Identity {
    /// Creates a new random key pair.
    ///
    /// # Errors
    ///
    /// Fails when the operating system cannot provide random bytes.
    pub fn generate() -> anyhow::Result<Self> {
        let pair = Builder::new(params()).generate_keypair()?;
        Self::from_private(&pair.private)
    }

    /// Restores a key pair from [`Identity::secret_code`].
    ///
    /// # Errors
    ///
    /// Fails when the code is not base64 of a 32-byte key.
    pub fn from_secret_code(code: &str) -> anyhow::Result<Self> {
        let bytes = BASE64
            .decode(code.trim())
            .context("the private key is not valid base64")?;
        Self::from_private(&bytes)
    }

    fn from_private(private: &[u8]) -> anyhow::Result<Self> {
        let Ok(private) = <[u8; KEY_LEN]>::try_from(private) else {
            bail!("a private key has {KEY_LEN} bytes");
        };
        let mut dh = DefaultResolver
            .resolve_dh(&DHChoice::Curve25519)
            .context("Curve25519 is unavailable")?;
        dh.set(&private);
        let public = PublicKey::from_slice(dh.pubkey())?;
        Ok(Self { private, public })
    }

    /// The private key as text, for storing on this machine only.
    pub fn secret_code(&self) -> String {
        BASE64.encode(self.private)
    }

    /// The public key friends need.
    pub fn public_key(&self) -> PublicKey {
        self.public
    }

    /// Starts a handshake with `remote` (Noise initiator).
    pub(crate) fn initiator(&self, remote: &PublicKey) -> anyhow::Result<HandshakeState> {
        Ok(Builder::new(params())
            .local_private_key(&self.private)?
            .remote_public_key(&remote.0)?
            .prologue(PROLOGUE)?
            .build_initiator()?)
    }

    /// Answers a handshake from anyone; the caller checks who it was.
    pub(crate) fn responder(&self) -> anyhow::Result<HandshakeState> {
        Ok(Builder::new(params())
            .local_private_key(&self.private)?
            .prologue(PROLOGUE)?
            .build_responder()?)
    }
}

/// Never prints the private key.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Identity({})", self.public)
    }
}

/// The remote static key a finished handshake message revealed.
pub(crate) fn remote_key(hs: &HandshakeState) -> Option<PublicKey> {
    PublicKey::from_slice(hs.get_remote_static()?).ok()
}

/// Messages a session may have in flight out of order. Older ones are
/// dropped as possible replays.
const REPLAY_WINDOW: u64 = 1024;

/// Remembers which nonces were received, like WireGuard (RFC 6479).
pub(crate) struct ReplayWindow {
    /// One more than the highest nonce received.
    next: u64,
    bits: [u64; (REPLAY_WINDOW / 64) as usize],
}

impl ReplayWindow {
    pub(crate) fn new() -> Self {
        Self {
            next: 0,
            bits: [0; (REPLAY_WINDOW / 64) as usize],
        }
    }

    /// Whether `n` was not received yet and is recent enough to check.
    pub(crate) fn is_fresh(&self, n: u64) -> bool {
        n >= self.next || (self.next - n < REPLAY_WINDOW && !self.bit(n))
    }

    /// Records `n` as received. Call only after `n` was authenticated.
    pub(crate) fn mark(&mut self, n: u64) {
        if n >= self.next {
            if n - self.next >= REPLAY_WINDOW {
                self.bits = [0; (REPLAY_WINDOW / 64) as usize];
            } else {
                for m in self.next..n {
                    self.set(m, false);
                }
            }
            self.next = n + 1;
        }
        self.set(n, true);
    }

    fn slot(n: u64) -> (usize, u64) {
        let i = n % REPLAY_WINDOW;
        ((i / 64) as usize, 1 << (i % 64))
    }

    fn bit(&self, n: u64) -> bool {
        let (w, m) = Self::slot(n);
        self.bits[w] & m != 0
    }

    fn set(&mut self, n: u64, on: bool) {
        let (w, m) = Self::slot(n);
        if on {
            self.bits[w] |= m;
        } else {
            self.bits[w] &= !m;
        }
    }
}

/// The keys of one completed handshake.
pub(crate) struct Session {
    transport: StatelessTransportState,
    /// Our index: incoming envelopes name it.
    pub(crate) local: u32,
    /// The peer's index: outgoing envelopes name it.
    remote: u32,
    next_nonce: u64,
    replay: ReplayWindow,
    pub(crate) created: Instant,
}

/// Why a transport envelope was not opened.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OpenError {
    /// Already received (a duplicate or a replay); not worth reacting to.
    Replayed,
    /// The authentication tag did not verify.
    Forged,
}

impl Session {
    pub(crate) fn new(hs: HandshakeState, local: u32, remote: u32, now: Instant) -> Option<Self> {
        Some(Self {
            transport: hs.into_stateless_transport_mode().ok()?,
            local,
            remote,
            next_nonce: 0,
            replay: ReplayWindow::new(),
            created: now,
        })
    }

    /// Encrypts an encoded packet into a transport envelope.
    pub(crate) fn seal(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
        let nonce = self.next_nonce;
        let mut d = envelope::transport_header(self.remote, nonce);
        let start = d.len();
        d.resize(start + plain.len() + TAG_LEN, 0);
        let (header, body) = d.split_at_mut(start);
        let n = self
            .transport
            .write_message_with_additional_data(nonce, header, plain, body)
            .ok()?;
        d.truncate(start + n);
        self.next_nonce += 1;
        Some(d)
    }

    /// Decrypts a transport envelope addressed to this session.
    pub(crate) fn open(
        &mut self,
        nonce: u64,
        header: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, OpenError> {
        if !self.replay.is_fresh(nonce) {
            return Err(OpenError::Replayed);
        }
        let mut plain = vec![0; ciphertext.len()];
        let n = self
            .transport
            .read_message_with_additional_data(nonce, header, ciphertext, &mut plain)
            .map_err(|_| OpenError::Forged)?;
        self.replay.mark(nonce);
        plain.truncate(n);
        Ok(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_codes_roundtrip() {
        let id = Identity::generate().unwrap();
        let code = id.public_key().to_code();
        assert_eq!(code.len(), 44);
        assert_eq!(
            PublicKey::from_code(&format!("  {code}\n")).unwrap(),
            id.public_key()
        );
        let restored = Identity::from_secret_code(&id.secret_code()).unwrap();
        assert_eq!(restored.public_key(), id.public_key(), "public key derived");
        assert!(PublicKey::from_code("not base64!").is_err());
        assert!(PublicKey::from_code("AAAA").is_err(), "too short");
        assert!(!format!("{id:?}").contains(&id.secret_code()));
    }

    #[test]
    fn replay_window() {
        let mut w = ReplayWindow::new();
        for n in [0, 2, 1, 5] {
            assert!(w.is_fresh(n), "{n}");
            w.mark(n);
        }
        for n in [0, 1, 2, 5] {
            assert!(!w.is_fresh(n), "{n} accepted twice");
        }
        assert!(w.is_fresh(3) && w.is_fresh(4), "late but new");
        w.mark(5 + REPLAY_WINDOW);
        assert!(!w.is_fresh(5), "too old to check");
        assert!(
            w.is_fresh(4 + REPLAY_WINDOW),
            "inside the window, never seen"
        );
        // A big jump clears the slots that are reused.
        w.mark(10 * REPLAY_WINDOW);
        assert!(w.is_fresh(10 * REPLAY_WINDOW - 1));
    }
}
