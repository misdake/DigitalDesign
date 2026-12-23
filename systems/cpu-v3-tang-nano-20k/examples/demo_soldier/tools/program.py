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
        return 336 + index

    def __init__(self):
        self.code = []
        # RF0 = 0, RF1 = Q16 one, RF2 = camera depth.
        self.op("u0")
        self.op(None, "u1", unpack=RAW)
        self.op("u2", swap=1, unpack=RAW, write="U0")
        self.op(unpack=RAW, write="U1")
        self.op(write="U2", flow=EPOCH, target=5)

    def op(self, *args, absolute=None, normal_pack=None, **kw):
        if "target" in kw:
            kw["target"] = self.pc(kw["target"])
        if absolute is not None:
            kw["target"] = absolute
        pc, word = vertex(self.pc(len(self.code)), *args, **kw)
        if normal_pack is not None:
            # Replace raw RF packing by the native N36 component write.
            assert (word >> 35) & 7 == 1 and 0 <= normal_pack < 3
            word += (normal_pack + 1) << 35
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

    def rows(self, terms, *, paired=False, jump=None, normal=False):
        # Each term has one indexed row pair. The first product chooses
        # base + 2*axis (see scene.palette_key), then RF1 * U3 adds one
        # between the low and high scratch reads. The previous dot product
        # drains while the next address enters the MAC.
        terms = list(terms)
        if not normal and not paired:
            self.op(None, "u3")
        pending = None
        for i, (_, base, vec, out, blend) in enumerate(terms):
            # Preload the following address factor, or cos(yaw) for finish().
            nxt = f"u{3 + 2 * terms[i + 1][0]}" if i + 1 < len(terms) else "u11"
            if paired and i == 0:
                # Drain weighted Z and W for bone B during address setup.
                self.op(None, "u3", mac=base, acc=CLEAR, write="A5")
                self.op(mac=1, acc=CLEAR, write="A13")
            else:
                self.op(None, "u3", mac=base, acc=ADD if pending else 0)
                self.op(mac=1, acc=CLEAR, write=pending)
            self.op(INDEXED, INDEXED, acc=ADD)
            self.op(swap=1, mac=vec[0])
            self.op(INDEXED, INDEXED, mac=vec[1], acc=CLEAR)
            if normal:
                # Directions have no translation term.
                self.op(None, nxt, swap=1, mac=vec[2], acc=ADD)
            else:
                self.op(swap=1, mac=vec[2], acc=ADD)
                self.op(None, "u1" if blend else nxt, mac=vec[3], acc=ADD)
                if blend:
                    self.op(None, nxt, mac=out, acc=ADD)
            pending = f"A{out}"
        self.op(acc=ADD)
        self.op(write=pending, flow=1 if jump is not None else 0, absolute=jump)

    def finish(self, x, y, attribute):
        # LAST bypasses LOOP on the last vertex. The two paths share the
        # pending attribute without issuing any read outside the payload.
        # Y is already camera-relative. Rotate around the character origin
        # after blending, then add camera distance. U11,13,15,17,19 are
        # cos, -sin, sin, distance and the horizontal offset. RF3 is dead after skinning.
        self.op(None, "u13", mac=x)
        self.op(None, "u19", mac=2, acc=CLEAR)
        self.op(None, "u15", mac=1, acc=ADD)
        self.op(None, "u11", mac=x, acc=ADD)
        self.op(None, "u17", mac=2, acc=CLEAR, write="A3")
        self.op(mac=1, acc=ADD)
        self.op(acc=ADD)
        # Fetch the normal and its dominant joint as XYZ drains. RF3
        # is not overwritten until the X pack has sampled the old value.
        self.op(V, write="A2")
        self.op(None, V, unpack=2, pack=3)
        self.op(pack=y, emit=POS, write="U3")
        self.op(pack=2, emit=POS, write="U4")
        self.op(emit=POS, write="U5", swap=1, unpack=RAW)
        self.op(None, "u3", write="U7")
        self.rows(
            ((axis, 7, (3, 4, 5), out, False) for axis, out in enumerate((8, 9, 10))),
            normal=True,
        )
        self.op(None, "u13", mac=8)
        self.op(None, "u15", mac=10, acc=CLEAR)
        self.op(None, "u11", mac=8, acc=ADD)
        self.op(mac=10, acc=CLEAR, write="A3")
        self.op(acc=ADD)
        self.op(write="A5", pack=3, normal_pack=0)
        self.op(pack=9, normal_pack=1)
        self.op(pack=5, normal_pack=2)
        # Odd entry (336) returns to the two-weight loop. Even (256)
        # returns to four weights. LAST sees the same pending UV either way.
        self.op(pack=attribute, emit=ATTR, flow=LAST, target=len(self.code) + 4)
        self.op(flow=5, target=len(self.code) + 2)
        self.op(emit=POS, flow=LOOP, target=5)
        self.op(emit=POS, flow=LOOP, absolute=Program.pc(5))
        self.op(emit=POS, flow=STOP)

    def payload(self):
        return struct.pack(f"<{len(self.code)}Q", *self.code)


