# Audio pipeline

All processing happens on the `audio` thread at the wire rate
(`WIRE_RATE` = 48 kHz) in frames of 10 ms (`FRAME_SAMPLES` = 480 samples).
The sound card callbacks only move samples in and out of lock-free ring
buffers.

## End-to-end signal path

```mermaid
flowchart LR
    subgraph Talker["Talker PC"]
        direction LR
        mic(["Microphone<br/>any rate, any channels"]) --> downmix["Downmix<br/>to mono"]
        downmix --> rsin["Resampler<br/>device → 48 kHz"]
        rsin --> framer["Cut 10 ms<br/>frames"]
        framer --> micchain["Mic chain"]
        micchain --> gate{"Gate +<br/>transmit key"}
        gate -- open --> q16["f32 → i16"]
        q16 --> send["UDP Voice packet<br/>seq, 480 × i16"]
    end

    send == "network" ==> recv

    subgraph Listener["Listener PC"]
        direction LR
        recv["UDP receive"] --> jb["Jitter buffer<br/>reorder, wait, skip lost"]
        jb --> remote["Remote chain"]
        remote --> mix["+ mic test loopback<br/>+ beeps"]
        mix --> spk["Speaker chain"]
        spk --> rsout["Resampler<br/>48 kHz → device"]
        rsout --> upmix["Copy to<br/>all channels"]
        upmix --> out(["Speaker / headset"])
    end
```

## Processing chains

The order of the stages is defined in one file,
`crates/core/audio/src/chain.rs`:

```mermaid
flowchart LR
    subgraph Mic["Mic chain (MicChain)"]
        direction LR
        ig["Input gain<br/>0 – 500 %"] --> enh["Voice enhancer<br/>(optional)"]
        enh --> agc1["Automatic volume<br/>(optional)"]
        agc1 --> lim1["Limiter<br/>-1 dBFS"]
    end
    subgraph Remote["Remote chain (RemoteChain)"]
        agc2["Automatic volume<br/>(optional)"]
    end
    subgraph Spk["Speaker chain (SpeakerChain)"]
        direction LR
        og["Output gain<br/>0 – 500 %"] --> lim2["Limiter<br/>-1 dBFS"]
    end
```

| Setting | Field | Default | Effect |
| --- | --- | --- | --- |
| Microphone volume | `input_gain` | 1.0 (100 %) | Linear gain before everything else, 0 – 5.0 |
| Output volume | `output_gain` | 1.0 (100 %) | Linear gain before the speaker limiter, 0 – 5.0 |
| Voice enhancement | `voice_enhance` | on | High-pass, RNNoise, presence boost |
| Automatic volume | `auto_volume` | on | AGC on the microphone and on the received voice |
| Transmission threshold | `threshold` | Off | Off / Medium (-45 dBFS) / High (-30 dBFS) / Custom |
| Gate hold | `gate_hold_ms` | 300 ms | Gate stays open this long after the level drops |
| Network buffer | `jitter_ms` | 60 ms | Jitter buffer prefill |

When automatic volume is on, the microphone volume slider mostly acts as a
pre-gain: the AGC brings the level to the target anyway.

## Voice enhancer (cheap earphones)

Cheap earphone microphones pick up rumble, breath pops and hiss, and sound
muffled. The enhancer repairs this in three steps:

![Voice enhancer frequency response](images/enhancer.svg)

1. **High-pass filter, 90 Hz, 4th order** (two Butterworth biquads, 24
   dB/octave). Removes rumble, desk thumps, handling noise and plosive pops.
   Speech fundamentals start around 85 Hz, so voices are not thinned.
2. **RNNoise** (`nnnoiseless`, neural network noise suppression). Removes
   steady and non-steady noise: fans, hiss, keyboards, street noise. It works
   on 480-sample frames at 48 kHz, which is why the wire format uses exactly
   that. It also returns a speech probability, which the AGC uses to decide
   which frames are speech.
3. **Presence boost, +3 dB peaking bell at 3 kHz.** Consonants live in this
   band; cheap capsules lose it, which is why they sound muffled.

The wire format itself carries the full band (48 kHz sampling, 24 kHz audio
bandwidth, 16-bit PCM, no lossy codec), so nothing the microphone captures is
lost in transport.

## Automatic volume (AGC)

The goal: a talker who leans back or walks away from the microphone still
sounds as loud as one who is close.

![AGC keeps a moving talker at a constant level](images/agc.svg)

```mermaid
flowchart TD
    frame["10 ms frame"] --> lvl["Measure RMS level (dBFS)"]
    lvl --> sp{"Speech?<br/>(RNNoise probability > 0.5,<br/>or level ≥ noise floor + margin)"}
    sp -- no --> nf["Update noise floor<br/>(follows quiet frames)"]
    sp -- yes --> sl["Update smoothed speech level<br/>attack ~50 ms, release ~0.5 s"]
    sl --> want["wanted gain = TARGET_DB − speech level"]
    nf --> cap
    want --> cap["Clamp gain to<br/>MIN_GAIN_DB ≤ g ≤ MAX_GAIN_DB<br/>and noise floor + g ≤ MAX_NOISE_DB"]
    cap --> ramp["Ramp gain linearly across the frame<br/>(no clicks)"]
```

| Constant | Value | Meaning |
| --- | --- | --- |
| `TARGET_DB` | -20 dBFS | Target speech level (RMS) |
| `MAX_GAIN_DB` | +30 dB | Largest boost (a talker 30 times further away) |
| `MIN_GAIN_DB` | -15 dB | Largest cut (a shouting talker) |
| `MAX_NOISE_DB` | -55 dBFS | Amplified background noise never exceeds this |

