"""Bake ordered race-progress winners for fixed waypoint regions."""

from collections import Counter
import struct
from typing import NamedTuple


CUTOFF = 153600
UNKNOWN = 255
EMPTY = 254
SHORT_FIRST = 128
SHORT_UNUSED = 127
HAS_SHORT = 16384
MIN_I32 = -(1 << 31)
MAX_I32 = (1 << 31) - 1
DISABLED = b'\x00\x00'


class Waypoint(NamedTuple):
    object: int
    x: int
    z: int
    forward_x: int
    forward_z: int
    side_x: int
    side_z: int
    hairpin: bool
    half_width: int


def words(payload):
    return struct.unpack(f'<{len(payload) // 2}H', payload)


def signed32(data, index):
    lo, hi = data[index:index + 2]
    return lo + (hi - (65536 if hi & 32768 else 0)) * 65536


def field(context, index):
    offset, count = context[8 + index * 2:10 + index * 2]
    if offset > len(context) or count > len(context) - offset:
        raise ValueError('route section outside context')
    return context[offset:offset + count]


def axis_min(low, high):
    if low > 0:
        return low
    if high < 0:
        return -high
    return 0


def distance(dx, dz):
    return dx + dz - min(dx, dz) // 2


def projection_interval(axis_x, axis_z, x, z, end_x, end_z):
    x0, x1 = x * axis_x, end_x * axis_x
    z0, z1 = z * axis_z, end_z * axis_z
    return min(x0, x1) + min(z0, z1), max(x0, x1) + max(z0, z1)


def winner(box, ordered):
    candidates = []
    for order, point in enumerate(ordered):
        x, z, end_x, end_z = box
        x, end_x = x - point.x, end_x - point.x
        z, end_z = z - point.z, end_z - point.z
        xl, xh = max(x, 1 - CUTOFF), min(end_x, CUTOFF - 1)
        zl, zh = max(z, 1 - CUTOFF), min(end_z, CUTOFF - 1)
        if xl > xh or zl > zh:
            continue
        lo, hi = projection_interval(point.forward_x, point.forward_z, xl, zl, xh, zh)
        if lo >= 0:
            continue
        lower = distance(axis_min(xl, xh), axis_min(zl, zh))
        upper = distance(max(abs(xl), abs(xh)), max(abs(zl), abs(zh)))
        covers = hi < 0 and (xl, zl, xh, zh) == (x, z, end_x, end_z)
        if covers and point.hairpin:
            left, right = projection_interval(point.side_x, point.side_z, xl, zl, xh, zh)
            covers = max(abs(left), abs(right)) < point.half_width
        candidates.append((lower, upper, order, point.object, covers))
    if not candidates:
        return EMPTY, ()
    for _, upper, order, obj, covers in candidates:
        if covers and not any(
            peer != order and (lower < upper or lower == upper and peer < order)
            for lower, _, peer, _, _ in candidates
        ):
            return obj, ()

    # A covered peer is eligible for the entire tile, including every
    # current-progress case. Strict ordering gives ties to the earlier row.
    short = []
    for lower, _, order, obj, _ in candidates:
        if obj in short:
            continue
        if any(
            peer != order and (upper < lower or upper == lower and peer < order)
            for _, upper, peer, _, covers in candidates if covers
        ):
            continue
        short.append(obj)
    return UNKNOWN, tuple(short)


def fixed_waypoint(scene, row):
    klass = signed32(scene, row + 60)
    if not 0 <= klass < scene[4]:
        return False
    at = scene[6] + 4 * klass
    count, base = scene[at + 2:at + 4]

    def method(slot):
        return scene[base + slot] if slot < count else 65535

    # The waypoint constructor is the only specialization of RenderWorld.
    return method(17) == 94 and all(method(slot) == 65535 for slot in (10, 12, 21, 24))


