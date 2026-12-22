"""Link the authored break meshes to the rendering archive's native materials."""
import json
import math
from pathlib import Path
import struct

from mesh_partition import partition
from mesh_source import PositionEncoding, Vertex, encode_mesh


def signed(word):
    return word if word < 32768 else word - 65536


def read_model(words, at, tables, textures, private=True):
    vertices, faces = words[at + 8:at + 10]
    table = tables[words[at + 3]]
    raw = words[at + 10:at + 10 + vertices * 3]
    points = [tuple(map(signed, raw[i:i + 3])) for i in range(0, len(raw), 3)]
    at += 10 + vertices * 3
    indices = words[at:at + faces * 3]
    flags = words[at + faces * 3:at + faces * 4]
    properties = words[at + faces * 4:at + faces * 23]
    return points, faces, encode_faces(points, indices, flags, properties, table, textures, private)


def read_models(output, textures):
    catalog = json.loads((output / 'player-catalog-reference/mesh-catalog.json').read_bytes())
    payload = (output / 'player-mesh-catalog.bin').read_bytes()
    words = struct.unpack(f'<{len(payload) // 2}H', payload)
    if words[:2] != (0x4d52, 1):
        raise ValueError('unsupported auxiliary mesh catalog')
    objects = []
    shapes = {}
    for file in ('parent-bindings.json', 'pickup-bindings.json'):
        for row in json.loads((output / file).read_bytes()):
            name = row['name'].lower()
            if not name:
                continue
            source = catalog['auxiliary_sources'][name]
            if name not in shapes:
                start = words[7] + source * 8
                _, _, _, _, low, high, *_ = words[start:start + 8]
                at = low | high << 16
                points, faces, records = read_model(words, at, catalog['material_tables'], textures)
                shapes[name] = (len(points) * 3, faces, records)
            objects.append((row['object'], row.get('visibility') or 200, shapes[name]))
    return objects


def shatter_catalog(output):
    return json.loads((output / 'player-catalog-reference/mesh-catalog.json').read_bytes())


def shatter_objects(output):
    return [row[0] for row in shatter_catalog(output)['shatter']['objects']]


def read_shatter(output, textures):
    catalog = shatter_catalog(output)
    shatter = catalog['shatter']
    models = []
    for words in shatter['models']:
        points, _, records = read_model(words, 0, catalog['material_tables'], textures, private=False)
        radius = math.ceil(max(2 * words[2], *(math.hypot(*p) for p in points)) / 4)
        models.append((radius, words[1] or 150, records))
    return shatter['objects'], models


def encode_faces(points, indices, flags, properties, materials, textures, private=True):
    batches = {}
    for face, flag in enumerate(flags):
        if flag & 64:
            continue
        raw = properties[face * 19:(face + 1) * 19]
        normal = tuple(map(signed, raw[2:5]))
        material = raw[10] | raw[11] << 16
        texture = textures[materials[material][0].lower()] if material != 0xffffffff else None
        texture, phase = (0, 0) if texture is None else (texture[0] + 1, texture[1])
        color = raw[5]
        if texture and color == 0x7bde:
            r, g, b = (255, 255, 255)
        else:
            r, g, b = (((color >> shift & 31) * (16 if texture else 8)) & 255
                       for shift in (1, 6, 11))
        ids = list(indices[face * 3:face * 3 + 3])
        a, bpos, c = (points[i] for i in ids)
        u = [y - x for x, y in zip(a, bpos)]
        v = [y - x for x, y in zip(a, c)]
        cross = [u[i - 2] * v[i - 1] - u[i - 1] * v[i - 2] for i in range(3)]
        if not any(cross):
            continue
        order = (0, 2, 1) if sum(x * y for x, y in zip(cross, normal)) < 0 else (0, 1, 2)
        key = (texture, r | g << 8, b | 255 << 8, phase)
        source, triangles = batches.setdefault(key, ([], []))
        first = len(source)
        for corner in order:
            source.append((ids[corner], face, raw[7 + corner]))
        triangles.append((first, first + 1, first + 2))
        # Private auxiliary fragments expose both sides of a split face.
        if private or flag & 1:
            triangles.append((first, first + 2, first + 1))

    records = []
    for key, (source, triangles) in batches.items():
        vertices = [tuple(axis / 1024 for axis in points[index]) for index, _, _ in source]
        span = max(max(axis) - min(axis) for axis in zip(*vertices))
        shift = 6
        while span * 65536 > 1023 * (1 << shift):
            shift += 1
        step = (1 << shift) / 65536
        snapped = [tuple(round(axis / step) * step for axis in p) for p in vertices]
        parts = ([(range(len(source)), triangles)] if len(source) <= 64
                 else partition(snapped, triangles))
        for part, faces in parts:
            positions = [snapped[i] for i in part]
            origin = tuple(min(axis) for axis in zip(*positions))
            data = []
            remap = []
            for index, position in zip(part, positions, strict=True):
                vertex, face, uv = source[index]
                data.append(Vertex(position, uv=(((uv & 255) + .5) / 256, ((uv >> 8) + .5) / 256))
                            if key[0] else Vertex(position, color=(255, 255, 255)))
                remap.extend((vertex * 3, face))
            packed, count, offsets = encode_mesh(data, faces, PositionEncoding(origin, shift))
            if count != 1:
                raise ValueError('fracture partition exceeds a native meshlet')
            records.append((key, packed[offsets[0][1]:], remap))
    return records


