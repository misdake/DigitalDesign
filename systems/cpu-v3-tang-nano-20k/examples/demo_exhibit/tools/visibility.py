"""Offline visibility for the two fixed camera tracks. Preserve V96 values and triangle order."""
import hashlib
import json
from pathlib import Path
import struct
import zlib

from gpu_mesh_layout import native_record
from native_asset_source import Sources


def subset(raw, offset, bits):
    header, mode, x, y, z, shift = struct.unpack_from('<Q Q 4I', raw, offset)
    table = offset + 128 + ((header >> 24) & 127) * 8
    count = (header >> 8) & 127
    assert bits >> count == 0 and mode in (0, 16)
    vertices, faces, index = [], [], {}
    for t in range(count):
        if bits & (1 << t):
            word = struct.unpack_from('<Q', raw, table + 8 * (t // 3))[0] >> (18 * (t % 3))
            face = []
            for j in range(3):
                old = (word >> (6 * j)) & 63
                if old not in index:
                    index[old] = len(vertices)
                    vertices.append(struct.unpack_from('<3I', raw, offset + 128 + 12 * old))
                face.append(index[old])
            faces.append(face)
    return native_record(dict(vertices=vertices, triangles=faces, config=[x,y,z,shift],
                              cull_negative=bool(header >> 31), color_mode=mode >> 4))


def compact(records):
    """Join adjacent meshlets only if exact coordinates fit a common native grid."""
    def unpack(record):
        header, mode, x,y,z,shift = struct.unpack_from('<QQiiiI',record)
        assert shift < 32 and mode in (0,16)
        vertices = []
        for i in range(header & 127):
            p,n,uv=struct.unpack_from('<3I', record,128+12*i)
            point=tuple(o+(((p>>(10*k)) & 1023)<<shift) for k,o in enumerate((x,y,z)))
            vertices.append((*point,n,uv))
        faces=[]
        for i in range((header>>8)&127):
            word=struct.unpack_from('<Q', record,128+8*(((header>>24)&127)+i//3))[0]>>(18*(i%3))
            faces.append(tuple(vertices[(word>>(6*j))&63] for j in range(3)))
        return mode>>4,header>>31,faces

    def pack(triangles, rgb, cull):
        index=dict.fromkeys(v for face in triangles for v in face)
        if len(index)>64 or len(triangles)>96:
            return None
        origins=[min(p[k] for p in index) for k in range(3)]
        extents=[max(p[k] for p in index)-origins[k] for k in range(3)]
        shift=max(0,max(extents).bit_length()-10)
        vertices=[]
        for i,v in enumerate(index):
            relative=[v[k]-origins[k] for k in range(3)]
            if any(x & ((1<<shift)-1) for x in relative):
                return None
            vertices.append((sum((x>>shift)<<(10*k) for k,x in enumerate(relative)),v[3],v[4]))
            index[v]=i
        return native_record(dict(vertices=vertices, triangles=[[index[v] for v in face] for face in triangles],
                                  config=[*origins,shift],color_mode=rgb,cull_negative=cull))
    pending=[]
    packet=None
    for rec in records:
        rgb,cull,faces=unpack(rec)
        joined=pack(pending+faces,rgb,cull) if pending else None
        if joined is None:
            if packet is not None:
                yield packet
            pending=faces
            packet=rec
        else:
            pending+=faces
            packet=joined
    if packet is not None:
        yield packet


def directory(raw, offsets, masks):
    # Multiple time windows can share either a full range or single meshlets.
    spans, ranges, entries = [], {}, []
    for row in masks:
        assert len(row) == len(offsets)
        key = tuple(row)
        if key not in ranges:
            first = len(entries)
            entries.extend(compact(subset(raw, addr, bits) for addr, bits in zip(offsets, row) if bits))
            size = len(entries) - first
            assert first < 1024 and size < 64
            ranges[key] = first | (size << 10)
        spans.append(ranges[key])
    return (*record_table(entries), spans)


def record_table(entries):
    payload = bytearray((4 * len(entries) + 127) // 128 * 128)
    pointers, cache = [], {}
    for i, record in enumerate(entries):
        if record not in cache:
            cache[record] = len(payload)
            payload.extend(record)
        pointers.append((i * 4, cache[record]))
        struct.pack_into('<HH', payload, i * 4, 0, len(record) // 128 - 1)
    return payload, len(entries), pointers


class ExhibitSources(Sources):
    groups = ('DOME','TABLE','FACE','CASE','PROBE','SCANNER','GEAR','WHEEL','JUPITERHI','SATURNHI','SUNHI','URANUSHI','NEPTUNEHI','ARM1','ARM2','ARM3','ARM4','ARM5','ARM6','ARM7','ARM8','SUNLO','MERCURYLO','VENUSLO','EARTHLO','MARSLO','JUPITERLO','SATURNLO','URANUSLO','NEPTUNELO','MOONLO')

    def __init__(self, output):
        super().__init__(output)
        self.sources.add(Path(__file__))
        table = Path(__file__).with_name('visibility.z')
        self.visibility = None
        self.original = {}
        self.spans = {}
        if table.exists():
            self.sources.add(table)
            self.visibility = json.loads(zlib.decompress(table.read_bytes()))

    def texture(self, symbol, payload, size, pixel_format='Rgb565', mipmaps=False):
        # Keep the original UVs and the exact bytes of every coarser mip.
        # A full reference build without the lookup table retains 1024 too.
        if self.visibility and symbol == "TERRAINS":
            assert size == 1024 and mipmaps
            self.original["terrains.bin"] = hashlib.sha256(payload).hexdigest()
            payload = payload[:-2*size*size]
            size //= 2
        super().texture(symbol, payload, size, pixel_format, mipmaps)

    def mesh(self, symbol, payload, directory_offset, meshlets, sector_pointers):
        if self.visibility and symbol in self.groups:
            self.original[symbol.lower() + '.bin'] = hashlib.sha256(payload).hexdigest()
            assert directory_offset == 0
            assert [k for k, v in sector_pointers] == list(range(0, meshlets * 4, 4))
            offsets = [v for k, v in sector_pointers]
            masks = self.visibility[symbol.lower()]
            payload, meshlets, sector_pointers, spans = directory(payload, offsets, masks)
            self.spans[symbol] = spans
        super().mesh(symbol, payload, directory_offset, meshlets, sector_pointers)

    def finish(self):
        # No high detail geometry for these bodies is ever selected by either
        # camera. Do not silently allow a later flight path to violate that.
        unused = (1 << 1) | (1 << 2) | (1 << 4) | (1 << 9)
        for row in struct.iter_unpack('<32H', (self.output / 'optics.bin').read_bytes()):
            if (row[22] | row[30]) & unused:
                raise ValueError('New close-up requires restoring high-detail sphere bindings')
        if not self.visibility:
            self.bytes('VISIBLE_SET', bytes(128))
            self.bytes('SMALL_SET', bytes(128))
            self.declarations.append('pub const USE_VISIBILITY:u16=0;\n')
            return
        digests = {r['file']: r['sha256'] for r in self.resources}
        digests.update(self.original)
        for name, digest in self.visibility['hashes'].items():
            if digests.get(name) != digest:
                raise ValueError(f'{name} changed: regenerate visibility or omit visibility.z')
        rows = self.visibility['objects']
        assert len(rows) == 3200
        secondary = [[] for _ in range(200)]
        assert self.visibility['groups'] == [name.lower() for name in self.groups]
        for i, name in enumerate(self.groups):
            spans = self.spans[name]
            ids = self.visibility['masks'][name.lower()]
            selected = rows if i < 13 else secondary
            assert len(ids) == len(selected)
            for j, row in enumerate(selected):
                idx = (j % 2) * (len(selected) // 2) + j // 2
                row.append(spans[ids[idx]])
        self.bytes('SMALL_SET', b''.join(struct.pack('<18H', *row) for row in secondary))
        self.bytes('VISIBLE_SET', b''.join(struct.pack('<15H', *row) for row in rows))
        self.declarations.append('pub const USE_VISIBILITY:u16=1;\n')
