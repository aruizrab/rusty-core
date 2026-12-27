"""Renders the banner, the social preview and the head of the landing page: a steel plate that rusts
from the left.

    pip install numpy pillow scipy
    python3 docs/style/render.py Archivo.ttf

Archivo is under the SIL Open Font License and not part of this repository. Get the variable font
(axes wdth and wght) from https://github.com/google/fonts/tree/main/ofl/archivo.

The picture is a height map lit by two lamps and by the glowing core in the letter O. README.md in
this directory says what it stands for.
"""

import sys
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFont
from scipy.ndimage import distance_transform_edt, gaussian_filter, zoom

SEED = 5
HERE = Path(__file__).parent


def rgb(code):
    """A hex color as linear light."""
    value = np.array([int(code[i : i + 2], 16) for i in (1, 3, 5)], np.float32) / 255
    return value**2.2


# From dark to bright: burnt crust, brown, oxide, fresh orange. Style guide: iron and rust.
RUST = [rgb(c) for c in ("#2b130b", "#5a2612", "#96401a", "#b9531f", "#d07a3c")]
STEEL = rgb("#aeb4b8")
HEAT = [rgb(c) for c in ("#5a0f02", "#ff4d0a", "#ffb03a", "#fff3cf")]


def ramp(colors, t):
    """Blends through colors as t goes from 0 to 1."""
    t = np.clip(t, 0, 1) * (len(colors) - 1)
    low = np.clip(t.astype(int), 0, len(colors) - 2)
    table = np.stack(colors)
    part = (t - low)[..., None]
    return table[low] * (1 - part) + table[low + 1] * part


def smooth(low, high, x):
    t = np.clip((x - low) / (high - low), 0, 1)
    return t * t * (3 - 2 * t)


