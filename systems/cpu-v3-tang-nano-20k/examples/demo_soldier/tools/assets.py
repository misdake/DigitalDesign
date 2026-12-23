"""Build the 20K's resident resources and a static pass followed by one stream per actor."""

import argparse
import json
from hashlib import sha256
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools"))
from music import SAMPLES, soundtrack
import pcm_score as score
from struct import pack, pack_into
from math import cos, sin, radians
import numpy as np
from PIL import Image, ImageDraw
from demo import Demo
from hangar import hangar
from scene import ONE, SHADOW, tiled

CLIPS = ["Idle", "Walk", "Run"]
COLORS = [0x400000, 0x440000]
DEPTH = 0x480000
BASE = 0x100000
STATIC = 0x100500
MESH_BIAS = 0x0F8000
PLATES = 0x138000
PALETTES = 0x280000
DYNAMIC = 0x330000
WAIT, FLUSH, END = 0x40000003, 0x70000000, 0xF0000000
GLYPHS = {
    "B": "11110/10001/10001/11110/10001/10001/11110",
    "F": "11111/10000/10000/11110/10000/10000/10000",
    "T": "11111/00100/00100/00100/00100/00100/00100",
    "O": "01110/10001/10001/10001/10001/10001/01110",
    "I": "111/010/010/010/010/010/111",
    "D": "11110/10001/10001/10001/10001/10001/11110",
    "L": "1000/1000/1000/1000/1000/1000/1111",
    "E": "1111/1000/1000/1110/1000/1000/1111",
    "W": "10001/10001/10001/10101/10101/10101/01010",
    "A": "01110/10001/10001/11111/10001/10001/10001",
    "K": "10001/10010/10100/11000/10100/10010/10001",
    "R": "11110/10001/10001/11110/10100/10010/10001",
    "U": "10001/10001/10001/10001/10001/10001/01110",
    "N": "10001/11001/11001/10101/10011/10011/10001",
    "1": "010/110/010/010/010/010/111",
    "M": "10001/11011/10101/10101/10001/10001/10001",
    "G": "01111/10000/10000/10111/10001/10001/01110",
    "H": "10001/10001/10001/11111/10001/10001/10001",
    "C": "01111/10000/10000/10000/10000/10000/01111",
    "P": "11110/10001/10001/11110/10000/10000/10000",
    "Y": "10001/10001/01010/00100/00100/00100/00100",
    "S": "01111/10000/10000/01110/00001/00001/11110",
}


def label(d, x, y, name, ink, scale=1):
    for c in name:
        for j, line in enumerate(GLYPHS[c].split("/")):
            for i, b in enumerate(line):
                if b == "1":
                    left, top = x + i * scale, y + j * scale
                    d.rectangle((left, top, left + scale - 1, top + scale - 1), fill=ink)
        x += (len(line) + 1) * scale

def panel(plate, clip):
    fb = Image.new("RGB", (400, 256))
    fb.paste(plate)
    d = ImageDraw.Draw(fb)

    d.rectangle((12, 198, 87, 230), fill="#0c151f")
    d.rectangle((12, 198, 14, 230), fill="#fa9648")
    label(d, 21, 202, clip.upper(), "#f4f1df", 2)
    if clip == "Trio":
        label(d, 21, 220, "START", "#c3d7e0")
    else:
        d.rectangle((12, 184, 87, 197), fill="#0c151f")
        label(d, 18, 188, "START", "#c3d7e0")
        label(d, 54, 188, "TRIO", "#fa9648")
        for x, key in [(21, "L1"), (66, "R1")]:
            d.rounded_rectangle((x - 2, 218, x + 11, 228), 2, outline="#71899a")
            label(d, x, 220, key, "#c3d7e0")
        for i in range(3):
            x = 39 + 7 * i
            d.rectangle((x, 222, x + 4, 224), fill="#ff9944" if CLIPS[i] == clip else "#4e6273")
    d.rectangle((12, 12, 96, 51), fill="#0c151f")
    d.rectangle((12, 12, 14, 51), fill="#fa9648")
    d.ellipse((81, 18, 93, 30), outline="#71899a")
    label(d, 85, 21, "R", "#c3d7e0")
    d.rectangle((12, 171, 87, 183), fill="#0c151f")
    label(d, 18, 175, "SELECT", "#c3d7e0")
    label(d, 57, 175, "PLAY", "#fa9648")
    d.rectangle((314, 204, 388, 227), fill="#0c151f")
    label(d, 373, 214, "MS", "#bcdae6")
    return tiled(fb)


