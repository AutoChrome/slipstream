"""Makes the sound effects that come with Slipstream. All are computed here, so
none belongs to anyone else. Needs numpy, scipy and ffmpeg."""

import subprocess
from pathlib import Path

import numpy as np
from scipy.signal import butter, sosfilt

R = 48_000
rng = np.random.default_rng(7)
out = Path(__file__).parent / "assets" / "sounds"


def t(s):
    return np.arange(int(s * R)) / R


def noise(s):
    return rng.uniform(-1, 1, int(s * R))


def tone(freq, s=None, shape="sine"):
    """`freq` may change over time."""
    f = np.full(int(s * R), float(freq)) if np.isscalar(freq) else freq
    p = np.cumsum(f) / R
    if shape == "saw":
        return 2 * (p % 1) - 1
    if shape == "square":
        return np.tanh(8 * np.sin(2 * np.pi * p))
    if shape == "triangle":
        return 2 * np.abs(2 * (p % 1) - 1) - 1
    return np.sin(2 * np.pi * p)


def sweep(a, b, s, curve=1.0):
    return a * (b / a) ** (np.linspace(0, 1, int(s * R)) ** curve)


def decay(x, half):
    return x * 0.5 ** (np.arange(len(x)) / R / half)


def shape(x, up=0.005, down=0.02):
    x = x.copy()
    a, b = max(int(up * R), 1), max(int(down * R), 1)
    x[:a] *= np.linspace(0, 1, a)
    x[-b:] *= np.linspace(1, 0, b)
    return x


def band(x, low=None, high=None, order=2):
    if low and high:
        sos = butter(order, [low, high], "band", fs=R, output="sos")
    elif low:
        sos = butter(order, low, "high", fs=R, output="sos")
    else:
        sos = butter(order, high, "low", fs=R, output="sos")
    return sosfilt(sos, x)


def moving_band(x, centres, width=0.5):
    """Noise whose pitch moves, made of short overlapping pieces."""
    step, result = 480, np.zeros(len(x) + 2000)
    window = np.hanning(step * 2)
    for at in range(0, len(x) - step * 2, step):
        c = centres[at]
        piece = band(x[at : at + step * 2], c * (1 - width), min(c * (1 + width), 23_000))
        result[at : at + step * 2] += piece * window
    return result[: len(x)]


def put(*parts):
    """Adds sounds together, each starting at a time."""
    length = max(int(at * R) + len(x) for at, x in parts)
    result = np.zeros(length)
    for at, x in parts:
        a = int(at * R)
        result[a : a + len(x)] += x
    return result


def bell(f, s, half=0.25, partials=((1, 1), (2.76, 0.5), (5.4, 0.25), (8.93, 0.12))):
    return shape(sum(a * decay(tone(f * m, s), half / m**0.5) for m, a in partials), 0.001)


def cymbal(s, half):
    return decay(band(noise(s), 5_000), half)


def snare(s=0.25):
    return decay(band(noise(s), 1_200), 0.03) + 0.7 * decay(tone(sweep(260, 170, s), None), 0.03)


def drum(f=90, s=0.4):
    return shape(decay(tone(sweep(f * 2.2, f, s, 0.3)), 0.07), 0.001)


def room(x, s=1.0, amount=0.3):
    """A simple echo of a room."""
    n = int(s * R)
    tail = rng.normal(0, 1, n) * 0.5 ** (np.arange(n) / R / (s / 6))
    tail /= np.sqrt(np.sum(tail**2))
    size = len(x) + n
    wet = np.fft.irfft(np.fft.rfft(x, size) * np.fft.rfft(tail, size), size)
    return shape(np.pad(x, (0, n)) + wet * amount, 0.001, 0.2)


def brass(freq):
    x = sum(tone(freq * d, None, "saw") for d in (0.997, 1, 1.004))
    return band(np.tanh(x), 120, 2_400)


def boom():
    x = decay(tone(sweep(130, 34, 1.8, 0.35)), 0.35)
    x += 0.4 * decay(band(noise(1.8), None, 500), 0.05)
    return room(np.tanh(3 * x), 1.2, 0.35)


def riser():
    s = 2.4
    k = np.linspace(0, 1, int(s * R)) ** 2
    x = moving_band(noise(s), sweep(300, 9_000, s)) * k * 2
    x += 0.35 * band(tone(sweep(110, 880, s, 1.5), None, "saw"), None, 4_000) * k
    return shape(x, 0.05, 0.01)


