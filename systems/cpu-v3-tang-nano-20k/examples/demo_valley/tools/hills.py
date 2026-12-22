"""Stream a procedural river valley through the indexed displacement program."""

from functools import lru_cache
from math import floor, sqrt

TABLE = 336


def rgb(c):
    r, g, b = c
    return r | g << 8 | b << 16


def xy(x, y):
    # At Z=4 the 256-pixel focal length projects 1024 F16 units to one pixel.
    return round((x - 200) * 1024), round((y - 120) * 1024)


W, H = 400, 240
STEP = 11
BANK = (
    1,
    4,
    12,
    23,
    35,
    48,
    62,
    76,
    90,
    104,
    118,
    132,
    146,
    160,
    174,
    188,
    202,
    216,
    230,
    244,
    258,
    272,
    286,
    300,
    314,
)


def sat(x):
    return max(0.0, min(1.0, x))


def fade(x):
    x = sat(x)
    return x * x * (3 - 2 * x)


def mix(a, b, t):
    t = sat(t)
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def tint(c, k):
    return tuple(round(max(0, min(255, x * k))) for x in c)


def field(seed):
    @lru_cache(maxsize=32768)
    def rand(x, y, layer):
        h = (x * 0x8DA6B343 ^ y * 0xD8163841 ^ seed * 0x9E3779B1 ^ layer * 0xCB1AB31F) & 0xFFFFFFFF
        h = ((h ^ (h >> 16)) * 0x7FEB352D) & 0xFFFFFFFF
        h = ((h ^ (h >> 15)) * 0x846CA68B) & 0xFFFFFFFF
        return (h ^ (h >> 16)) / 4294967296

    def noise(x, y, layer):
        i, j = floor(x), floor(y)
        u, v = fade(x - i), fade(y - j)
        a = (1 - u) * rand(i, j, layer) + u * rand(i + 1, j, layer)
        b = (1 - u) * rand(i, j + 1, layer) + u * rand(i + 1, j + 1, layer)
        return 2 * ((1 - v) * a + v * b) - 1

    return rand, noise


# Heights in the unscaled terrain. Class zero never crosses the tree line.
TREE_HEIGHTS = (20, 24, 28, 32, 40, 48, 60, 76, 92)


