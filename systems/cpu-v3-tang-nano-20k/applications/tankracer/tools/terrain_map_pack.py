"""Place complete collision cells at sector boundaries inside resident pages."""
import json
import struct


CONTACT_NEIGHBORS = 0x4841
PRECOMPUTED_PLANES = 0x504c


def primary_directory(data, cell):
    """Append ordered primary-node spans for an 8x8 subdivision of a cell."""
    words = list(struct.unpack(f'<{len(data) // 2}H', data))
    count, directory = words[9:11]
    if not count:
        return data
    shifts = (words[8] & 255, words[8] >> 8)
    if min(shifts) < 3 or max(shifts) > 27:
        return data
    ox, oz = struct.unpack_from('<2i', data, 8)
    if min(ox, oz) < -(1 << 28) or max(ox + (8 << shifts[0]), oz + (8 << shifts[1])) > 1 << 28:
        return data
    ox += (cell & 7) << shifts[0]
    oz += (cell >> 3) << shifts[1]
    wx, wz = 1 << (shifts[0] - 3), 1 << (shifts[1] - 3)
    max_x, max_z = ox + 8 * wx - 1, oz + 8 * wz - 1
    # Original queries scale a signed i32 by eight. Keep the compact index
    # on ordinary coordinates where both grid and node deltas cannot wrap.
    boxes = []
    for node in words[directory:directory + count]:
        mesh = words[node]
        x, _, z = struct.unpack_from('<3i', data, mesh * 2)
        dx, dz = struct.unpack_from('<2h', data, (node + 5) * 2)
        if max(abs(ox - x), abs(max_x - x), abs(oz - z), abs(max_z - z)) >= 1 << 31:
            return data
        if dx >= 0 and dz >= 0:
            boxes.append((node, x - dx, x + dx, z - dz, z + dz))
    table = len(words)
    words.extend([0] * 64)
    spans = {}
    for iz in range(8):
        for ix in range(8):
            x, z = ox + ix * wx, oz + iz * wz
            span = tuple(node for node, x0, x1, z0, z1 in boxes
                         if x0 <= x + wx - 1 and x1 >= x and z0 <= z + wz - 1 and z1 >= z)
            if span not in spans:
                spans[span] = len(words)
                words.extend((len(span), *span))
            words[table + ix + iz * 8] = spans[span]
    if len(words) > 16384:
        return data
    words[3] = len(words)
    words[13] = table
    return struct.pack(f'<{len(words)}H', *words)


def contact_geometry(data, cell):
    """Prove the ordered height/material query cannot fail in this root cell."""
    words = struct.unpack(f'<{len(data) // 2}H', data)
    origin_x, origin_z = struct.unpack_from('<2i', data, 8)
    shift_x, shift_z = words[8] & 255, words[8] >> 8
    if max(shift_x, shift_z) > 27:
        return None
    if min(origin_x, origin_z) < -(1 << 28):
        return None
    if max(origin_x + (8 << shift_x), origin_z + (8 << shift_z)) > 1 << 28:
        return None
    cell_x = origin_x + ((cell & 7) << shift_x)
    cell_z = origin_z + ((cell >> 3) << shift_z)
    max_x = cell_x + (1 << shift_x) - 1
    max_z = cell_z + (1 << shift_z) - 1
    count, table = words[9:11]
    if count > len(words) - table:
        return None
    try:
        for node in words[table:table + count]:
            mesh = words[node]
            x, _, z = struct.unpack_from('<3i', data, mesh * 2)
            dx, dz = struct.unpack_from('<2h', data, (node + 5) * 2)
            first_x, last_x = cell_x - x, max_x - x
            first_z, last_z = cell_z - z, max_z - z
            # Check before clipping, including the signed ABS overflow case.
            if max(abs(first_x), abs(last_x), abs(first_z), abs(last_z)) >= 1 << 31:
                return None
            first_x, last_x = max(first_x, -dx), min(last_x, dx)
            first_z, last_z = max(first_z, -dz), min(last_z, dz)
            if first_x > last_x or first_z > last_z:
                continue
            sx = 13 - (words[node + 4] & 255)
            sz = 13 - (words[node + 4] >> 8)
            if sx < 0 or sz < 0 or words[node + 7] >= 10:
                return None
            first_bucket = (first_x >> sx) - 8 * (last_z >> sz) + 28
            last_bucket = (last_x >> sx) - 8 * (first_z >> sz) + 28
            if first_bucket < 0 or last_bucket >= 64:
                return None
            for bucket in range(first_bucket, last_bucket + 1):
                offset = words[words[node + 1] + bucket]
                while offset < words[node + 3]:
                    packed = words[words[node + 2] + offset // 2]
                    face = (packed >> (8 * (offset & 1))) & 255
                    if face == 255:
                        break
                    normal_y = words[words[mesh + 11] + face * 6 + 1]
                    # Zero is invalid; -1 can overflow on an INT_MIN numerator.
                    if normal_y in (0, 65535):
                        return None
                    offset += 1
    except (IndexError, struct.error):
        return None
    return origin_x, origin_z, shift_x, shift_z


def sides(vertices):
    return zip(vertices, vertices[1:] + vertices[:1])


def oriented_area(a, b, p):
    return (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])