def bake(context_payload, scene_payload):
    context = words(context_payload)
    scene = words(scene_payload)
    if context[:2] != (0x5053, 5) or scene[:2] != (0x5343, 1):
        return DISABLED
    header = field(context, 0)
    points = field(context, 1)
    ranges = field(context, 2)
    items = field(context, 3)
    origin_x, origin_z, sx, sz, rx, rz = (signed32(header, i * 2) for i in range(6))
    if not (5 <= sx <= 27 and 5 <= sz <= 27 and 0 <= rx <= 7 and 0 <= rz <= 7):
        return DISABLED
    if len(ranges) != 128 or len(items) % 2 or len(items) // 2 > 32767:
        return DISABLED

    previous_end = 0
    for index in range(0, 128, 2):
        start, count = ranges[index:index + 2]
        if start != previous_end or count > len(items) // 2 - previous_end:
            return DISABLED
        previous_end += count
    if previous_end != len(items) // 2:
        return DISABLED

    end_x, end_z = origin_x + (8 << sx) - 1, origin_z + (8 << sz) - 1
    if end_x > MAX_I32 or end_z > MAX_I32:
        return DISABLED
    by_item = {}
    for index in range(0, len(items), 2):
        obj = signed32(items, index)
        point, geometry = obj * 14, scene[5] + obj * 76
        if not 0 <= obj < min(EMPTY, context[2], len(points) // 14, scene[3]):
            return DISABLED
        if signed32(points, point) == 0:
            return DISABLED
        if signed32(points, point + 2) == -1:
            continue
        if signed32(scene, geometry + 58) == 0 or not fixed_waypoint(scene, geometry):
            return DISABLED
        x, z = signed32(scene, geometry + 2), signed32(scene, geometry + 6)
        if min(origin_x - x, origin_z - z) <= MIN_I32 or max(end_x - x, end_z - z) > MAX_I32:
            return DISABLED
        fx, fz = signed32(scene, geometry + 38), signed32(scene, geometry + 42)
        lx, lz = signed32(scene, geometry + 26), signed32(scene, geometry + 30)
        if max(abs(fx) + abs(fz), abs(lx) + abs(lz)) * (CUTOFF - 1) > MAX_I32:
            return DISABLED
        by_item[index // 2] = Waypoint(
            obj, x, z, fx, fz, lx, lz, signed32(points, point + 10) != 0,
            signed32(points, point + 12) // 2,
        )

    cells = []
    width, depth = 1 << (sx - 5), 1 << (sz - 5)
    for cz in range(8):
        for cx in range(8):
            ordered = []
            for z in range(max(0, cz - rz), min(8, cz + rz + 1)):
                for x in range(max(0, cx - rx), min(8, cx + rx + 1)):
                    start, count = ranges[(z * 8 + x) * 2:(z * 8 + x) * 2 + 2]
                    ordered.extend(by_item[i] for i in range(start, start + count) if i in by_item)
            gx, gz = origin_x + (cx << sx), origin_z + (cz << sz)
            tiles = []
            for z in range(32):
                for x in range(32):
                    px, pz = gx + x * width, gz + z * depth
                    tiles.append(winner((px, pz, px + width - 1, pz + depth - 1), ordered))
            cells.append(tiles)

    allow_short = all(point.object < SHORT_UNUSED for point in by_item.values())
    payload = atlas(cells, allow_short)
    if len(payload) > 32768 and allow_short:
        payload = atlas(cells, False)
    return payload if len(payload) <= 32768 else DISABLED


def atlas(cells, allow_short):
    # Root words remain offsets or flagged uniform codes. The first root
    # marks atlases with lists. List codes index one word after the roots.
    selected = []
    short_codes = {}
    for tiles in cells:
        codes = {code for code, _ in tiles}
        allowed = set()
        if allow_short and len(codes) < 16:
            counts = Counter(short for code, short in tiles if code == UNKNOWN and 0 < len(short) <= 2)
            for short, _ in counts.most_common():
                if short not in short_codes:
                    if len(short_codes) >= EMPTY - SHORT_FIRST:
                        continue
                    short_codes[short] = SHORT_FIRST + len(short_codes)
                allowed.add(short)
                if len(codes) + len(allowed) == 16:
                    break
        selected.append([short_codes[short] if short in allowed else code for code, short in tiles])

    data = [0] * 64
    for short in short_codes:
        second = short[1] if len(short) == 2 else SHORT_UNUSED
        data.append(32768 | short[0] | second << 7)
    for root, codes in enumerate(selected):
        dictionary = sorted(set(codes))
        if len(dictionary) == 1:
            data[root] = 32768 | dictionary[0]
            continue
        if len(dictionary) > 16:
            data[root] = 32768 | UNKNOWN
            continue
        data[root] = len(data)
        mapping = {value: i for i, value in enumerate(dictionary)}
        palette = dictionary + [UNKNOWN] * (16 - len(dictionary))
        data.extend(palette[i] | (palette[i + 1] << 8) for i in range(0, 16, 2))
        data.extend(
            sum(mapping[codes[i + j]] << (j * 4) for j in range(4)) for i in range(0, 1024, 4)
        )
    if short_codes and len(data) <= 16384:
        data[0] |= HAS_SHORT
    return struct.pack(f'<{len(data)}H', *data)
