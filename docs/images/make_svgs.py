"""Generates the illustrations in docs/images: python docs/images/make_svgs.py docs/images"""
import cmath
import math
import sys

OUT = sys.argv[1]
TEAL, INDIGO, INK, MUTED, GRID, BG = "#14b8a6", "#4f46e5", "#1e293b", "#64748b", "#e2e8f0", "#ffffff"
ORANGE = "#f97316"
FONT = "font-family='Segoe UI, Helvetica, Arial, sans-serif'"


def svg(w, h, body):
    return (
        f"<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {w} {h}' width='{w}' height='{h}'>\n"
        "<defs><linearGradient id='brand' x1='0' y1='0' x2='1' y2='1'>"
        f"<stop offset='0' stop-color='{TEAL}'/><stop offset='1' stop-color='{INDIGO}'/></linearGradient>"
        f"<marker id='arrow' viewBox='0 0 10 10' refX='9' refY='5' markerWidth='7' markerHeight='7' orient='auto-start-reverse'>"
        f"<path d='M0,0 L10,5 L0,10 z' fill='{INK}'/></marker></defs>\n"
        f"<rect width='{w}' height='{h}' fill='{BG}'/>\n{body}\n</svg>\n"
    )


def text(x, y, s, size=14, color=INK, anchor="middle", weight="normal"):
    return f"<text x='{x}' y='{y}' {FONT} font-size='{size}' fill='{color}' text-anchor='{anchor}' font-weight='{weight}'>{s}</text>"


# ---------------------------------------------------------------- overview
def pc(x, y, name):
    return "\n".join([
        f"<rect x='{x}' y='{y}' width='190' height='120' rx='10' fill='#f8fafc' stroke='{INK}' stroke-width='2'/>",
        f"<rect x='{x+12}' y='{y+12}' width='166' height='84' rx='4' fill='url(#brand)'/>",
        # speech bubble with level bars on the screen
        f"<rect x='{x+60}' y='{y+28}' width='70' height='44' rx='10' fill='white'/>",
        f"<path d='M{x+72},{y+72} l-6,12 l16,-12 z' fill='white'/>",
        *[f"<rect x='{x+73+i*10}' y='{y+50-hh/2}' width='5' height='{hh}' rx='2' fill='{INDIGO}'/>"
          for i, hh in enumerate([8, 18, 26, 18, 8])],
        f"<rect x='{x+70}' y='{y+120}' width='50' height='10' fill='{INK}'/>",
        f"<rect x='{x+45}' y='{y+130}' width='100' height='6' rx='3' fill='{INK}'/>",
        text(x + 95, y + 160, name, 16, INK, weight="bold"),
    ])


def headset(cx, cy):
    return (f"<path d='M{cx-22},{cy} a22,22 0 0 1 44,0' fill='none' stroke='{INK}' stroke-width='4'/>"
            f"<rect x='{cx-28}' y='{cy-4}' width='10' height='18' rx='4' fill='{INK}'/>"
            f"<rect x='{cx+18}' y='{cy-4}' width='10' height='18' rx='4' fill='{INK}'/>"
            f"<path d='M{cx-23},{cy+12} q4,16 22,16' fill='none' stroke='{INK}' stroke-width='3'/>"
            f"<circle cx='{cx+1}' cy='{cy+28}' r='4' fill='{ORANGE}'/>")