def overlaps(a, b):
    return a[0] <= b[2] and a[2] >= b[0] and a[1] <= b[3] and a[3] >= b[1]


def xy_box(points):
    xs, zs = zip(*points)
    return min(xs), min(zs), max(xs), max(zs)


def separate_interior(face, peer):
    # A strict interior cannot meet a peer on or beyond one of these edges.
    for a, b in sides(face):
        if max(oriented_area(a, b, p) for p in peer) <= 0:
            return True
    for a, b in sides(peer):
        distances = [oriented_area(a, b, p) for p in face]
        if max(distances) <= 0 and min(distances) < 0:
            return True
    return False


def covers_face(index, vertices, bins, sx, sz, dx, dz):
    x, z, end_x, end_z = xy_box(vertices)
    if x < -dx or end_x > dx or z < -dz or end_z > dz:
        return False
    for bz in range(z >> sz, (end_z >> sz) + 1):
        for bx in range(x >> sx, (end_x >> sx) + 1):
            bucket = bx - 8 * bz + 28
            if 0 <= bucket < 64 and index in bins[bucket]:
                continue
            xl, xh = bx << sx, ((bx + 1) << sx) - 1
            zl, zh = bz << sz, ((bz + 1) << sz) - 1
            corners = ((xl, zl), (xl, zh), (xh, zl), (xh, zh))
            if all(max(oriented_area(a, b, p) for p in corners) > 0
                   for a, b in sides(vertices)):
                return False
    return True


