"""Sample the pickup light's fixed-tick state into local native faces."""

import math
import struct

from mesh_source import PositionEncoding, Vertex


LIFE = 65536
DECAY = 192
# The live race advances one fixed 50 ms step per frame.
TICK_MS = (50,)
MAX_FACES = 40
FACES_PER_MESHLET = 20
# Camera-space Q10 coordinates from an ordinary ENGLAND pickup witness.
# The following camera-controlled radius and clipping tests are baked at this
# position. At runtime the entire model follows the pickup with the live View.
# The pickup's local X follows camera_pose, opposite the render View row 0.
REFERENCE = (2409, -3045, 12080)
# Initial endpoint angles and per-millisecond signed drift from pickup_light::start.
SECTORS = (
    (7280, 10920, -1863, -5031), (10192, 11648, 3540, 2143),
    (11284, 16380, 7547, 3727), (27300, 30940, -3960, -7221),
    (29848, 32760, -2003, -4798), (32760, 38220, 7920, 3261),
    (44590, 47502, -3820, -5870), (47320, 50232, -2888, -4938),
    (51506, 54054, 4938, 2143), (53326, 60606, 10017, 4426),
)


def _samples():
    life = LIFE
    steps = []
    while life > 0:
        yield life, tuple(steps)
        dt = TICK_MS[len(steps) % len(TICK_MS)]
        steps.append(dt)
        life -= DECAY * dt


FRAME_COUNT = sum(1 for _ in _samples())
MESHLET_LIMIT = FRAME_COUNT * ((MAX_FACES + FACES_PER_MESHLET - 1) // FACES_PER_MESHLET)


def _radial(radius, axis):
    product = (radius * axis + (1 << 31)) % (1 << 32) - (1 << 31)
    return -(abs(product) >> 12) if product < 0 else product >> 12


def _point(radius, angle, sine):
    angle = (angle & 65535) >> 2
    return (_radial(radius, sine[4096 + angle]), _radial(radius, sine[angle]))


def _far(angle, previous, second):
    x, y, z = REFERENCE
    if abs(x) < 2048:
        radius = z
    elif second:
        radius = z + abs(x)
    else:
        signed = (angle + 32768) % 65536 - 32768
        magnitude = abs(signed)
        if magnitude < 8190:
            radius = z - abs(y)
        elif magnitude > 24570:
            radius = z + abs(y)
        elif magnitude in (8190, 24570):
            radius = previous
        else:
            radius = z + abs(x)
    return max(12288, radius)


def _tile_key(points, rgb, ring):
    key = sum((15 if value >= 128 else value >> 3) << (4 * axis)
              for axis, value in enumerate(rgb))
    if not key:
        return 0
    x, y, z = REFERENCE
    if any(abs(x + px) * 32 > 25 * z or abs(y + py) * 32 > 15 * z
           for px, py in points):
        key |= 4096
    if ring:
        key |= 8192
    if rgb == (128, 128, 128):
        key |= 16384
    return key


def _quads(sine, growth, palette, steps):
    radii = [1500 + sum((growth[0] * dt) >> 8 for dt in steps),
             100 + sum((growth[1] * dt) >> 8 for dt in steps),
             100 + sum((growth[2] * dt) >> 8 for dt in steps)]
    outer, inner, flare = radii
    age = len(steps)
    previous_life = LIFE - DECAY * sum(steps[:-1])
    for index, (a, b, da, db) in enumerate(SECTORS):
        a = (a + sum((da * dt) >> 8 for dt in steps)) & 65535
        b = (b + sum((db * dt) >> 8 for dt in steps)) & 65535
        start = _point(flare, a, sine)
        end = _point(flare, b, sine)
        far_a = _point(_far(a, end[0], False), a, sine)
        far_b = _point(_far(b, far_a[0], True), b, sine)
        points = (start, far_a, far_b, end)
        rgb = palette[(index + max(0, age - 1)) % len(palette)]
        if age:
            rgb = tuple(value * previous_life >> 17 for value in rgb)
        span = ((a & 65532) - (b & 65532)) & 65535
        span = min(span, 65536 - span)
        yield points, _tile_key(points, rgb, False), flare * span <= REFERENCE[2] * 28
    if outer > 25600 and inner > 25600:
        return
    for i in range(10):
        a = 1820 + i * 6552
        b = 1820 if i == 9 else a + 6552
        points = (_point(inner, b, sine), _point(outer, b, sine),
                  _point(outer, a, sine), _point(inner, a, sine))
        yield points, _tile_key(points, (128, 0, 0), True), False


def _uv(tile):
    # Logical tiles run across the atlas row. The GPU sector directory runs
    # down each column, and the legacy encoder recovers UV from that sector.
    x, y = (tile & 15) * 4096 + 128, (tile >> 4) * 4096 + 128
    return ((x / 65535, y / 65535), ((x + 3840) / 65535, y / 65535),
            (x / 65535, (y + 3840) / 65535))


def frames(catalog, scale, keys):
    sine = struct.unpack('<20480h', (catalog / 'sine.i16.bin').read_bytes())
    tuning = (catalog / 'pickup-config.bin').read_bytes()
    growth = struct.unpack_from('<3i', tuning, 8)
    palette = tuple(struct.iter_unpack('<3H', tuning[20:80]))
    styles = {key: index for index, key in enumerate(keys)}
    for _, steps in _samples():
        vertices = []
        for points, key, omit_inner in _quads(sine, growth, palette, steps):
            if not key:
                continue
            for face, indices in enumerate(((0, 2, 3), (0, 1, 2))):
                if face == 0 and omit_inner:
                    continue
                for corner, uv in zip(indices, _uv(styles[key] * 2 + face), strict=True):
                    x, y = points[corner]
                    vertices.append(Vertex(((x >> 3) * scale / 128,
                                            (y >> 3) * scale / 128, 0), uv=uv))
        if not vertices or len(vertices) > MAX_FACES * 3:
            raise ValueError('invalid preset pickup triangle count')
        # Both packets use one grid so their shared edges quantize identically.
        fixed = [tuple(round(value * 65536) for value in v.position) for v in vertices]
        low, high = tuple(map(min, zip(*fixed))), tuple(map(max, zip(*fixed)))
        extent = max(b - a for a, b in zip(low, high, strict=True))
        shift = 0
        while extent > 1023 << shift:
            shift += 1
        radius = math.ceil(max(math.hypot(*v.position) for v in vertices) * 256)
        grid = PositionEncoding(tuple(value / 65536 for value in low), shift)
        yield vertices, grid, radius