def overview():
    b = [text(450, 36, "audio_turbo: direct peer-to-peer chat, no server", 20, INK, weight="bold")]
    b.append(pc(40, 90, "Alice's PC"))
    b.append(pc(670, 90, "Bob's PC"))
    b.append(headset(135, 300))
    b.append(headset(765, 300))
    b.append(text(135, 360, "headset (shared with Zoom/Teams)", 12, MUTED))
    b.append(text(765, 360, "headset (shared with Zoom/Teams)", 12, MUTED))
    # tunnel
    b.append(f"<rect x='260' y='120' width='380' height='70' rx='35' fill='#eef2ff' stroke='{INDIGO}' stroke-width='2' stroke-dasharray='6 4'/>")
    b.append(text(450, 112, "Noise-encrypted UDP: LAN, internet or VPN", 13, INDIGO))
    b.append(f"<line x1='275' y1='142' x2='625' y2='142' stroke='{INK}' stroke-width='2' marker-end='url(#arrow)'/>")
    b.append(f"<line x1='625' y1='168' x2='275' y2='168' stroke='{INK}' stroke-width='2' marker-end='url(#arrow)'/>")
    b.append(text(450, 137, "UDP :47015", 12, INK))
    b.append(text(450, 184, "UDP :47015", 12, INK))
    # packet kinds
    rows = [("Voice", "100 packets/s, 10 ms of 48 kHz PCM each", TEAL),
            ("Signalling", "Invite · Accept · Decline · Hangup · Keepalive", INDIGO),
            ("Chat", "Text messages, images in 1 KiB chunks", ORANGE)]
    for i, (k, v, c) in enumerate(rows):
        y = 235 + i * 34
        b.append(f"<rect x='300' y='{y-16}' width='12' height='12' rx='3' fill='{c}'/>")
        b.append(text(320, y - 5, k, 14, INK, "start", "bold"))
        b.append(text(410, y - 5, v, 13, MUTED, "start"))
    b.append(text(450, 360, "Only IP addresses in the friend list are accepted.", 13, MUTED))
    return svg(900, 380, "\n".join(b))


# ---------------------------------------------------------------- enhancer
def biquad_hp(fs, f0, q):
    w0 = 2 * math.pi * f0 / fs
    c, s = math.cos(w0), math.sin(w0)
    a = s / (2 * q)
    return [(1 + c) / 2, -(1 + c), (1 + c) / 2], [1 + a, -2 * c, 1 - a]


def biquad_peak(fs, f0, q, g):
    A = 10 ** (g / 40)
    w0 = 2 * math.pi * f0 / fs
    c, s = math.cos(w0), math.sin(w0)
    a = s / (2 * q)
    return [1 + a * A, -2 * c, 1 - a * A], [1 + a / A, -2 * c, 1 - a / A]


def resp(bq, f, fs):
    b, a = bq
    z = cmath.exp(-1j * 2 * math.pi * f / fs)
    return abs((b[0] + b[1] * z + b[2] * z * z) / (a[0] + a[1] * z + a[2] * z * z))


