//! Impairing UDP relay that sits between two peers.

use super::Rng;
use audio_turbo_core::dsp::FRAME_SAMPLES;
use audio_turbo_core::protocol::envelope::TRANSPORT_OVERHEAD;
use audio_turbo_core::protocol::{Envelope, Packet};
use std::collections::BinaryHeap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Datagram filter for [`Relay`]: `(direction a->b, datagram) -> keep`.
pub type Filter = Box<dyn FnMut(bool, &[u8]) -> bool + Send>;

/// Impairment applied by a [`Relay`].
#[derive(Clone, Copy)]
pub struct Impairment {
    /// Fixed one-way delay.
    pub base_delay: Duration,
    /// Extra uniformly distributed delay (causes reordering).
    pub jitter: Duration,
    /// Probability that a datagram is delivered twice.
    pub duplicate: f32,
}

impl Impairment {
    pub const NONE: Self = Self {
        base_delay: Duration::ZERO,
        jitter: Duration::ZERO,
        duplicate: 0.0,
    };
}

/// Counters of a [`Relay`].
#[derive(Default)]
pub struct RelayStats {
    pub forwarded: AtomicU64,
    pub dropped: AtomicU64,
    pub duplicated: AtomicU64,
    pub reordered: AtomicU64,
    /// Worst lateness of a forward versus its scheduled time, in microseconds
    /// (the relay's own scheduling error, added on top of the impairment).
    pub max_late_us: AtomicU64,
}

/// A UDP "network" between peers `a` and `b` that delays, reorders,
/// duplicates and filters datagrams, like a real (VPN) path.
///
/// `a` must dial [`Relay::addr_for_a`] to reach `b`, and vice versa. Each side
/// uses its own socket, so replies are mapped back correctly.
pub struct Relay {
    pub addr_for_a: SocketAddr,
    pub addr_for_b: SocketAddr,
    pub stats: Arc<RelayStats>,
    stop: Arc<AtomicBool>,
}

struct Pending {
    due: Instant,
    order: u64,
    a_to_b: bool,
    data: Vec<u8>,
}

impl PartialEq for Pending {
    fn eq(&self, o: &Self) -> bool {
        (self.due, self.order) == (o.due, o.order)
    }
}
impl Eq for Pending {}
impl PartialOrd for Pending {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Pending {
    // Min-heap on (due, order).
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (o.due, o.order).cmp(&(self.due, self.order))
    }
}

impl Relay {
    pub fn new(a: SocketAddr, b: SocketAddr, imp: Impairment, mut filter: Filter) -> Self {
        let sock_a = UdpSocket::bind("127.0.0.1:0").unwrap(); // faces a
        let sock_b = UdpSocket::bind("127.0.0.1:0").unwrap(); // faces b
        let addr_for_a = sock_a.local_addr().unwrap();
        let addr_for_b = sock_b.local_addr().unwrap();
        let stats = Arc::new(RelayStats::default());
        let stop = Arc::new(AtomicBool::new(false));

        // One blocking receiver per socket: socket read timeouts are too
        // coarse on Windows to schedule datagrams with millisecond accuracy.
        let (tx, rx) = crossbeam_channel::unbounded::<(bool, Vec<u8>)>();
        for (sock, a_to_b) in [(&sock_a, true), (&sock_b, false)] {
            let sock = sock.try_clone().unwrap();
            sock.set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            let (tx, stp) = (tx.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                let mut buf = [0_u8; 2048];
                while !stp.load(Ordering::Relaxed) {
                    if let Ok((n, _)) = sock.recv_from(&mut buf) {
                        let _ = tx.send((a_to_b, buf[..n].to_vec()));
                    }
                }
            });
        }

        let (st, stp) = (Arc::clone(&stats), Arc::clone(&stop));
        std::thread::Builder::new()
            .name("relay".into())
            .spawn(move || {
                let mut rng = Rng::new(0xC0FFEE);
                let mut queue = BinaryHeap::new();
                let mut order = 0_u64;
                let mut last_sent_order = [0_u64; 2];
                while !stp.load(Ordering::Relaxed) {
                    while let Ok((a_to_b, data)) = rx.try_recv() {
                        if !filter(a_to_b, &data) {
                            st.dropped.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        let copies = if rng.unit() < imp.duplicate { 2 } else { 1 };
                        if copies == 2 {
                            st.duplicated.fetch_add(1, Ordering::Relaxed);
                        }
                        for _ in 0..copies {
                            order += 1;
                            let extra = imp.jitter.mul_f32(rng.unit());
                            queue.push(Pending {
                                due: Instant::now() + imp.base_delay + extra,
                                order,
                                a_to_b,
                                data: data.clone(),
                            });
                        }
                    }
                    while queue
                        .peek()
                        .is_some_and(|p: &Pending| p.due <= Instant::now())
                    {
                        let p = queue.pop().unwrap();
                        let late = Instant::now().duration_since(p.due).as_micros() as u64;
                        st.max_late_us.fetch_max(late, Ordering::Relaxed);
                        let dir = p.a_to_b as usize;
                        if p.order < last_sent_order[dir] {
                            st.reordered.fetch_add(1, Ordering::Relaxed);
                        }
                        last_sent_order[dir] = last_sent_order[dir].max(p.order);
                        let (sock, to) = if p.a_to_b { (&sock_b, b) } else { (&sock_a, a) };
                        let _ = sock.send_to(&p.data, to);
                        st.forwarded.fetch_add(1, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_micros(500));
                }
            })
            .unwrap();
        Self {
            addr_for_a,
            addr_for_b,
            stats,
            stop,
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Length of the packet sealed in a transport datagram; `None` for
/// handshakes. The relay cannot read the packet: it is encrypted.
pub fn sealed_len(d: &[u8]) -> Option<usize> {
    matches!(Envelope::parse(d), Some(Envelope::Transport { .. }))
        .then(|| d.len() - TRANSPORT_OVERHEAD)
}

/// Whether `d` carries a voice frame (recognisable by its size alone).
pub fn is_voice(d: &[u8]) -> bool {
    let voice = Packet::Voice {
        seq: 0,
        samples: vec![0; FRAME_SAMPLES],
    };
    sealed_len(d) == Some(voice.encode().len())
}

/// Whether `d` carries a packet without payload: Accept, Decline, Hangup or
/// Keepalive (they look alike once encrypted).
pub fn is_bare_signal(d: &[u8]) -> bool {
    sealed_len(d) == Some(Packet::Accept.encode().len())
}
