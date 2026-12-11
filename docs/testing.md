# Testing

```sh
cargo test --workspace                       # everything that needs no hardware
cargo test -p audio_turbo_core --test voice_chat -- --nocapture   # with measurements
cargo test -p audio_turbo_core --test voice_call real_devices -- --ignored --nocapture
cargo clippy --workspace --all-targets -- -D warnings
```

## Levels

| Level | Where | What it covers |
| --- | --- | --- |
| Unit | `#[cfg(test)]` in each crate | DSP stages, packet codec, jitter buffer, image transfer, signalling, i18n tables, URL parsing |
| Integration | `crates/core/engine/tests/` | Two complete engines in one process talking over loopback UDP, in real time |
| Hardware smoke test | `voice_call.rs`, `#[ignore]` | Two engines on this PC's real sound cards |

## Integration test harness

The integration tests run the **production code** end to end. Only the sound
cards are replaced, and optionally the network path.

![Integration test harness](images/test-harness.svg)

```mermaid
flowchart LR
    subgraph PeerA["Peer 'alice'"]
        clockA["card clock thread<br/>10 ms periods"] -- "samples" --> vmicA["VirtualMic"]
        engA["Engine<br/>(audio + net threads)"]
        vmicA --> engA
        engA --> vspkA["VirtualSpeaker"]
        vspkA -- "drained every period" --> clockA
    end
    subgraph PeerB["Peer 'bob'"]
        clockB["card clock thread"] --> vmicB["VirtualMic"]
        engB["Engine"]
        vmicB --> engB
        engB --> vspkB["VirtualSpeaker"]
        vspkB --> clockB
    end
    engA <-- "UDP 127.0.0.1" --> relay["Relay (optional)<br/>delay, jitter, duplicates,<br/>drop filter"]
    relay <-- "UDP 127.0.0.1" --> engB
```

* **`Peer`** (`tests/common/peer.rs`) is a full `Engine` started with
  `Engine::start_virtual`. A clock thread behaves like a sound card: every
  10 ms of wall-clock time it delivers the next samples of the "microphone"
  script and drains the speaker into a recording. It counts late periods and
  microphone overflows, so a stalled engine is detected.
* **`Relay`** (`tests/common/relay.rs`) forwards datagrams between two peers
  with a fixed delay, random extra delay (which reorders packets), random
  duplication, and a per-packet filter that can drop chosen packets. It
  measures its own scheduling error so that relay timing is not mistaken for
  an engine bug.
* **`serial()`** makes the real-time tests run one at a time, so they do not
  compete for the CPU.
* Signals (`tests/common/signal.rs`): seeded white noise, speech-like
  babble, SNR, cross-correlation lag search, active speech level.

## What each test proves

### `voice_chat.rs` - transport is lossless

The virtual cards run at the wire rate, the gate is off and the processing
is off, so the received audio must be **bit-exact** after the i16
quantization: every sample, in order, exactly once.

| Test | Scenario | Pass condition |
| --- | --- | --- |
| `white_noise_one_way_is_received_bit_exact` | Alice sends seeded white noise | Bob's recording contains it bit-exact, no extra audio after it |
| `white_noise_full_duplex_is_received_bit_exact` | Both talk at once | Both directions bit-exact |
| `repeated_calls_with_swapped_roles_deliver_all_audio` | Several calls, caller and callee swap | Every call bit-exact (sequence numbers restart per call) |
| `white_noise_survives_jitter_reordering_and_duplicates` | Relay: 10 ms delay + up to 30 ms jitter, 5 % duplicates | Bit-exact; the relay really reordered and duplicated |
| `call_connects_when_the_accept_is_lost` | Relay drops Bob's first `Accept` | The call still connects (Invite resend) and audio is bit-exact |
| `declined_call_does_not_ring_again_when_the_decline_is_lost` | Relay drops Bob's first `Decline` | Bob does not ring twice; Alice ends with `Declined` |

### `voice_call.rs` - a real recording at device rates

| Test | Scenario | Pass condition |
| --- | --- | --- |
| `wav_voice_call_at_device_rates` | Alice's microphone at 44.1 kHz plays a WAV file; both speakers at 48 kHz, so both resamplers are active | SNR > 40 dB against an offline reference built with the same DSP; latency < 300 ms |
| `real_devices_call_over_loopback` (ignored) | Two engines on the default sound cards | No device errors; > 100 packets sent in 3 s, nearly all received |

Set `AUDIO_TURBO_TEST_WAV=<path>` to use your own recording. The generated
input and the received audio are written to `target/tmp/voice_chat/`, so you
can listen to them.