def whoosh(s, top):
    k = np.sin(np.linspace(0, np.pi, int(s * R))) ** 2
    c = 300 + (top - 300) * np.sin(np.linspace(0, np.pi, int(s * R)))
    return moving_band(noise(s), c, 0.6) * k


def scratch():
    pieces = []
    for at, a, b, s in ((0, 500, 2_600, 0.11), (0.12, 2_400, 400, 0.14), (0.27, 700, 180, 0.3)):
        x = 0.6 * tone(sweep(a, b, s), None, "saw") + moving_band(noise(s), sweep(a, b, s), 0.7) * 2
        pieces.append((at, shape(x, 0.01, 0.03)))
    return put(*pieces)


def roll():
    hits = []
    for n in range(46):
        at = n * 0.042
        hits.append((at, snare(0.12) * (0.25 + 0.75 * n / 46) * rng.uniform(0.8, 1)))
    return put(*hits, (1.98, drum() * 1.6), (1.98, cymbal(1.6, 0.3) * 0.9))


def trombone():
    notes = ((0, 311, 0.34), (0.38, 294, 0.34), (0.76, 277, 0.34), (1.14, 262, 1.3))
    parts = []
    for at, f, s in notes:
        k = t(s)
        bend = f * (1 - 0.03 * np.exp(-k * 25))
        if s > 1:
            bend = f * (1 + 0.035 * np.sin(2 * np.pi * 5.5 * k)) * np.linspace(1, 0.94, len(k))
        parts.append((at, shape(brass(bend), 0.03, 0.08 if s < 1 else 0.5)))
    return room(put(*parts), 0.6, 0.15)


def horn():
    def blast(s):
        k = t(s)
        f = 466 * (1 - 0.12 * np.exp(-k * 45))
        x = sum(tone(f * m, None, "saw") for m in (1, 1.01, 1.26, 1.5))
        return shape(np.tanh(1.6 * band(x, 300, 6_000)), 0.008, 0.05)

    return put((0, blast(0.13)), (0.17, blast(0.13)), (0.34, blast(0.13)), (0.51, blast(0.95)))


def glitch():
    parts, at = [], 0
    while at < 0.8:
        s = rng.choice([0.02, 0.035, 0.05, 0.08])
        x = tone(rng.uniform(90, 3_000), s, "square") if rng.random() < 0.65 else noise(s)
        hold = rng.integers(2, 26)
        x = np.repeat(x[::hold], hold)[: len(x)]
        parts.append((at, x * rng.uniform(0.4, 1)))
        at += s + rng.choice([0, 0, 0.02])
    return shape(put(*parts))


def suspense():
    s = 2.6
    x = sum(tone(f * 2 ** (rng.uniform(-0.2, 0.2) / 12), s, "saw") for f in (55, 58.3, 82.4, 110, 116.5))
    x = band(x, None, 900) * np.exp(-t(s) * 1.1)
    return room(np.tanh(put((0, x), (0, drum(48, 1.2) * 4))), 1.6, 0.4)


def explosion():
    s = 2.4
    x = band(noise(s), None, 900) * 3 * 0.5 ** (t(s) / 0.35)
    x += decay(noise(s), 0.03) * 1.5 + 1.5 * decay(tone(sweep(90, 28, s, 0.4)), 0.3)
    crackle = (rng.random(len(x)) > 0.9994) * rng.uniform(0.5, 2, len(x))
    x += band(np.convolve(crackle, np.exp(-np.arange(400) / 60))[: len(x)], 500) * np.exp(-t(s) * 2)
    return shape(np.tanh(2 * x), 0.001, 0.5)


def applause():
    s = 3.0
    x = np.zeros(int(s * R))
    for _ in range(620):
        at = int(rng.uniform(0, s - 0.05) * R)
        f = rng.uniform(700, 1_900)
        clap = decay(band(noise(0.03), f * 0.7, f * 1.6), 0.004)
        x[at : at + len(clap)] += clap * rng.uniform(0.2, 1)
    k = np.minimum(1, np.minimum(t(s) / 0.4, (s - t(s)) / 1.1))
    return room(x * k, 0.7, 0.4)


def crickets():
    def chirp():
        k = t(0.045)
        return np.sin(2 * np.pi * 4_350 * k) * np.sin(np.pi * k / 0.045) ** 2

    parts = []
    for start in (0.1, 0.85, 1.6, 2.35):
        parts += [(start + n * 0.055, chirp()) for n in range(5)]
    return room(put(*parts, (2.9, np.zeros(100))), 0.4, 0.1)


def arpeggio(notes, step, s, kind="triangle", half=0.12):
    return put(*((n * step, shape(decay(tone(f, s, kind), half), 0.003)) for n, f in enumerate(notes)))


