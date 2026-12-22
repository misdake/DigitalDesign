"""Vertex programs share the 512-word store. Keep triangle and matrix regions intact."""

import sys
import struct
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[5] / "ip/gpu-v2/src/frontend/vliw/vertex"))
from resident_program import vertex, V, INDEXED, RAW, POS, ATTR, CLEAR, ADD, LOOP, LAST, STOP, EPOCH
from control64 import pack


class Program:
    @staticmethod
    def pc(index):
        return 320 + index

    def __init__(self):
        self.code = []
        # RF0 = 0, RF1 = Q16 one, RF2 = camera depth.
        self.op("u0")
        self.op(None, "u1", unpack=RAW)
        self.op("u2", swap=1, unpack=RAW, write="U0")
        self.op(unpack=RAW, write="U1")
        self.op(write="U2", flow=EPOCH, target=5)

    def op(self, *args, **kw):
        if "target" in kw:
            kw["target"] = self.pc(kw["target"])
        pc, word = vertex(self.pc(len(self.code)), *args, **kw)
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

    def rows(self, terms):
        # The prior dot product needs one last ACC add, followed by RF
        # writeback. Issue the next address multiply on that last add, and
        # capture the old ACC in parallel with the new address on the next edge.
        self.op(None, "u1")
        pending = None
        for axis, base, vec, out, blend in terms:
            self.op(None, f"u{5 + 2 * axis}" if axis else "u3", mac=base, acc=ADD if pending else 0)
            self.op(None, "u3" if axis else None, mac=1, acc=CLEAR, write=pending)
            if axis:
                self.op(mac=1, acc=ADD)
            self.op(INDEXED, INDEXED, acc=ADD)
            self.op(swap=1, mac=vec[0])
            self.op(INDEXED, INDEXED, mac=vec[1], acc=CLEAR)
            self.op(swap=1, mac=vec[2], acc=ADD)
            self.op(None, "u1", mac=vec[3], acc=ADD)
            if blend:
                self.op(mac=out, acc=ADD)
            pending = f"A{out}"
        self.op(acc=ADD)
        self.op(write=pending)

    def finish(self, x, y, attribute):
        # LAST bypasses LOOP on the last vertex. The two paths share the
        # pending attribute without issuing any read outside the payload.
        # Y is already camera-relative. Rotate around the character origin
        # after blending, then add camera distance. U11,13,15,17 are
        # cos, -sin, sin, distance. RF3 is dead after skinning.
        self.op(None, "u11")
        self.op(None, "u13", mac=x)
        self.op(None, "u15", mac=2, acc=CLEAR)
        self.op(None, "u11", mac=x, acc=ADD)
        self.op(None, "u17", mac=2, acc=CLEAR, write="A3")
        self.op(mac=1, acc=ADD)
        self.op(acc=ADD)
        self.op(write="A2")
        x = 3
        self.op(pack=x)
        self.op(pack=y, emit=POS)
        self.op(pack=2, emit=POS)
        self.op(pack=0, emit=POS)
        self.op(pack=attribute, emit=ATTR, flow=LAST, target=len(self.code) + 2)
        self.op(emit=POS, flow=LOOP, target=5)
        self.op(emit=POS, flow=STOP)
        assert len(self.code) <= (208 if isinstance(self, Four) else 112)
        return struct.pack(f"<{len(self.code)}Q", *self.code)


def two():
    """Two full 3x4 matrices, two weights. No pretransformed positions."""
    p = Program()
    p.stream(3, 6)  # XYZ, attribute, first row of each bone
    p.op(V)  # weights stay on L and R while eight products issue
    dst = [9, 10, 11, 12, 3, 4, 5, 13]
    for i in range(10):
        p.op(
            None,
            V if i == 0 else None,
            swap=int(i < 4),
            mac=[3, 4, 5, 1][i % 4] if i < 8 else None,
            acc=CLEAR if 1 <= i <= 8 else 0,
            write=f"A{dst[i - 2]}" if i >= 2 else None,
        )

    # RF9..12 and RF3..5,13 now hold w*(x,y,z,1) for A and B.
    # The first three odd uniform words after U3 store row offsets 0,2,4.
    p.rows(
        (axis, base, vec, out, base == 8)
        for axis, out in enumerate((14, 15, 2))
        for base, vec in [(7, (9, 10, 11, 12)), (8, (3, 4, 5, 13))]
    )
    return p.finish(14, 15, 6)


class Four(Program):
    @staticmethod
    def pc(index):
        return index + 256 if index < 64 else (index - 64 if index < 192 else index - 192 + 432)

    def op(self, *args, **kw):
        if len(self.code) in (63, 191):
            assert "flow" not in kw
            kw.update(flow=1, target=len(self.code) + 1)
        super().op(*args, **kw)


def programs():
    p = Four()
    p.stream(3, 4)
    # Keep XYZ and the attribute, stream one (row, weight) pair at a time.
    # RF7 is the base, RF8..11 are weighted XYZW, RF12,13,2 accumulate XYZ.
    for j in range(4):
        p.op(V)
        p.op(None, V, unpack=RAW)
        for i in range(6):
            p.op(
                write="U7" if i == 0 else (f"A{6 + i}" if i >= 2 else None),
                mac=[3, 4, 5, 1][i] if i < 4 else None,
                acc=CLEAR if 1 <= i <= 4 else 0,
            )
        p.rows((axis, 7, (8, 9, 10, 11), out, j != 0) for axis, out in enumerate((12, 13, 2)))
    four = p.finish(12, 13, 6)
    parts = [(256, four[:512]), (0, four[512:1536]), (320, two())]
    if len(four) > 1536:
        parts.append((432, four[1536:]))
    return parts
