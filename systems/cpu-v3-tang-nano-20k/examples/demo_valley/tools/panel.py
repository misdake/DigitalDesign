"""Shared spring samples, dynamic altitude colours and native 8x16 UI."""

from math import cos, pi
from struct import pack
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools"))
import ui_font as font

ATLAS = 0x230000
GRID = 0x105000
DESCRIPTORS = 0x121800
FADE = 0x162000
GROWTH = 0x163000
CURVE = 0x104800


def response(t):
    # 10 -> 90 peaks at exactly 100. Successive extrema use an eased half-cycle.
    peaks = [(0, 0), (14, 288), (28, 239), (42, 265), (56, 251), (70, 258), (82, 255), (90, 256)]
    for (a, x), (b, y) in zip(peaks, peaks[1:]):
        if t <= b:
            return round(x + (y - x) * (0.5 - 0.5 * cos(pi * (t - a) / (b - a))))
    return 256


def ease(x):
    t = min(1, max(0, x))
    return t * t * (3 - 2 * t)


def packed(rgb):
    r, g, b = rgb
    return r + (g << 8) + (b << 16)


def palette(h, zone):
    # Rock faces rise out of the meadow at different heights. Snow survives
    # lower on broad shoulders, while steep faces retain dark outcrops.
    meadow = (95, 161, 75)
    heath = (145, 178, 93)
    lichen = (159, 167, 120)
    granite = (137, 149, 148)
    ice = (195, 212, 224)
    snow = (211, 222, 229)
    stops = [
        [
            (0, meadow),
            (16, (121, 177, 82)),
            (29, heath),
            (38, lichen),
            (44, (160, 174, 165)),
            (53, ice),
            (63, snow),
        ],
        [
            (0, meadow),
            (12, (116, 173, 78)),
            (22, heath),
            (30, (144, 162, 130)),
            (39, granite),
            (46, (158, 165, 162)),
            (57, ice),
            (66, snow),
        ],
        [
            (0, meadow),
            (12, (113, 169, 79)),
            (19, (124, 158, 106)),
            (28, granite),
            (43, (127, 134, 137)),
            (53, (138, 145, 148)),
            (63, ice),
            (71, snow),
        ],
    ][zone]
    for (lo, a), (hi, b) in zip(stops, stops[1:]):
        if h <= hi:
            u = ease((h - lo) / (hi - lo))
            return tuple(round(x + (y - x) * u) for x, y in zip(a, b))
    return stops[-1][1]


def sunlight(i, scale):
    # Flatten the contrast with the hills, retaining cool ambient fill.
    t = i / 11
    strength = 0.11 + 0.89 * scale
    return tuple(
        round(strength * (dark + (light - dark) * t))
        for dark, light in [(-70, 16), (-64, 12), (-36, 10)]
    )


def level_data(level):
    scale = level / 200
    # 352..375: colour and lift, 376..387: light, 388..399: prop lift.
    lift = [-round(1024 * i * 4 * scale) for i in range(24)]
    colours = [palette(i * 4 * scale, zone) for zone in range(3) for i in range(24)]
    light = [sunlight(i, scale) for i in range(12)]
    # Packed signed offsets must never carry across RGB channels.
    for values, offsets, grain in zip(zip(*colours), zip(*light), (28, 21, 14)):
        assert min(values) + min(offsets) >= 0
        assert max(values) + max(offsets) + grain <= 255
    rows = [(packed(rgb), h) for rgb, h in zip(colours, lift)]
    rows.extend((0, packed(rgb)) for rgb in light)
    rows.extend((0, h) for h in lift[:12])
    # Land rows 400..447 share the same 24 lifts with two alternate palettes.
    rows.extend((packed(rgb), h) for rgb, h in zip(colours[24:], lift * 2))
    return b"".join(pack("<ii", *r) for r in rows)


# Each control spans four native cells. The left half is its fixed keycap.
# The right half uses hand-drawn 12x12 sprites centred in a 16x16 cell.
PICTURES = [
    (  # Snow line
        "      w     ",
        "     ww     ",
        "     www    ",
        "    wwbw    ",
        "   wwwbbw   ",
        "  wawbbbb a ",
        "  aabbbbaaw ",
        " aaabbbgaab ",
        " aagbbggaabb",
        "ggggggggaabb",
    ),
    (
        "     l      ",
        "    llg     ",
        "    lgg     ",
        "   llggt  g ",
        "    lgg  gg ",
        "  lllggt ggt",
        "   llgg gggt",
        "  llgggt ggt",
        " llggggtgggt",
        "lllggggtt ot",
        "    oo    o ",
        "    oo      ",
    ),
    (
        "    ww      ",
        "   wwwaa    ",
        "  wwaaaab   ",
        "  waaaabb   ",
        " waaaabbb   ",
        " aaabbbaaaw ",
        "aaabbbwaaab ",
        "babbbbaaabbb",
        "bbbbbboobbbb",
    ),
    (
        "  ccc   ccc ",
        "cc   ccc   c",
        "            ",
        "  www   www ",
        "ww   www   w",
        "            ",
        "  ccc   ccc ",
        "cc   ccc   c",
    ),
    (
        "    www     ",
        "   wwwww    ",
        "   wwwwww   ",
        " wwwwwwwww  ",
        "wwwwwwwwwww ",
        "wwwwwwwwwwwa",
        " aaaaaaaaab ",
        "  bbbbbbbb  ",
    ),
    (
        "   aaa      ",
        "  aaaaa     ",
        " aaaaaaaa   ",
        "aaaaaaaabb  ",
        " bbbbbbbb   ",
        "            ",
        "      w     ",
        "     w  w   ",
        "       w    ",
        "   tttttttt ",
        "  tttttttttt",
    ),
    ("www   www",) * 10,
    ("ww", "www", "wwwww", "wwwwwww", "wwwwwwwww", "wwwwwwwww", "wwwwwww", "wwwww", "www", "ww"),
    (
        "    wwwww   ",
        " w wwwwwww  ",
        " www    www ",
        " www     ww ",
        " wwww     w ",
        "          w ",
        " ww      ww ",
        " www    www ",
        "  wwwwwwww  ",
        "    wwww    ",
    ),
]

