# Network protocol

Everything travels over one UDP socket (default port `47015`) directly
between the two PCs: peer to peer, with no server in between. Every packet
is **encrypted and authenticated** with the Noise protocol, the construction
WireGuard uses (see [Encryption](#encryption)). Over the internet, either use
a [direct connection](#direct-connection-without-a-vpn) or a VPN such as
Tailscale (useful where direct connections are blocked).

## Who may talk to us

A friend entry is an address **and a public key**. Only a peer that proves it
holds the private half of that key, from that friend's IP address, can set up
a session; everything else is dropped without an answer.

```mermaid
flowchart LR
    dg["datagram from IP:port"] --> env{"'AT', version 3,<br/>known envelope kind?"}
    env -- no --> drop1["drop silently"]
    env -- "handshake init" --> hs{"key is a friend's,<br/>from that friend's IP,<br/>timestamp newer?"}
    hs -- no --> drop2["drop silently"]
    hs -- yes --> resp["answer, new session"]
    env -- transport --> open{"session index known<br/>and tag verifies?"}
    open -- "no" --> rec["drop; maybe start a<br/>handshake (peer restarted)"]
    open -- "already seen" --> drop3["drop (replay)"]
    open -- yes --> decode{"packet valid<br/>for its type?"}
    decode -- no --> drop4["drop silently"]
    decode -- yes --> handle["handle packet"]
```

* The IP must match the friend entry; the **port** may differ, because NATs
  and VPNs rewrite the source port. Replies go to the address the last
  authenticated packet came from.
* During a call the peer's address is updated from every packet that comes
  in (`follow_peer`), so a NAT rebinding in the middle of a call does not cut
  the audio.

## Encryption

Each installation creates a Curve25519 key pair on first start and keeps the
private key in `%APPDATA%\audio_turbo\identity.key` (separate from
`settings.json`, so sharing the settings never leaks it). The public key is
shown as a 44-character code in *Settings › Connection*; friends paste it
into the friend dialog once. A damaged key file stops the app instead of
being replaced, since a new key would make every friend reject us.

**Protocol:** `Noise_IK_25519_ChaChaPoly_BLAKE2s` (the `snow` crate), the
pattern WireGuard uses. IK fits because the initiator already knows the
responder's public key from the friend list: one round trip authenticates
both sides and agrees on fresh session keys (forward secrecy: a key stolen
later does not decrypt recorded calls). The prologue `audio_turbo protocol 3`
binds the handshake to this protocol.

```mermaid
sequenceDiagram
    participant A as Alice
    participant B as Bob
    Note over A: wants to send, no session yet:<br/>packet waits in a short queue
    A->>B: Init(index iA, ephemeral, Alice's key encrypted, timestamp)
    Note over B: Alice is a friend, from her IP,<br/>timestamp newer than the last one
    B->>A: Response(index iB, echo of iA, ephemeral)
    Note over A,B: both derive the same two session keys
    A->>B: Transport(to iB, nonce 0, encrypted packet)
    B->>A: Transport(to iA, nonce 0, encrypted packet)
```

### Envelopes

Every datagram is one of three envelopes. Only this header is readable on the
network; the packet inside a transport envelope is not.

```text
common   [ 'A' 'T' | version 3 | kind ]
init     [ common | sender index u32 | Noise message 1 (32 e + 48 s + 24 timestamp) ]
response [ common | sender index u32 | receiver index u32 | Noise message 2 (48) ]
transport[ common | receiver index u32 | nonce u64 | ciphertext | tag 16 ]
```

* **Indices** are random numbers each side picks per session. A receiver
  finds the session by its own index, without trying keys or trusting the
  sender's address.
* **Nonces** count up from 0 per session and are sent explicitly, because
  UDP loses and reorders packets. The first 16 header bytes are
  authenticated together with the ciphertext.
* **Replays** are rejected with a 1024-packet sliding window (as in WireGuard,
  RFC 6479); a duplicate is dropped without reaction.
* **Size:** a transport envelope adds 32 bytes. The largest sealed packet
  (a chat message with the longest name) is 1101 bytes, below the 1232-byte
  UDP payload that fits the IPv6 minimum MTU of 1280.

### Session rules

| Rule | Value | Why |
| --- | --- | --- |
| Packets waiting for a handshake | up to 64; voice frames and keepalives never wait | voice is stale once a session exists |
| Unanswered init is resent | after 1 s (with a fresh ephemeral key) | lost handshake packets |
| Handshake given up | after 5 s | offline friends are not retried forever |
| New handshake | after 120 s of a session | fresh keys during long calls |
| Session no longer used | after 180 s | limits what one key protects |
| Previous session | kept until replaced | packets in flight during a re-key still open |
| Crossed inits (both start at once) | the side with the smaller public key keeps its own | both would otherwise end up with different sessions |
| Transport packet no session opens | start a handshake, at most once per second | the peer restarted and lost its keys |
| Init timestamp not newer than the last | ignored | a recorded init cannot be replayed |

## Presence (online / offline)

Every friend is sent a hole-punching keepalive every 10 s (see
[below](#direct-connection-without-a-vpn)). Since it is encrypted, a friend
whose packets keep arriving has proved it is running with the right key. A
friend counts as **online** while an authenticated packet arrived within the
last 25 s, and is shown in green; otherwise **offline**, in grey. A friend
whose key is not set yet is shown as "No key set".

## Packets

Inside a transport envelope travels one packet. Every packet starts with the
same 4-byte header. All integers are little-endian.

```text
 0       1       2         3          4 ...
+-------+-------+---------+----------+---------------------------+
|  'A'  |  'T'  | version |   type   |  payload (type specific)  |
+-------+-------+---------+----------+---------------------------+
                    3       1 .. 10
```

| Type | Name | Payload | Size |
| --- | --- | --- | --- |
| 1 | `Text` | `name_len: u8`, `name` (UTF-8, ≤ 64 B), `text` (UTF-8, ≤ 1000 B) | ≤ 1069 B |
| 2 | `Invite` | caller display name (UTF-8, ≤ 64 B) | ≤ 68 B |
| 3 | `Accept` | none | 4 B |
| 4 | `Decline` | none | 4 B |
| 5 | `Hangup` | none | 4 B |
| 6 | `Keepalive` | none | 4 B |
| 7 | `Voice` | `seq: u32`, then exactly 480 × `i16` samples | 968 B |
| 8 | `ImageChunk` | `id: u32`, `index: u32`, `count: u32`, `total: u32`, data (≤ 1024 B) | ≤ 1044 B |
| 9 | `ImageAck` | `id: u32` | 8 B |
| 10 | `ImageNack` | `id: u32`, then up to 200 missing indices (`u32` each) | ≤ 808 B |

Text that is too long is cut at a UTF-8 character boundary. Sealed, no packet
is larger than 1101 bytes, so nothing is fragmented even on VPN links with an
MTU of 1280 bytes.

### Voice packet

```text
 0    2    3    4            8                                        968
+----+----+----+------------+------------------------------------------+
| AT | 03 | 07 |  seq (u32) |  480 samples, i16 LE, 48 kHz mono, 10 ms |
+----+----+----+------------+------------------------------------------+
```

* `seq` starts at 0 for each call and increases by 1 per frame. The receiver
  uses it to reorder frames and detect losses (see the
  [jitter buffer](audio-pipeline.md#jitter-buffer-and-playback)).
* Frames closed by the noise gate or the transmit key are not sent. `seq`
  only counts frames that are sent.
* 100 packets/s × 1000 B (sealed) = 0.8 Mbit/s of UDP payload per direction.

**Versions:** version 2 changed the voice frame from 20 ms of 16 kHz to
10 ms of 48 kHz. **Version 3** encrypts everything. Peers of different
versions silently ignore each other.

## Call signalling

### State machine

Each side is in exactly one call state. `Incoming` and `Outgoing` remember
the peer address.

```mermaid
stateDiagram-v2
    [*] --> Idle

    Idle --> Outgoing: start_call → send Invite
    Idle --> Incoming: Invite received → ring
    Idle --> Idle: Invite from a peer that ended a call < 2 s ago → send Decline

    Outgoing --> Outgoing: every 1 s → resend Invite
    Outgoing --> Active: Accept received
    Outgoing --> Active: Invite from the same peer (both called at once) → send Accept
    Outgoing --> Idle: Decline received (Declined)
    Outgoing --> Idle: hangup → send Hangup
    Outgoing --> Idle: 30 s without answer → send Hangup (NoAnswer)

    Incoming --> Active: accept → send Accept
    Incoming --> Idle: decline → send Decline
    Incoming --> Idle: Hangup received (caller cancelled)
    Incoming --> Idle: 30 s (Missed)

    Active --> Active: Invite from the peer → resend Accept
    Active --> Active: any packet from the peer → refresh timer, follow address
    Active --> Active: every 1 s → send Keepalive
    Active --> Idle: hangup → send Hangup
    Active --> Idle: Hangup received (RemoteHangup)
    Active --> Idle: 10 s without packets → send Hangup (TimedOut)
```

An `Invite` from a third party while not idle is answered with `Decline`
(busy).

### Normal call

```mermaid
sequenceDiagram
    participant A as Alice
    participant B as Bob
    A->>B: Invite("Alice")
    Note over B: Incoming → rings
    B->>A: Accept
    Note over A,B: Active on both sides
    loop every 10 ms while talking
        A->>B: Voice(seq, 480 samples)
        B->>A: Voice(seq, 480 samples)
    end
    loop every 1 s
        A->>B: Keepalive
        B->>A: Keepalive
    end
    A->>B: Hangup
    Note over A,B: Idle
```

### Recovering from lost packets

UDP may lose any packet. The signalling is designed so that every single loss
is repaired by the 1-second resend:

```mermaid
sequenceDiagram
    participant A as Alice (caller)
    participant B as Bob
    A->>B: Invite
    B-xA: Accept (lost)
    Note over A: still Outgoing
    Note over B: Active
    A->>B: Invite (resent after 1 s)
    Note over B: Active + Invite from peer
    B->>A: Accept (resent)
    Note over A,B: Active on both sides
```

```mermaid
sequenceDiagram
    participant A as Alice (caller)
    participant B as Bob
    A->>B: Invite
    Note over B: rings, Bob declines
    B-xA: Decline (lost)
    Note over B: Idle, remembers Alice for 2 s
    A->>B: Invite (resent after 1 s)
    Note over B: Alice ended a call < 2 s ago:<br/>do not ring again
    B->>A: Decline
    Note over A: Idle (Declined)
```

The 2-second **redial guard** only applies after an incoming invite ended
without being accepted (declined, cancelled or missed). It prevents a
resent invite that crossed the Decline from ringing again. A deliberate
redial after 2 s rings normally.

| Timer | Value | Purpose |
| --- | --- | --- |
| `KEEPALIVE` | 1 s | Keepalive during a call; Invite resend while ringing |
| `PEER_TIMEOUT` | 10 s | Drop a call when nothing arrives |
| `RING_TIMEOUT` | 30 s | Give up an unanswered invite |
| `REDIAL_GUARD` | 2 s | Ignore repeated invites after declining |

Events reported to the UI (`NetEvent`): `Message`, `Invite`, `CallStarted`,
`CallEnded` with an `EndReason` (`LocalHangup`, `RemoteHangup`, `Declined`,
`NoAnswer`, `Missed`, `TimedOut`), `Image` (received), `ImageSent`
(transfer finished or failed) and `PublicAddress` (STUN lookup result).

## Direct connection without a VPN

Home routers (NAT) drop incoming UDP packets unless the PC behind them sent
a packet to that address shortly before. audio_turbo opens the path from
both sides (UDP hole punching):

```mermaid
sequenceDiagram
    participant A as Alice's PC
    participant RA as Alice's router
    participant RB as Bob's router
    participant B as Bob's PC
    Note over A,B: Both added each other's internet address as a friend
    A->>RA: Keepalive to Bob
    RA->>RB: (opens a mapping for Bob)
    RB--xB: dropped: Bob has not sent to Alice yet
    B->>RB: Keepalive to Alice
    RB->>RA: (opens a mapping for Alice)
    RA->>A: delivered: the mapping is open
    Note over A,B: From now on packets flow directly in both directions
    loop every 10 s
        A->>B: Keepalive (keeps the mappings open)
        B->>A: Keepalive
    end
```

* Every friend is sent a `Keepalive` right after the friend list changes and
  then every 10 s (`PUNCH_INTERVAL`), from the main socket. Routers forget
  idle mappings after 30 s or more. The first one starts the encrypted
  session (the handshake init is the packet that opens the mapping), and the
  keepalives double as the [presence](#presence-online--offline) ping.
  Outside a call the receiver does nothing else with a `Keepalive`.
* **Finding your internet address.** *Settings › Connection › Find my
  internet address* sends one STUN binding request (RFC 5389) from the main
  socket to `stun.l.google.com:19302` and shows the address and port the
  server saw. The response is handled before the friend filter. This lookup
  is the only traffic to a third party, and only on request; messages and
  calls never pass through it.
* **Works** with the common "cone" NATs of home routers, which keep the same
  public port for every destination.
* **Does not work** behind carrier-grade NAT (some mobile and fiber
  providers), symmetric NATs, or firewalls that block UDP; use a VPN there.

## Image transfer

Images are re-encoded by the GUI (longest side ≤ 2048 px, PNG or JPEG
quality 85, ≤ 4 MiB) and sent as chunks. The transfer layer
(`crates/core/protocol/src/transfer.rs`) is a pure state machine; the
network layer does the I/O.

```mermaid
sequenceDiagram
    participant S as Sender
    participant R as Receiver
    S->>R: ImageChunk(id, 0, count, total)
    S->>R: ImageChunk(id, 1, ...)
    S-xR: ImageChunk(id, 2, ...) (lost)
    S->>R: ImageChunk(id, 3, ...)
    Note over R: 300 ms with nothing new
    R->>S: ImageNack(id, [2])
    S->>R: ImageChunk(id, 2, ...)
    Note over R: complete → show image
    R->>S: ImageAck(id)
    Note over S: transfer finished (ok)
```

* Every chunk repeats the header (`count`, `total`), so the receiver can
  start from whichever chunk arrives first.
* Chunks are sent paced (short sleeps between bursts) so a large image does
  not overflow socket buffers or delay voice packets.
* The receiver asks for missing chunks after 300 ms without progress
  (`NACK_INTERVAL`).
* If the sender hears nothing for 2 s (`PROBE_INTERVAL`) it resends chunk 0.
  This restarts the NACK loop when every chunk was lost and makes the
  receiver repeat a lost ACK (finished transfers are remembered for 120 s).
  After 8 unanswered probes (`MAX_PROBES`) the transfer fails.
* At most 8 incomplete incoming transfers are kept; an incomplete transfer
  is dropped after 30 s of silence.
