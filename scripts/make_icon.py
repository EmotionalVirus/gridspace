"""Draw the gridspace icon: a 2x2 grid of panes, the focused one in the accent
blue, with a small orange status dot. Writes assets/icon-256.png and
assets/gridspace.ico (16-256 px). Run from the repo root: python scripts/make_icon.py"""
import os

from PIL import Image, ImageDraw

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "assets")
os.makedirs(OUT, exist_ok=True)

S = 1024  # draw large, downscale for smooth edges
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(img)
d.rounded_rectangle((32, 32, S - 32, S - 32), radius=200, fill=(22, 24, 29, 255))

pad, gap = 150, 56
cell = (S - 2 * pad - gap) // 2
tiles = {
    (0, 0): (90, 140, 242, 255),   # focused pane, accent blue
    (1, 0): (58, 63, 75, 255),
    (0, 1): (58, 63, 75, 255),
    (1, 1): (58, 63, 75, 255),
}
for (cx, cy), color in tiles.items():
    x0 = pad + cx * (cell + gap)
    y0 = pad + cy * (cell + gap)
    d.rounded_rectangle((x0, y0, x0 + cell, y0 + cell), radius=48, fill=color)

# status dot on the bottom-right pane: "needs you"
r = 62
cx, cy = pad + cell + gap + cell - 92, pad + cell + gap + cell - 92
d.ellipse((cx - r, cy - r, cx + r, cy + r), fill=(232, 128, 72, 255))

big = img.resize((256, 256), Image.LANCZOS)
big.save(os.path.join(OUT, "icon-256.png"))
big.save(os.path.join(OUT, "gridspace.ico"),
         sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
print("wrote", OUT)