def two(tail):
    """Two full 3x4 matrices, two weights. No pretransformed positions."""
    p = Program()
    # RF3..8 receive XYZ, UV and two palette keys. Start the weights
    # before the key writes complete. The last two products drain in rows().
    for i in range(7):
        port = i % 2
        p.op(
            None if port else V,
            V if port else None,
            swap=int(not port and i > 0),
            unpack=RAW if i else 0,
            write=f"U{i + 1}" if i >= 2 else None,
        )
    # Hold weights on L/R for four issues each. A uses RF9..12, B uses
    # RF3..5,13. The last issue also preloads the first address factor.
    writes = ("U8", None, "A9", "A10", "A11", "A12", "A3", "A4")
    for i, write in enumerate(writes):
        p.op(
            None,
            V if i == 0 else ("u3" if i == 7 else None),
            swap=int(i < 4),
            mac=(3, 4, 5, 1)[i % 4],
            acc=CLEAR if i else 0,
            write=write,
        )
    terms = (
        (axis, base, vec, out, base == 8)
        for axis, out in enumerate((14, 15, 2))
        for base, vec in [(7, (9, 10, 11, 12)), (8, (3, 4, 5, 13))]
    )
    p.rows(terms, paired=True, jump=tail)
    assert len(p.code) <= 80
    return p.payload()


class Four(Program):
    @staticmethod
    def pc(index):
        return index + 256 if index < 64 else (index - 64 if index < 192 else index - 192 + 416)

    def op(self, *args, **kw):
        # LOOP already transfers to its own target at the page boundary.
        if len(self.code) in (63, 191) and kw.get("flow") != LOOP:
            assert "flow" not in kw
            kw.update(flow=1, target=len(self.code) + 1)
        super().op(*args, **kw)


def programs():
    p = Four()
    p.stream(3, 4)
    # Keep XYZ and the attribute, stream one (row, weight) pair at a time.
    # RF7 is the base, RF8..11 are weighted XYZW, RF14,15,2 accumulate XYZ.
    for j in range(4):
        p.op(V)
        p.op(None, V, unpack=RAW)
        for i in range(6):
            p.op(
                write="U7" if i == 0 else (f"A{6 + i}" if i >= 2 else None),
                mac=[3, 4, 5, 1][i] if i < 4 else None,
                acc=CLEAR if 1 <= i <= 4 else 0,
            )
        p.rows((axis, 7, (8, 9, 10, 11), out, j != 0) for axis, out in enumerate((14, 15, 2)))
    tail = p.pc(len(p.code))
    p.finish(14, 15, 6)
    four = p.payload()
    assert len(p.code) <= 224, len(p.code)
    return [(256, four[:512]), (0, four[512:1536]), (336, two(tail)), (416, four[1536:])]