def enhancer():
    fs = 48000
    qs = [1 / (2 * math.cos(math.pi / 8)), 1 / (2 * math.cos(3 * math.pi / 8))]
    stages = [biquad_hp(fs, 90, q) for q in qs] + [biquad_peak(fs, 3000, 0.9, 3.0)]
    x0, y0, w, h = 80, 60, 760, 300
    fmin, fmax, dmin, dmax = 20, 20000, -40, 6

    def fx(f):
        return x0 + w * math.log10(f / fmin) / math.log10(fmax / fmin)

    def dy(d):
        return y0 + h * (dmax - d) / (dmax - dmin)

    b = [text(460, 32, "Voice enhancer: frequency response of the fixed filters", 18, INK, weight="bold")]
    # bands
    b.append(f"<rect x='{fx(20)}' y='{y0}' width='{fx(85)-fx(20)}' height='{h}' fill='#fee2e2'/>")
    b.append(text((fx(20) + fx(85)) / 2, y0 + 18, "rumble, pops", 12, "#b91c1c"))
    b.append(f"<rect x='{fx(85)}' y='{y0}' width='{fx(8000)-fx(85)}' height='{h}' fill='#ecfeff'/>")
    b.append(text((fx(300) + fx(1000)) / 2, y0 + 18, "speech band", 12, "#0e7490"))
    b.append(f"<rect x='{fx(2000)}' y='{y0}' width='{fx(5000)-fx(2000)}' height='{h}' fill='#e0e7ff' opacity='0.8'/>")
    b.append(text(fx(3160), y0 + h - 12, "consonants", 12, INDIGO))
    for f in [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000]:
        b.append(f"<line x1='{fx(f)}' y1='{y0}' x2='{fx(f)}' y2='{y0+h}' stroke='{GRID}'/>")
        lab = f"{f//1000}k" if f >= 1000 else str(f)
        b.append(text(fx(f), y0 + h + 20, lab, 12, MUTED))
    for d in range(-40, 7, 6 if False else 10):
        b.append(f"<line x1='{x0}' y1='{dy(d)}' x2='{x0+w}' y2='{dy(d)}' stroke='{GRID}'/>")
        b.append(text(x0 - 8, dy(d) + 4, f"{d:+d}" if d else "0", 12, MUTED, "end"))
    b.append(f"<line x1='{x0}' y1='{dy(0)}' x2='{x0+w}' y2='{dy(0)}' stroke='{MUTED}' stroke-dasharray='4 3'/>")
    pts = []
    n = 400
    for i in range(n + 1):
        f = fmin * (fmax / fmin) ** (i / n)
        g = 1.0
        for st in stages:
            g *= resp(st, f, fs)
        d = max(dmin, 20 * math.log10(g))
        pts.append(f"{fx(f):.1f},{dy(d):.1f}")
    b.append(f"<polyline points='{' '.join(pts)}' fill='none' stroke='{INDIGO}' stroke-width='3'/>")
    b.append(text(x0 + w / 2, y0 + h + 44, "Frequency (Hz)", 13, INK))
    b.append(f"<text x='24' y='{y0+h/2}' {FONT} font-size='13' fill='{INK}' text-anchor='middle' transform='rotate(-90 24 {y0+h/2})'>Gain (dB)</text>")
    b.append(text(fx(140), dy(-30), "high-pass 90 Hz,", 12, INK, "start"))
    b.append(text(fx(140), dy(-30) + 16, "24 dB/octave", 12, INK, "start"))
    b.append(text(fx(3000), dy(3) - 10, "+3 dB @ 3 kHz", 12, INK))
    b.append(text(x0 + w / 2, y0 + h + 72,
                  "RNNoise (not shown) removes noise adaptively; it has no fixed response.", 12, MUTED))
    return svg(900, 450, "\n".join(b))