def shutter():
    click = lambda f: decay(band(noise(0.05), f, f * 2.5), 0.005)
    return put((0, click(2_500)), (0.012, click(1_200) * 0.7), (0.085, click(3_000)), (0.1, click(900) * 0.8))


def heartbeat():
    beat = put((0, drum(52, 0.3)), (0.24, drum(44, 0.35) * 0.8))
    return band(put((0, beat), (0.9, beat), (1.8, beat)), None, 300)


def siren():
    s = 2.4
    f = 750 + 300 * np.sin(2 * np.pi * 1.25 * t(s) - np.pi / 2)
    return shape(band(tone(f, None, "square"), None, 3_500), 0.03, 0.15)


SOUNDS = {
    "Impacts/Boom": boom,
    "Impacts/Explosion": explosion,
    "Impacts/Bonk": lambda: put((0, bell(410, 0.4, 0.05, ((1, 1), (1.9, 0.5), (3.1, 0.3)))), (0, drum(150, 0.2))),
    "Impacts/Punch": lambda: np.tanh(3 * (drum(70, 0.3) + 0.6 * decay(band(noise(0.3), 300, 3_000), 0.015))),
    "Impacts/Suspense": suspense,
    "Movement/Whoosh": lambda: whoosh(0.7, 2_600),
    "Movement/Swish": lambda: whoosh(0.28, 5_500),
    "Movement/Riser": riser,
    "Movement/Laser": lambda: shape(decay(tone(sweep(2_600, 160, 0.35, 0.6), None, "square"), 0.12), 0.002),
    "Movement/Record scratch": scratch,
    "Comedy/Sad trombone": trombone,
    "Comedy/Air horn": horn,
    "Comedy/Ba dum tss": lambda: put((0, drum(120)), (0.17, drum(85)), (0.42, cymbal(1.4, 0.2)), (0.42, drum(60) * 0.7)),
    "Comedy/Drum roll": roll,
    "Comedy/Crickets": crickets,
    "Comedy/Applause": applause,
    "Comedy/Boing": lambda: shape(decay(tone(180 + 90 * np.sin(2 * np.pi * (4 + 9 * t(0.9)) * t(0.9)) * np.exp(-t(0.9) * 3), None, "triangle"), 0.2), 0.004, 0.1),
    "Alerts/Ding": lambda: bell(1_320, 1.3, 0.22),
    "Alerts/Correct": lambda: put((0, bell(784, 0.5, 0.1)), (0.13, bell(1_175, 0.9, 0.16))),
    "Alerts/Wrong": lambda: put(*((a, shape(band(tone(116, 0.2, "square") + tone(123, 0.2, "square"), None, 2_500), 0.004, 0.02)) for a in (0, 0.26))),
    "Alerts/Pop": lambda: shape(decay(tone(sweep(320, 1_100, 0.1)), 0.03), 0.002),
    "Alerts/Click": lambda: decay(band(noise(0.04), 1_800, 7_000), 0.003),
    "Alerts/Bleep": lambda: shape(tone(1_000, 0.7), 0.003, 0.003),
    "Alerts/Siren": siren,
    "Alerts/Camera shutter": shutter,
    "Game/Pick up": lambda: arpeggio((1_175, 1_760), 0.06, 0.35),
    "Game/Level up": lambda: arpeggio((392, 494, 587, 784, 988, 1_175), 0.085, 0.5),
    "Game/Power down": lambda: shape(band(tone(sweep(620, 55, 1.0, 0.8), None, "square"), None, 3_000), 0.004, 0.2),
    "Game/Glitch": glitch,
    "Game/Heartbeat": heartbeat,
}
if __name__ == "__main__":
    for name, make in SOUNDS.items():
        x = np.nan_to_num(make())
        x = x / np.max(np.abs(x))
        # Equally loud to the ear, more or less, but never clipped.
        blocks = np.sqrt([np.mean(b**2) for b in np.array_split(x, max(len(x) // 4_800, 1))])
        gain = min(0.24 / np.max(blocks), 0.89)
        path = out / (name + ".m4a")
        path.parent.mkdir(parents=True, exist_ok=True)
        data = (x * gain * 32_767).astype("<i2").tobytes()
        args = "ffmpeg -v error -y -f s16le -ar 48000 -ac 1 -i - -c:a aac -b:a 144k -bitexact"
        subprocess.run([*args.split(), str(path)], input=data, check=True)
        print(f"{name}: {len(x) / R:.2f} s, {path.stat().st_size // 1024} KB")
