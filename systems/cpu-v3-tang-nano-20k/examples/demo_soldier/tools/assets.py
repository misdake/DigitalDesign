"""Build the 20K's resident resources and two independent streams per frame."""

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
from scene import ONE, TABLE, tiled

CLIPS = ["Idle", "Walk", "Run"]
COLORS = [0x400000, 0x440000]
DEPTH = 0x480000
BASE = 0x100000
STATIC = 0x100400
DYNAMIC = 0x300000
STRIDE = 2048
WAIT, FLUSH, END = 0x40000003, 0x70000000, 0xF0000000
GLYPHS = {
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
    "S": "01111/10000/10000/01110/00001/00001/11110",
}


def panel(plate, clip):
    fb = Image.new("RGB", (400, 256))
    fb.paste(plate)
    d = ImageDraw.Draw(fb)

    def label(x, y, name, ink, scale=1):
        for c in name:
            for j, line in enumerate(GLYPHS[c].split("/")):
                for i, b in enumerate(line):
                    if b == "1":
                        left, top = x + i * scale, y + j * scale
                        d.rectangle((left, top, left + scale - 1, top + scale - 1), fill=ink)
            x += (len(line) + 1) * scale

    d.rectangle((12, 198, 87, 230), fill="#0c151f")
    d.rectangle((12, 198, 14, 230), fill="#fa9648")
    label(21, 202, clip.upper(), "#f4f1df", 2)
    for x, key in [(21, "L1"), (66, "R1")]:
        d.rounded_rectangle((x - 2, 218, x + 11, 228), 2, outline="#71899a")
        label(x, 220, key, "#c3d7e0")
    for i in range(3):
        x = 39 + 7 * i
        d.rectangle((x, 222, x + 4, 224), fill="#ff9944" if CLIPS[i] == clip else "#4e6273")
    d.rectangle((314, 204, 388, 227), fill="#0c151f")
    label(373, 214, "MS", "#bcdae6")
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


def build(source, out, tests):
    out.mkdir(parents=True, exist_ok=True)
    demo = Demo(source)

    def camera(deg):
        return round(cos(radians(deg)) * ONE), round(sin(radians(deg)) * ONE), 84 * 2048

    s = demo.scene("Run", 0, camera(0))
    assert s.ptr < 0x40000
    ram = bytearray(0x400000)

    def store(at, data):
        assert BASE <= at and at + len(data) <= len(ram)
        ram[at : at + len(data)] = data

    store(0x110000, s.mem[0x10000 : s.ptr])
    store(0x200000, s.mem[0x200000:0x280000])

    def emit(at, cmd):
        store(at, pack(f"<{len(cmd)}I", *cmd))
        return len(cmd) - 1

    def dma(at, row):
        assert at % 128 == 0
        return 0x10000000 | (at // 32) << 10 | row << 1 | 4

    # Reserve one target/global descriptor for each framebuffer.
    original = next(w for w in s.cb if w >> 28 == 1 and w & 1023 == 264 * 2 + 4)
    addr = ((original >> 10) & 0x3FFFF) * 32
    for slot, color in enumerate(COLORS):
        target = s.mem[addr : addr + 128]
        pack_into("<I", target, 0, color // 512 | (DEPTH // 512) << 14)
        store(BASE + slot * 128, target)
    # One uniform line and three glyph descriptors change at runtime.
    for n, digit in enumerate([*digits(), *digits(True)]):
        store(0x104000 + n * 512, digit)
    for slot, color in enumerate(COLORS):
        for i in range(3):
            dst = color // 512 + (20 + i) * 16 + 13
            store(
                0x101100 + slot * 128 + 32 * i,
                pack("<Q", 0x104000 // 512 + 10 + (12 if i == 1 else 0) | dst << 14),
            )
    for i in range(360):
        c, t, _ = camera(i)
        store(0x102000 + 16 * i, pack("<4i", c, -t, t, 0))
    uniform = next(w for w in s.cb if w >> 28 == 1 and w & 1023 == 320 * 2 + 4)
    ptr = ((uniform >> 10) & 0x3FFFF) * 32
    store(0x101000, s.mem[ptr : ptr + 128])

    def view(deg):
        c, t, d = camera(deg)
        for i, val in [(11, c), (13, -t), (15, t), (17, d)]:
            store(0x101000 + 4 * i, pack("<i", val))
        return c, t, d

    frame = 0
    limits = []
    for action, clip in enumerate(CLIPS):
        plate = 0x140000 + action * 0x32000
        store(plate, panel(demo.base, clip))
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
                dma(BASE + slot * 128, 264),
                WAIT,
                FLUSH,
                0xA0000042,
                0x8001FFFF,
                WAIT,
                FLUSH,
                END,
            ]
            nstatic = emit(STATIC + 128 * key, static)
        for sample in range(len(demo.actor.clips[clip]) - 1):
            start = 0x280000 + frame * 4096
            palette = demo.palette(clip, sample)
            size = 0
            for ids, _ in demo.groups:
                data = np.rint(palette[ids] * ONE).astype("<i4").tobytes()
                store(start + size, data)
                size += (len(data) + 127) & ~127
            assert size <= 4096 and start + size <= DYNAMIC
            # Reuse the mesh and program. Only target, camera and pose DMA sources vary.
            for slot in (0, 1):
                commands = []
                current = start
                for w in s.cb:
                    if w >> 28 == 1:
                        row = (w & 1016) >> 1
                        if w == original:
                            w = dma(BASE + slot * 128, 264)
                        elif w == uniform:
                            w = dma(0x101000, 320)
                        elif w & 6 == 4 and row >= TABLE:
                            w = dma(current, row)
                            current += 128
                        else:
                            w += (BASE // 32) << 10
                    elif w >> 28 == 2:
                        w += (BASE // 128) << 12
                    commands.append(w)

                assert current == start + size
                at = DYNAMIC + (frame * 2 + slot) * STRIDE
                ndynamic = emit(at, commands + [WAIT, FLUSH, END])
                assert (ndynamic + 1) * 4 <= STRIDE
            if tests and sample in ([0, 3] if clip == "Run" else [3]):
                angle = [-46, 32, 0][action]
                test = demo.scene(clip, sample, view(angle))
                testslot = action % 2 if sample else 1
                label = clip if sample else "Open"
                # Known 17.3 ms reading for the EMU screenshot only.
                for i, number in enumerate([1, 7 + 12, 3]):
                    store(0x101100 + 128 * testslot + i * 32, pack("<H", 0x4820 + number))
                job = pack(
                    "<6I",
                    0xFFFFFFFF,
                    STATIC + (2 * action + testslot) * 128,
                    nstatic + 1,
                    DYNAMIC + (frame * 2 + testslot) * STRIDE,
                    ndynamic + 1,
                    COLORS[testslot],
                )
                (out / f"{label}.bin").write_bytes(job + ram)
                (out / f"{label}.vtx").write_bytes(test.expected)
                for i in range(3):
                    store(
                        0x101100 + 128 * testslot + i * 32,
                        pack("<H", 0x482A + (12 if i == 1 else 0)),
                    )
            frame += 1
        limits.append(frame)
    print("ends", limits, "last slots", nstatic, ndynamic)
    view(0)
    (out / "scene.bin").write_bytes(ram[BASE : at + STRIDE])
    constants = dict(
        STATIC_SECTOR=STATIC // 128,
        DYNAMIC_SECTOR=DYNAMIC // 128,
        STATIC_STRIDE=1,
        STATIC_LAST=nstatic,
        DYNAMIC_LAST=ndynamic,
        POSE_STRIDE=STRIDE // 128,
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
