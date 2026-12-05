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
- English UI by default, Japanese available. Translations live in
  [`translation/`](translation).
- Usable as a **library** without the GUI.

## Building

Requires Rust 1.88 or later (edition 2024) and Windows 10/11.

```sh
cargo run --release
```

Settings are stored in `%APPDATA%\audio_turbo\settings.json`.

On first start Windows Firewall asks whether `audio_turbo.exe` may use the
network. Allow at least private networks, otherwise friends cannot reach you.

## Usage

1. Open **Settings › Connection** (gear icon) and note one of **Your
   addresses**. Addresses from the VPN range are marked `(VPN)`.
2. Click **+** next to *Friends*, enter your friend's name and IP address
   (port optional, default `47015`). Your friend does the same with your
   address — packets from addresses that are not in the friend list are
   ignored.
3. Click a friend to open a chat tab, type a message and press **Enter**
   (**Shift+Enter** inserts a new line).
4. To send an image, press **Ctrl+V** with an image on the clipboard, drop an
   image file onto the window, or click the image button next to **Send**.
5. Click **Start Voice Chat**. Your friend gets an invite and can accept or
   decline. The active voice chat is docked at the bottom of the friends list,
   with level meters, a mute button and **Leave Voice Chat**.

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

### Why a VPN?

Messages and voice are sent as plain UDP datagrams **without encryption**.
On a LAN that is usually fine. Across the internet, put both machines on a VPN
(Tailscale, WireGuard, ZeroTier, ...) and use the VPN addresses. This also
avoids opening ports on your router.

## Voice settings

| Setting | Description |
|---|---|
| Voice Input / Output Device | *Windows default device* follows the system default. A specific device can be chosen; if it is unplugged the default is used until it returns. Each device shows its detected type (Speakers, Headphones, Headset, Microphone). |
| Microphone / Output Volume | 0–200 % in-app gain. The Windows volume mixer is never changed, so meeting apps are not affected. |
| Test Microphone | Plays your own voice back (after gain and threshold). |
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

Disable the default `gui` feature to drop the `eframe` dependency:

```toml
[dependencies]
audio_turbo = { path = "../audio_turbo", default-features = false }
```

```rust,no_run
use audio_turbo::{Engine, Friend, NetEvent, Settings, net::resolve};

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
translation/
├── en.json   English (default and fallback)
└── ja.json   Japanese
```

The files are embedded into the executable. A `translation` folder placed next
to the executable overrides the embedded copies, so wording can be adjusted
without rebuilding. Placeholders are written as `{name}`.

To add a language, add a variant to `Language` in `src/settings.rs`, a
`translation/<code>.json` file and a line in `embedded()` in
`src/ui/i18n.rs`. `cargo test` checks that every language has exactly the same
keys and that every key used by the UI exists.

## Architecture

```text
src/
├── lib.rs        crate docs and re-exports
├── engine.rs     Engine: the public facade
├── audio.rs      audio thread: device detection, capture, playback, mixing
├── dsp.rs        resampler, level meter, noise gate, beep
├── jitter.rs     jitter buffer for received voice
├── net.rs        UDP messaging and call signalling
├── transfer.rs   reliable image transfer (chunks + NACK retransmission)
├── protocol.rs   packet format
├── hotkey.rs     global hotkey polling
├── settings.rs   persisted settings
├── main.rs       GUI entry point (feature `gui`)
└── ui/           egui front end (Steam-like theme, i18n, images, links)
build.rs          renders assets/icon.svg into the exe icon and window icon
```

- Audio is captured at the device rate, down-mixed to mono and resampled to
  16 kHz. 20 ms frames are sent as raw 16-bit PCM (about 260 kbit/s per
  direction).
- The `cpal` callbacks only touch lock-free ring buffers and atomics.
- Devices are polled every 1.5 s; broken streams are reopened automatically.
- Images (up to 4 MiB; larger ones are downscaled and re-encoded) are split
  into 1 KiB chunks. The receiver requests missing chunks, so transfers
  survive packet loss.

## Icon

`assets/icon.svg` is the only source of the application icon. `build.rs`
renders it with `resvg` into a multi-size `.ico` that `winresource` embeds
into `audio_turbo.exe`, and into the RGBA window icon shown in the title bar
and taskbar.

## CI

GitHub Actions (`.github/workflows/ci.yml`) runs clippy, the tests and a
release build on Windows, and uploads `audio_turbo.exe` as the
`audio_turbo-windows-x64` artifact.

## Limitations

- One-to-one voice chat (one call at a time).
- No encryption — use a VPN across the internet.
- No NAT traversal — peers must be able to reach each other's UDP port
  (a VPN solves this as well).
- Chat history is kept in memory only.