# ---------------------------------------------------------------- AGC
def agc():
    x0, y0, w, h = 90, 70, 740, 260
    tmax, dmin, dmax = 12.0, -60, 0

    def tx(t):
        return x0 + w * t / tmax

    def dy(d):
        return y0 + h * (dmax - d) / (dmax - dmin)

    # Illustrative scenario: near (−12), walks away to far (−45), comes back.
    def raw(t):
        if t < 3:
            return -14
        if t < 6:
            return -14 - (t - 3) / 3 * 31
        if t < 9:
            return -45
        return -45 + min(1, (t - 9) / 1.5) * 31

    def out(t):
        # follows the target with a ~0.5 s release lag when the level falls
        r = raw(t)
        lag = raw(max(0, t - 0.5))
        return -20 + max(-4, min(2, (r - lag) * 0.6))

    b = [text(460, 32, "Automatic volume: a talker walks away from the microphone and back", 18, INK, weight="bold")]
    for d in range(-60, 1, 10):
        b.append(f"<line x1='{x0}' y1='{dy(d)}' x2='{x0+w}' y2='{dy(d)}' stroke='{GRID}'/>")
        b.append(text(x0 - 8, dy(d) + 4, str(d), 12, MUTED, "end"))
    for t in range(0, 13, 2):
        b.append(text(tx(t), y0 + h + 20, f"{t} s", 12, MUTED))
    b.append(f"<line x1='{x0}' y1='{dy(-20)}' x2='{x0+w}' y2='{dy(-20)}' stroke='{TEAL}' stroke-dasharray='6 4'/>")
    b.append(text(x0 + w + 6, dy(-20) + 4, "target", 12, TEAL, "start"))
    b.append(f"<line x1='{x0}' y1='{dy(-55)}' x2='{x0+w}' y2='{dy(-55)}' stroke='#fca5a5' stroke-dasharray='3 3'/>")
    b.append(text(x0 + w + 6, dy(-55) + 4, "noise cap", 12, "#b91c1c", "start"))
    n = 300
    rp = " ".join(f"{tx(i*tmax/n):.1f},{dy(raw(i*tmax/n)):.1f}" for i in range(n + 1))
    op = " ".join(f"{tx(i*tmax/n):.1f},{dy(out(i*tmax/n)):.1f}" for i in range(n + 1))
    b.append(f"<polyline points='{rp}' fill='none' stroke='{MUTED}' stroke-width='3' stroke-dasharray='8 5'/>")
    b.append(f"<polyline points='{op}' fill='none' stroke='{INDIGO}' stroke-width='3'/>")
    # gain arrow at far position
    b.append(f"<line x1='{tx(7.5)}' y1='{dy(-45)-4}' x2='{tx(7.5)}' y2='{dy(-20)+8}' stroke='{ORANGE}' stroke-width='2.5' marker-end='url(#arrow)'/>")
    b.append(text(tx(7.5) + 8, dy(-33), "+25 dB gain", 13, ORANGE, "start", "bold"))
    for t, lab in [(1.5, "near"), (7.5, "far"), (11, "near")]:
        b.append(text(tx(t), y0 - 8, lab, 13, INK, weight="bold"))
    b.append(text(x0 + w / 2, y0 + h + 44, "Time", 13, INK))
    b.append(f"<text x='30' y='{y0+h/2}' {FONT} font-size='13' fill='{INK}' text-anchor='middle' transform='rotate(-90 30 {y0+h/2})'>Speech level (dBFS)</text>")
    ly = y0 + h + 70
    b.append(f"<line x1='250' y1='{ly}' x2='290' y2='{ly}' stroke='{MUTED}' stroke-width='3' stroke-dasharray='8 5'/>")
    b.append(text(298, ly + 4, "microphone (before)", 13, INK, "start"))
    b.append(f"<line x1='480' y1='{ly}' x2='520' y2='{ly}' stroke='{INDIGO}' stroke-width='3'/>")
    b.append(text(528, ly + 4, "sent / heard (after AGC)", 13, INK, "start"))
    b.append(text(450, ly + 30, "Illustration. Gain range +30 / −15 dB; attack ~50 ms, release ~0.5 s; pauses hold the gain.", 12, MUTED))
    return svg(920, 440, "\n".join(b))


# ---------------------------------------------------------------- test harness
def box(x, y, w, h, title, sub="", fill="#f8fafc", stroke=INK):
    s = [f"<rect x='{x}' y='{y}' width='{w}' height='{h}' rx='8' fill='{fill}' stroke='{stroke}' stroke-width='1.5'/>",
         text(x + w / 2, y + (h / 2 if not sub else h / 2 - 4), title, 14, INK, weight="bold")]
    if sub:
        s.append(text(x + w / 2, y + h / 2 + 14, sub, 11, MUTED))
    return "\n".join(s)


def arrow(x1, y1, x2, y2):
    return f"<line x1='{x1}' y1='{y1}' x2='{x2}' y2='{y2}' stroke='{INK}' stroke-width='1.8' marker-end='url(#arrow)'/>"