### `voice_processing.rs` - sound quality features

| Test | Pass condition |
| --- | --- |
| `auto_volume_keeps_a_distant_talker_audible` | A talker at -50 dBFS (far) and -12 dBFS (near) both arrive near -20 dBFS |
| `auto_volume_on_the_listener_side_lifts_a_quiet_caller` | A caller without AGC at -45 dBFS is lifted to about -20 dBFS by the listener |
| `output_volume_goes_to_500_percent` | 500 % output volume gives +14 dB |
| `input_volume_500_percent_is_limited_not_clipped` | Peaks stay at the -1 dBFS ceiling |
| `speech_ends_cleanly_with_a_threshold` | Threshold on, hold 0: after each word the listener hears the word, its fading end and one faded closing frame, then silence (no repeated frames) |
| `voice_enhancement_removes_rumble_and_hiss_in_a_call` | Rumble + hiss drop by more than 20 dB (measured: -23 to -68 dBFS) |

### `voice_echo.rs` - echo and howling

The virtual sound card can leak its speaker into its microphone
(`Peer::set_echo(delay_ms, gain_db)`), like a laptop without a headset.

| Test | Pass condition |
| --- | --- |
| `the_other_side_does_not_hear_its_own_voice_back` | Echo returned to the talker drops by more than 25 dB |
| `speakers_on_both_sides_do_not_howl` | Both on speakers at 200 % with automatic volume: without cancellation the loop rings above -40 dBFS; with it, below -55 dBFS |
| `both_can_talk_at_once` | While both talk with echo cancellation on: the other side's voice arrives within ±3 dB, and the talker's own voice comes back at least 20 dB lower than without cancellation |

### `voice_network.rs` - choppy networks

| Test | Pass condition |
| --- | --- |
| `voice_stays_continuous_on_a_lossy_network` | 3 % packet loss: no silent 10 ms block in a continuous tone |
| `buffer_grows_when_the_delay_varies_more_than_configured` | 120 ms delay variation with a 60 ms buffer: at most 3 silent blocks after adaptation |

### Encryption and presence (unit tests in `audio_turbo_net`)

`secure_tests.rs` drives two session state machines with a fake clock:
handshake and both directions, crossed handshakes agreeing on one session,
tampered / replayed / stranger packets dropped, a recorded handshake init
refused, recovery after a peer restart, re-keying with packets in flight,
giving up on an offline friend, presence timing. `tests.rs` repeats the
important ones over real sockets (stranger and wrong key refused, restart
recovery, friends shown online). In the integration tests every peer has its
own in-memory key pair; the relay recognises voice and payload-less packets
by their encrypted size only.

## Bugs these tests found

| Symptom | Cause | Fix |
| --- | --- | --- |
| Voice chat connected but almost no audio | WASAPI reports an underrun at stream start; it was treated as fatal and the stream was reopened in a loop | Only real device errors close the stream |
| One side stayed "calling" forever | A lost `Accept` was never repeated | Caller resends `Invite` every second; callee answers with `Accept` again |
| Declined call rang again | A resent `Invite` crossed the `Decline` | 2 s redial guard after an unanswered incoming invite |
| Short dropouts | Prefill did not cover the phase difference between the two 10 ms clocks | Prefill = jitter / 10 ms + 1 frame |
| Hiss boosted in pauses | AGC noise floor started at -70 dBFS | Noise floor starts at the first frame's level |
| Echo canceller barely worked | Divergence guard compared single frames and reset the filter in every speech pause | Guard compares smoothed powers (the intended ~0.5 s was in fact ~50 ms until the fix below) |
| Echo boosted back up | Automatic volume raised the residual echo by up to 30 dB | AGC holds while only the far end talks |
| Muffled buzz after every sentence | With a threshold, the receiver took the end of the stream for packet loss and repeated the last 10 ms; hold 0 closed the gate mid-fade | Running dry plays silence; sender fades out its closing frame; minimum hold 100 ms |
| Far end heard its own voice back during double talk (noise) | With real speech at the far end the filter never converged: the divergence guard smoothed over 50 ms, not the intended 0.5 s, and reset the filter at syllable edges; "converged" needed 30 frames in a row, longer than a syllable. Missed talk then pulled the filter away | Guard really smooths over 0.5 s; convergence over smoothed powers; per-bin step control; robust residual tracking. Echo left during double talk with speech at the far end: -2…-4 dB → -15…-23 dB |
| Voice chopped during double talk (risk with headsets) | Residual suppression triggered whenever the far end was louder | Suppress only after the filter has actually found an echo |
