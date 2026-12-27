"""Writes letters.js: the letters of the name as triangles, from the condensed black of the
font of the style (npm: @fontsource-variable/archivo).
Needs fonttools, brotli, mapbox_earcut and numpy. Usage: python letters.py <archivo-latin-wdth-normal.woff2> <letters.js>"""
import json
import sys

import mapbox_earcut
import numpy as np
from fontTools.pens.recordingPen import DecomposingRecordingPen
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

font = instantiateVariableFont(TTFont(sys.argv[1]), {"wght": 850, "wdth": 68})
glyphs, names, cap = font.getGlyphSet(), font.getBestCmap(), font["OS/2"].sCapHeight
STEPS = 5


def contours(name):
    pen = DecomposingRecordingPen(glyphs)
    glyphs[name].draw(pen)
    result, points = [], []
    for verb, args in pen.value:
        if verb == "moveTo":
            points = [args[0]]
        elif verb == "lineTo":
            points.append(args[0])
        elif verb == "qCurveTo":
            # Points between two control points are left out in TrueType.
            controls, end = list(args[:-1]), args[-1]
            for i, c in enumerate(controls):
                start = points[-1]
                stop = end if i == len(controls) - 1 else tuple((a + b) / 2 for a, b in zip(c, controls[i + 1]))
                for k in range(1, STEPS + 1):
                    t = k / STEPS
                    points.append(tuple((1 - t) ** 2 * a + 2 * t * (1 - t) * b + t * t * d for a, b, d in zip(start, c, stop)))
        elif verb == "closePath":
            clean = [p for i, p in enumerate(points) if np.hypot(p[0] - points[i - 1][0], p[1] - points[i - 1][1]) > 2]
            result.append([(round(x / cap, 4), round(y / cap, 4)) for x, y in clean])
    return result


out = {}
for letter in "RUSTYCE":
    name = names[ord(letter)]
    rings = contours(name)
    area = lambda r: sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(r, r[1:] + r[:1])) / 2
    rings.sort(key=lambda r: -abs(area(r)))
    # The outline turns one way, and holes the other way.
    rings = [r if (area(r) > 0) == (i == 0) else r[::-1] for i, r in enumerate(rings)]
    points = np.array([p for r in rings for p in r], dtype=np.float32)
    ends = np.cumsum([len(r) for r in rings]).astype(np.uint32)
    triangles = mapbox_earcut.triangulate_float32(points, ends)
    out[letter] = {"width": round(glyphs[name].width / cap, 4), "rings": rings, "triangles": triangles.tolist()}

with open(sys.argv[2], "w") as file:
    file.write("// Made by build/letters.py from Archivo (black, condensed), under the SIL Open Font License. Heights are 1.\n")
    file.write("export const LETTERS = " + json.dumps(out, separators=(",", ":")) + ";\n")