INK = dict(
    w=(246, 249, 236),
    a=(183, 206, 212),
    b=(104, 133, 157),
    l=(202, 240, 104),
    g=(107, 215, 135),
    t=(52, 143, 124),
    c=(89, 211, 245),
    o=(246, 179, 97),
)


def keycap(j, x, y):
    # Distinct directional pads and PlayStation-style face button outlines.
    u, v = x - 7.5, y - 7.5
    if j == 0:
        return (255, 119, 106) if 13 <= u * u + v * v <= 28 else None
    if j == 3:
        return (246, 147, 207) if 3.5 <= max(abs(u), abs(v)) <= 4.5 else None
    if j == 6:
        return (129, 195, 255) if max(abs(u), abs(v)) <= 4.5 and abs(abs(u) - abs(v)) <= 1 else None
    if j == 7:
        return (
            (110, 224, 178)
            if -5 <= v <= 4 and (abs(abs(u) - (v + 5) * 0.6) < 1 or v >= 2 and abs(u) < 5)
            else None
        )
    along, across = {1: (-u, v), 2: (u, v), 4: (-v, u), 5: (v, u)}[j]
    if -4 <= along <= 5 and (abs(across) <= 1.5 or (along >= -0.5 and abs(across) <= 5 - along)):
        return (238, 238, 218)
    return None


def icon_pair(atlas, first, index, progress=None):
    key = progress is None
    bg = (16, 38, 44) if key else (27, 56, 58)
    if not key:
        sprite = PICTURES[index]
        ox = (16 - max(map(len, sprite))) // 2
        oy = (16 - len(sprite)) // 2
    for y in range(16):
        for x in range(16):
            outside = (max(0, (x if not key else 15 - x) - 11) ** 2 + max(0, 4 - y, y - 11) ** 2) > 20
            col = bg
            if key:
                col = keycap(index, x, y) or bg
            else:
                u, v = x - ox, y - oy
                if 0 <= v < len(sprite) and 0 <= u < len(sprite[v]) and sprite[v][u] != " ":
                    col = INK[sprite[v][u]]
                    if 13 - y > progress and progress < 12:
                        col = (81, 103, 107)
                if index < 6 and progress == 0 and 2 <= x <= 13 and x + y == 15:
                    col = (240, 174, 133)
            addr = (first + (x >> 3)) * 128 + y * 8 + ((x & 7) ^ ((y & 1) * 2))
            atlas[addr * 2 : addr * 2 + 2] = pack("<H", 0 if outside else font.rgba5551(*col))


def build(store):
    store(CURVE, pack("<91H", *(response(i) for i in range(91))))

    def transform(x, y, alpha):
        return pack("<6iI", 0, round(x * 65536), 0, round(y * 65536), 0, 0, 0xFFFFFF | (alpha << 24))

    for k in range(13):
        store(FADE + 128 * k, transform(1, 1, round(ease(k / 12) * 255)))
    # Two damped axes give each crown a slight squash as it settles.
    keys = [
        (0, 0, 0),
        (5, 0.63, 0.42),
        (10, 0.94, 1.17),
        (16, 1.06, 0.92),
        (22, 0.98, 1.035),
        (30, 1, 1),
    ]
    for (a, w, h), (b, u, v) in zip(keys, keys[1:]):
        for t in range(a, b + 1):
            k = ease((t - a) / (b - a))
            store(
                GROWTH + 128 * t, transform(w + (u - w) * k, h + (v - h) * k, round(255 * ease(t / 4)))
            )
    atlas = bytearray(65536)
    for j in range(8):
        icon_pair(atlas, 2 * j, j)
    for j in range(6):
        for t in range(13):
            icon_pair(atlas, 16 + 26 * j + 2 * t, j, t)
    for j in range(6, 9):
        icon_pair(atlas, 172 + 2 * (j - 6), j, 12)
    store(ATLAS, atlas)
    for visible in (0, 1):
        grid = bytearray([255] * 768)
        if visible:
            for j in range(8):
                start = 13 * 50 + 2 + j * 6
                right = 40 + 26 * j if j < 6 else (172 if j == 6 else 176)
                grid[start : start + 4] = bytes([2 * j, 2 * j + 1, right, right + 1])
        addr = GRID + visible * 768
        store(addr, grid)
        store(DESCRIPTORS + 128 * visible, pack("<I", addr // 128 | ATLAS // 65536 << 16))
