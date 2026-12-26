# Architecture

## Crates

The workspace is split into a GUI crate and five core crates. Arrows point
from a crate to the crates it depends on. Lower crates know nothing about the
crates above them.

```mermaid
graph TD
    gui["<b>audio_turbo</b> (crates/gui)<br/>egui window, i18n, images, link previews"]
    engine["<b>audio_turbo_core</b> (crates/core/engine)<br/>Engine facade, Settings"]
    audio["<b>audio_turbo_audio</b> (crates/core/audio)<br/>devices, streams, audio thread, hotkeys"]
    net["<b>audio_turbo_net</b> (crates/core/net)<br/>UDP socket, Noise encryption,<br/>call signalling, presence"]
    protocol["<b>audio_turbo_protocol</b> (crates/core/protocol)<br/>packet codec, jitter buffer, image transfer"]
    dsp["<b>audio_turbo_dsp</b> (crates/core/dsp)<br/>filters, AGC, limiter, gate, resampler"]

    gui --> engine
    engine --> audio
    engine --> net
    net --> audio
    net --> protocol
    audio --> protocol
    audio --> dsp
    protocol --> dsp
```

| Crate | Responsibility | Does not know about |
| --- | --- | --- |
| `audio_turbo_dsp` | Pure signal processing on `f32` frames. No I/O, no threads. | devices, network |
| `audio_turbo_protocol` | Byte layout of envelopes and packets, reordering of voice frames, chunked image transfer state machine. No sockets. | devices, sockets |
| `audio_turbo_audio` | Sound cards (cpal/WASAPI), the real-time audio thread, global hotkeys, the state shared with the network. | sockets, UI |
| `audio_turbo_net` | The UDP socket, encrypted sessions (`crypto.rs`, `secure.rs`: pure state, no I/O), presence, the call state machine, sending and receiving threads. | sound cards, UI |
| `audio_turbo_core` | `Engine`: starts and stops everything, applies `Settings`; stores the key pair (`identity.rs`). The only API the GUI uses. | egui |
| `audio_turbo` | The window. Turns user input into `Settings` changes and `Engine` calls, and `NetEvent`s into UI. | cpal, sockets |
| `xtask` | `cargo xtask --patch/--minor/--major -m "message"`: version bump, commit, tag, push. | everything else |

Rules that hold across all crates:

* `unsafe` is forbidden (`unsafe_code = "forbid"` in the workspace lints).
* No `unwrap`/`expect` outside tests (`clippy::unwrap_used`, `expect_used`).
* Shared reference-counted values are cloned with `Arc::clone(&x)`, so a
  cheap pointer copy cannot be confused with a deep copy.
* Every source file stays below 500 lines.

## Threads

```mermaid
graph LR
    subgraph GUI process
        ui["UI thread<br/>(eframe)"]
        audio["audio thread"]
        hk["hotkey thread"]
        recv["net-recv thread"]
        voice["net-voice thread"]
        cb_in(["cpal input callback"])
        cb_out(["cpal output callback"])
    end

    cb_in -- "ring buffer<br/>(lock-free SPSC)" --> audio
    audio -- "ring buffer<br/>(lock-free SPSC)" --> cb_out
    audio -- "voice frames<br/>channel (100 frames)" --> voice
    voice -- "UDP" --> peer(("peer"))
    peer -- "UDP" --> recv
    recv -- "JitterBuffer<br/>(mutex)" --> audio
    recv -- "NetEvent channel" --> ui
    ui -- "Engine::apply<br/>(atomics)" --> audio
    hk -- "key state<br/>(atomics)" --> audio
```

| Thread | Loop | Work |
| --- | --- | --- |
| cpal callbacks | driven by the sound card | copy samples between the device and the ring buffers only; never block |
| `audio` | every few ms | resample, run the DSP chains, cut 10 ms frames, feed the jitter buffer output to the speaker, poll devices every 1.5 s, reopen broken streams |
| `net-voice` | blocks on the voice channel | wrap each frame in a `Voice` packet with a sequence number, encrypt and send it to the call peer |
| `net-recv` | blocks on the socket with a timeout | answer handshakes, decrypt (dropping strangers, forgeries and replays), retry handshakes, decode, run the call state machine, push voice into the jitter buffer, resend image chunks, send keepalives |
| `hotkey` | polls the keyboard/mouse | push-to-talk / toggle key state, key capture for the settings page |
| UI | every frame | draw, call `Engine::apply(&settings)` (cheap when nothing changed), drain `NetEvent`s |

### Shared state

`audio_turbo_audio::Shared` is the one place where threads meet. It holds
only atomics and short-lived mutexes:

* Settings mirrored from `Settings`: gains, `auto_volume`, `enhance`,
  threshold, hold time, jitter size, transmit mode.
* Call flags: `in_call`, `mic_test`, `muted`.
* Meters and counters: microphone/remote level, frames sent/received.
* `jitter: Mutex<JitterBuffer>` - written by `net-recv`, read by `audio`.
* `devices: Mutex<DeviceList>` - written by `audio`, read by the UI.

Locks are `parking_lot` mutexes (no poisoning) and are held for a few
microseconds only. The real-time cpal callbacks never take a lock.

## Engine life cycle

```mermaid
sequenceDiagram
    participant UI
    participant Engine
    participant Hotkey as hotkey thread
    participant Net as net threads
    participant Audio as audio thread

    UI->>Engine: Engine::start(&settings)
    Engine->>Hotkey: spawn
    Engine->>Net: bind UDP port, spawn net-recv and net-voice
    Engine->>Audio: spawn (real or virtual devices)
    Engine->>Engine: apply(settings)
    Engine-->>UI: (Engine, Receiver<NetEvent>)
    loop every UI frame
        UI->>Engine: apply(&settings)
        Engine-->>Audio: changed values only (atomics / AudioCmd)
    end
    UI->>Engine: drop
    Engine->>Net: Hangup to the peer, stop flag
    Engine->>Audio: AudioCmd::Shutdown
```

If a step of `start` fails (for example the port is taken), the parts that
already started are stopped again: the half-built `Engine` is dropped.

## GUI module layout

```text
crates/gui/src/
├── main.rs                 window setup, icon
└── ui/
    ├── app/
    │   ├── mod.rs          App state, engine start, save, frame loop
    │   ├── events.rs       NetEvent / background job / image input handling
    │   ├── sidebar.rs      own profile, friends list, voice panel
    │   ├── mini.rs         mini window, hiding to the system tray
    │   ├── chat.rs         tabs, header, messages, composer, image viewer
    │   ├── dialogs.rs      incoming call, add friend, toasts
    │   └── message.rs      text with links, preview cards, chat images
    ├── settings_view/
    │   ├── mod.rs          settings window, interface and connection pages
    │   └── voice.rs        voice page
    ├── media/
    │   ├── mod.rs          image decode/encode jobs
    │   └── link.rs         URL detection, Open Graph previews
    ├── tray.rs             system tray icon and menu
    ├── i18n.rs, theme.rs, widgets.rs, util.rs
```

`App::logic` handles everything that must go on while the window is hidden or
minimized (network events, hotkeys, tray commands, saving); eframe calls
`App::ui` only when there is something to paint. The mini window is the main
window with another size and no border, so there is no state to keep in sync.

Slow work (image decoding, HTTP for link previews) runs on short-lived
worker threads and reports back through a channel, so the UI thread never
blocks.