def digits(point=False):
    for bits in [0x3F, 6, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 7, 127, 0x6F, 0x40, 0]:
        tile = Image.new("RGB", (16, 16), "#0c151f")
        d = ImageDraw.Draw(tile)
        for k, box in enumerate(
            [
                (3, 1, 9, 2),
                (9, 2, 10, 7),
                (9, 8, 10, 13),
                (3, 13, 9, 14),
                (2, 8, 3, 13),
                (2, 2, 3, 7),
                (3, 7, 9, 8),
            ]
        ):
            if bits & (1 << k):
                d.rectangle(box, fill="#f4f1df")
        if point:
            d.rectangle((13, 11, 15, 13), fill="#ef9d4e")
        yield tiled(tile)


def reel():
    # One 36-second pass at the display clock. Use unwrapped angles across
    # the 0/360 seam. Leave room for the pose at the end of each pan.
    shots = [
        ("Run", 300, 48, 0, -105),
        ("Walk", 360, 12, -105, -255),
        ("Idle", 300, 0, -32, -32),
        ("Trio", 780, 0, 0, 0),
        ("Run", 420, 12, -150, 0),
    ]
    words = []
    for name, duration, hold, start, end in shots:
        action = [*CLIPS, "Trio"].index(name)
        def angle(t):
            u = min(1, max(0, (t - hold) / (duration - hold - 30)))
            return round(start + (end - start) * u * u * (3 - 2 * u))

        # Two ticks per word. The second tick adds a signed one-degree
        # step, biased by one. Absolute time also handles missed refreshes.
        for t in range(0, duration, 2):
            a = angle(t)
            step = angle(t + 1) - a
            assert -1 <= step <= 1
            words.append(a % 360 | action << 9 | (step + 1) << 11)
    assert len(words) == 1080
    return pack("<1080H", *words)


def sweep():
    # Keep the view fixed during Idle. Sweep the key across the face,
    # lift it and ease back to the same light used by both adjacent shots.
    keys = [(0, -35, 30), (56, -80, 12), (182, 79, 18), (237, 25, 67), (300, -35, 30)]
    result = []
    for (a, x, y), (b, u, v) in zip(keys, keys[1:]):
        for t in range(b - a):
            f = t / (b - a)
            f = f * f * (3 - 2 * f)
            az = round(x + (u - x) * f) + 90
            elevation = round(y + (v - y) * f)
            result.append(az | (elevation + 80) << 8)
    return pack("<300H", *result)


