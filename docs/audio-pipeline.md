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
        aec["Echo canceller<br/>(optional)"] --> ig["Input gain<br/>0 – 500 %"]
        ig --> enh["Voice enhancer<br/>(optional)"]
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
| Echo cancellation | `echo_cancel` | on | Removes the far-end voice the microphone picks up from the speakers; prevents howling |
| Call sounds | `call_sounds` | on | Chime when a voice chat starts and ends |
| Transmission threshold | `threshold` | Off | Off / Medium (-45 dBFS) / High (-30 dBFS) / Custom |
| Gate hold | `gate_hold_ms` | 300 ms | Gate stays open this long after the level drops |
| Network buffer | `jitter_ms` | 60 ms | Jitter buffer prefill |

When automatic volume is on, the microphone volume slider mostly acts as a
pre-gain: the AGC brings the level to the target anyway.

## Echo cancellation (no more howling)

Without a headset, the speaker plays the other person's voice, the
microphone picks it up and sends it back. They hear themselves with a delay,
and when both sides use speakers the sound circles between the two PCs and
builds up into howling, all the more with automatic volume raising every
quiet signal.

![Echo cancellation](images/echo.svg)

```mermaid
flowchart LR
    spk["exact frame sent to the speaker<br/>(voice + chimes + beeps)"] --> ref["reference FIFO"]
    ref --> filt["adaptive filter<br/>32 × 10 ms partitions<br/>(echo path model)"]
    filt --> est["echo estimate"]
    mic["microphone frame"] --> sub(("−"))
    est --> sub
    sub --> err["echo removed"]
    err --> res["per-bin residual<br/>suppression"]
    res --> dt{"near end<br/>talking?"}
    dt -- no, far end only --> learn["adapt background filter (NLMS)"]
    dt -- no, far end only --> sup["attenuate whole frame<br/>(only if echo was found)"]
    dt -- yes --> keep["freeze filter, keep<br/>bins that carry the voice"]
```

* **Where:** first stage of the microphone chain, before the volume slider,
  so the echo path it learns does not change when the slider moves. Its
  reference is the exact frame given to the sound card after the speaker
  chain, so chimes and beeps are cancelled too.
* **Filter:** partitioned-block frequency-domain NLMS (overlap-save, FFT of
  960 points via `realfft`), 32 partitions = 320 ms of echo path, which
  covers both device buffers and the room's reverberation.
* **Two filters:** a background filter adapts; a foreground copy produces
  the output and is replaced only while the background one cancels better
  (both errors contain the same near-end talk, so the comparison stays fair
  during double talk). Talk that slips past the detector can disturb the
  background filter, never the output; a background filter that got 6 dB
  worse is restarted from the foreground.
* **Step control per bin** (Valin 2007): each bin's step is scaled by the
  share of its error that is expected residual echo. Where the near end
  talks the error grows and that bin all but stops learning, even in frames
  the double-talk detector misses. Without it, missed talk pulled the
  filter away and the echo left during double talk rose by about 8 dB.
* **Double talk:** before the filter has learned the echo path, only a
  microphone louder than anything played counts as a person talking. After
  that, the canceller tracks how much echo the filter normally leaves
  (the 75th percentile of the error power relative to the echo estimate in
  frames the estimate explains; a mean is dominated by speech onsets the
  filter has not seen yet); an error 9 dB above that is talk. Frames the
  filter would make louder pass unchanged and count neither as residual
  nor as talk. While talk was heard within the last second, the residual
  and the suppressor's leakage learn only slowly, so quiet syllable edges
  the detector misses cannot raise them until talk goes unnoticed. The earlier level comparison with the
  speaker signal (Geigel detector) missed talk about as loud as the echo:
  the whole frame was then attenuated, cutting the talker and letting the
  far end hear a noisy copy of its own voice.
* **Divergence guard:** if the output stays louder than the microphone for
  about half a second, the filter is reset. **Converged** means the filter
  removed 6 dB over the same smoothed powers for 0.3 s.
* **Residual suppression per bin** (`residual.rs`): loudspeaker distortion
  and the filter's own error leave a residual that no linear filter removes.
  For each of the 481 frequency bins, the expected residual is the echo
  estimate times a leakage factor learnt while only the far end talks (or,
  if larger, the echo power the filter passes regardless of phase, which
  does not drop out at onsets in bins the far end has not excited lately); a bin
  is attenuated (down to -26 dB) only as far as that residual dominates it.
  Bins that carry the near-end voice pass, so this works **during double
  talk**. Square-root Hann windows with 50 % overlap; adds 10 ms of latency.
* **Whole-frame suppression:** while only the far end talks and the filter
  has found an echo, the frame is attenuated by a further 20 dB. With a
  headset there is no echo, the filter never converges, and the microphone
  is never attenuated, so the voice is not chopped.
* **Automatic volume holds** while only the far end talks, so it cannot
  amplify residual echo.

Measured in `tests/voice_echo.rs` (speaker leaks into the microphone after
80 ms at -6 dB):

| Situation | Without | With |
| --- | --- | --- |
| Talker hears own voice back | -22.0 dBFS | about -88 dBFS |
| Both on speakers, 3–5.5 s after a 1 s burst (howling) | -14 dBFS, not decaying | -75 dBFS or lower |
| Other side talks over the echo (double talk) | — | voice arrives at -0.5 dB |
| Talker's own voice coming back **during double talk** | -5.9 dB | -29.5 to -31.0 dB |

