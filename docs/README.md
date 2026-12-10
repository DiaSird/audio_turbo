# audio_turbo specification

audio_turbo is a peer-to-peer text and voice chat for Windows. Two people
connect directly by IP address (over a VPN or LAN). There is no server.

![Overview: two PCs talking directly over UDP](images/overview.svg)

## Documents

| Document | Contents |
| --- | --- |
| [Architecture](architecture.md) | Crates, threads, shared state, data flow |
| [Audio pipeline](audio-pipeline.md) | Capture, DSP chains, automatic volume, limiter, gate, resampling, jitter buffer, playback |
| [Network protocol](protocol.md) | Packet format, call signalling state machine, voice transport, image transfer |
| [Testing](testing.md) | Virtual sound cards, impairing relay, what each test proves |

## Key numbers

| Item | Value |
| --- | --- |
| Transport | UDP, default port `47015` |
| Encryption | Noise `IK_25519_ChaChaPoly_BLAKE2s` (as WireGuard), re-keyed every 2 min |
| Presence | encrypted ping every 10 s; online while heard within 25 s |
| Voice format on the wire | 48 kHz, mono, 16-bit PCM, uncompressed |
| Frame length | 10 ms (480 samples, 1000-byte encrypted datagram) |
| Voice bandwidth | about 0.8 Mbit/s per direction (100 packets/s) |
| Default jitter buffer | 60 ms (prefill = 60 / 10 + 1 = 7 frames), grows by up to 200 ms on bad networks |
| Volume range | 0 – 500 % for microphone and speaker |
| Automatic volume target | -20 dBFS speech, +30 dB / -15 dB gain range |
| Protocol version | 3 (encrypted; incompatible with versions 1 and 2) |
| Largest image | 4 MiB, sent in 1024-byte chunks |
| Largest datagram | 1101 bytes (limit 1232), so VPN links with MTU 1280 do not fragment |

## Design goals

1. **Coexist with meeting apps.** The app opens devices in shared mode and
   follows the Windows default device, so Zoom, Teams or Discord can use the
   same headset at the same time.
2. **No server.** Peer to peer: friends are identified by IP address and
   packets go directly between the PCs (over a VPN, a LAN, or through home
   routers by hole punching). Packets from addresses that are not in the
   friend list are dropped.
3. **Good sound on cheap hardware.** A clean-up chain (high-pass, neural noise
   suppression, presence boost) and automatic volume make a cheap earphone
   microphone sound clear, even when the talker moves away from it.
4. **Real-time settings.** Every setting is applied on the next UI frame.
5. **Usable as a library.** `audio_turbo_core` runs without the GUI.
