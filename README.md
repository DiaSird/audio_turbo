# audio_turbo

Steam-style text chat and voice chat between friends, connected directly by
IP address. Runs next to Zoom, Teams, Discord and other meeting apps on the
same headset without fighting over the devices.

- **Send Message** / **Start Voice Chat** to a friend identified by IP address
  (a VPN such as Tailscale or WireGuard is recommended).
- Speakers, headphones, headsets and microphones are **detected
  automatically**. Plugging in a headset or changing the Windows default device
  switches over without a restart.
- Steam-like **voice settings**: input/output device, microphone and output
  volume, microphone test, voice transmission type (Open Mic / Push-to-Talk /
  Push-to-Mute) with a global hotkey, voice transmission threshold and advanced
  options.
- Every setting takes effect **in real time** while you drag a slider.
- **Images** in chat: paste with **Ctrl+V**, drop a file onto the window or
  use the image button. Click an image to view it full size or save it.
- **Links** are clickable and open in your default browser. Pages get a
  preview card (title, description, image); links to images show the image.
- **Mini window** in the corner of the screen, always on top, to switch the
  microphone on or off and start or end a voice chat. Closing the window keeps
  the app running in the **system tray**.
- English UI by default, Japanese available. Translations live in
  [`crates/gui/translation/`](crates/gui/translation).
- Usable as a **library** without the GUI.

## Building

Requires Rust 1.95 or later (edition 2024) and Windows 10/11.

```sh
cargo run --release
```

The Rust MSVC toolchain needs the Visual Studio C++ build tools, but not the
Windows SDK. Without the SDK, run this once per clone (and again after updating
Visual Studio); `cargo` then works as usual:

```sh
powershell -ExecutionPolicy Bypass -File scripts/setup-no-sdk.ps1
```

Settings are stored in `%APPDATA%\audio_turbo\settings.json`, and this
PC's private key in `%APPDATA%\audio_turbo\identity.key` (keep it private;
deleting it creates a new key, and friends must then enter the new one).

On first start Windows Firewall asks whether `audio_turbo.exe` may use the
network. Allow at least private networks, otherwise friends cannot reach you.

## Usage

1. Open **Settings › Connection** (gear icon) and note one of **Your
   addresses**. Addresses from the VPN range are marked `(VPN)`.
