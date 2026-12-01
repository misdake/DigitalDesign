"""View-direction priors for exact runtime transparent depth sorting."""
import math
import struct

YAW_SECTORS = 16
PITCH_DEGREES = (-60, -30, -10, -1, 0, 1, 10, 30, 60)


def pack_bounds(points, billboard=0):
    center = tuple(sum(axis) / 3 for axis in zip(*points, strict=True))
    radius = max(math.dist(point, center) for point in points)
    return struct.pack('<3i2H', *(round(v * 65536) for v in center),
                       math.ceil(radius * 256), math.ceil(billboard * 256))


def triangle_bounds(scene, origin, scale):
    """Keep the original alpha faces even when the Prepared mesh is retiled."""
    packed = bytearray()
    for group in scene['groups']:
        if not scene['materials'][group['material']].get('blend'):
            continue
        vertices = group['vertices']
        for face in group['triangles']:
            points = [tuple((v - o) * scale for v, o in zip(vertices[i][:3], origin, strict=True))
                      for i in face]
            # Source billboard vertices are x, y, z, offset, u, v.
            billboard = max(abs(vertices[i][3]) * scale for i in face) if group.get('billboard') else 0
            packed.extend(pack_bounds(points, billboard))
    return packed


def build(packed, opaque_count):
    total = len(packed)//11
    count = total-opaque_count
    stride = max(64, ((count+63)//64)*64)
    centers = {}
    for at in range(0, len(packed), 11):
        identity = packed[at+10]
        if identity >= opaque_count:
            centers[identity] = [(v-65536 if v & 32768 else v)*512 for v in packed[at:at+3]]
    if sorted(centers) != list(range(opaque_count, total)):
        raise ValueError('alpha rank input must preserve contiguous stable IDs')
    tables = []
    for yaw in range(YAW_SECTORS):
        angle = yaw*2*math.pi/YAW_SECTORS
        for degrees in PITCH_DEGREES:
            pitch = math.radians(degrees)
            axis = [round(v*65536) for v in (math.sin(angle)*math.cos(pitch), math.sin(pitch), math.cos(angle)*math.cos(pitch))]
            ordered = sorted(centers, key=lambda i: (sum(a*b for a, b in zip(axis, centers[i])) >> 16, i))
            ranks = [65535]*stride
            for rank, identity in enumerate(ordered):
                ranks[identity-opaque_count] = rank
            tables.extend(ranks)
    thresholds = []
    for a, b in zip(PITCH_DEGREES, PITCH_DEGREES[1:]):
        raw = round((math.sin(math.radians(a))+math.sin(math.radians(b)))*32768)
        thresholds.extend((raw & 65535, (raw >> 16) & 65535))
    return struct.pack(f'<{len(tables)}H', *tables), stride//64, thresholds