Measured in the DSP unit test `suppresses_residual_echo_during_double_talk`
(a distorting loudspeaker, a voiced near-end talker over far-end babble):

| During double talk | Linear filter only | With per-bin suppression |
| --- | --- | --- |
| Echo left, relative to the echo at the microphone | -19.6 dB | -31.0 dB |
| Near-end voice kept | -0.5 dB | -0.4 dB |

Measured in `cancels_speech_echo_during_double_talk`: speech-like far end
(gliding pitch, formants, pauses) in a reverberant room, near-end talk over
it after 10 s. Before the fixes listed in [testing](testing.md#bugs-these-tests-found)
the filter never converged on such a far end.

| Echo left during double talk | Before | Now | Near-end voice distortion now |
| --- | --- | --- | --- |
| Linear loudspeaker | -3.7 dB | -19.1 dB | -15.0 dB |
| Distorting loudspeaker | -2.0 dB | -15.2 dB | -13.1 dB |
| Distorting loudspeaker, noisy near-end talk | -19.8 dB | -23.4 dB | -14.1 dB |

What remains during double talk sits under the near-end voice, in the
same frequency bins: suppressing it further cuts the voice by about as
much (each extra dB of suppression costs 1.5 dB of near-end distortion).

Two PCs in the **same room** can still couple through each other's
speakers and microphones; use headphones in that case.

## Call sounds

When a voice chat starts, a soft two-note chime rises a fifth (E5 → B5);
when it ends, the same notes fall. The notes are synthesized (sine with two
quiet overtones, 4 ms attack, 140 ms decay, about -20 dBFS), so no sound
files are shipped. Every way a call can end (hang up, remote hang-up,
time-out) plays the leave chime, because it is triggered by the audio thread
seeing the call flag change.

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
   **Dry mix during speech:** full suppression makes voices dull and
   "underwater". While RNNoise reports speech, up to 40 % of the original
   (high-passed) signal is mixed back in; speech masks the little noise that
   returns. In pauses the suppression is complete. RNNoise output lags its
   input by exactly one frame (measured), so the dry signal is delayed by one
   frame to line up.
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

The hold time is at least 100 ms: without any hold the gate closes in the
dips between syllables and chops words. When transmission starts, the first
frame is faded in; when it stops, one more frame is sent, faded out, so the
voice never starts or ends with a hard cut.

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
(`crates/core/protocol/src/jitter.rs`) turns them back into a steady stream,
and the concealer (`crates/core/dsp/src/plc.rs`) hides what is missing.

```mermaid
flowchart TD
    push["push(seq, frame)"] --> late{"seq < next?"}
    late -- yes --> drop["drop, and grow the buffer<br/>(+2 frames)"]
    late -- no --> starv{"buffer ran dry<br/>< 100 ms ago?"}
    starv -- yes --> grow["it was late: grow (+2 frames)"] --> store
    starv -- no --> store["store in BTreeMap<br/>(sorted by seq)"]

    pop["pop() every 10 ms"] --> playing{"playing?"}
    playing -- no --> enough{"buffered ≥ target?"}
    enough -- no --> silence["Silent → fade out"]
    enough -- yes --> start["start at lowest seq"]
    playing -- yes --> have{"frame next present?"}
    start --> have
    have -- yes --> play["Frame → play it"]
    have -- no --> dry{"buffer empty?"}
    dry -- yes --> ended["Silent: sender stopped<br/>(rebuffer)"]
    dry -- no --> lost["Lost → conceal"]
```

* **Target** = configured prefill (`jitter_ms / 10 + 1` frames, 7 frames at
  the default 60 ms) + an adaptive extra of 0 – 20 frames. The extra grows by
  2 frames whenever a frame turns out to be late (it arrived after its
  playback time, or right after the buffer ran dry) and shrinks by 1 frame
  after 10 s without a late frame. A pause in speech (nothing sent while the
  gate is closed) does not count as late.
* **Clock drift:** if the buffer stays more than 4 frames deeper than its
  target for 2 s (the sender's sound card runs slightly fast), one frame is
  dropped, so the delay does not creep up.
* **End of speech is not loss.** When the buffer runs dry, the sender has
  usually stopped (threshold or push-to-talk), so silence is played. The
  sender fades its closing frame out, so the voice ends smoothly.
  Concealing here (repeating the last 10 ms) produced a muffled buzz after
  every sentence.
* **Concealment:** a lost frame (missing while later frames have arrived)
  is replaced by the last received frame, played alternately backwards and
  forwards (so the joins are continuous), fading by 30 % per frame and
  silent after 60 ms. When real audio resumes it is cross-faded in over
  2.5 ms.
* Capacity is one second; older frames are discarded.
* The audio thread keeps about 60 ms queued for the sound card
  (`DEVICE_QUEUE_MS`), which covers the thread's own scheduling jitter.

Measured in `tests/voice_network.rs` with a continuous tone:

| Network | Silent 10 ms blocks heard |
| --- | --- |
| 3 % packet loss, up to 30 ms jitter | 0 in 6 s |
| up to 120 ms jitter with the 60 ms setting | 0 in 8 s (after 2 s of adaptation) |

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
  directions to narrow-band audio: everything sounds muffled. The voice
  settings page shows a warning when the selected microphone is such a
  hands-free device. For full quality use a separate microphone (or the
  PC's built-in one) with the Bluetooth headphones.
