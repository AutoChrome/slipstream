"""Draws the stickers and overlays that come with Slipstream. All are drawn
here, so none belongs to anyone else. Needs Pillow and numpy, and for the words
the Impact font of Windows."""

import math
import random
from pathlib import Path

import numpy as np
from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

out = Path(__file__).parent / "assets" / "memes"
S = 2  # Drawn larger and then shrunk, for smooth edges.
INK, WHITE, RED = (20, 20, 28, 255), (255, 255, 255, 255), (235, 40, 45, 255)
YELLOW, GOLD = (255, 209, 40, 255), (214, 150, 10, 255)
TAU = math.tau


def canvas(w=480, h=480):
    image = Image.new("RGBA", (w * S, h * S), (0, 0, 0, 0))
    return image, ImageDraw.Draw(image)


def done(image):
    # Colours are weighted by alpha, or edges would turn dark.
    a = np.asarray(image, dtype=np.float32) / 255
    a[..., :3] *= a[..., 3:]
    h, w = a.shape[0] // S, a.shape[1] // S
    a = a.reshape(h, S, w, S, 4).mean((1, 3))
    a[..., :3] /= np.maximum(a[..., 3:], 1e-6)
    return Image.fromarray((a * 255 + 0.5).astype("uint8"), "RGBA")


def p(points, by=1.0, dx=0, dy=0):
    return [((x * by + dx) * S, (y * by + dy) * S) for x, y in points]


def circle(d, x, y, r, **more):
    if "width" in more:
        more["width"] = int(more["width"] * S)
    d.ellipse([(x - r) * S, (y - r) * S, (x + r) * S, (y + r) * S], **more)


def line(d, points, fill, width):
    d.line(p(points), fill=fill, width=int(width * S), joint="curve")
    for x, y in (points[0], points[-1]):
        circle(d, x, y, width / 2, fill=fill)


def outlined(image, width, colour=INK):
    """Puts an edge around whatever has been drawn."""
    alpha = image.getchannel("A")
    size = int(width * S)
    grown = alpha.filter(ImageFilter.GaussianBlur(size / 2)).point(lambda v: 255 if v > 14 else 0)
    grown = ImageChops.lighter(grown.filter(ImageFilter.GaussianBlur(S * 0.7)), alpha)
    back = Image.new("RGBA", image.size, colour)
    back.putalpha(grown)
    back.alpha_composite(image)
    return back