2. Click **+** next to *Friends*, enter your friend's name, IP address
   (port optional, default `47015`) and **key** (the 44-character code from
   your friend's *Settings › Connection › Your key*, with a **Copy** button).
   Your friend does the same with your address and key; nobody else can talk
   to you. Friends saved by older versions show *No key set*: right-click ›
   **Edit Friend** to add the key.
3. Friends show **Online** (green) while their app is running and reachable,
   otherwise **Offline** (grey), like on Steam. Every friend is pinged every
   10 s.
4. Click a friend to open a chat tab, type a message and press **Enter**
   (**Shift+Enter** inserts a new line).
5. To send an image, press **Ctrl+V** with an image on the clipboard, drop an
   image file onto the window, or click the image button next to **Send**.
6. Click **Start Voice Chat**. Your friend gets an invite and can accept or
   decline. The active voice chat is docked at the bottom of the friends list,
   with level meters, a mute button and **Leave Voice Chat**.

### Mini window and system tray

The **↘** button next to the settings gear shrinks the window to the bottom right of
the screen. The mini window calls the friend you last talked to; **▼** picks
another one. Drag it anywhere, or click **□** to get the full window back.

Closing the window hides it to the system tray, so friends can still reach you.
An incoming voice chat then brings up the mini window. Click the tray icon to
open the full window; right-click it to toggle the microphone, start or end a
voice chat, or **quit**.

### No voice although chat works?

The voice chat panel shows how many voice packets were sent and received.

- **received stays at 0**: your friend's voice does not reach you. Check the
  Windows Firewall rule for `audio_turbo.exe` on *this* PC (allow the network
  type your VPN adapter uses — VPN adapters are often classified as *Public*),
  and that your friend has your current address in their friend list.
- **sent stays at 0**: your microphone is not transmitting. Check the voice
  transmission type (push-to-talk needs a key), the mute state and the
  threshold in *Settings › Voice*.

Peers are matched by IP address, and a call follows the UDP source port the
peer actually uses, so VPNs and NATs that rewrite ports are supported.

### Encryption

Messages, images and voice are **encrypted and authenticated end to end**
with the Noise protocol (`Noise_IK_25519_ChaChaPoly_BLAKE2s`, the
construction WireGuard uses). The algorithms are public, as they should be:
the security rests on the private key alone. Only friends whose key you
entered can set up a session with you. See
[docs/protocol.md](docs/protocol.md#encryption).

A VPN (Tailscale, WireGuard, ZeroTier, ...) is optional. It helps where a
direct connection is blocked, and avoids opening ports on your router.

### Direct connection without a VPN

audio_turbo is always peer to peer: no server carries messages or calls.
Without a VPN, both friends add each other's **internet** address
(*Settings › Connection › Find my internet address* shows yours). The app
then keeps a path open through both home routers (UDP hole punching). This
works with most home routers, but not behind carrier-grade NAT (some mobile
and fiber providers) or strict firewalls.
See [docs/protocol.md](docs/protocol.md#direct-connection-without-a-vpn).

## Voice settings

| Setting | Description |
|---|---|
| Voice Input / Output Device | *Windows default device* follows the system default. A specific device can be chosen; if it is unplugged the default is used until it returns. Each device shows its detected type (Speakers, Headphones, Headset, Microphone). |
| Microphone / Output Volume | 0–500 % in-app gain, followed by a limiter so loud settings do not clip. The Windows volume mixer is never changed, so meeting apps are not affected. |
| Automatic Volume | Keeps speech at a constant loudness, on your microphone and on the voice you hear, even when the talker moves away from the microphone. On by default. |
| Echo Cancellation | Removes the other person's voice that your microphone picks up from your speakers, so nobody hears themselves and the call does not howl, also while both talk at once. On by default. |
| Call Sounds | A short chime when a voice chat starts and ends. |
| Voice Enhancement | High-pass filter, neural noise suppression (RNNoise) and a presence boost that make cheap earphone microphones sound clear. On by default. |
| Test Microphone | Plays your own voice back (after processing and threshold). |
| Voice Transmission Type | *Open Mic* (optional mute toggle key), *Push-to-Talk* or *Push-to-Mute*. Hotkeys work while the window is in the background and do not swallow the key. |
| Play a sound when the microphone is toggled | Short high/low beep. |
| Voice Transmission Threshold | *Off*, *Medium* (-45 dBFS), *High* (-30 dBFS) or *Custom*. The meter shows the threshold as a white marker. |
| Advanced Options | Custom threshold, threshold hold time and receive (jitter) buffer size. |

**Settings › Interface › Show Link Previews** turns off fetching link
previews. Fetching a preview contacts the linked site, which can see your IP
address.

## Using it together with meeting software

Audio devices are opened in WASAPI **shared mode**, the same way Zoom, Teams,
Discord or a browser open them, so all applications can capture from the same
microphone and play to the same headset simultaneously. Volume is applied
inside audio_turbo only.

## Using it as a library

Depend on the `audio_turbo_core` crate; it has no GUI dependencies:

```toml
[dependencies]
audio_turbo_core = { path = "../audio_turbo/crates/core/engine" }
```

```rust,no_run
use audio_turbo_core::{Engine, Friend, NetEvent, Settings, net::resolve};

let mut settings = Settings::default();
settings.friends.push(Friend { name: "Alice".into(), addr: "100.64.0.2".into() });

let (mut engine, events) = Engine::start(&settings)?;
let alice = resolve("100.64.0.2")?;
engine.send_message(alice, "Hi!")?;
engine.start_call(alice)?;

// Changes are applied immediately; call as often as you like.
settings.output_gain = 1.5;
engine.apply(&settings);

engine.send_image(alice, std::fs::read("photo.jpg")?)?;

for event in events.iter() {
    match event {
        NetEvent::Message { name, text, .. } => println!("{name}: {text}"),
        NetEvent::Image { data, .. } => std::fs::write("received.img", data)?,
        NetEvent::Invite { .. } => engine.accept_call()?,
        other => println!("{other:?}"),
    }
}
# Ok::<(), anyhow::Error>(())
```

Run `cargo doc --open` for the full API documentation.

## Translations

UI strings are flat JSON files keyed by identifier:

```text
crates/gui/translation/
├── en.json   English (default and fallback)
└── ja.json   Japanese
```

The files are embedded into the executable. A `translation` folder placed next
to the executable overrides the embedded copies, so wording can be adjusted
without rebuilding. Placeholders are written as `{name}`.

To add a language, add a variant to `Language` in
`crates/core/engine/src/settings.rs`, a `crates/gui/translation/<code>.json`
file and a line in `embedded()` in `crates/gui/src/ui/i18n.rs`. `cargo test` checks that every language has exactly the same
keys and that every key used by the UI exists.

## Architecture

```text
crates/
├── core/
│   ├── dsp/        audio_turbo_dsp       filters, AGC, limiter, gate, resampler
│   ├── protocol/   audio_turbo_protocol  packet codec, jitter buffer, image transfer
│   ├── audio/      audio_turbo_audio     devices, audio thread, hotkeys
│   ├── net/        audio_turbo_net       UDP socket, call signalling
│   └── engine/     audio_turbo_core      Engine facade, settings, integration tests
└── gui/            audio_turbo           egui front end, build.rs (icon)
```

- Audio is captured at the device rate, down-mixed to mono and resampled to
  48 kHz. 10 ms frames are sent as raw 16-bit PCM (about 0.8 Mbit/s per
  direction).
- The `cpal` callbacks only touch lock-free ring buffers.
- Devices are polled every 1.5 s; broken streams are reopened automatically.
- No `unsafe` code anywhere (`unsafe_code = "forbid"`).

The full specification, with diagrams, is in [`docs/`](docs/README.md):
[architecture](docs/architecture.md), [audio pipeline](docs/audio-pipeline.md),
[network protocol](docs/protocol.md) and [testing](docs/testing.md).

## Icon

`crates/gui/assets/icon.svg` is the only source of the application icon. `build.rs`
renders it with `resvg` into a multi-size icon in a `.res` file, which the
linker embeds into `audio_turbo.exe` (no `rc.exe` needed), and into the RGBA window icon shown in the title bar
and taskbar.

## CI

GitHub Actions (`.github/workflows/ci.yml`) runs clippy (strict workspace
lints, warnings are errors), the tests, a GUI-less build of the core library
and a release build on Windows, and uploads `audio_turbo.exe` as the
`audio_turbo-windows-x64` artifact.

## Releasing

```sh
cargo xtask --patch -m "message"   # 0.1.0 -> 0.1.1
cargo xtask --minor -m "message"   # 0.1.0 -> 0.2.0
cargo xtask --major -m "message"   # 0.1.0 -> 1.0.0
cargo xtask --patch -m "message" --dry-run   # show what would happen
```

On a clean `main`, this bumps the workspace version in `Cargo.toml` (and
`Cargo.lock`), commits it with the message, tags `vX.Y.Z` and pushes both.
The tag starts `.github/workflows/release.yml`, which tests, builds and
publishes a GitHub release with `audio_turbo-vX.Y.Z-windows-x64.zip` and the
message as release notes.

## Limitations

- One-to-one voice chat (one call at a time).
- Friends share keys by copy and paste; there is no key server.
- NAT traversal by hole punching only — no relay, so carrier-grade or
  symmetric NAT needs a VPN.
- Chat history is kept in memory only.
