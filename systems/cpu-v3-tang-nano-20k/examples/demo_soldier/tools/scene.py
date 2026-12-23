"""Serialize just the memory touched by one standalone command submission."""

from math import cos, pi, sin
from struct import pack


W, H = 400, 240
ONE = 65536
SHADOW = 0x101200
TABLE = 336  # Entire range 336..463 is application-owned here.


# The indexed read takes bits 24:16 of the accumulator. Multiplying
# (row + 1/256) by (1 + 512*axis) leaves row + 2*axis in those bits.
# The high multiple of 512 is discarded, as is the fractional 1/256.
ROW_FACTORS = (1, 513, 1025)


def palette_key(row):
    assert TABLE <= row <= TABLE + 20 * 6 and (row - TABLE) % 6 == 0
    return row * ONE + ONE // 256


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
        self.pose_commands = set()
        for pc, code in program:
            self.upload(pc, code, program=True)
        # Target and Global64 at scratch rows 264 and 272.
        words = [0] * 16
        words[0] = 2048 | (2560 << 14)
        words[8] = 100 << 16
        # View-space key from upper left, facing the actor. Q2.14 direction,
        # followed by Q8 ambient and diffuse response in the native Global64.
        words[8] |= ((-8192 & 65535) << 32) | ((-8192 & 65535) << 48)
        words[9] = (-11585 & 65535) | 8192 << 16 | 4915 << 32 | 10486 << 48
        words[10] = 137 | 185 << 16 | 2 << 32
        self.upload(264, pack("<16Q", *words))
        assert texture.size == (512, 512)
        self.mem[0x200000:0x280000] = tiled(texture)
        # RGB565, 512 square, bilinear. Enable depth testing and texturing.
        tex = 0x4000 | 9 << 16 | 1 << 21 | 1 << 25
        self.upload(280, pack("<3I", tex, 0, 9 | 16))
        # U3 doubles as the single-row step for the high half of each dot.
        uniform = [0] * 32
        uniform[1:3] = [ONE, 4 * ONE]
        uniform[3:8:2] = ROW_FACTORS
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

    def table(self, pairs, *, dynamic=True):
        self.rows = list(pairs)
        assert len(self.rows) <= 21 * 6
        first = len(self.cb)
        self.upload(
            TABLE, b"".join(pack("<II", a & 0xFFFFFFFF, b & 0xFFFFFFFF) for a, b in self.rows)
        )

        if dynamic:
            self.pose_commands.update(range(first, len(self.cb)))

    def reference(self, vertex):
        xyz = [0, 0, 0]
        packed, joint = vertex[-2:]
        vertex = vertex[:-2]
        if len(vertex) == 8:
            vertex = (*vertex[:4], vertex[4], vertex[6], vertex[5], vertex[7])
        for base, weight in zip(vertex[4::2], vertex[5::2]):
            vector = [t * weight >> 16 for t in (*vertex[:3], ONE)]
            rows = self.rows[base - TABLE : base - TABLE + 6]
            for i in range(3):
                xyz[i] += sum(q * r for q, r in zip(vector, rows[2 * i] + rows[2 * i + 1])) >> 16
        x, y, z = xyz
        c, s, d, tx = self.camera
        xyz = [tx + ((c * x - s * z) >> 16), y, (s * x + c * z + d * ONE) >> 16]
        local = [(((packed >> shift) + 512) % 1024 - 512) * 128 for shift in (0, 10, 20)]
        rows = self.rows[joint - TABLE : joint - TABLE + 6]
        nx, ny, nz = [sum(a*b for a,b in zip(local, rows[k] + rows[k+1])) >> 16 for k in (0, 2, 4)]
        rotated = [(c * nx - s * nz) >> 16, ny, (s * nx + c * nz) >> 16]
        normal = sum((round((v & ~3) / 64) & 4095) << (12*i) for i, v in enumerate(rotated))
        return *xyz, normal, vertex[3]

    def draw(self, vertices, triangles):
        for vertex in vertices:
            x, y, z, normal, uv = self.reference(vertex)
            # Preserve all 36 bits of the normal for the vertex stream check.
            self.expected += pack("<5Q", x & 0xFFFFFFFF, y & 0xFFFFFFFF, z & 0xFFFFFFFF, normal, uv & 0xFFFFFFFF)
        triangles = list(triangles)
        nv, nt = len(vertices), len(triangles)
        assert 0 < nv <= 64 and 0 < nt <= 96
        # Keep raw row numbers for the independent reference. Convert
        # palette keys only when serializing the two vertex formats.
        body = bytearray()
        for vertex in vertices:
            words = list(vertex)
            keys = (4, 5, 9) if len(words) == 10 else (4, 6, 8, 10, 13)
            for i in keys:
                words[i] = palette_key(words[i])
            body.extend(pack(f"<{len(words)}I", *(v & 0xFFFFFFFF for v in words)))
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
        self.pending = (0x30000180 if len(vertices[0]) == 14 else 0x300001A8) | slot
        self.draws += 1

    def shadow(self):
        # A ground octagon through the same two-weight program. Depth test
        # against all previous draws, blend the soft footprint without Z writes.
        self.cb.extend([0x40000003, 0x70000000])
        tex = SHADOW // 128 | 5 << 16 | 1 << 21 | 1 << 24 | 1 << 25
        self.upload(280, pack("<3I", tex, 0, 1 | 32 | 16))
        self.cb.extend([0x40000003, 0x50000044, 0x60000046, 0x90000000])
        self.table([(ONE, 0), (0, 0), (0, ONE), (0, 0), (0, 0), (ONE, 0)], dynamic=False)
        verts = []
        # 11/16 m across, 8 mm below the stance. Trim transparent corners
        # and triangulate from the rim, avoiding an extra centre vertex.
        radius = 11 * ONE // 32
        ground = round(0.928 * ONE)
        for i in range(8):
            x, z = cos(i * pi / 4), sin(i * pi / 4)
            # The 32-square texture spans texel centres 0.5 through 31.5.
            uv = round(32768 + 31744 * x) | (round(32768 + 31744 * z) << 16)
            verts.append((round(x * radius), ground, round(z * radius), uv, TABLE, TABLE, ONE, 0, 0, TABLE))
        self.draw(verts, [(0, i + 1, i) for i in range(1, 7)])
        self.finish_group()

    def finish_group(self):
        if self.pending is not None:
            self.cb.append(self.pending)
            self.pending = None