def harness():
    b = [text(460, 30, "Integration tests: two real engines, virtual sound cards, loopback UDP", 18, INK, weight="bold")]
    for (x, name) in [(30, "alice"), (630, "bob")]:
        b.append(f"<rect x='{x}' y='55' width='260' height='300' rx='12' fill='#f1f5f9' stroke='{MUTED}' stroke-dasharray='5 4'/>")
        b.append(text(x + 130, 78, f"Peer \"{name}\"", 15, INK, weight="bold"))
        b.append(box(x + 20, 95, 220, 50, "card clock thread", "10 ms periods of wall-clock time", "#fff7ed", ORANGE))
        b.append(box(x + 20, 175, 100, 45, "VirtualMic", "", "white"))
        b.append(box(x + 140, 175, 100, 45, "VirtualSpeaker", "", "white"))
        b.append(box(x + 20, 255, 220, 70, "Engine", "production audio + DSP + net", "#eef2ff", INDIGO))
        b.append(arrow(x + 70, 145, x + 70, 173))
        b.append(arrow(x + 70, 220, x + 70, 253))
        b.append(arrow(x + 190, 253, x + 190, 222))
        b.append(arrow(x + 190, 173, x + 190, 147))
        b.append(text(x + 62, 165, "script", 10, MUTED, "end"))
        b.append(text(x + 198, 165, "record", 10, MUTED, "start"))
    b.append(f"<rect x='370' y='250' width='180' height='90' rx='8' fill='#ecfeff' stroke='{TEAL}' stroke-width='1.5'/>")
    b.append(text(460, 274, "Relay (optional)", 14, INK, weight="bold"))
    for i, s in enumerate(["delay + jitter (reorder)", "duplicates", "drop chosen packets"]):
        b.append(text(460, 300 + i * 14, s, 11, MUTED))
    b.append(f"<line x1='272' y1='290' x2='368' y2='290' stroke='{INK}' stroke-width='1.8' marker-start='url(#arrow)' marker-end='url(#arrow)'/>")
    b.append(f"<line x1='552' y1='290' x2='648' y2='290' stroke='{INK}' stroke-width='1.8' marker-start='url(#arrow)' marker-end='url(#arrow)'/>")
    b.append(text(320, 282, "UDP", 11, INK))
    b.append(text(600, 282, "UDP", 11, INK))
    b.append(text(460, 385, "Assertions: bit-exact delivery, SNR, latency, levels; the relay and clocks report their own timing errors.", 12, MUTED))
    return svg(920, 400, "\n".join(b))


# ---------------------------------------------------------------- echo
def echo():
    b = [text(460, 30, "Echo cancellation: the speaker's sound is removed from the microphone", 18, INK, weight="bold")]
    # Bob's PC side
    b.append(f"<rect x='30' y='60' width='860' height='250' rx='14' fill='#f8fafc' stroke='{MUTED}' stroke-dasharray='5 4'/>")
    b.append(text(110, 84, "Bob's PC", 15, INK, weight="bold"))
    b.append(box(60, 110, 150, 50, "from Alice", "network", "#eef2ff", INDIGO))
    b.append(box(260, 110, 150, 50, "speaker", "", "white"))
    b.append(arrow(210, 135, 258, 135))
    # sound waves from speaker down to mic
    for i, r in enumerate([18, 30, 42]):
        b.append(f"<path d='M{335-r},{175+i*8} q{r},{20} {2*r},0' fill='none' stroke='{ORANGE}' stroke-width='2' opacity='{0.9-i*0.25}'/>")
    b.append(text(335, 230, "echo through the room", 12, ORANGE))
    b.append(box(260, 240, 150, 50, "microphone", "Bob's voice + echo", "white"))
    b.append(box(470, 110, 170, 50, "adaptive filter", "learns the echo path", "#ecfeff", TEAL))
    b.append(arrow(410, 135, 468, 135))
    b.append(f"<circle cx='560' cy='265' r='18' fill='white' stroke='{INK}' stroke-width='2'/>")
    b.append(text(560, 271, "−", 22, INK, weight="bold"))
    b.append(arrow(410, 265, 540, 265))
    b.append(arrow(555, 160, 558, 245))
    b.append(text(565, 205, "echo estimate", 12, TEAL, "start"))
    b.append(box(660, 240, 200, 50, "to Alice", "Bob's voice only", "#eef2ff", INDIGO))
    b.append(arrow(578, 265, 658, 265))
    b.append(f"<path d='M600,250 C640,200 640,170 640,162' fill='none' stroke='{MUTED}' stroke-dasharray='4 3' marker-end='url(#arrow)'/>")
    b.append(text(650, 200, "error adapts the filter", 11, MUTED, "start"))
    b.append(text(460, 335, "Without it, Alice hears herself ~0.1 s later; with speakers on both sides the sound loops and howls.", 12, MUTED))
    return svg(920, 350, "\n".join(b))


for name, fn in [("overview", overview), ("enhancer", enhancer), ("agc", agc), ("test-harness", harness), ("echo", echo)]:
    with open(f"{OUT}/{name}.svg", "w", encoding="utf-8", newline="\n") as f:
        f.write(fn())
print("ok")
