"""The validated native spark templates, shared across all live impact batches."""
import math
import random
import struct

from mesh_source import PositionEncoding, Vertex, encode_mesh

AGES = (0, 16, 32, 48)
TEMPLATES_PER_FAMILY = 4
HALF_WIDTH = 24
UNIT = 128 * 8
MESHLET_COUNT = 2 * TEMPLATES_PER_FAMILY * len(AGES)


def unit(v):
    length = math.hypot(*v)
    if length == 0:
        raise ValueError('zero spark direction')
    return tuple(x / length for x in v)


def cross(a, b):
    x, y, z = a
    u, v, w = b
    return y * w - z * v, z * u - x * w, x * v - y * u


def mul(v, k):
    return tuple(x * k for x in v)


def rgb(raw):
    return tuple((raw >> (i * 8)) & 255 for i in range(3))


def add_ribbon(vertices, faces, start, end, colors, half_width):
    ray = tuple(a - b for a, b in zip(end, start))
    if math.hypot(*ray) == 0:
        return
    side = cross(ray, (0, 1, 0))
    if math.hypot(*side) < 0.0000001:
        side = cross(ray, (1, 0, 0))
    offset = mul(unit(side), half_width)
    first = len(vertices)
    for point, color in zip((start, end), colors):
        vertices.extend(Vertex(tuple(a + sign * b for a, b in zip(point, offset)),
                               color=color) for sign in (-1, 1))
    faces.extend(((first, first + 1, first + 2), (first + 2, first + 1, first + 3)))


def native_frame(vertices, faces, encoding=None):
    data, meshlets, relocations = encode_mesh(vertices, faces, encoding, cull_negative=False)
    if meshlets != 1:
        raise ValueError('one spark batch must fit one meshlet')
    return data[relocations[0][1]:]


def union_grid(frames):
    positions = [v.position for vertices, _ in frames for v in vertices]
    raw = [tuple(round(x * 65536) for x in point) for point in positions]
    origin = tuple(min(vs) for vs in zip(*raw))
    shift = 0
    while max(max(vs) - start for vs, start in zip(zip(*raw), origin)) > 1023 * (1 << shift):
        shift += 1
    return PositionEncoding(tuple(x / 65536 for x in origin), shift)


def template_frames(scale, family, index):
    # Match the two source spreads and speed range. Each template has its
    # own fixed sequence and is independent of the live shared RNG.
    rng = random.Random(family * TEMPLATES_PER_FAMILY + index + 1)
    spread = math.tau if family == 0 else math.tau / 12
    particles = []
    for _ in range(10):
        yaw = rng.uniform(-spread / 2, spread / 2)
        pitch = rng.uniform(-spread / 2, spread / 2)
        direction = (-math.sin(yaw), math.cos(yaw) * math.sin(pitch),
                     math.cos(yaw) * math.cos(pitch))
        particles.append((direction, rng.randrange(10, 65), (255, rng.randrange(130, 256), 0)))
    frames = []
    scale /= UNIT
    for age in AGES:
        vertices, faces = [], []
        for direction, speed, color in particles:
            start = mul(direction, (1000 + speed * age) * scale)
            end = mul(direction, (1800 + speed * age) * scale)
            add_ribbon(vertices, faces, start, end, ((0, 0, 0), color), HALF_WIDTH * scale)
        if len(vertices) != 40 or len(faces) != 20:
            raise ValueError('invalid ten-spark template')
        frames.append((vertices, faces))
    encoding = union_grid(frames)
    return [native_frame(v, f, encoding) for v, f in frames]


def append(mesh, relocations, models, draws, scale):
    first_model = len(models) // 10
    for family in range(2):
        for index in range(TEMPLATES_PER_FAMILY):
            for record in template_frames(scale, family, index):
                meshlet = len(relocations)
                directory = meshlet * 4
                struct.pack_into('<HH', mesh, directory, 0, len(record) // 128 - 1)
                relocations.append((directory, len(mesh)))
                mesh.extend(record)
                models.extend(struct.pack('<5H', len(draws), 1, 4, 256, 120 * 256))
                # The 20K experiment uses unlit vertex RGB at alpha 208.
                draws.append((meshlet, 1, 0, 65535, 208 * 256 + 255, 2, 0, 0))
    return first_model