def word(text, colour, tilt=0, size=170):
    font = ImageFont.truetype("impact.ttf", size * S)
    left, top, right, bottom = font.getbbox(text)
    pad = 34 * S
    image = Image.new("RGBA", (right - left + pad * 2, bottom - top + pad * 2), (0, 0, 0, 0))
    ImageDraw.Draw(image).text((pad - left, pad - top), text, font=font, fill=colour)
    image = outlined(outlined(image, 9), 5, WHITE)
    image = image.rotate(tilt, Image.BICUBIC, expand=True)
    w, h = (n // S * S for n in image.size)
    return done(image.crop((0, 0, w, h)))


def star(x, y, outer, inner, count, turn=0.0):
    points = []
    for n in range(count * 2):
        r, a = (outer, inner)[n % 2], TAU * n / count / 2 + turn
        points.append((x + r * math.cos(a), y + r * math.sin(a)))
    return points


def sunglasses():
    rows = [
        "################################",
        "################################",
        "..##############..##############",
        "..##ww##ww######..##ww##ww######",
        "...##ww##ww####....##ww##ww####.",
        "....##ww##ww##......##ww##ww##..",
        ".....########........########...",
    ]
    image, d = canvas(512, 112)
    for y, row in enumerate(rows):
        for x, c in enumerate(row):
            if c != ".":
                box = [x * 16 * S, y * 16 * S, (x + 1) * 16 * S - 1, (y + 1) * 16 * S - 1]
                d.rectangle(box, fill=WHITE if c == "w" else (12, 12, 14, 255))
    return done(image)


def arrow(n, count):
    image, d = canvas()
    push = 26 * abs(math.sin(TAU / 2 * n / count))
    shape = [(40, 175), (250, 175), (250, 90), (410, 240), (250, 390), (250, 305), (40, 305)]
    d.polygon(p(shape, 1, push), fill=RED)
    return done(outlined(outlined(image, 5, WHITE), 4))


def ring(n, count):
    image, d = canvas()
    k = min(1, (n + 1) / (count * 0.45))
    points = []
    for i in range(int(140 * k) + 2):
        a = TAU * (i / 130 - 0.3)
        r = 1 + 0.05 * math.sin(a * 2) + i * 0.0006
        points.append((240 + 205 * r * math.cos(a), 240 + 165 * r * math.sin(a)))
    line(d, points, RED, 20)
    return done(image)


def hit_marker(n, count):
    image, d = canvas(320, 320)
    k = n / count
    grow = 1.25 - 0.25 * min(1, k * 5)
    alpha = int(255 * min(1, (1 - k) * 2.5))
    for sx, sy in ((1, 1), (1, -1), (-1, 1), (-1, -1)):
        points = [(160 + sx * r * grow, 160 + sy * r * grow) for r in (38, 112)]
        line(d, points, (0, 0, 0, alpha // 2), 20)
        line(d, points, (255, 255, 255, alpha), 12)
    return done(image)


def speed_lines(n, count):
    rng = random.Random(n)
    image, d = canvas(960, 540)
    for _ in range(95):
        a, wide = rng.uniform(0, TAU), rng.uniform(0.004, 0.02)
        near = rng.uniform(0.62, 0.95)
        far = 1.6
        point = lambda r, a: (480 + 480 * r * math.cos(a) * 1.05, 270 + 270 * r * math.sin(a) * 1.05)
        d.polygon(p([point(near, a), point(far, a - wide), point(far, a + wide)]), fill=(255, 255, 255, 225))
    return done(image)


def confetti(n, count):
    rng = random.Random(4)
    image, d = canvas(960, 540)
    colours = ["#ff4d5e", "#ffd128", "#38c172", "#3da5ff", "#b26bff", "#ff8b2b"]
    for _ in range(130):
        x, y, fall = rng.uniform(0, 960), rng.uniform(0, 1), rng.choice([1, 1, 2])
        phase, spin, size = rng.random(), rng.choice([1, 2, 3]), rng.uniform(8, 15)
        k = n / count
        cy = ((y + k * fall) % 1) * 600 - 30
        cx = x + 26 * math.sin(TAU * (k * spin + phase))
        turn = TAU * (k * spin + phase)
        flat = max(abs(math.cos(turn)), 0.15)
        corners = [(-1, -0.6 * flat), (1, -0.6 * flat), (1, 0.6 * flat), (-1, 0.6 * flat)]
        c, s = math.cos(phase * 9 + turn / 2), math.sin(phase * 9 + turn / 2)
        d.polygon(p([(cx + size * (x * c - y * s), cy + size * (x * s + y * c)) for x, y in corners]), fill=rng.choice(colours))
    return done(image)


def explosion(n, count):
    rng = random.Random(2)
    image, d = canvas()
    k = n / (count - 1)
    size = 1 - (1 - min(1, k * 2.4)) ** 3
    gone = max(0, (k - 0.45) / 0.55)
    for colour, scale, jag in (((60, 52, 58), 1.0, 13), ((236, 72, 28), 0.88, 12), ((255, 150, 32), 0.66, 11), ((255, 232, 120), 0.42, 9)):
        r = 228 * size * scale * (1 - gone * (1 - scale) * 1.2)
        if r > 4:
            points = star(240, 240, r, r * 0.66, jag, scale * 3)
            points = [(240 + (x - 240) * rng.uniform(0.86, 1), 240 + (y - 240) * rng.uniform(0.86, 1)) for x, y in points]
            d.polygon(p(points), fill=(*colour, int(255 * (1 - gone) ** 0.8)))
    return done(image)


def flames(n, count):
    rng = random.Random(11)
    image, d = canvas(960, 300)
    k = n / count
    for colour, height, width in (("#e2331b", 230, 62), ("#ff8a1f", 165, 46), ("#ffe06a", 92, 32)):
        for i in range(24):
            x = (i + 0.5) * 41 + rng.uniform(-10, 10)
            phase, pace = rng.random(), rng.choice([1, 2])
            h = height * (0.62 + 0.38 * math.sin(TAU * (k * pace + phase)))
            sway = 20 * math.sin(TAU * (k * 2 + phase))
            left, right = [], []
            for m in range(13):
                u = m / 12
                w = width * (1 - u) ** 0.7 * (0.75 + 0.5 * math.sin(math.pi * min(u * 1.6, 1)))
                cx = x + sway * u**1.5
                left.append((cx - w, 304 - h * u))
                right.append((cx + w, 304 - h * u))
            d.polygon(p(left + right[::-1]), fill=colour)
    return done(image)


def laser_eyes():
    image, d = canvas(960, 540)
    glow, g = canvas(960, 540)
    for x in (380, 580):
        for draw, w, colour in ((g, 34, (255, 20, 20, 255)), (d, 9, (255, 235, 225, 255))):
            draw.polygon(p([(-10, 270 - w / 2), (970, 270 - w / 2), (970, 270 + w / 2), (-10, 270 + w / 2)]), fill=colour)
            draw.polygon(p(star(x, 270, w * 2.4, w * 0.6, 6)), fill=colour)
    soft = glow.filter(ImageFilter.GaussianBlur(20 * S))
    soft.alpha_composite(glow.filter(ImageFilter.GaussianBlur(5 * S)))
    soft.alpha_composite(image)
    return done(soft)


def crown():
    image, d = canvas(480, 360)
    d.polygon(p([(50, 100), (145, 195), (240, 50), (335, 195), (430, 100), (395, 310), (85, 310)]), fill=YELLOW)
    d.rectangle([85 * S, 268 * S, 395 * S, 310 * S], fill=GOLD)
    for x, y in ((50, 96), (240, 50), (430, 96)):
        circle(d, x, y, 22, fill=YELLOW)
    for x, c in ((145, "#3da5ff"), (240, "#eb282d"), (335, "#3da5ff")):
        circle(d, x, 289, 13, fill=c)
    return done(outlined(image, 9))


def face(d, colour=YELLOW):
    circle(d, 240, 240, 200, fill=colour)
    circle(d, 240, 240, 200, outline=GOLD, width=8)


def laughing(n, count):
    image, d = canvas()
    face(d)
    for x in (165, 315):
        line(d, [(x - 42, 205), (x, 165), (x + 42, 205)], INK, 15)
    d.pieslice([115 * S, 160 * S, 365 * S, 400 * S], 0, 180, fill=(110, 20, 30, 255))
    d.chord([125 * S, 270 * S, 355 * S, 300 * S], 180, 360, fill=WHITE)
    d.rectangle([128 * S, 280 * S, 352 * S, 302 * S], fill=WHITE)
    circle(d, 240, 365, 36, fill=(240, 90, 100, 255))
    for x, turn in ((70, 0.4), (410, -0.4)):
        drop = Image.new("RGBA", image.size, (0, 0, 0, 0))
        e = ImageDraw.Draw(drop)
        e.polygon(p([(x, 195), (x - 30, 262), (x + 30, 262)]), fill=(80, 170, 255, 255))
        circle(e, x, 268, 32, fill=(80, 170, 255, 255))
        image.alpha_composite(drop.rotate(math.degrees(-turn), Image.BICUBIC, center=(x * S, 230 * S)))
    image = outlined(image, 5)
    image = image.rotate(7 * math.sin(TAU * n / count), Image.BICUBIC)
    return done(image)


def crying(n, count):
    image, d = canvas()
    face(d)
    k = n / count
    for x in (160, 320):
        line(d, [(x - 40, 205), (x, 222), (x + 40, 205)], INK, 15)
        d.rectangle([(x - 24) * S, 228 * S, (x + 24) * S, 432 * S], fill=(80, 170, 255, 255))
        circle(d, x, 432, 24, fill=(80, 170, 255, 255))
        for m in range(4):
            y = 235 + (m / 4 + k / 2) % 1 * 180
            line(d, [(x - 8 + (m % 2) * 16, y), (x - 8 + (m % 2) * 16, y + 18)], (190, 226, 255, 255), 7)
    d.pieslice([165 * S, 290 * S, 315 * S, 420 * S], 180, 360, fill=(110, 20, 30, 255))
    return done(outlined(image, 5))


def shocked():
    image, d = canvas()
    face(d)
    for x in (165, 315):
        circle(d, x, 190, 48, fill=WHITE)
        circle(d, x, 190, 48, outline=INK, width=7)
        circle(d, x, 190, 14, fill=INK)
        d.arc([(x - 52) * S, 96 * S, (x + 52) * S, 160 * S], 200, 340, fill=INK, width=12 * S)
    d.ellipse([190 * S, 280 * S, 290 * S, 405 * S], fill=(110, 20, 30, 255))
    return done(outlined(image, 5))


def skull():
    image, d = canvas(420, 480)
    d.rounded_rectangle([125 * S, 290 * S, 295 * S, 440 * S], 34 * S, fill=(240, 238, 228, 255))
    circle(d, 210, 200, 170, fill=(240, 238, 228, 255))
    for x in (140, 280):
        circle(d, x, 215, 48, fill=INK)
    d.polygon(p([(210, 268), (186, 318), (234, 318)]), fill=INK)
    for x in (168, 210, 252):
        line(d, [(x, 372), (x, 430)], INK, 9)
    return done(outlined(image, 9))


def questions(n, count):
    rng = random.Random(3)
    font = [ImageFont.truetype("impact.ttf", s * S) for s in (130, 170, 220)]
    image, d = canvas(640, 480)
    k = n / count
    for m, (x, y) in enumerate(((120, 330), (330, 370), (520, 320), (215, 160), (435, 150), (75, 120), (575, 110))):
        size = 1 - (1 - min(1, max(0, k * 7 - m * 0.55))) ** 3
        if size <= 0.05:
            continue
        layer = Image.new("RGBA", (300 * S, 300 * S), (0, 0, 0, 0))
        tilt = rng.uniform(-22, 22) + 5 * math.sin(TAU * k * 2 + m)
        colour = (YELLOW, WHITE, RED)[m % 3]
        ImageDraw.Draw(layer).text((150 * S, 150 * S), "?", font=font[m % 3], fill=colour, anchor="mm")
        layer = outlined(layer, 7).rotate(tilt, Image.BICUBIC)
        side = int(300 * S * size)
        layer = layer.resize((side, side), Image.LANCZOS)
        image.alpha_composite(layer, (max(0, int(x * S - side / 2)), max(0, int(y * S - side / 2))))
    return done(image)


def buffering(n, count):
    image, d = canvas(320, 320)
    for m in range(12):
        a = TAU * m / 12
        age = (n * 12 / count - m) % 12 / 12
        circle(d, 160 + 105 * math.cos(a), 160 + 105 * math.sin(a), 17, fill=(0, 0, 0, int(90 * (1 - age))))
        circle(d, 160 + 105 * math.cos(a), 160 + 105 * math.sin(a), 14, fill=(255, 255, 255, int(255 * (1 - age * 0.85))))
    return done(image)


def camera(n, count):
    image, d = canvas(960, 540)
    white = (255, 255, 255, 235)
    for x, y, sx, sy in ((36, 36, 1, 1), (924, 36, -1, 1), (36, 504, 1, -1), (924, 504, -1, -1)):
        d.line(p([(x + 90 * sx, y), (x, y), (x, y + 70 * sy)]), fill=white, width=6 * S)
    font = ImageFont.truetype("bahnschrift.ttf", 40 * S)
    d.text((112 * S, 84 * S), "REC", font=font, fill=white, anchor="lm")
    if n < count / 2:
        circle(d, 86, 84, 13, fill=RED)
    d.line(p([(465, 270), (495, 270)]), fill=white, width=3 * S)
    d.line(p([(480, 255), (480, 285)]), fill=white, width=3 * S)
    return done(image)


def bars():
    image, d = canvas(960, 540)
    d.rectangle([0, 0, 960 * S, 66 * S], fill=(0, 0, 0, 255))
    d.rectangle([0, 474 * S, 960 * S, 540 * S], fill=(0, 0, 0, 255))
    return done(image)


def low_health(n, count):
    y, x = np.mgrid[0:270, 0:480]
    d = np.maximum(np.abs(x / 240 - 1) ** 2.4, np.abs(y / 135 - 1) ** 2.4) * 0.6 + ((x / 240 - 1) ** 2 + (y / 135 - 1) ** 2) * 0.3
    pulse = 0.72 + 0.28 * math.cos(TAU * n / count)
    alpha = np.clip((d - 0.33) * 1.5, 0, 1) * 215 * pulse
    a = np.zeros((270, 480, 4), "uint8")
    a[..., 0], a[..., 1], a[..., 3] = 205, 8, alpha.astype("uint8")
    return Image.fromarray(a, "RGBA").resize((960, 540), Image.BICUBIC)


def money(n, count):
    rng = random.Random(8)
    image, d = canvas(960, 540)
    font = ImageFont.truetype("impact.ttf", 34 * S)
    note = Image.new("RGBA", (124 * S, 62 * S), "#2f9e58")
    e = ImageDraw.Draw(note)
    e.rectangle([5 * S, 5 * S, 119 * S, 57 * S], outline="#d9f5df", width=3 * S)
    circle(e, 62, 31, 21, fill="#d9f5df")
    e.text((62 * S, 31 * S), "£", font=font, fill="#1f7a41", anchor="mm")
    for _ in range(26):
        x, y, phase, fall = rng.uniform(20, 940), rng.random(), rng.random(), rng.choice([1, 1, 2])
        k = n / count
        flat = 0.45 + 0.55 * abs(math.cos(TAU / 2 * (k * 2 + phase)))
        one = note.resize((124 * S, int(62 * S * flat)), Image.BICUBIC)
        one = one.rotate(26 * math.sin(TAU * (k + phase)), Image.BICUBIC, expand=True)
        cy = ((y + k * fall) % 1) * 720 - 90
        at = (int(x * S - one.width / 2), int(cy * S - one.height / 2))
        layer = Image.new("RGBA", image.size, (0, 0, 0, 0))
        layer.paste(one, at)
        image.alpha_composite(layer)
    return done(image)


def going_up(n, count):
    image, d = canvas(560, 420)
    points = [(40, 350), (130, 270), (190, 310), (290, 190), (350, 235), (490, 75)]
    k = min(1, (n + 1) / (count * 0.6)) * (len(points) - 1)
    shown = points[: int(k) + 1]
    if k < len(points) - 1:
        a, b, u = points[int(k)], points[int(k) + 1], k % 1
        shown = [*shown, (a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u)]
    if len(shown) > 1:
        line(d, shown, (52, 199, 89, 255), 24)
        (ax, ay), (bx, by) = shown[-2:]
        a = math.atan2(by - ay, bx - ax)
        head = [(bx + 44 * math.cos(a + r), by + 44 * math.sin(a + r)) for r in (0, 2.2, -2.2)]
        d.polygon(p(head), fill=(52, 199, 89, 255))
    return done(outlined(outlined(image, 4, WHITE), 4))


def frames(draw, count):
    return [draw(n, count) for n in range(count)]


GREEN, BLUE = (62, 207, 104, 255), (61, 165, 255, 255)
MEMES = {
    "Stickers/Pixel sunglasses": sunglasses,
    "Stickers/Crown": crown,
    "Stickers/Skull": skull,
    "Stickers/Shocked face": shocked,
    "Stickers/Laughing face": (laughing, 10, 60),
    "Stickers/Crying face": (crying, 12, 50),
    "Stickers/Question marks": (questions, 40, 50),
    "Stickers/Line goes up": (going_up, 30, 40),
    "Words/Bruh": lambda: word("BRUH", WHITE, 4),
    "Words/GG": lambda: word("GG", YELLOW, -6, 230),
    "Words/EZ": lambda: word("EZ", GREEN, 7, 230),
    "Words/Nope": lambda: word("NOPE", RED, -5),
    "Words/Oof": lambda: word("OOF", (255, 139, 43, 255), 6, 210),
    "Words/Wow": lambda: word("WOW", BLUE, -4, 200),
    "Words/Fail": lambda: word("FAIL", RED, 8, 200),
    "Words/Clutch": lambda: word("CLUTCH", YELLOW, 3, 150),
    "Words/Rip": lambda: word("RIP", (200, 204, 214, 255), -3, 210),
    "Pointers/Red arrow": (arrow, 14, 50),
    "Pointers/Red circle": (ring, 24, 50),
    "Pointers/Hit marker": (hit_marker, 10, 40),
    "Effects/Speed lines": (speed_lines, 6, 60),
    "Effects/Confetti": (confetti, 36, 50),
    "Effects/Explosion": (explosion, 16, 45),
    "Effects/Flames": (flames, 20, 50),
    "Effects/Money rain": (money, 36, 50),
    "Effects/Laser eyes": laser_eyes,
    "Effects/Low health": (low_health, 16, 60),
    "Screen/Camera": (camera, 2, 600),
    "Screen/Buffering": (buffering, 12, 80),
    "Screen/Film bars": bars,
}
if __name__ == "__main__":
    for name, make in MEMES.items():
        path = out / (name + ".webp")
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(make, tuple):
            draw, count, ms = make
            all_ = frames(draw, count)
            all_[0].save(path, save_all=True, append_images=all_[1:], duration=ms, loop=0, quality=72, alpha_quality=80, method=6, minimize_size=True)
        else:
            all_ = [make()]
            all_[0].save(path, quality=82, alpha_quality=90, method=6)
        print(f"{name}: {all_[0].size}, {len(all_)} images, {path.stat().st_size // 1024} KB")