class Valley:
    def __init__(self, seed, east, north, seconds):
        self.rand, self.noise = field(seed)
        self.east, self.north = east, north
        self.depth = H
        self.seconds = seconds
        self.trees = []
        self.rocks = []

    @lru_cache(maxsize=512)
    def river(self, y):
        n = self.noise
        cx = 201 + 54 * n(0.32, y / 120, 1) + 38 * n(0.76, y / 68, 2) + 8 * n(0.21, y / 39, 3)
        width = 15 + 7 * n(0.1, y / 57, 4) + 3 * n(0.28, y / 24, 9)
        return cx, width

    @lru_cache(maxsize=32768)
    def height(self, x, y):
        n = self.noise
        mid, w = self.river(y)
        d = abs(x - mid) - w
        if d <= 3:
            return 0.0
        u = x + 19 * n(x / 97, y / 105, 8)
        v = y + 16 * n(x / 85, y / 72, 7)
        valley = fade((d - 8) / 100)
        shoulder = fade((d - 62 + 39 * n(x / 135, y / 134, 11)) / 114)
        rolling = 14 + 12 * n(u / 67, v / 68, 10) + 5 * n(u / 35, v / 35, 12)
        ridge = (1 - abs(n(u / 98, v / 94, 6))) ** 2
        h = valley * rolling + shoulder * (47 + 25 * n(u / 109, v / 103, 13) + 27 * ridge)
        h += min(1.0, d / 31) * (2 + 2 * n(u / 28, v / 28, 14))
        return max(0, min(92, h, (d - 3) * 0.63))

    def ground(self, x, y, h):
        n = self.noise
        dx = (self.height(x + 6, y) - self.height(x - 6, y)) / 12
        dy = (self.height(x, y + 6) - self.height(x, y - 6)) / 12
        # Low sun from upper left, broad sky fill and a soft terrain horizon.
        lambert = (0.64 + 0.78 * dx + 0.43 * dy) / sqrt(1 + dx * dx + dy * dy)
        horizon = max((self.height(x - t, y - t * 0.60) - h) / t for t in (10, 21, 34, 50, 69, 94))
        sun = fade((lambert + 0.15) / 1.1) * (1 - 0.76 * fade((horizon - 0.35) / 0.47))
        # Save only local variation and the orientation class. Elevation
        # materials and the strength of slope lighting are evaluated at runtime.
        grain = round(7 + 7 * n(x / 15, y / 16, 48))
        grass = round(7 + 7 * n(x / 36, y / 42, 17))
        # Narrow bands of exposed granite along steep and broken slopes.
        # Class affects the palette, never the displacement of shared vertices.
        slope = sqrt(dx * dx + dy * dy)
        exposure = slope + 0.26 * n(x / 32, y / 44, 49) + 0.15 * n(x / 15, y / 20, 50)
        zone = 0 if exposure < 0.46 else 1 if exposure < 0.84 else 2
        return (grain + grass, grain + grass // 2, grain), (zone, round(11 * sun))

    @lru_cache(maxsize=8192)
    def point(self, i, j):
        r = self.rand
        k = abs(i)
        side = 1 if i >= 0 else -1
        y = STEP * j + (r(i, j, 22) - 0.5) * (5 if k > 4 else 0)
        mid, w = self.river(y)
        shade = None
        if k <= 2:
            x = mid + i * w * 0.42
            h = 0
            c = mix(
                (16, 91, 132),
                (44, 190, 188),
                0.28 + 0.66 * abs(i) / 2 + 0.16 * self.noise(j / 4, i / 3, 26),
            )
        else:
            d = BANK[k - 3] + (r(i, j, 23) - 0.5) * (5 if k > 6 else 0.6)
            x = mid + side * (w + d + (0.5 - r(i, j, 46)) * 2.0)
            h = self.height(x, y)
            if k == 3:
                c = mix((76, 184, 166), (155, 240, 199), r(i, j, 71))
            elif k == 4:
                c = mix((221, 188, 110), (253, 235, 168), r(i, j, 24))
            else:
                c, shade = self.ground(x, y, h)
        x -= self.east
        y -= self.north
        return x, y, h, c, shade

    def projected(self, x, y, h):
        return x, y - h

    def forest_band(self, x, y, h):
        # A nearer ridge can cover the root during uplift. Thin out at that
        # scale too, even when the root itself sits below the tree line.
        limit = h
        for dy in range(12, 101, 8):
            peak = max(self.height(x + self.east + dx, y + self.north + dy) for dx in (-5, 0, 5))
            if peak > 34:
                limit = max(limit, (peak - h) * 34 / (dy + 4))
        return min(range(len(TREE_HEIGHTS)), key=lambda i: abs(TREE_HEIGHTS[i] - limit))

    def collect(self, i, j):
        x, y, h, c, _ = self.point(i, j)
        sx, sy = self.projected(x, y, h)
        if abs(i) < 5 or not -15 < sx < W + 10 or not -12 < sy < self.depth + 24:
            return
        r = self.rand
        grove = self.noise((x + self.east) / 49, (y + self.north) / 41, 28)
        if r(i, j, 29) < 0.105 + 0.59 * fade((grove + 0.16) / 0.72):
            band = self.forest_band(x, y, h)
            self.trees.append((band, x, y, h, 7 + 11 * r(i, j, 30), r(i, j, 31)))
        elif (13 < h < 42 or abs(i) == 5) and r(i, j, 32) < 0.14:
            self.rocks.append((x, y, h, c, 2 + 4 * r(i, j, 33)))

    def land(self, scene):
        # Adjacent patches evaluate the same world-space boundary independently.
        start = floor((self.north - 32) / (6 * STEP)) * 6
        end = floor((self.north + self.depth + 114) / STEP) + 1
        for j0 in range(start, end, 6):
            for i0 in range(-24, 24, 6):
                points = [self.point(i0 + i, j0 + j) for j in range(7) for i in range(7)]
                screen = [self.projected(*p[:3]) for p in points]
                faces = []
                for j in range(6):
                    for i in range(6):
                        a = j * 7 + i
                        self.collect(i0 + i, j0 + j)
                        quad = [screen[k] for k in (a, a + 1, a + 7, a + 8)]
                        xs = [p[0] for p in quad]
                        ys = [p[1] for p in quad]
                        if max(xs) < 0 or min(xs) > W or max(ys) < 0 or min(ys) > self.depth:
                            continue
                        if self.rand(i0 + i, j0 + j, 39) < 0.5:
                            faces.extend([(a, a + 1, a + 7), (a + 7, a + 1, a + 8)])
                        else:
                            faces.extend([(a, a + 1, a + 8), (a, a + 8, a + 7)])
                if not faces:
                    continue
                ids = sorted({n for f in faces for n in f})
                remap = {n: k for k, n in enumerate(ids)}
                scene.table(
                    [(-round(1024 * points[n][2]), rgb(points[n][3]), points[n][4]) for n in ids]
                )
                scene.draw(
                    [(*xy(*points[n][:2]), TABLE + k, 0) for k, n in enumerate(ids)],
                    [tuple(remap[n] for n in f) for f in faces],
                )

    def detail(self, scene):
        batch = Batch(scene)
        for x, y, h, c, s in self.rocks:
            p = batch.group(x, y, h)
            p(
                [
                    (-s, 0, (128, 120, 98)),
                    (-0.4 * s, -s, (242, 215, 161)),
                    (0.4 * s, -s, (194, 167, 133)),
                    (s, 0, (78, 86, 105)),
                    (0.1 * s, 0.3 * s, (94, 97, 101)),
                ],
                [(0, 1, 4), (1, 2, 4), (2, 3, 4)],
            )
        self.bank_rocks(batch)
        batch.flush()
        scene.trees = len(scene.data)
        scene.groves = []
        # Draw the higher slopes first, then the foreground valley floor.
        for band, x, y, h, size, v in sorted(self.trees, key=lambda t: (-t[0], t[2])):
            while len(scene.groves) < len(TREE_HEIGHTS) - band:
                batch.flush()
                scene.groves.append(len(scene.data))
            p = batch.group(x, y, h, size)
            highlight = mix((80, 151, 81), (198, 216, 88), v)
            mid = mix((20, 93, 76), (76, 142, 62), v)
            dark = mix((14, 48, 60), (22, 75, 59), v)
            w = size * (0.23 + 0.12 * v)
            p(
                [
                    (0, 1, dark),
                    (-w, -0.24 * size, mid),
                    (-0.55 * w, -0.57 * size, highlight),
                    (-0.10 * w, -size, highlight),
                    (0.49 * w, -0.54 * size, mid),
                    (w, -0.21 * size, dark),
                    (-0.12 * w, -0.30 * size, mid),
                ],
                [(0, 1, 6), (1, 2, 6), (2, 3, 6), (3, 4, 6), (4, 5, 6), (5, 0, 6)],
            )
        self.wavelets(batch)
        batch.flush()

    def bank_rocks(self, batch):
        for j in range(floor(self.north / STEP) - 2, floor((self.north + self.depth) / STEP) + 3):
            if self.rand(0, j, 80) > 0.36:
                continue
            y = STEP * j
            mid, w = self.river(y)
            x = mid + (1 if self.rand(0, j, 81) > 0.5 else -1) * w * 0.78
            p = batch.group(x - self.east, y - self.north, 0)
            z = 2 + 3 * self.rand(0, j, 83)
            p(
                [
                    (-z, 1, (49, 129, 143)),
                    (0, -z, (232, 217, 169)),
                    (z, 1, (67, 90, 96)),
                    (0.1 * z, -0.4 * z, (147, 149, 120)),
                    (0, 2, (143, 238, 217)),
                    (-z - 3, 2, (89, 202, 197)),
                ],
                [(0, 1, 3), (1, 2, 3), (0, 2, 3), (0, 4, 5), (0, 2, 4)],
            )


class Batch:
    """Share one indexed height across all corners of a prop."""

    def __init__(self, scene):
        self.scene = scene
        self.rows = []
        self.vertices = []
        self.faces = []

    def group(self, x, y, h, size=0):
        def add(points, faces):
            if len(self.vertices) + len(points) > 56 or len(self.faces) + len(faces) > 96:
                self.flush()
            start = len(self.vertices)
            index = TABLE + len(self.rows)
            self.rows.append((-round(1024 * h), 0, None, x, y, size))
            self.vertices.extend((*xy(x + u, y + v), index, rgb(c)) for u, v, c in points)
            self.faces.extend(tuple(start + i for i in f) for f in faces)

        return add

    def flush(self):
        if self.faces:
            self.scene.table(self.rows)
            self.scene.draw(self.vertices, self.faces)
            self.rows.clear()
            self.faces.clear()
            self.vertices.clear()
