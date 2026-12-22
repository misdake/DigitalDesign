"""Bake a continuous corridor, visible-band command lists and small motion tables."""

import argparse
import score
import json
import math
from pathlib import Path
from hashlib import sha256
from struct import pack, pack_into, unpack_from
from flight import camera, orientation, tracks
from mist import tiled_clouds, tiled_shadows
from flight import Strip, Capture
from program import displacement
from gust import BREEZE, field, crowns
import panel
from hills import TREE_HEIGHTS

UPPER_ROOTS = 0x226000
CROWNS = 0x165000
FOREST_PATCHES = 0x800  # local offset in each 4 KiB command slot


def canopy(level, band, opacity):
    height = TREE_HEIGHTS[band] * level
    return min(opacity, max(0, min(12, 34 - (height + 100) // 200)))


RIDGES, WIND = 0x1F0000, 0x21C000

BASE, STREAM, TARGET = 0x100000, 0x108000, 0x120000
CODE, MATERIAL, RELIEF = 0x120200, 0x121000, 0x122000
CLOUD, SHADOW, MESH, MOTION = 0x140000, 0x160000, 0x170000, 0x250000
WAIT, FLUSH, END = 0x40000003, 0x70000000, 0xF0000000
FRAMES = 144 * 30
ROOT = Path(__file__).resolve().parents[5]


def dma(addr, row, program=False):
    assert addr % 128 == 0 and row % 4 == 0
    assert program or 264 <= row <= 448
    return 0x10000000 | addr << 5 | row << 1 | (6 if program else 4)


def packet(verts, faces, uv=False):
    nv, nt = len(verts), len(faces)
    assert 0 < nv <= 64 and 0 < nt <= 96
    header = pack("<4Q", nv | nt << 8 | 20 << 16 | nv * 2 << 24, (not uv) << 4, 0, 0)
    data = bytearray().join(pack("<iiiI", *v) for v in verts)
    for j in range(0, nt, 3):
        ids = [i for t in faces[j : j + 3] for i in t]
        data.extend(pack("<Q", sum(i << 6 * k for k, i in enumerate(ids))))
    assert len(data) <= 1024
    return header.ljust(128, b"\0") + data


def cloud_layers(rand):
    # One draw for seven soft shadows and another for the seven translucent clouds.
    for shadow in (True, False):
        verts, faces = [], []
        for i, (_, _, k, _, _) in enumerate(tracks(rand)):
            tile = int(k * 100) % 4
            w, h = (71, 41) if shadow else (76, 52)
            for a, b in [(0, 0), (1, 0), (1, 1), (0, 1)]:
                if shadow:
                    u = 512 + (32 * (tile % 2) + 31 * a) * 1024
                    v = 512 + (32 * (tile // 2) + 31 * b) * 1024
                else:
                    u = 128 + (128 * (tile % 2) + 127 * a) * 256
                    v = 128 + (128 * (tile // 2) + 127 * b) * 256
                verts.append(
                    (
                        round((2 * a - 1) * w * k * 1024),
                        round((2 * b - 1) * h * k * 1024),
                        (448 + 2 * i + int(shadow)) | ((400 + i * 5 % 16) << 16),
                        u | v << 16,
                    )
                )
            n = i * 4
            faces.extend([(n, n + 1, n + 2), (n, n + 2, n + 3)])
        yield packet(verts, faces, True)


def glints(first):
    verts, faces = [], []
    for j in range(first, first + 8):
        n = len(verts)
        for x, y, c in [(-4, 0, 0xB7A52F), (1, -1, 0xDCF8D4), (4, 0, 0xBDA74E), (0, 1, 0xCBD787)]:
            verts.append((x * 1024, y * 1024, (432 + j) | ((400 + j) << 16), c))
        faces.extend([(n, n + 1, n + 3), (n + 1, n + 2, n + 3)])
    return packet(verts, faces)


def pose(valley, frame):
    t = frame / 30
    north = camera(t)
    c, s = orientation(t)

    def rot(x, y):
        return round(1024 * (c * x - s * y)), round(1024 * (s * x + c * y))

    u = [0] * 32
    u[1:4] = 65536, 4 * 65536, 1
    u[11], u[13], u[15] = round(c * 65536), round(-s * 65536), round(s * 65536)
    u[5], u[7] = rot(0, -north)
    u[22] = -1
    data = bytearray(pack("<32i", *u))
    # Wrap glints only outside the visible band. Exactly 48 intervals in 144 s.
    step = 728 / 48
    drift = t * 728 / 144
    first = math.floor((north - drift) / step)
    for j in range(first, first + 16):
        y = j * step + drift + step * 0.5
        mid, w = valley.river(y)
        x = mid + w * 0.55 * (2 * valley.rand(0, j % 16, 46) - 1)
        data += pack("<ii", *rot(x - 200, y - 120))
    for x0, base, k, speed, p in tracks(valley.rand):
        x = (x0 + t * speed + 170) % (speed * 144) - 170
        y = 120 + (base - north - 120) * p
        reach = 23 + 2 * (speed - 7)
        for px, py in [(x, y), (x + reach, base - north + reach * 0.78)]:
            if px < -110 or px > 510 or py < -85 or py > 325:
                px, py = 640, 120
            data += pack("<ii", *rot(px - 200, py + north - 120))
    return data.ljust(384, b"\0")


class Bake:
    def __init__(self):
        self.ram = bytearray(0x400000)
        self.pool = {}
        self.next = MESH
        self.valley = Strip()
        buf = Capture()
        self.valley.land(buf)
        self.land = len(buf.data)
        self.valley.detail(buf)
        # Ground colour stays independent of optional prop layers.
        for tick in range(BREEZE):
            data = crowns(tick)
            self.store(WIND + tick * 256, field(tick) + data[:128])
            self.store(CROWNS + tick * 128, data[128:])
        assert panel.GROWTH + 128 * 32 <= CROWNS and CROWNS + BREEZE * 128 <= MESH
        assert WIND + (BREEZE) * 256 <= MOTION - 128
        self.layers = buf.data
        self.trees = buf.trees
        self.water = buf.water
        self.groves = buf.groves + [self.water]
        assert len(self.groves) == len(TREE_HEIGHTS) + 1
        assert WIND + BREEZE * 256 <= UPPER_ROOTS and UPPER_ROOTS + 201 * 128 <= panel.ATLAS
        self.code = displacement()
        self.store(CODE, self.code)
        for i in range(2):
            d = bytearray(128)
            pack_into("<I", d, 0, (0x400000 + i * 0x40000) // 512 | (0x480000 // 512) << 14)
            pack_into("<3Q", d, 64, 100 << 16, 16384 | 8192 << 16 | 4915 << 32 | 10486 << 48, 256)
            self.store(TARGET + i * 128, d)
        self.store(MATERIAL + 384, pack("<3I", 6 << 16, 0, 7 | 32 | 16))
        self.store(MATERIAL, pack("<3I", 6 << 16, 0, 7 | 32))
        for i, (addr, size) in enumerate([(SHADOW, 6), (CLOUD, 8)], 1):
            self.store(
                MATERIAL + 128 * i,
                pack("<3I", addr // 128 | size << 16 | 1 << 21 | 1 << 24 | 1 << 25, 0, 7 | 32 | 16),
            )
        self.store(SHADOW, tiled_shadows())
        self.store(CLOUD, tiled_clouds())
        panel.build(self.store)
        for level in range(201):
            rows = panel.level_data(level)
            assert len(rows) == 768 and RIDGES + 201 * 384 <= WIND
            self.store(RELIEF + level * 384, rows[:384])
            self.store(RIDGES + level * 384, rows[384:])
            # Match terrain displacement exactly, without its RGB term.
            upper = b"".join(
                pack("<ii", 0, unpack_from("<i", rows, i * 8 + 4)[0]) for i in range(12, 24)
            )
            self.store(UPPER_ROOTS + 128 * level, upper.ljust(128, b"\0"))

    def store(self, addr, data):
        assert BASE <= addr and addr + len(data) <= len(self.ram)
        self.ram[addr : addr + len(data)] = data

    def mesh(self, data):
        if data not in self.pool:
            self.pool[data] = self.next
            self.store(self.next, data)
            self.next += (len(data) + 127) & ~127
            assert self.next <= RIDGES
        return self.pool[data]

    def band(self, mid, begin, end):
        # Pin one visible strip per 24 pixels. The envelope includes rotation,
        # the half-band and all relief settings. Retain painter order.
        for i in range(begin, end):
            v, f = self.layers[i]

            def outside(pt):
                x, y, _, _, _, h, *_ = pt
                dx = x - 200
                y - mid - 120
                margin = abs(dx) * 0.06 + 26
                return (
                    (x < -14)
                    | ((x > 414) << 1)
                    | ((y + h < mid - margin) << 2)
                    | ((y > mid + 240 + margin) << 3)
                )

            masks = [outside(pt) for pt in v]
            tris = [(a, b, c) for a, b, c in f if not masks[a] & masks[b] & masks[c]]
            if not tris:
                continue
            # Share the same whole grove packet across adjacent camera bands.
            if self.trees <= i < self.water:
                tris = f
            ids = sorted({k for tri in tris for k in tri})
            remap = {k: n for n, k in enumerate(ids)}
            pts = []
            for k in ids:
                x, y, r, g, b, h, ax, ay, flex, shade = v[k]
                alt = round(h / 4)
                if shade is not None:
                    # Local colour variation is independent of elevation.
                    zone, sun = shade
                    first, second = (352, 400, 424)[zone] + alt, 376 + sun
                else:
                    # Water and sand have zero lift. Props share the root lift.
                    assert 0 <= alt < 24
                    first = 388 + alt if alt < 12 else 352 + alt - 12
                    second = 388
                    if flex:
                        corner = flex - 1
                        second = 416 + corner if corner < 16 else 368 + corner - 16
                        x, y = ax, ay - alt * 4
                pts.append(
                    (
                        round((x - 200) * 1024),
                        round((y + alt * 4 - 120) * 1024),
                        first | (second << 16),
                        r | g << 8 | b << 16,
                    )
                )
            yield packet(pts, [tuple(remap[k] for k in tri) for tri in tris]), i < self.land

    def stream(
        self, mid, frame=0, relief=180, slot=0, tick=0, menu=0, fade=(12, 12, 12, 12, 12), growth=30
    ):
        m = MOTION + 384 * frame
        cb = [
            WAIT,
            dma(TARGET + 128 * slot, 264),
            dma(m, 320),
            dma(RIDGES + relief * 384, 400),
            dma(m + 256, 448),
        ]
        cb.extend(dma(RELIEF + relief * 384 + i * 128, 352 + i * 16) for i in range(3))
        cb.extend(dma(RIDGES + relief * 384 + i * 128, 400 + i * 16) for i in (1, 2))
        cb.extend(dma(CODE + i, 256 + i // 8, True) for i in range(0, len(self.code), 128))
        cb.append(dma(MATERIAL, 280))
        cb.extend([WAIT, FLUSH])
        cb.extend([0xA0000042, 0x50000044, 0x60000046, 0x90000000])

        def group(items):
            pending = None
            for j, (data, ground) in enumerate(items):
                at = self.mesh(data)
                cb.append(0x20000000 | (at // 128) << 12 | ((len(data) - 129) // 128) << 1 | (j & 1))
                if pending is not None:
                    cb.append(pending)
                cb.append(0x40000001)
                pending = (0x30000180 if ground else 0x30000198) | (j & 1)
            if pending is not None:
                cb.append(pending)

        group(self.band(mid, 0, self.land))
        # After the land pass, rows 400..447 can hold wind and water.
        # The next material bind already waits for this pass to drain.
        self.patch = [0] * 7

        # Camera words use the first half of the uniform. Replace only its tint
        # half, spilling harmlessly into unused rows 336..343.
        def opacity(layer):
            cb.append(WAIT)
            self.patch[layer] = len(cb)
            cb.append(dma(panel.FADE + 128 * fade[layer], 328))
            cb.append(WAIT)

        cb.extend([WAIT, FLUSH, dma(MATERIAL + 384, 280), WAIT, 0x50000044, 0x60000046, 0x90000000])
        self.patch[6] = len(cb)
        cb.extend(
            [
                dma(WIND + tick * 256, 400),
                dma(WIND + tick * 256 + 128, 416),
                dma(m + 128, 432),
                dma(UPPER_ROOTS + 128 * relief, 352),
                dma(CROWNS + 128 * tick, 368),
                WAIT,
            ]
        )
        opacity(1)
        group(self.band(mid, self.land, self.trees))
        self.canopy_patches = []
        for k, (first, last) in enumerate(zip(self.groves, self.groves[1:])):
            band = len(TREE_HEIGHTS) - 1 - k
            cb.append(WAIT)
            if band:
                self.canopy_patches.append(len(cb))
            else:
                self.patch[0] = len(cb)
            phase = growth if canopy(relief, band, fade[0]) >= 3 else 0
            cb.extend([dma(panel.GROWTH + 128 * phase, 328), WAIT])
            group(self.band(mid, first, last))
        opacity(2)
        group([(glints(0), False), (glints(8), False)])
        for i, data in enumerate(cloud_layers(self.valley.rand), 1):
            cb.extend(
                [WAIT, FLUSH, dma(MATERIAL + 128 * i, 280), WAIT, 0x50000044, 0x60000046, 0x90000000]
            )
            opacity(5 - i)
            group([(data, False)])
        cb.extend([WAIT, FLUSH])
        self.patch[5] = len(cb)
        cb.extend([dma(panel.DESCRIPTORS + 128 * menu, 264), WAIT, 0xB0000042, END])

        assert len(cb) <= 1024
        return cb

    def fixture(self, out, frame, level, tick, menu=0, opacity=12, growth=30):
        mid = 24 * round(camera(frame / 30) / 24)
        self.store(MOTION + 384 * frame, pose(self.valley, frame))
        fades = (opacity,) * 5
        cb = self.stream(mid, frame, level, tick=tick, menu=menu, fade=fades, growth=growth)
        if menu:
            for j, state in enumerate((max(0, min(12, ((level - 20) * 77 + 512) >> 10)), *fades)):
                addr = panel.GRID + 768 + 13 * 50 + 4 + 6 * j
                icon = 16 + 26 * j + 2 * state
                self.store(addr, bytes([icon, icon + 1]))
        self.store(STREAM, pack(f"<{len(cb)}I", *cb))
        path = out / f"f{frame}.bin"
        path.write_bytes(pack("<I", len(cb)) + self.ram)
        expected = bytearray()
        rows = bytearray(4096)
        slots = [0, 0]
        for w in cb:
            if w >> 28 == 1 and w & 6 == 4:
                at = ((w >> 10) & 0x3FFFF) * 32
                dest = (w & 1016) * 4
                rows[dest : dest + 128] = self.ram[at : at + 128]
            if w >> 28 == 2:
                slots[w & 1] = ((w >> 12) & 65535) * 128
            if w >> 28 == 3:
                base = slots[w & 1]
                u = unpack_from("<32i", rows, 320 * 8)
                for j in range(self.ram[base]):
                    x, y, row, a = unpack_from("<iiiI", self.ram, base + 128 + 16 * j)
                    dx, dy = unpack_from("<ii", rows, (row & 511) * 8)
                    lift, b = unpack_from("<ii", rows, (row >> 16) * 8)
                    # GP accumulates the rotated root and crown before
                    # truncation. Truncating each product separately loses 1 LSB.
                    if w & 0x18:
                        extra_x, extra_y = b * u[17], lift * u[19]
                    else:
                        a += dx + b
                        dx = 0
                        extra_x, extra_y = 0, lift * 65536
                    px = ((x * u[11] + y * u[13] + extra_x) >> 16) + u[5] + dx
                    py = ((x * u[15] + y * u[11] + extra_y) >> 16) + u[7] + dy
                    expected += pack("<iiiiI", px, py, 262144, 0, a)
        path.with_suffix(".vtx").write_bytes(expected)
        print(frame, level, len(expected) // 20, "vertices")

    def generate(self, out):
        sizes = []
        for i in range(23):
            cb = self.stream((i - 11) * 24)
            self.store(0x104400 + 16 * i, pack("<7H", *self.patch))
            # The CPU can read these offsets and 201 opacity rows in the
            # command slot itself, after END, with no extra segment switch.
            forest = pack("<8H", *self.canopy_patches) + bytes(
                canopy(level, band, 12) for level in range(201) for band in range(8, 0, -1)
            )
            assert len(cb) * 4 <= FOREST_PATCHES and FOREST_PATCHES + len(forest) <= 4096
            self.store(STREAM + i * 4096 + FOREST_PATCHES, forest)
            self.store(STREAM + i * 4096, pack(f"<{len(cb)}I", *cb))
            sizes.append(len(cb) - 1)
            print(i, len(cb), hex(self.next), flush=True)
        for frame in range(FRAMES):
            idx = 11 + round(camera(frame / 30) / 24)
            self.store(BASE + frame * 4, pack("<HH", idx, sizes[idx]))
            self.store(MOTION + frame * 384, pose(self.valley, frame))
        (out / "layout.rs").write_text(f"pub const FRAMES: u16 = {FRAMES};\n" + score.layout())
        scene = out / "scene.bin"
        scene.write_bytes(self.ram[BASE : MOTION + FRAMES * 384])
        gp = ROOT / "ip/gpu-v2/src/frontend/vliw/vertex"
        inputs = [
            *sorted(Path(__file__).resolve().parent.glob("*.py")),
            *sorted(gp.glob("*.py")),
            Path(panel.font.__file__).resolve(),
        ]
        manifest = dict(
            sources={
                p.relative_to(ROOT).as_posix(): sha256(p.read_bytes()).hexdigest() for p in inputs
            },
            resources=[
                dict(
                    file=scene.name,
                    address=BASE,
                    bytes=scene.stat().st_size,
                    sha256=sha256(scene.read_bytes()).hexdigest(),
                )
            ],
        )
        for path, addr in score.bake(out):
            manifest["resources"].append(
                dict(
                    file=path.name,
                    address=addr,
                    bytes=path.stat().st_size,
                    sha256=sha256(path.read_bytes()).hexdigest(),
                )
            )
        (out / "assets.json").write_text(json.dumps(manifest, indent=2) + "\n")


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--output", type=Path, required=True)
    cli.add_argument("--tests", action="store_true")
    args = cli.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    bake = Bake()
    if args.tests:
        bake.fixture(args.output, 5, 20, 32, 1, 12, 5)
        bake.fixture(args.output, 6, 100, 45, 1, 12, 11)
        for f, l, t, n, opacity in [
            (0, 180, 0, 1, 12),
            (1, 20, 0, 0, 12),
            (2, 200, 0, 0, 12),
            (1080, 0, 45, 0, 0),
            (3, 180, 0, 1, 6),
            (4, 100, 0, 0, 12),
            (360, 180, 0, 0, 12),
        ]:
            bake.fixture(args.output, f, l, t, n, opacity)
    else:
        bake.generate(args.output)
