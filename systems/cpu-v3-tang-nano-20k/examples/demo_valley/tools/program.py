"""Programs occupy PC 256..383 (the epoch-capable bank). Keep the triangle program at 128 intact."""

import sys
import struct
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[5] / "ip/gpu-v2/src/frontend/vliw/vertex"))
from resident_program import vertex, V, INDEXED, RAW, POS, ATTR, CLEAR, ADD, LOOP, LAST, STOP, EPOCH
from control64 import pack


class Program:
    def __init__(self, base):
        self.base = base
        self.code = []
        # RF0 = 0, RF1 = Q16 one, RF2 = camera depth.
        self.op("u0")
        self.op(None, "u1", unpack=RAW)
        self.op("u2", swap=1, unpack=RAW, write="U0")
        self.op(unpack=RAW, write="U1")
        self.op(write="U2", flow=EPOCH, target=5)

    def op(self, *args, **kw):
        if "target" in kw:
            kw["target"] += self.base
        pc, word = vertex(self.base + len(self.code), *args, **kw)
        self.code.append(pack(pc, word))

    def stream(self, first, count):
        # Issue -> unpack -> RF, alternating the two halves of each row.
        assert count % 2 == 0
        for i in range(count + 2):
            port = i % 2
            self.op(
                V if i < count and not port else None,
                V if i < count and port else None,
                swap=int(not port and i > 0),
                unpack=RAW if 0 < i <= count else 0,
                write=f"U{first + i - 2}" if i >= 2 else None,
            )

    def finish(self, x, y, attribute):
        # LAST bypasses LOOP on the last vertex. The two paths share the
        # pending attribute without issuing any read outside the payload.
        self.op(pack=x)
        self.op(pack=y, emit=POS)
        self.op(pack=2, emit=POS)
        self.op(pack=0, emit=POS)
        self.op(pack=attribute, emit=ATTR, flow=LAST, target=len(self.code) + 2)
        self.op(emit=POS, flow=LOOP, target=5)
        self.op(emit=POS, flow=STOP)
        assert len(self.code) <= 128
        return struct.pack(f"<{len(self.code)}Q", *self.code)


def kernel(ground):
    p = Program(256 if ground else 304)
    p.stream(3, 4)
    # Two logical pointers share RF5. The address tap is ACC[24:16].
    # Multiply by 65536 then 1 to select the low then high halfword.
    p.op(None, "u1")
    p.op(None, "u3", mac=5)
    p.op(mac=5, acc=CLEAR)
    p.op(INDEXED, INDEXED, acc=CLEAR)
    p.op(swap=1, mac=1)
    p.op(INDEXED, INDEXED, mac=1, acc=CLEAR)
    p.op(swap=1, mac=1, acc=CLEAR, write="A7")
    p.op(None, "u11", mac=1, acc=CLEAR, write="A8")
    # Terrain reads (material, lift) and (0, light). Other layers read XY twice.
    p.op(None, "u13", mac=3, acc=CLEAR, write="A10")
    p.op(None, "u5", mac=4, acc=CLEAR, write="A11")
    p.op(None, "u15" if ground else "u1", mac=1, acc=ADD)
    if not ground:
        # The second indexed vector is local to the root. Scale its X
        # and Y independently, using the same two MACs as ordinary props.
        p.op(None, "u17", mac=7, acc=ADD)
        p.op(None, "u15", mac=11, acc=ADD)
    p.op(None, "u11", mac=3, acc=ADD)
    p.op(None, "u7", mac=4, acc=CLEAR, write="A9")
    p.op(None, "u1", mac=1, acc=ADD)
    p.op(None, None if ground else "u19", mac=8, acc=ADD)
    p.op(mac=10, acc=ADD)
    if ground:
        p.op(mac=6, acc=ADD)
        p.op(mac=11, acc=CLEAR, write="A4")
        p.op(mac=7, acc=ADD)
        p.op(acc=ADD)
        p.op(write="A6")
    else:
        p.op(acc=ADD)
        p.op(write="A4")
    return p.finish(9, 4, 6)


def displacement():
    a, b = kernel(True), kernel(False)
    assert max(len(a), len(b)) <= 48 * 8
    return a.ljust(48 * 8, b"\0") + b
