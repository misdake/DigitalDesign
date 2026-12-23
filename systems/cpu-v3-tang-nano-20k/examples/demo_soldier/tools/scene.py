"""Serialize just the memory touched by one standalone command submission."""

from struct import pack


W, H = 400, 240
ONE = 65536
TABLE = 336  # Entire range 336..463 is application-owned here.


def tiled(image):
    w, h = image.size
    data = bytearray(w * h * 2)
    for n, (r, g, b) in enumerate(
        image.get_flattened_data() if hasattr(image, "get_flattened_data") else image.getdata()
    ):
        x, y = n % w, n // w
        at = ((x // 16) * (h // 16) + y // 16) * 256 + y % 16 * 16 + x % 16
        color = (r * 31 + 127) // 255 << 11 | (g * 63 + 127) // 255 << 5 | (b * 31 + 127) // 255
        data[at * 2 : at * 2 + 2] = pack("<H", color)
    return data


class Scene:
    def __init__(self, program, texture, camera):
        # Local addresses are relocated by assets.py when it instantiates the template.
        self.mem = bytearray(0x280000)
        self.expected = bytearray()
        self.camera = camera
        self.ptr = 0x10000
        self.pending = None
        self.cb = [0x40000003]
        self.draws = 0
        for pc, code in program:
            self.upload(pc, code, program=True)
        # Target and Global64 at scratch rows 264 and 272.
        words = [0] * 16
        words[0] = 2048 | (2560 << 14)
        words[8] = 100 << 16
        words[9] = 16384 | 8192 << 16 | 4915 << 32 | 10486 << 48
        words[10] = 256
        self.upload(264, pack("<16Q", *words))
        assert texture.size == (512, 512)
        self.mem[0x200000:0x280000] = tiled(texture)
        # RGB565, 512 square, bilinear. Enable depth testing and texturing.
        tex = 0x4000 | 9 << 16 | 1 << 21 | 1 << 25
        self.upload(280, pack("<3I", tex, 0, 9 | 32 | 16))
        # U0..2: zero, one and Z. U3: one row. U5/7/9: offsets of matrix
        # rows. U22: opaque white tint, read separately by the CP.
        uniform = [0] * 32
        uniform[1:4] = [ONE, 4 * ONE, 1]
        uniform[5:10:2] = [0, 2, 4]
        uniform[22] = 0xFFFFFFFF
        self.upload(320, pack("<32I", *uniform))
        self.cb += [0x40000003, 0x70000000, 0xA0000042, 0x50000044, 0x60000046, 0x90000000]

    def alloc(self, data):
        base = self.ptr
        self.mem[base : base + len(data)] = data
        self.ptr += (len(data) + 127) & ~127
        assert self.ptr <= 0x40000
        return base

    def upload(self, row, data, program=False):
        assert row % (16 if program else 4) == 0
        end = row + ((len(data) + 127) // 128) * 16
        if program:
            assert end <= 128 or (256 <= row and end <= 448)
        else:
            assert 264 <= row and end <= 464
        src = self.alloc(data)
        for dest in range(row, end, 16):
            self.cb.append(0x10000000 | (src // 32) << 10 | dest << 1 | (6 if program else 4))
            src += 128

    def table(self, pairs):
        self.rows = list(pairs)
        assert len(self.rows) <= 21 * 6
        self.upload(
            TABLE, b"".join(pack("<II", a & 0xFFFFFFFF, b & 0xFFFFFFFF) for a, b in self.rows)
        )

    def reference(self, vertex):
        xyz = [0, 0, 0]
        if len(vertex) == 8:
            vertex = (*vertex[:4], vertex[4], vertex[6], vertex[5], vertex[7])
        for base, weight in zip(vertex[4::2], vertex[5::2]):
            vector = [t * weight >> 16 for t in (*vertex[:3], ONE)]
            rows = self.rows[base - TABLE : base - TABLE + 6]
            for i in range(3):
                xyz[i] += sum(q * r for q, r in zip(vector, rows[2 * i] + rows[2 * i + 1])) >> 16
        x, y, z = xyz
        c, s, d = self.camera
        xyz = [(c * x - s * z) >> 16, y, (s * x + c * z + d * ONE) >> 16]
        return *xyz, 0, vertex[3]

    def draw(self, vertices, triangles):
        for vertex in vertices:
            self.expected += pack("<5I", *(n & 0xFFFFFFFF for n in self.reference(vertex)))
        triangles = list(triangles)
        nv, nt = len(vertices), len(triangles)
        assert 0 < nv <= 64 and 0 < nt <= 96
        body = bytearray().join(pack("<I", v & 0xFFFFFFFF) for vs in vertices for v in vs)
        assert len(body) % 8 == 0
        offset = len(body) // 8
        for i in range(0, nt, 3):
            indices = [idx for tri in triangles[i : i + 3] for idx in tri]
            assert all(0 <= idx < nv for idx in indices)
            body += pack("<Q", sum(idx << (j * 6) for j, idx in enumerate(indices)))
        assert len(body) <= 1024
        # Both Soldier materials are single-sided. Y-down projection maps
        # their front winding to positive area. Reject negative det in T32.
        head = pack("<4Q", nv | nt << 8 | 20 << 16 | offset << 24 | 1 << 31, 0, 0, 0)
        base = self.alloc(head.ljust(128, b"\0") + body)
        slot = self.draws & 1
        # Start the next transfer into the other slot before issuing DRAW.
        self.cb.append(0x20000000 | (base // 128) << 12 | ((len(body) - 1) // 128) << 1 | slot)
        self.finish_group()
        self.cb.append(0x40000001)
        self.pending = (0x30000180 if len(vertices[0]) == 12 else 0x300001A0) | slot
        self.draws += 1

    def finish_group(self):
        if self.pending is not None:
            self.cb.append(self.pending)
            self.pending = None