Properties:

* **Only speech moves the gain.** In pauses the gain is held, so the room
  noise between words is not pumped up into loud hiss.
* **Noise-aware cap.** If the room is noisy, the boost is limited so that the
  noise floor stays below -55 dBFS after amplification. The noise floor
  estimate starts at the level of the first frame, so a noisy room is never
  assumed to be quiet.
* **Fast attack, slow release.** A sudden loud voice is tamed within ~50 ms;
  a voice that moves away is brought back up over ~0.5 s.

Measured in `tests/voice_processing.rs` (speech-like signal, whole chain):

| Situation | Before | After |
| --- | --- | --- |
| Far talker | -50 dBFS | -19.3 dBFS |
| Near talker | -12 dBFS | -20.0 dBFS |
| Quiet caller (received side) | -45 dBFS | -20.0 dBFS |
| Rumble + hiss with no speech | -23 dBFS | -67.8 dBFS |

The **remote chain** runs the same AGC on the received voice, so a friend
whose microphone is too quiet (or who has automatic volume off) is also
levelled. Its state is reset at the start of each call.

## Limiter

Volumes up to 500 % would clip. A brick-wall peak limiter follows both the
microphone chain and the output gain.

* Ceiling: 0.891 (-1 dBFS).
* Below the ceiling the signal passes **bit-exact** (gain is exactly 1).
* Above it the gain drops within 1 ms and recovers over ~100 ms.

Measured: output gain 500 % gives +13.98 dB (= 20·log10 5) on a quiet signal;
microphone gain 500 % on a loud signal peaks at 0.891 with no clipping.

## Noise gate and transmit modes

The gate runs **after** the AGC. A distant talker raised by the AGC therefore
passes the threshold that would otherwise cut them off.

```mermaid
stateDiagram-v2
    [*] --> Closed
    Closed --> Open: level ≥ threshold
    Open --> Open: level ≥ threshold (restart hold)
    Open --> Holding: level < threshold
    Holding --> Open: level ≥ threshold
    Holding --> Closed: hold time elapsed
```

A frame is sent when the gate is open **and** the transmit mode allows it:

| Mode | Sends when |
| --- | --- |
| Open Mic | not muted (the toggle key flips mute) |
| Push-to-Talk | the key is held |
| Push-to-Mute | the key is not held |

Closed frames are not sent at all. The receiver's jitter buffer runs empty
and outputs silence until speech returns. A short beep (high = on, low = off)
is played locally when the microphone is toggled, if enabled.

## Resampler

Devices run at 44.1 kHz, 48 kHz, 96 kHz and so on. The resampler converts
between the device rate and 48 kHz.

* Windowed-sinc interpolation: 16 zero crossings per side, Kaiser window
  (β = 8.6, about 90 dB stop-band attenuation), 512-step lookup table.
* Cut-off at 0.92 × the lower Nyquist frequency, so downsampling does not
  alias.
* Equal rates pass through untouched (bit-exact), which the integration tests
  rely on.

## Jitter buffer and playback

Packets arrive late, early, twice, or not at all. The jitter buffer
(`crates/core/protocol/src/jitter.rs`) turns them back into a steady stream.

```mermaid
flowchart TD
    push["push(seq, frame)"] --> late{"seq < next?"}
    late -- yes --> drop["drop (too late)"]
    late -- no --> far{"seq far from next?<br/>(sender restarted)"}
    far -- yes --> reset["reset, then store"]
    far -- no --> store["store in BTreeMap<br/>(sorted by seq)"]

    pop["pop() every 10 ms"] --> playing{"playing?"}
    playing -- no --> enough{"buffered ≥ prefill?"}
    enough -- no --> silence["silence"]
    enough -- yes --> start["start at lowest seq"]
    playing -- yes --> have{"frame next present?"}
    start --> have
    have -- yes --> play["play it, next += 1"]
    have -- no --> empty{"buffer empty?"}
    empty -- yes --> rebuffer["underrun: stop, buffer again"]
    empty -- no --> skip["lost frame: silence, next += 1"]
```

* **Prefill** = `jitter_ms / 10 + 1` frames (7 frames = 70 ms at the default
  60 ms). The extra frame absorbs the phase difference between the sender's
  10 ms clock and the receiver's; without it the tests measured dropouts.
* Capacity is one second; older frames are discarded.
* The audio thread keeps about 60 ms queued for the sound card
  (`DEVICE_QUEUE_MS`), which covers the thread's own scheduling jitter.

Total mouth-to-ear latency on a LAN is roughly: capture period + 10 ms frame
+ network + prefill (70 ms) + device queue (60 ms) + render period.

## Device handling

* Devices are opened in shared mode with their default format; any sample
  format (f32, i16, i32, u16, u8) and channel count is accepted.
* The device list is polled every 1.5 s. Plugging in a headset or changing
  the Windows default device switches over without a restart.
* Stream errors: `DeviceNotAvailable` and similar errors close the stream
  and it is reopened 0.5 s later. WASAPI also reports harmless conditions
  (an underrun at stream start, real-time priority denied, "device changed"
  notifications); these are **not** treated as fatal. Treating them as fatal
  caused a reopen loop that sent only a few packets per second.
* Bluetooth headsets: when the microphone of a Bluetooth headset is opened,
  Windows switches the headset to the hands-free profile, which limits both
  directions to narrow-band audio. For full quality use a separate
  microphone (or the PC's built-in one) with the Bluetooth headphones.