def compass(store):
    # Page 123. A tiny normal map shades the reference ball in screen space.
    # The rest of the disk is a prepainted rim with four axis ticks.
    def rgb(r, g, b):
        return r // 8 << 11 | g // 4 << 5 | b // 8

    cells = sorted(((x, y) for x in range(32) for y in range(32)),
                   key=lambda p: (p[0] // 16, p[1], p[0]))
    normals = bytearray()
    background = bytearray()
    for x, y in cells:
        dx, dy = x - 15.5, y - 15.5
        r = (dx * dx + dy * dy) ** 0.5
        color = rgb(12, 21, 31)
        nx = ny = nz = 0
        if r <= 9:
            nx, ny = round(dx * 7), round(dy * 7)
            nz = -round((81 - r*r)**0.5 * 7)
            color = rgb(95, 114, 131)
        elif 9 < r < 10:
            color = rgb(99, 127, 149)
        elif 12 < r < 13:
            color = rgb(60, 80, 99)
        if 11 < r < 14 and min(abs(dx), abs(dy)) < 1:
            color = rgb(112, 140, 161)
        normals += pack("<hhhH", nx, ny, nz, color)
        background += pack("<H", color)
    store(0x3D8000, background)
    store(0x3D8800, normals)
    # Signed high byte of the Q13 dot product. A cool fill and warm key
    # preserve the terminator at grazing angles.
    shades = []
    for index in range(256):
        n = (index if index < 128 else index - 256) / 31
        k = max(0, min(1, n))
        fill = max(0, min(1, 1 + n))
        shades.append(rgb(int(28 + 36*fill + 190*k), int(47 + 39*fill + 143*k),
                          int(68 + 34*fill + 69*k)))
    store(0x3DA800, pack("<256H", *shades))
    # Screen projection of the light. A dot replaces the arrow near the axis.
    directions = []
    for y in range(-16, 17):
        for x in range(-16, 17):
            angle = round(np.arctan2(y, x) * 16 / np.pi) % 32
            directions.append(32 if x*x + y*y < 4 else angle)
    store(0x3DAA00, pack("<1089H", *directions))
    for angle in range(33):
        c, s = cos(angle * np.pi / 16), sin(angle * np.pi / 16)
        patch = []
        for i, (x, y) in enumerate(cells):
            dx, dy = x - 15.5, y - 15.5
            u, v = dx*c + dy*s, abs(dy*c - dx*s)
            if angle == 32:
                inside = dx*dx + dy*dy < 4
            else:
                inside = 10 <= u <= 15.5 and v <= (15.9-u)*0.66
            if inside:
                patch.extend([i, rgb(255, 173, 60)])
        assert len(patch) <= 62
        store(0x3DB400 + 128*angle, pack(f"<{1+len(patch)}H", len(patch), *patch))
    for side, text in enumerate(["FRONT", "BACK"]):
        tag = Image.new("RGB", (32, 32), "#0c151f")
        ink = ImageDraw.Draw(tag)
        label(ink, 1, 5, "LIGHT", "#c3d7e0")
        label(ink, 1, 18, text, "#ffbe69" if not side else "#92dce2")
        store(0x3DE000 + 2048*side, tiled(tag))


def build(source, out, tests):
    out.mkdir(parents=True, exist_ok=True)
    demo = Demo(source)

    def camera(deg):
        return round(cos(radians(deg)) * ONE), round(sin(radians(deg)) * ONE), 84 * 2048, 0

    s = demo.scene("Run", 0, camera(0))
    # DMA and pose selection both use 128-byte sectors. Each palette
    # group has its own padding, and the stream ends in WAIT, FLUSH, END.
    palette_stride = sum((len(ids) * 48 + 127) & ~127 for ids, _ in demo.groups)
    command_stride = ((len(s.cb) + 3) * 4 + 127) & ~127
    assert MESH_BIAS + s.ptr <= PLATES, hex(s.ptr)
    ram = bytearray(0x400000)

    occupied = bytearray(len(ram))

    def store(at, data):
        assert BASE <= at and at + len(data) <= len(ram)
        end = at + len(data)
        assert not any(occupied[at:end]), f"Overlapping asset at {at:#x}"
        occupied[at:end] = bytes([1]) * len(data)
        ram[at:end] = data

    # Tiled RGBA4444. A radial falloff keeps the shadow stable through turns.
    yy, xx = np.mgrid[:32, :32] - 15.5
    mask = np.rint(12 * np.exp(-((xx**2 + yy**2) / 84))).astype("<u2")
    store(SHADOW, (mask | 0x0120).reshape(2, 16, 2, 16).transpose(2, 0, 1, 3).tobytes())
    store(MESH_BIAS + 0x10000, s.mem[0x10000 : s.ptr])
    store(0x200000, s.mem[0x200000:0x280000])

    def emit(at, cmd):
        store(at, pack(f"<{len(cmd)}I", *cmd))
        return len(cmd) - 1

    def dma(at, row):
        assert at % 128 == 0
        return 0x10000000 | (at // 32) << 10 | row << 1 | 4

    # All submissions in a presentation see the same target and light.
    # The CPU changes the color sector only after the previous GPU drain.
    original = next(w for w in s.cb if w >> 28 == 1 and w & 1023 == 264 * 2 + 4)
    addr = ((original >> 10) & 0x3FFFF) * 32
    # RCC updates the low halfword of the packed colour/depth descriptor.
    assert COLORS == [0x2000 * 512, 0x2200 * 512] and DEPTH % 2048 == 0
    target = s.mem[addr : addr + 128]
    pack_into("<I", target, 0, COLORS[0] // 512 | (DEPTH // 512) << 14)
    store(BASE, target)
    compass(store)
    # Four columns of two 16x16 tiles: sphere on the left, label on the right.
    for slot, color in enumerate(COLORS):
        for i in range(4):
            dst = color // 512 + (i+1)*16 + 1
            src = (0x3D8000 if i < 2 else 0x3DE000) // 512 + (i % 2)*2
            store(0x101A00 + slot*128 + 32*i, pack("<Q", src | dst << 14 | 1 << 28))
    # Two uniform lines and three glyph descriptors change at runtime.
    for n, digit in enumerate([*digits(), *digits(True)]):
        store(0x104000 + n * 512, digit)
    for slot, color in enumerate(COLORS):
        for i in range(3):
            dst = color // 512 + (20 + i) * 16 + 13
            store(
                0x101100 + slot * 128 + 32 * i,
                pack("<Q", 0x104000 // 512 + 10 + (12 if i == 1 else 0) | dst << 14),
            )
    store(0x100900, sweep())
    store(0x103700, reel())
    speeds = [demo.actor.speed(name) for name in ("Walk", "Run")]
    print("Walk, Run (m/s)", speeds)
    for i in range(360):
        c, t, _, _ = camera(i)
        # Local forward is -Z. Account for the baked 52 degree display angle.
        a = radians(i + 52)
        steps = [round(v * 4096 / 60 * axis) for v in speeds for axis in (sin(a), -cos(a))]
        store(0x102000 + 16 * i, pack("<4i", c, -t, t, 0))
        store(0x107400 + 8 * i, pack("<4H", *(v + 512 for v in steps)))
    uniform = next(w for w in s.cb if w >> 28 == 1 and w & 1023 == 320 * 2 + 4)
    ptr = ((uniform >> 10) & 0x3FFFF) * 32
    store(0x101000, s.mem[ptr : ptr + 128])

    frame = 0
    limits = []
    for action, clip in enumerate([*CLIPS, "Trio"]):
        plate = PLATES + action * 0x32000
        store(plate, panel(hangar(True) if clip == "Trio" else demo.base, clip))
        for slot, color in enumerate(COLORS):
            key = 2 * action + slot
            desc = BASE + 256 + 128 * key
            store(desc, pack("<Q", plate // 512 | (color // 512) << 14 | 399 << 28))
            # Set target and clear depth before any pose-dependent work.
            static = [
                WAIT,
                FLUSH,
                dma(desc, 264),
                WAIT,
                0xC0000042,
                dma(0x101100 + slot * 128, 264),
                WAIT,
                0xC0000042,
                0xC0000043,
                0xC0000044,
                dma(0x101A00 + slot * 128, 264),
                WAIT,
                0xC0000042,
                0xC0000043,
                0xC0000044,
                0xC0000045,
                dma(BASE, 264),
                WAIT,
                FLUSH,
                0xA0000042,
                0x8001FFFF,
                WAIT,
                FLUSH,
                END,
            ]
            nstatic = emit(STATIC + 128 * key, static)
        if clip == "Trio":
            break
        for sample in range(len(demo.actor.playback[clip])):
            start = PALETTES + frame * palette_stride
            palette = demo.palette(clip, sample)
            size = 0
            for ids, _ in demo.groups:
                data = np.rint(palette[ids] * ONE).astype("<i4").tobytes()
                store(start + size, data)
                size += (len(data) + 127) & ~127
            assert size == palette_stride and start + size <= DYNAMIC
            # Each pose owns one immutable stream, reusable on either target.
            commands = []
            current = start
            for index, w in enumerate(s.cb):
                if w >> 28 == 1:
                    row = (w & 1016) >> 1
                    if w == original:
                        w = dma(BASE, 264)
                    elif w == uniform:
                        w = dma(0x101000, 320)
                    elif index in s.pose_commands:
                        w = dma(current, row)
                        current += 128
                    else:
                        w += (MESH_BIAS // 32) << 10
                elif w >> 28 == 2:
                    w += (MESH_BIAS // 128) << 12
                commands.append(w)

            assert current == start + size
            at = DYNAMIC + frame * command_stride
            ndynamic = emit(at, commands + [WAIT, FLUSH, END])
            assert (ndynamic + 1) * 4 <= command_stride
            frame += 1
        limits.append(frame)
    assert at + command_stride <= 0x3D8000 and 0x3DF000 <= score.SILENCE
    print("ends", limits, "last slots", nstatic, ndynamic)
    if tests:
        # Give each test draw a separate copy of the uniform the CPU updates
        # between submissions on the board. Never patch the shipped streams.
        def fixture(label, slot, actors):
            plate = 3 if len(actors) > 1 else actors[0][0]
            jobs = [(STATIC + (2 * plate + slot) * 128, nstatic + 1)]
            memory = ram.copy()
            pack_into("<H", memory, BASE, COLORS[slot] // 512)
            expected = bytearray()
            for i, (action, sample, yaw, tx, depth) in enumerate(actors):
                c, t, _, _ = camera(yaw)
                pose = ([0] + limits)[action] + sample
                cb = DYNAMIC + pose * command_stride
                assert all(addr != cb for addr, _ in jobs)
                jobs.append((cb, ndynamic + 1))
                dest = 0x101C00 + 128 * i
                memory[dest : dest + 128] = ram[0x101000 : 0x101080]
                for k, val in [(11, c), (13, -t), (15, t), (17, depth), (19, tx)]:
                    pack_into("<i", memory, dest + 4 * k, val)
                pack_into("<I", memory, cb + 4 * s.cb.index(uniform), dma(dest, 320))
                expected += demo.scene(CLIPS[action], sample, (c, t, depth, tx)).expected
            header = pack("<II", len(jobs), COLORS[slot])
            header += b"".join(pack("<II", *job) for job in jobs)
            (out / f"{label}.bin").write_bytes(header + memory)
            (out / f"{label}.vtx").write_bytes(expected)

        for action, yaw in enumerate([-46, 32, 0]):
            fixture(CLIPS[action], action % 2, [(action, 3, yaw, 0, camera(0)[2])])
        fixture("Open", 1, [(2, 0, 0, 0, camera(0)[2])])
        # At the near limit, spread the characters so none hides another.
        fixture("Trio", 1, [(i, 4, -52, (i - 1) * 2 * ONE, 20972 * 16) for i in range(3)])

    c, t, depth, _ = camera(0)
    for k, val in [(11, c), (13, -t), (15, t), (17, depth)]:
        pack_into("<i", ram, 0x101000 + 4 * k, val)
    (out / "scene.bin").write_bytes(ram[BASE:0x3DF000])
    constants = dict(
        STATIC_SECTOR=STATIC // 128,
        DYNAMIC_SECTOR=DYNAMIC // 128,
        STATIC_STRIDE=1,
        STATIC_LAST=nstatic,
        DYNAMIC_LAST=ndynamic,
        POSE_STRIDE=command_stride // 128,
        WALK=limits[0],
        RUN=limits[1],
        END_RUN=limits[2],
    )
    (out / "layout.rs").write_text(
        "".join(f"pub const {k}: u16 = {v};\n" for k, v in constants.items()) + score.layout(SAMPLES)
    )


ROOT = Path(__file__).resolve().parents[5]
MODEL = ROOT / "target/soldier/Soldier.glb"
SOURCE_HASH = "dfb230fc1f942f259dd00281a1186953ad602fc5d69067ce63e24b2aa439736b"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--tests", action="store_true", help="also emit GPU cycle test inputs")
    args = parser.parse_args()
    if not MODEL.is_file() or sha256(MODEL.read_bytes()).hexdigest() != SOURCE_HASH:
        parser.error(
            "Expected the documented Soldier.glb in target/soldier. See demo_soldier/README.md."
        )
    out = args.output
    build(MODEL, out, args.tests)
    here = Path(__file__).resolve().parent
    gp = ROOT / "ip/gpu-v2/src/frontend/vliw/vertex"
    inputs = [
        MODEL,
        Path(score.__file__).resolve(),
        *sorted(here.glob("*.py")),
        here / "package.json",
        here / "optimize.mjs",
        *sorted(gp.glob("*.py")),
    ]
    scene = out / "scene.bin"
    manifest = dict(
        sources={
            f.relative_to(ROOT).as_posix(): sha256(f.read_bytes()).hexdigest() for f in inputs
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
    for path, addr in score.bake(out, soundtrack()):
        manifest["resources"].append(score.resource(path, addr))
    (out / "assets.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf8")


if __name__ == "__main__":
    main()