class Plate:
    def __init__(self, width, height, font_path):
        self.w, self.h = width, height
        self.font_path = font_path
        self.random = np.random.default_rng(SEED)

    def noise(self, cell_x, cell_y=None, octaves=5):
        """Cloudy noise around 0.5. Unequal cells stretch it."""
        cell_y = cell_y or cell_x
        total, weight, sum_of_weights = np.zeros((self.h, self.w), np.float32), 1.0, 0.0
        for _ in range(octaves):
            grid = self.random.random(
                (int(self.h / cell_y) + 4, int(self.w / cell_x) + 4), np.float32
            )
            scale = (min(cell_y, self.h), min(cell_x, self.w))
            layer = zoom(grid, (max(scale[0], 1), max(scale[1], 1)), order=2)
            total += weight * layer[: self.h, : self.w]
            sum_of_weights += weight
            weight *= 0.55
            cell_x, cell_y = max(cell_x / 2, 1), max(cell_y / 2, 1)
        return total / sum_of_weights

    def font(self, size):
        font = ImageFont.truetype(self.font_path, size)
        # Pillow wants the axes in the order of the file.
        values = {"Weight": 850, "Width": 112}
        font.set_variation_by_axes(
            [values[axis["name"].decode()] for axis in font.get_variation_axes()]
        )
        return font

    def letters(self, lines, size, leading=1.0):
        """Draws the lines centered. `*` is the nut that stands for the O of CORE."""
        image = Image.new("L", (self.w, self.h), 0)
        draw = ImageDraw.Draw(image)
        font = self.font(size)
        gap = size * 0.035
        box = font.getbbox("E")
        cap = box[3] - box[1]
        nut = cap * 0.575
        top = (self.h - cap - (len(lines) - 1) * cap * leading) / 2
        for number, line in enumerate(lines):
            widths = [
                2 * nut * 0.93 if c == "*" else font.getlength(c) + gap for c in line
            ]
            x = (self.w - sum(widths)) / 2
            y = top + number * cap * leading
            for c, width in zip(line, widths):
                if c == "*":
                    self.nut = (x + width / 2 - gap / 2, y + cap / 2, nut)
                    cx, cy, r = self.nut
                    corners = [
                        (cx + r * np.sin(k * np.pi / 3), cy - r * np.cos(k * np.pi / 3))
                        for k in range(6)
                    ]
                    draw.polygon(corners, fill=255)
                    bore = r * 0.56
                    draw.ellipse((cx - bore, cy - bore, cx + bore, cy + bore), fill=0)
                else:
                    draw.text((x, y - box[1]), c, font=font, fill=255)
                x += width
        self.cap = cap
        return np.asarray(image, np.float32) / 255

    def cells(self, radius):
        """Distance to the lines of a honeycomb, 0 on a line and 1 in the middle of a cell."""
        y, x = np.mgrid[0 : self.h, 0 : self.w].astype(np.float32)
        cx, cy, _ = self.nut
        step = np.array([radius * np.sqrt(3), radius * 3], np.float32)

        def to_edge(offset_x, offset_y):
            px = np.mod(x - cx + offset_x + step[0] / 2, step[0]) - step[0] / 2
            py = np.mod(y - cy + offset_y + step[1] / 2, step[1]) - step[1] / 2
            px, py = np.abs(px), np.abs(py)
            return 1 - np.maximum(px, px * 0.5 + py * np.sqrt(3) / 2) / (step[0] / 2)

        return np.maximum(to_edge(0, 0), to_edge(step[0] / 2, step[1] / 2))

    def render(self, lines, size, leading=1.0):
        w, h = self.w, self.h
        y, x = np.mgrid[0:h, 0:w].astype(np.float32)
        unit = size / 300
        mask = self.letters(lines, size, leading)
        cx, cy, r = self.nut
        away = np.hypot(x - cx, y - cy)
        inside = distance_transform_edt(mask > 0.5).astype(np.float32)
        near = gaussian_filter(mask, 14 * unit)

        # How far the rust has come: from the left, into corners, and down in streaks.
        clouds, grain = self.noise(150 * unit), self.noise(12 * unit, octaves=4)
        streaks = self.noise(10 * unit, 260 * unit, octaves=3)
        along = 1.02 - 1.12 * x / w
        below = np.zeros_like(mask)
        for drop in range(8, 130, 8):
            step = int(drop * unit)
            below[step:] = np.maximum(below[step:], mask[:-step] * (1 - drop / 130))
        below *= (1 - mask) * smooth(0.47, 0.62, streaks)
        edge = np.exp(-inside / (7 * unit)) * mask
        reach = along + (1.5 - 0.6 * mask) * (clouds - 0.5) + 0.8 * (grain - 0.5) + 0.22 * edge
        reach += 0.55 * below * smooth(-0.1, 0.5, along)
        rust = smooth(0.36, 0.60, reach)
        # The plate behind the letters stays dark, so that they stand out.
        ground = 1 - gaussian_filter(mask, 1.2 * unit)

        # The height map.
        bevel = 9 * unit
        t = np.clip(inside / bevel, 0, 1)
        height = 15 * unit * np.sqrt(1 - (1 - t) ** 2)
        cells = self.cells(r * 2 / np.sqrt(3))
        groove = np.exp(-((cells / 0.022) ** 2)) * (1 - gaussian_filter(mask, 5 * unit)).clip(0, 1)
        height -= 2.6 * unit * groove
        fine = self.noise(4 * unit, octaves=3)
        pits = smooth(0.58, 0.74, self.noise(22 * unit, octaves=4))
        height += rust * unit * (3.0 * (grain - 0.5) + 2.2 * (fine - 0.5) - 1.6 * pits)
        brushed = self.noise(170 * unit, 1.6, octaves=2) - 0.5
        height += (1 - rust) * (0.5 * brushed + 10 * unit * (clouds - 0.5))
        dy, dx = np.gradient(gaussian_filter(height, 0.7))
        length = np.sqrt(dx * dx + dy * dy + 1)
        nx, ny, nz = -dx / length, -dy / length, 1 / length

        # Rust is dull and has its own color. Steel mirrors a dark room with a lamp above.
        tone = 0.60 + 0.95 * (clouds - 0.5) + 0.40 * (grain - 0.5) + 0.30 * (fine - 0.5)
        tone += 0.16 * edge - 0.10 * pits - 0.34 * ground
        oxide = ramp(RUST, tone)
        key = np.clip(-0.50 * nx - 0.62 * ny + 0.60 * nz, 0, 1)
        fill = np.clip(0.55 * nx + 0.25 * ny + 0.8 * nz, 0, 1)
        dull = oxide * (2.1 * key + 0.35 * fill)[..., None] * (1 - 0.70 * ground)[..., None]

        up = -2 * nz * ny + 0.10 * brushed
        side = 2 * nz * nx
        sweep = 0.5 + 0.5 * np.sin((x * 0.9 + y * 0.55) / (260 * unit) + 5 * (clouds - 0.5))
        mirror = 0.13 + 0.30 * sweep**2 + 0.95 * smooth(0.15, 0.8, up) - 0.25 * smooth(0.1, 0.8, -up)
        mirror += 0.35 * smooth(0.2, 0.9, -side) + 0.20 * brushed
        mirror = np.clip(mirror, 0.015, None) * (0.17 + 1.75 * mask)
        shiny = STEEL * mirror[..., None]
        # Thin oxide where rust begins: the straw to blue of heated steel.
        rim = smooth(0.18, 0.36, reach) * (1 - rust)
        temper = ramp([STEEL, rgb("#c9a24a"), rgb("#8a4a2c")], rim)
        shiny *= 1 + rim[..., None] * (temper / STEEL - 1)
        color = shiny * (1 - rust[..., None]) + dull * rust[..., None]

        # Shadows of the letters, and grooves that hold dirt.
        sx, sy = int(9 * unit), int(13 * unit)
        cast = np.zeros_like(mask)
        cast[sy:, sx:] = mask[:-sy, :-sx]
        shade = 1 - 0.72 * gaussian_filter(cast, 7 * unit) * (1 - mask)
        shade *= 1 - 0.40 * near * (1 - mask)
        shade *= 1 - 0.55 * groove
        shade *= 1 - 0.45 * smooth(0.62, 1.15, np.hypot((x / w - 0.5) * 1.7, (y / h - 0.5) * 1.5))
        color *= shade[..., None]

        # The core glows, and lights what is around it.
        core = r * 0.40
        bore = smooth(r * 0.57, r * 0.55, away)
        color *= (1 - 0.93 * bore)[..., None]
        ball = smooth(core + 1.5, core - 1.5, away)
        heat = 1.05 - 0.75 * (away / core) ** 2 + 0.5 * (clouds - 0.5) + 0.35 * (grain - 0.5)
        color = color * (1 - ball[..., None]) + ball[..., None] * ramp(HEAT, heat) * 1.5
        toward = np.clip((-(x - cx) * nx - (y - cy) * ny) / (away + 1) + 0.28 * nz, 0, 1)
        light = 2.6 * toward / (1 + (away / (0.85 * r)) ** 2.4) * (1 - ball)
        surface = oxide * rust[..., None] + STEEL * 0.8 * (1 - rust[..., None])
        color += surface * rgb("#ff6a1c") * light[..., None]
        halo = np.exp(-((away / (0.75 * r)) ** 2)) * 0.30 + np.exp(-away / (1.5 * r)) * 0.07
        color += rgb("#ff5a12") * halo[..., None]

        color = color * 1.25
        color = color * (1 + color / 6) / (1 + color)  # Keeps highlights from clipping.
        return (np.clip(color, 0, 1) ** (1 / 2.2) * 255 + 0.5).astype(np.uint8)


def main():
    font = sys.argv[1]
    out = Path(sys.argv[2]) if len(sys.argv) > 2 else HERE
    banner = Image.fromarray(Plate(2400, 640, font).render(["RUSTY C*RE"], 280))
    corners = Image.new("L", banner.size, 0)
    ImageDraw.Draw(corners).rounded_rectangle((0, 0, 2399, 639), 28, fill=255)
    banner.putalpha(corners)
    banner.save(out / "banner.webp", quality=86, method=6)
    social = Image.fromarray(Plate(1280, 640, font).render(["RUSTY", "C*RE"], 270, 1.3))
    social.save(out / "social-preview.jpg", quality=88)
    # The head of the landing page fills the width of the window, so it has no corners.
    wide = Image.fromarray(Plate(2880, 760, font).render(["RUSTY C*RE"], 320))
    wide.save(out / "head-wide.webp", quality=82, method=6)
    narrow = Image.fromarray(Plate(1080, 720, font).render(["RUSTY", "C*RE"], 235, 1.3))
    narrow.save(out / "head-narrow.webp", quality=82, method=6)


if __name__ == "__main__":
    main()