def append_packet(mesh, relocations, packet):
    at = len(relocations) * 4
    struct.pack_into('<HH', mesh, at, 0, len(packet) // 128 - 1)
    relocations.append((at, len(mesh)))
    mesh.extend(packet)


def append_shatter(selected, sources, compact_textures, models, draws, mesh, relocations):
    first_model = len(models) // 10
    for radius, distance, records in sources:
        mask = 0
        first = len(draws)
        for (texture, rg, ba, phase), packet, _ in records:
            mask |= 1 << phase
            draws.append((len(relocations), 1, compact_textures[texture], rg, ba, phase, 0, 0))
            append_packet(mesh, relocations, packet)
        models.extend(struct.pack('<5H', first, len(records), mask, radius, distance * 32))
    table = []
    pieces = []
    for obj, *indices in selected:
        table.extend((obj, len(pieces), len(indices)))
        pieces.extend(first_model + index for index in indices)
    return (f'pub const LIVE_SHATTER_OBJECTS:u16={len(selected)};\n'
            + word_table('LIVE_SHATTER_TABLE', table)
            + word_table('LIVE_SHATTER_MODELS', pieces))


def word_table(name, words):
    words = words or [0]
    return f'pub static {name}:Buf<u16,{len(words)}>=Buf::new([{",".join(map(str, words))}]);\n'


def append(assets, objects, compact_textures, models, draws, mesh, relocations):
    directory = [0] * (240 * 2)
    metadata = []
    max_meta = max_payload = 0
    for obj, distance, (vertices, faces, records) in objects:
        if not (0 <= obj < len(directory) // 2) or directory[obj * 2 + 1]:
            raise ValueError(f'invalid or repeated fracture object {obj}')
        if not records:
            raise ValueError(f'fracture object {obj} has no renderable catalog geometry')
        first = len(metadata)
        model = len(models) // 10
        draw_start = len(draws)
        mask = 0
        metadata.extend((model, vertices, faces, len(records)))
        for (texture, rg, ba, phase), packet, remap in records:
            mask |= 1 << phase
            draws.append((len(relocations), 1, compact_textures[texture], rg, ba, phase, 0, 0))
            # Split position offsets from owners. Until the first retirement
            # the uploader consumes the offsets verbatim, with no compaction.
            metadata.extend((len(mesh) // 128, len(remap) // 2, *remap[::2], *remap[1::2]))
            append_packet(mesh, relocations, packet)
        models.extend(struct.pack('<5H', draw_start, len(records), mask, 5 * 256, distance * 32))
        count = len(metadata) - first
        directory[obj * 2:obj * 2 + 2] = (first + len(directory), count)
        max_meta = max(max_meta, count)
        max_payload = max(max_payload, vertices + faces)
    code = (f'pub const LIVE_FRAGMENT_LAYOUT_WORDS:u16={max_meta};\n'
            f'pub const LIVE_FRAGMENT_PAYLOAD_WORDS:u16={max_payload};\n')
    if objects:
        assets.sources.add(Path(__file__))
        data = directory + metadata
        assets.bytes('LIVE_FRAGMENT_LAYOUT', struct.pack(f'<{len(data)}H', *data))
    else:
        code += 'pub const LIVE_FRAGMENT_LAYOUT:AssetBytes=MAP_GROUP_DATA;\n'
    return code, max_meta + max_payload
