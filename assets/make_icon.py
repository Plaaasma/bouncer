"""Regenerates assets/bouncer.ico (needs Pillow). Bars on a dark tile: a tiny usage graph."""
from PIL import Image, ImageDraw
import os

def tile(px):
    s = 8
    n = px * s
    im = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    pad = n * 0.03
    d.rounded_rectangle([pad, pad, n - pad, n - pad], radius=n * 0.2, fill=(27, 29, 33, 255))
    bars = [(0.36, (91, 168, 245)), (0.62, (217, 119, 87)), (0.48, (108, 197, 111))]
    left, right, bottom = n * 0.2, n * 0.8, n * 0.8
    gap = n * 0.06
    w = (right - left - gap * 2) / 3
    for i, (h, c) in enumerate(bars):
        x = left + i * (w + gap)
        d.rounded_rectangle([x, bottom - h * n, x + w, bottom], radius=w * 0.28, fill=c + (255,))
    return im.resize((px, px), Image.LANCZOS)

here = os.path.dirname(os.path.abspath(__file__))
sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
imgs = [tile(s) for s in sizes]
imgs[-1].save(os.path.join(here, "bouncer.ico"), sizes=[(s, s) for s in sizes], append_images=imgs[:-1])
imgs[-1].save(os.path.join(here, "bouncer.png"))