def contact_neighbors(faces, certified):
    # Both strict interiors were proved against the original candidate order.
    # A reverse edge identifies the single opposite-side candidate to test.
    by_edge = {}
    selected = {index: v[0] for index, v in faces.items()
                if index < 255 and certified[index // 16] & (1 << (index & 15))}
    for index, vertices in selected.items():
        for edge in sides(vertices):
            by_edge[edge] = index if edge not in by_edge else 255
    neighbors = bytearray([255] * ((max(selected, default=-1) + 1) * 3))
    for index, vertices in selected.items():
        for i, (a, b) in enumerate(sides(vertices)):
            neighbors[index * 3 + i] = by_edge.get((b, a), 255)
    if all(row == 255 for row in neighbors):
        return ()
    if len(neighbors) & 1:
        neighbors.append(255)
    return struct.unpack(f'<{len(neighbors) // 2}H', neighbors)


def contact_hints(data):
    """Mark faces whose strict interior always wins the original ordered query."""
    words = list(struct.unpack(f'<{len(data) // 2}H', data))
    count, table = words[9:11]
    earlier = []
    neighbor_tables = []
    accepts_neighbors = words[14] == 0
    try:
        for node in words[table:table + count]:
            mesh = words[node]
            x, _, z = struct.unpack_from('<3i', data, mesh * 2)
            dx, dz = struct.unpack_from('<2h', data, (node + 5) * 2)
            sx, sz = 13 - (words[node + 4] & 255), 13 - (words[node + 4] >> 8)
            if dx < 0 or dz < 0:
                continue
            if sx < 0 or sz < 0:
                return data
            bins = []
            faces = {}
            for bucket in range(64):
                members = set()
                cursor = words[words[node + 1] + bucket]
                while cursor < words[node + 3]:
                    packed = words[words[node + 2] + cursor // 2]
                    index = (packed >> (8 * (cursor & 1))) & 255
                    if index == 255:
                        break
                    if index >= words[mesh + 12]:
                        return data
                    members.add(index)
                    if index not in faces:
                        face = words[mesh + 11] + index * 6
                        indices = words[face + 3] & 255, words[face + 3] >> 8, words[face + 4]
                        vertices = []
                        for vertex in indices:
                            row = words[mesh + 9] + vertex * 3
                            vx, _, vz = struct.unpack_from('<3h', data, row * 2)
                            vertices.append((vx, vz))
                        nowrap = all(
                            (dx + abs(ax)) * abs(bz - az) < 1 << 31
                            and (dz + abs(az)) * abs(bx - ax) < 1 << 31
                            for (ax, az), (bx, bz) in sides(vertices)
                        )
                        solid = oriented_area(*vertices) > 0
                        world = [(x + vx, z + vz) for vx, vz in vertices]
                        bounds = xy_box(world) if nowrap and solid else (x - dx, z - dz, x + dx, z + dz)
                        faces[index] = (vertices, world, bounds, nowrap, solid)
                    cursor += 1
                bins.append(members)
            certified = [0] * ((words[mesh + 12] + 15) // 16)
            peers = earlier + list(faces.values())
            for index, (vertices, world, bounds, nowrap, solid) in faces.items():
                if not nowrap or not solid:
                    continue
                if not covers_face(index, vertices, bins, sx, sz, dx, dz):
                    continue
                if any(
                    peer is not world and overlaps(bounds, peer_box)
                    and (not peer_nowrap or not separate_interior(world, peer))
                    for _, peer, peer_box, peer_nowrap, _ in peers
                ):
                    continue
                certified[index // 16] |= 1 << (index & 15)
            earlier.extend(faces.values())
            if any(certified):
                prefix = int(accepts_neighbors)
                if len(words) + prefix + len(certified) > 16384 or words[node + 15] != 0:
                    return data
                if accepts_neighbors:
                    neighbor_tables.append((len(words), contact_neighbors(faces, certified)))
                    words.append(0)
                words[node + 15] = len(words)
                words.extend(certified)
    except (IndexError, struct.error):
        return data
    for pointer, neighbors in neighbor_tables:
        if neighbors and len(words) + len(neighbors) <= 16384:
            words[14] = CONTACT_NEIGHBORS
            words[pointer] = len(words)
            words.extend(neighbors)
    words[3] = len(words)
    return struct.pack(f'<{len(words)}H', *words)


def plane_tables(data):
    # Attach exact planes while retaining the authored geometry.
    words = list(struct.unpack(f'<{len(data) // 2}H', data))
    count, table = words[9:11]
    if count == 0 or words[15] != 0:
        return data
    planes = {}
    for node in words[table:table + count]:
        mesh = words[node]
        faces = words[mesh + 12]
        if mesh not in planes:
            planes[mesh] = len(words)
            oy = struct.unpack_from('<i', data, (mesh + 2) * 2)[0]
            for i in range(faces):
                face = words[mesh + 11] + i * 6
                vertex = words[mesh + 9] + (words[face + 3] & 255) * 3
                nx, ny, nz = struct.unpack_from('<3h', data, face * 2)
                vx, vy, vz = struct.unpack_from('<3h', data, vertex * 2)
                height = (oy + (vx if ny == 0 else vy)) << 3
                intercept = (vx * nx + vz * nz) << 3
                words.extend((height & 65535, (height >> 16) & 65535,
                              intercept & 65535, (intercept >> 16) & 65535))
        old_bits = words[node + 15]
        bitmap_words = (faces + 15) // 16
        neighbor = words[old_bits - 1] if old_bits and words[14] == CONTACT_NEIGHBORS else 0
        words.extend((planes[mesh], neighbor))
        words[node + 15] = len(words)
        if old_bits:
            words.extend(words[old_bits:old_bits + bitmap_words])
        else:
            words.extend([0] * bitmap_words)
    if len(words) > 16384:
        return data
    words[3] = len(words)
    words[15] = PRECOMPUTED_PLANES
    return struct.pack(f'<{len(words)}H', *words)


def pack_map(raw, output):
    if len(raw) != 64 * 32768:
        raise ValueError('64 complete source cell pages required')
    cells = []
    contact_grid = set()
    for cell in range(64):
        source = raw[cell * 32768:(cell + 1) * 32768]
        magic, version, identity, words = struct.unpack_from('<4H', source)
        if magic != 0x5443 or version != 1 or identity != cell or not 16 <= words <= 16384:
            raise ValueError(f'invalid source cell {cell}')
        data = source[:words * 2]
        grid = contact_geometry(data, cell)
        contact_grid.add(grid)
        data = primary_directory(data, cell)
        indexed = len(data)
        if grid is not None:
            data = contact_hints(data)
        hinted = len(data)
        data = plane_tables(data)
        cells.append(dict(cell=cell, data=data, size=(len(data) + 127) // 128 * 128,
                          index_bytes=indexed - words * 2, hint_bytes=hinted - indexed,
                          plane_bytes=len(data) - hinted))
    pages = []
    directory = [65535] * 64
    rows = []
    for row in sorted(cells, key=lambda row: (-row['size'], row['cell'])):
        page = next((page for page in pages if page['used'] + row['size'] <= 32768), None)
        if page is None:
            page = dict(index=len(pages), used=0, data=bytearray(32768))
            pages.append(page)
        offset = page['used']
        sector = page['index'] * 256 + offset // 128
        if sector >= 32767:
            raise ValueError('collision sector directory overflow')
        directory[row['cell']] = 32768 | sector
        page['data'][offset:offset + len(row['data'])] = row['data']
        rows.append(dict(cell=row['cell'], page=page['index'], sector=sector,
                         word_offset=offset // 2, bytes=len(row['data']), reserved_bytes=row['size']))
        page['used'] += row['size']
    packed = b''.join(page['data'] for page in pages)
    for row in cells:
        offset = (directory[row['cell']] & 32767) * 128
        if packed[offset:offset + len(row['data'])] != row['data']:
            raise ValueError(f'collision data changed: {row["cell"]}')
    (output / 'cells.bin').write_bytes(packed)
    (output / 'directory.bin').write_bytes(struct.pack('<64H', *directory))
    report = dict(version=1, cells=sorted(rows, key=lambda row: row['cell']),
                  used_bytes=sum(len(row['data']) for row in cells),
                  packed_bytes=len(packed), page_count=len(pages), page_bytes=32768,
                  contact_geometry_proven=len(contact_grid) == 1 and None not in contact_grid,
                  contact_hint_bytes=sum(row["hint_bytes"] for row in cells),
                  plane_bytes=sum(row["plane_bytes"] for row in cells),
                  primary_index_bytes=sum(row['index_bytes'] for row in cells),
                  directory_bytes=128, alignment_bytes=128,
                  scope='All source cells retain their original local offsets and append ordered primary spans. '
                        'Each cell is contained in one resident page; runtime queries directly map it.')
    (output / 'terrain-map.json').write_text(json.dumps(report, indent=2) + '\n')
    return report
