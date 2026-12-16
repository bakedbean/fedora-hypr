#!/usr/bin/env python3
"""Generate the pixel-art HYPEDORA desktop background shipped with the tokyo-night theme.

The scene comes from docs/hypedora-logo.png (cliff cabin, acacia, striped sun, pines,
lake); the wordmark is the shipped logo.txt, standing in the lake with its reflection.

Drawn on a 640x400 grid and enlarged 8x to 5120x3200, so a cell is a whole number of
pixels at 2560x1600 (4) and at 3840x2160 (6; 16:9 crops 20 rows off the top and bottom).
Deterministic. Needs numpy and Pillow:

    python3 -m venv /tmp/v && /tmp/v/bin/pip install numpy pillow
    /tmp/v/bin/python tools/gen-hypedora-wallpaper.py [output.png]

The screensaver (screensaver/, see AGENTS.md "Screensaver") animates this same scene from its
layers; after changing the drawing, regenerate those too:

    /tmp/v/bin/python tools/gen-hypedora-wallpaper.py --layers screensaver/assets
"""
import sys
from pathlib import Path

import numpy as np
from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
W, H, SCALE = 640, 400, 8
HZ = 266                      # waterline
SUN = (452, 150, 58)          # x, y, radius
rng = np.random.default_rng(44)
YY, XX = np.mgrid[0:H, 0:W]
BAYER = np.array([[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]]) / 16
DITHER = np.tile(BAYER, (H // 4, W // 4))


def rgb(h):
    return np.array([int(h[i:i + 2], 16) for i in (1, 3, 5)], float)


def ramp(t, stops):
    """Colour at t (array) along [(pos, hex), ...]."""
    p = [s[0] for s in stops]
    c = np.array([rgb(s[1]) for s in stops])
    return np.stack([np.interp(t, p, c[:, i]) for i in range(3)], -1)


def walk(n, step, seed, lo=-99, hi=99):
    """A blocky random walk: n values, changing every few cells."""
    r = np.random.default_rng(seed)
    out, v = [], 0
    while len(out) < n:
        v = int(np.clip(v + r.integers(-step, step + 1), lo, hi))
        out += [v] * int(r.integers(1, 4))
    return np.array(out[:n])


def sky():
    bands = 30
    t = np.clip(YY / HZ, 0, 1) * bands
    t = np.floor(t + DITHER * 0.9) / bands          # banded, dithered between bands
    return ramp(t, [(0, "#02030f"), (.22, "#060a2c"), (.42, "#160f58"), (.58, "#3d1791"),
                    (.72, "#7a22b8"), (.85, "#c936c4"), (1, "#ff6fb4")])


def stars(img):
    """Draw the stars; returns them as (x, y, arm length, colour), 0 = a single cell."""
    out = []
    for _ in range(230):
        x, y = int(rng.integers(0, W)), int(rng.integers(0, 170) * rng.random() ** .5)
        c = rgb(rng.choice(["#2f5bff", "#2f5bff", "#5b6cff", "#b04cff", "#ff8ae0", "#e8ecff"]))
        img[y, x] = c * rng.uniform(.5, 1)
        out.append((x, y, 0, img[y, x].copy()))
    for x, y, r in [(92, 62, 3), (214, 38, 3), (318, 74, 2), (382, 34, 3), (560, 52, 3),
                    (606, 108, 2), (268, 112, 2), (150, 118, 2), (30, 34, 2), (500, 30, 2)]:
        img[y - r:y + r + 1, x] = img[y, x - r:x + r + 1] = rgb("#9fb4ff")
        img[y - r + 1:y + r, x] = img[y, x - r + 1:x + r] = rgb("#fff6ee")
        out.append((x, y, r, rgb("#fff6ee")))
    return out


def sun(img):
    cx, cy, r = SUN
    d = np.hypot(XX - cx, YY - cy)
    for rad, a in ((r + 34, .10), (r + 20, .13), (r + 9, .18)):      # stepped glow
        m = d + DITHER * 5 < rad
        img[m] = img[m] * (1 - a) + rgb("#ff7ad0") * a
    disc = ramp((YY - cy + r) / (2 * r), [(0, "#fff3d6"), (.45, "#ffe0b8"), (.7, "#ffa6b4"), (1, "#ff5fc0")])
    m = d < r
    for i, top in enumerate((4, 16, 27, 37, 46)):                    # widening gaps
        m &= ~((YY >= cy + top) & (YY < cy + top + 2 + i))
    img[m] = disc[m]


def cloud(img, cx, cy, w, n, seed):
    r = np.random.default_rng(seed)
    for i in range(n):
        half = w / 2 * (1 - abs(i - n * .65) / n) * r.uniform(.75, 1.1)
        off = r.integers(-w // 8, w // 8 + 1)
        x0, x1 = int(cx + off - half), int(cx + off + half)
        y = cy + i * 2
        a, b = max(x0, 0), min(x1, W)
        if a >= b:
            continue
        c = ramp(np.linspace(0, 1, b - a), [(0, "#5a2bd0"), (.5, "#a838e0"), (1, "#ff6fd8")])
        img[y:y + 2, a:b] = c * (1.1 - .45 * i / n)


def mountains(img, peaks, lit, dark, streak, seed):
    """Peaks are (x, y, left slope, right slope); faces towards the sun are lit."""
    top = np.full((len(peaks), W), 1e9)
    x = np.arange(W)
    for i, (px, py, sl, sr) in enumerate(peaks):
        top[i] = py + np.where(x < px, (px - x) * sl, (x - px) * sr)
    owner = top.argmin(0)
    line = np.floor(top.min(0) + walk(W, 1, seed, -3, 3)).astype(int)
    streaks = np.random.default_rng(seed + 1)
    noise = np.repeat(streaks.random((H // 2 + W, 96)), 2, 0)
    for xi in range(W):
        px, py = peaks[owner[xi]][:2]
        y = np.arange(max(line[xi], 0), HZ)
        if not len(y):
            continue
        ridge = px + walk(H, 2, seed + owner[xi] + 5, -14, 14)[y] * np.clip((y - py) / 40, 0, 1)
        right = xi > ridge
        sunny = right if px < SUN[0] else ~right
        fade = np.clip((y - py) / (HZ - py), 0, 1)[:, None]
        col = np.where(sunny[:, None], rgb(lit), rgb(dark)) * (1.08 - .5 * fade)
        # strata running down each face
        diag = y - np.abs(xi - px) // 2 + 60
        s = noise[diag.clip(0, len(noise) - 1), (xi // 7 + owner[xi] * 13) % 96] > .80
        col = np.where(s[:, None], rgb(streak) * (1.1 - .6 * fade), col)
        img[y, xi] = col
        img[y[:2], xi] = rgb(streak) * 1.15


def pine(img, x, base, h, body="#03061a", rim=None, seed=0):
    r = np.random.default_rng(seed)
    tier = max(4, h // 7)
    for i in range(h):
        y = base - h + i
        if not 0 <= y < H:
            continue
        frac = i / h
        half = frac * h * .27 * (.55 + .45 * ((i % tier) / tier)) + r.integers(0, 2)
        if i > h * .94:
            half = max(1, h // 40)
        a, b = int(x - half), int(x + half) + 1
        img[y, max(a, 0):max(min(b, W), 0)] = rgb(body)
        if rim and i % tier > tier // 2 and half > 2:                 # sun-side needles
            k = 1 + int(half > 8)
            img[y, max(b - k, 0):max(min(b, W), 0)] = rgb(rim)


def letters(g):
    """Split the wordmark into glyphs: 8-connected blobs, joined when stacked (the Y is two)."""
    left, blobs = {(int(j), int(i)) for j, i in np.argwhere(g)}, []
    while left:
        todo, blob = [left.pop()], []
        while todo:
            j, i = todo.pop()
            blob.append((j, i))
            for n in [(j + a, i + b) for a in (-1, 0, 1) for b in (-1, 0, 1)]:
                if n in left:
                    left.remove(n)
                    todo.append(n)
        blobs.append(blob)
    blobs.sort(key=len, reverse=True)
    out = []
    for blob in blobs:
        lo, hi = min(i for _, i in blob), max(i for _, i in blob)
        home = next((o for o in out if o[0] <= (lo + hi) / 2 <= o[1]), None)
        if home:
            home[2].extend(blob)
            home[0], home[1] = min(home[0], lo), max(home[1], hi)
        else:
            out.append([lo, hi, blob])
    assert len(out) == len("HYPEDORA"), len(out)
    return sorted(out)


def wordmark(gap=3):
    """logo.txt as a cell grid, set wider so the letters stay apart once outlined."""
    rows = (ROOT / "system/usr/share/fedora-hypr/logo.txt").read_text().rstrip("\n").split("\n")
    w = max(map(len, rows))
    g = np.zeros((len(rows) * 2, w), bool)
    for j, row in enumerate(rows):
        for i, c in enumerate(row):
            g[2 * j, i], g[2 * j + 1, i] = c in "█▀", c in "█▄"
    g = g[g.any(1)]
    parts = letters(g)
    out = np.zeros((g.shape[0], sum(hi - lo + 1 + gap for lo, hi, _ in parts) - gap), bool)
    x = 0
    for lo, hi, blob in parts:
        for j, i in blob:
            out[j, x + i - lo] = True
        x += hi - lo + 1 + gap
    return out


def grow(m, n):
    for _ in range(n):
        p = np.pad(m, 1)
        m = p[1:-1, 1:-1] | p[:-2, 1:-1] | p[2:, 1:-1] | p[1:-1, :-2] | p[1:-1, 2:]
    return m


def text(img, cell=4):
    g = wordmark()
    gh, gw = g.shape
    x0, y0 = (W - gw * cell) // 2, HZ - (gh - 2) * cell               # R's leg dips in the lake
    hue = ramp(np.linspace(0, 1, gw), [(0, "#12d8ff"), (.28, "#2b9dff"), (.5, "#7c7dff"),
                                       (.72, "#c45cff"), (1, "#ff4fd8")])
    deep = ramp(np.linspace(0, 1, gw), [(0, "#0a6cff"), (.5, "#4a35f0"), (1, "#8a1ff0")])
    col = np.zeros((gh, gw, 3))
    for j in range(gh):
        t = j / (gh - 1)
        a = np.clip(1 - t / .42, 0, 1) * .88
        b = np.clip((t - .5) / .5, 0, 1) * .85
        col[j] = (hue * (1 - b) + deep * b) * (1 - a) + rgb("#ffffff") * a
    full = np.zeros((H, W), bool)
    cols = np.zeros((H, W, 3))
    sl = np.s_[y0:y0 + gh * cell, x0:x0 + gw * cell]
    full[sl] = np.kron(g, np.ones((cell, cell), bool))
    cols[sl] = col.repeat(cell, 0).repeat(cell, 1)
    shadow = full.copy()
    for k in range(1, 4):                                             # extruded, lit from the right
        shadow[k:, :-k] |= full[:-k, k:]
    img[grow(shadow, 2)] = rgb("#02030f")
    side = shadow & ~full
    img[side] = cols[np.clip(YY[side] - 2, 0, H - 1), np.clip(XX[side] + 2, 0, W - 1)] * .1 + rgb("#1b1670")
    img[full] = cols[full]


def water(img):
    src = img.copy()
    r = np.random.default_rng(7)
    for y in range(HZ, H):
        d = y - HZ
        sy = max(HZ - 1 - int(d * 1.02), 0)
        amp = 1 + d * .045
        shift = int(round(amp * np.sin(d * .9) + r.integers(-1, 2)))
        row = np.roll(src[sy], shift, 0)
        depth = d / (H - HZ)
        warm = np.clip((row[:, 0] - row[:, 2]) / 40 + .5, 0, 1)[:, None] * (row[:, :1] > 200)
        row = row * (1 - .6 * warm) + rgb("#ff58c8") * .6 * warm        # the sun goes pink in the water
        row = row * np.array([.80, .62, .88]) * (1 - .5 * depth) + rgb("#060a44") * .25
        img[y] = row
    # broken dark swell and bright glints, in horizontal dashes that grow towards the viewer
    for _ in range(1500):
        d = int((H - HZ) * r.random() ** .8)
        y, n = HZ + d, int(r.integers(4, 12) + d * .28)
        x = int(r.integers(-20, W))
        s = np.s_[y, max(x, 0):max(x + n, 0)]
        if r.random() < .62:
            img[s] = img[s] * .5 + rgb("#01020c") * .4
        else:
            img[s] = np.minimum(img[s] * 1.4 + 6, 255)
    for _ in range(210):                                              # sun's path
        d = int((H - HZ) * r.random())
        half = 10 + 26 * (1 - abs(d / (H - HZ) - .35))
        x, n = int(SUN[0] + r.normal(0, half * .5)), int(r.integers(4, 20))
        img[HZ + d, x - n // 2:x + n // 2] = rgb(r.choice(["#ff6fd0", "#ff8fdc", "#ffb0ee"])) * (1 - .45 * d / (H - HZ))
    img[HZ, :] = img[HZ, :] * .4 + rgb("#2fb4ff") * .45


def far_shore(img):
    for x in range(0, W):
        edge = min(x, W - x)
        if rng.random() < .22:
            h = int(rng.integers(12, 24) + max(0, 110 - edge) * .2)
            pine(img, x, HZ, h, "#040a2a", "#0b2468", seed=x)
    img[HZ - 2:HZ] = rgb("#02030f")


def cliff(img):
    """Left headland: flat top for the cabin and acacia, then stepping down to the water."""
    top = np.interp(np.arange(W), [0, 34, 88, 94, 100, 108, 122, 144, 172, 200, 222],
                    [196, 190, 190, 204, 232, 246, 284, 310, 338, 372, 402])
    top = np.floor(top + walk(W, 2, 3, -3, 3) * (np.arange(W) > 90)).astype(int)
    r = np.random.default_rng(12)
    for x in range(W):
        if top[x] < H:
            img[top[x]:, x] = rgb("#02030f")
            img[top[x]:top[x] + 2, x] = rgb("#0f3a9c" if x > 88 else "#0a2260")
    for i in range(15):                                               # ridges winding down to the lake
        x, y = float(-70 + i * 17 + r.integers(-4, 5)), 200.0 + int(r.integers(0, 22)) + max(0, i - 9) * 18
        col, lean, on = rgb(["#0a2876", "#071c5c", "#0d3390"][i % 3]), r.uniform(.35, .75), 0
        while y < H:
            if on <= 0:                                               # ridges break into long segments
                on, gap = int(r.integers(16, 44)), int(r.integers(4, 14))
                x, y, lean = x + gap * lean, y + gap, r.uniform(.3, .95)
                length = on
            w = 1 + int(4 * np.sin(np.pi * on / (length + 1)))
            for xx in range(max(int(x), 0), max(int(x) + w, 0)):
                if y < H and y > top[min(xx + 3, W - 1)] + 5:
                    k = (xx - int(x)) / w                             # lit edge, falling into shadow
                    img[int(y), xx] = col * (1 - .6 * k) * (1.05 - .45 * (y - 190) / (H - 190))
            x, y, on = x + lean + r.choice([-.5, 0, .5]), y + 1, on - 1


def cabin(img, x, base):
    dark, edge = rgb("#02030f"), rgb("#1450c8")
    img[base - 24:base + 2, x:x + 36] = dark
    for i in range(16):                                               # gabled roof with eaves
        img[base - 24 - i, x - 4 + i * 22 // 16:x + 40 - i * 22 // 16] = dark
        img[base - 24 - i, x + 38 - i * 22 // 16:x + 40 - i * 22 // 16] = edge
    img[base - 45:base - 30, x + 6:x + 11] = dark
    img[base - 24:base, x + 35] = edge * .7
    for wx in (x + 8, x + 20):
        img[base - 17:base - 7, wx:wx + 8] = rgb("#ffd45e")
        img[base - 17:base - 14, wx:wx + 8] = rgb("#fff0a8")
        img[base - 17:base - 7, wx + 4] = img[base - 12, wx:wx + 8] = rgb("#7a4a10")


def smoke(img, x, base):
    """From the cabin's chimney. The screensaver moves it: screensaver/src/scene.rs has the same puffs."""
    for i, (dx, w) in enumerate([(8, 4), (9, 5), (11, 5), (10, 6), (13, 7), (16, 6), (18, 8)]):
        y = base - 49 - i * 4
        a = .42 - i * .05
        img[y:y + 3, x + dx:x + dx + w] = img[y:y + 3, x + dx:x + dx + w] * (1 - a) + rgb("#b9a8ff") * a


def acacia(img, x, base):
    dark, blue = rgb("#02030f"), rgb("#0c2f86")

    def limb(x0, y0, x1, y1, w):
        for t in np.linspace(0, 1, 80):
            px = x0 + (x1 - x0) * t + 2 * np.sin(t * 5)
            py, ww = y0 + (y1 - y0) * t, max(1, w * (1 - .6 * t))
            img[int(py), int(px - ww / 2):int(px + ww / 2) + 1] = dark

    limb(x, base + 2, x + 6, base - 34, 7)
    for dx, dy in ((-26, -54), (-8, -60), (16, -62), (38, -54)):
        limb(x + 5, base - 32, x + dx, base + dy, 4)
    r = np.random.default_rng(5)
    for dx, dy, w, h in ((-24, -56, 46, 9), (8, -66, 62, 11), (38, -57, 44, 9), (2, -59, 60, 8)):
        cx, cy = x + dx, base + dy                                    # flat, layered canopy
        for yy in range(cy - h, cy + 4):
            f = np.sqrt(max(0, 1 - ((yy - cy) / h) ** 2)) if yy < cy else 1 - (yy - cy) * .2
            a = int(cx - w / 2 * f + r.integers(-2, 3))
            b = int(cx + w / 2 * f + r.integers(-2, 3))
            img[yy, max(a, 0):max(b, 0)] = dark
        for _ in range(9):
            lx = int(cx + r.integers(-w // 3, w // 3))
            ly = int(cy - h + 2 + r.integers(0, 5))
            img[ly, max(lx, 0):max(lx + int(r.integers(3, 9)), 0)] = blue


def right_bank(img):
    top = np.interp(np.arange(W), [470, 510, 556, 600, 640], [404, 384, 362, 346, 338])
    top = np.floor(top + walk(W, 1, 9, -2, 2)).astype(int)
    trees = [(628, 352, 178), (600, 360, 136), (640, 372, 150), (574, 368, 104), (552, 376, 74), (616, 384, 112), (528, 386, 50)]
    for i, (x, b, h) in enumerate(trees):
        pine(img, x, b, h, "#02030f", "#0a2468", seed=90 + i)
    for x in range(470, W):
        if top[x] < H:
            img[top[x]:, x] = rgb("#02030f")
            img[top[x], x] = rgb("#0f3a9c")


def scenery(img):
    """Everything above the waterline that stands in front of the stars."""
    sun(img)
    for c in [(196, 128, 120, 8, 1), (262, 152, 70, 4, 2), (560, 130, 100, 6, 3), (372, 176, 80, 4, 4),
              (500, 172, 90, 3, 6), (130, 88, 56, 3, 7)]:
        cloud(img, *c)
    mountains(img, [(70, 160, .7, .62), (182, 168, .7, .6), (300, 196, .6, .5), (560, 168, .62, .6), (650, 140, .6, .6)],
              "#3a2aa8", "#241a78", "#5a3cd0", 21)
    mountains(img, [(20, 190, .6, .6), (132, 186, .75, .6), (240, 216, .6, .45), (516, 204, .5, .6), (606, 178, .72, .7)],
              "#1247b8", "#0a1f66", "#1f6bea", 31)
    far_shore(img)
    text(img)


def foreground(img, still=True):
    """The banks, in front of the water; without the smoke if it is to be animated."""
    cliff(img)
    cabin(img, 62, 191)
    if still:
        smoke(img, 62, 191)
    acacia(img, 26, 192)
    right_bank(img)


def cutout(draw):
    """What draw() paints, as an RGBA layer: its alpha shows in how black and white come through."""
    state = rng.bit_generator.state
    black, white = np.zeros((H, W, 3)), np.full((H, W, 3), 255.)
    draw(black)
    rng.bit_generator.state = state                                  # the same pines both times
    draw(white)
    alpha = 1 - (white - black).mean(-1, keepdims=True) / 255
    return np.concatenate([black / np.maximum(alpha, 1e-6), alpha * 255], -1)


def save(a, path):
    Image.fromarray(np.clip(np.round(a), 0, 255).astype(np.uint8)).save(path, optimize=True)


def layers(out):
    """The screensaver's assets, one pixel per cell: sky, stars, scenery and foreground."""
    out.mkdir(parents=True, exist_ok=True)
    img = sky()
    save(img[:HZ], out / "sky.png")
    with open(out / "stars.txt", "w") as f:
        for x, y, r, c in stars(img):
            print(x, y, r, *(int(v) for v in c), file=f)
    save(cutout(scenery)[:HZ], out / "scenery.png")
    save(cutout(lambda img: foreground(img, still=False)), out / "foreground.png")


def main():
    if sys.argv[1:2] == ["--layers"]:
        return layers(Path(sys.argv[2]))
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "system/usr/share/fedora-hypr/themes/tokyo-night/backgrounds/6-hypedora.png"
    img = sky()
    stars(img)
    scenery(img)
    water(img)
    foreground(img)
    a = np.clip(img, 0, 255).astype(np.uint8)
    Image.fromarray(a).resize((W * SCALE, H * SCALE), Image.Resampling.NEAREST).save(out, optimize=True)
    print(f"{out}: {W * SCALE}x{H * SCALE}")


if __name__ == "__main__":
    main()
