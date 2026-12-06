"""Pack a complete static scene and matching camera views with the native SDK."""

import argparse
import hashlib
import heapq
import io
import json
import math
import os
from pathlib import Path, PurePosixPath
import struct
import zipfile

from export_route import pack_route, read_json, write_json_atomic
import export_route
import route_ring
import alpha_order
import view_pvs
import range_pvs
import camera_path
import dynamic_assets
import live_assets
import live_fragment_assets
import render_stage
import prop_ring_assets

from gpu_mesh_layout import native_record
from mesh_partition import partition
from mesh_source import PositionEncoding, Vertex, encode_mesh
from native_asset_source import Sources

POLICIES = {"full": 0, "cull": 1}
GROUP_WORDS = 11
SOURCE_WORDS = 18
CLUSTER_WORDS = 16
CLUSTER_GROUPS = 32
MAX_MESHLETS = 5460


def add_race_hud(assets):
    import ui_font
    from PIL import Image

    art = Path(__file__).resolve().parents[1] / 'assets/hud/race-hud.png'
    with Image.open(art) as image:
        if image.size != (216, 128):
            raise ValueError('race HUD expects icon, instrument, heading and banner tiles')
        pixels = image.convert('RGBA').load()

    atlas = bytearray()

    def tile(x, y):
        for row in range(16):
            for col in range(8):
                # Native UI swaps the middle address bit on odd scan lines.
                color = pixels[x + (col ^ ((row & 1) * 2)), y + row]
                atlas.extend(struct.pack('<H', ui_font.rgba5551(*color)))

    icons = len(atlas) // 256
    for icon in range(9):
        for row in range(2):
            for col in range(3):
                tile(icon * 24 + col * 8, row * 16)
    instrument = len(atlas) // 256
    for col in range(8):
        tile(col * 8, 32)
    digits = len(atlas) // 256
    for col in range(11):  # 0..9 and a blank for leading positions
        tile(64 + col * 8, 32)

    heading = len(atlas) // 256
    for col in range(18):  # pictograms, end cap, slash, clock punctuation and ordinal suffixes
        tile(col * 8, 48)

    start = len(atlas) // 256
    for signal in range(4):  # 3, 2, 1, GO
        for row in range(2):
            for col in range(6):
                tile(signal * 48 + col * 8, 64 + row * 16)

    finish = len(atlas) // 256
    pause = finish + 24
    for banner in range(2):
        for row in range(2):
            for col in range(12):
                tile(banner * 96 + col * 8, 96 + row * 16)

    assets.atlas('RACE_FONT', atlas)
    assets.sources.update((Path(ui_font.__file__), art))
    for name, first in [('ICONS', icons), ('INSTRUMENT', instrument), ('DIGITS', digits),
                        ('HEADING', heading), ('START', start), ('FINISH', finish),
                        ('PAUSE', pause)]:
        assets.declarations.append(f'pub const HUD_{name}:u16={first};\n')


def vector(values, length, name):
    if len(values) != length or any(type(v) not in (int, float) or not math.isfinite(v)
                                    for v in values):
        raise ValueError(f"{name} needs {length} finite numbers")
    return tuple(values)


def q16(value):
    raw = round(value * 65536)
    if not -(1 << 31) <= raw < 1 << 31:
        raise ValueError("value exceeds signed Q16.16")
    return raw & 65535, (raw >> 16) & 65535


def transform(point, origin, scale):
    return tuple((p - start) * scale for p, start in zip(point, origin))


def normalize(values):
    size = math.hypot(*values)
    if size < 1e-8:
        raise ValueError("degenerate camera basis")
    return tuple(v / size for v in values)


def cross(a, b):
    x, y, z = a
    u, v, w = b
    return y * w - z * v, z * u - x * w, x * v - y * u


def view_words(camera, origin, scale):
    eye = vector(camera["eye"], 3, "camera eye")
    target = vector(camera["target"], 3, "camera target")
    up = vector(camera.get("up", (0, 1, 0)), 3, "camera up")
    back = normalize(tuple(p - q for p, q in zip(eye, target)))
    right = normalize(cross(up, back))
    eye = transform(eye, origin, scale)
    return [word for axis in (right, cross(back, right), back)
            for value in (*axis, -sum(a * b for a, b in zip(axis, eye)))
            for word in q16(value)]


def word_table(name, words):
    lines = ["    " + ", ".join(map(str, words[i:i + 16])) + ","
             for i in range(0, len(words), 16)]
    body = "\n".join(lines)
    return f"pub static {name}: Buf<u16, {len(words)}> = Buf::new([\n{body}\n]);\n"


def faces_of(geometry, count):
    faces = geometry["triangles"]
    if not faces or any(len(face) != 3 or len(set(face)) != 3
                        or any(type(i) is not int or not 0 <= i < count for i in face)
                        for face in faces):
        raise ValueError("triangles need three distinct in-range indices")
    return faces


def read_geometry(geometry, textured, billboard, origin, scale, shift, exact_anchor=False,
                  atlas_bounds=None):
    points, attributes, offsets = [], [], []
    step = (1 << shift) / 65536
    anchor = None
    for source in geometry["vertices"]:
        width = 6 if billboard or not textured else 5
        values = vector(source, width, "vertex")
        point = transform(values[:3], origin, scale)
        snapped = tuple(round(axis / step) * step for axis in point)
        if billboard and exact_anchor:
            # X/Z use the native Q16.16 origin; only Y uses the shared absolute grid.
            center = (values[0], values[2])
            if anchor is not None and center != anchor:
                raise ValueError("exact billboard anchor requires a common X/Z centerline")
            anchor = center
            snapped = (round(point[0] * 65536) / 65536, snapped[1],
                       round(point[2] * 65536) / 65536)
        for axis in snapped:
            q16(axis)
        points.append(snapped)
        attr = values[4:] if billboard else values[3:]
        if textured and any(not 0 <= v <= 1 for v in attr):
            raise ValueError("UV coordinates must be normalized")
        if atlas_bounds is not None and any(
                not low <= round(uv * 65535) < high
                for uv, (low, high) in zip(attr, atlas_bounds)):
            raise ValueError("packed UV is outside atlas_region")
        if not textured and any(type(v) is not int or not 0 <= v <= 255 for v in attr):
            raise ValueError("RGB components must be integer bytes")
        if billboard:
            offset = round(values[3] * scale * 512)
            if not -512 <= offset < 512:
                raise ValueError("billboard offset exceeds signed 10-bit range at render scale")
            offsets.append(offset)
        attributes.append(attr)
    faces = faces_of(geometry, len(points))
    parts = partition(points, faces) if len(points) > 64 or len(faces) > 96 else [(list(range(len(points))), faces)]
    records = []
    for ids, local_faces in parts:
        local = [points[i] for i in ids]
        origin_at = tuple(min(coordinates) for coordinates in zip(*local))
        if any(round((axis - base) / step) > 1023 for point in local
               for axis, base in zip(point, origin_at)):
            raise ValueError("meshlet exceeds delta10 span. Split the spatial group or increase position_shift")
        if billboard:
            packed = []
            for i, point in zip(ids, local):
                delta = [round((axis - base) / step) for axis, base in zip(point, origin_at)]
                u, v = (round(value * 65535) for value in attributes[i])
                packed.append([sum(value << (10*k) for k, value in enumerate(delta)),
                               offsets[i] & 1023, u | (v << 16)])
            records.append(native_record(dict(
                config=[*(round(v * 65536) for v in origin_at), shift],
                vertices=packed, triangles=local_faces, billboard=True, cull_negative=False,
            )))
        else:
            vertices = [Vertex(points[i], uv=attributes[i]) if textured
                        else Vertex(points[i], color=attributes[i]) for i in ids]
            payload, count, relocations = encode_mesh(
                vertices, local_faces, PositionEncoding(origin_at, shift),
            )
            assert count == 1
            records.append(payload[relocations[0][1]:])
    if billboard:
        # Horizontal facing varies per view. Enclose both endpoint directions.
        points = [(x + d, y, z + d) for (x, y, z), offset in zip(points, offsets)
                  for d in (-abs(offset) / 512, abs(offset) / 512)]
    return records, points, len(faces)


def mesh_asset(assets, records):
    if not 0 < len(records) <= MAX_MESHLETS:
        raise ValueError(f"native map needs 1..{MAX_MESHLETS} meshlets in one package")
    payload = bytearray((4 * len(records) + 127) & ~127)
    relocs = []
    for index, record in enumerate(records):
        relocs.append((index * 4, len(payload)))
        struct.pack_into("<HH", payload, index * 4, 0, len(record) // 128 - 1)
        payload.extend(record)
    assets.mesh("TRACK_MESH", payload, 0, len(records), relocs)


def read_materials(assets, package, materials):
    if not 0 < len(materials) <= 16384:
        raise ValueError("expected at least one material")
    words = []
    textures = {}
    texture_indices = {}
    binary_alpha = {}
    native_storage = {}
    for index, material in enumerate(materials):
        texture = material.get("texture")
        clamp = material.get("clamp", False)
        blend = material.get("blend", False)
        rgba = material.get("rgba", blend)
        tint = vector(material.get("tint", [255]*4), 4, "material tint")
        if any(type(v) is not int or not 0 <= v <= 255 for v in tint):
            raise ValueError("material tint components must be integer bytes")
        grid = material.get("atlas_grid_log2", 0)
        if type(grid) is not int or not 0 <= grid <= 3 or (grid and (not clamp or not material.get('mipmaps'))):
            raise ValueError("atlas grid requires a two-bit cell exponent, full mips and clamp")
        words.extend((int(texture is not None), int(clamp) | (grid << 1), tint[0] | tint[1] << 8,
                      tint[2] | tint[3] << 8))
        region = material.get('atlas_region')
        if texture is None:
            if region is not None:
                raise ValueError('atlas_region requires a native RGBA pixel rectangle')
            continue
        path = PurePosixPath(texture)
        if path.is_absolute() or ".." in path.parts or ":" in texture or "\\" in texture:
            raise ValueError("texture paths must be relative ZIP entries")
        mipmaps = material.get("mipmaps", False)
        encoding = material.get("encoding", "image")
        key = (texture, rgba, mipmaps, encoding, material.get("size"))
        symbol = textures.get(key)
        if symbol is None:
            symbol = f"MAP_TEXTURE_{index}"
            payload = package.read(texture)
            pixel_format = "Rgba4444" if rgba else "Rgb565"
            if encoding == "gpu-column16":
                size = material.get("size")
                if type(size) is not int:
                    raise ValueError("native texture size must be an integer")
                storage_key = (texture, size, mipmaps)
                if storage_key in native_storage:
                    assets.texture_alias(symbol, native_storage[storage_key], pixel_format)
                else:
                    assets.texture(symbol, payload, size, pixel_format, mipmaps)
                    native_storage[storage_key] = symbol
                base = payload[-max(512, size * size * 2):]
                binary_alpha[key] = rgba and all((value[0] & 15) in (0, 15)
                                                 for value in struct.iter_unpack('<H', base))
            elif encoding == "image":
                from PIL import Image
                with Image.open(io.BytesIO(payload)) as image:
                    if image.width != image.height:
                        raise ValueError("map textures must be square")
                    assets.texture_pixels(symbol, image.width, image.convert("RGBA").getdata(),
                                          pixel_format, mipmaps=mipmaps)
                    histogram = image.convert('RGBA').getchannel('A').histogram()
                    binary_alpha[key] = rgba and not any(histogram[1:255])
            else:
                raise ValueError("unsupported map texture encoding")
            textures[key] = symbol
            texture_indices[key] = len(texture_indices)
        words[index * 4] = texture_indices[key] + 1
        source_binary = binary_alpha[key]
        if region is not None:
            if (encoding != 'gpu-column16' or not rgba or not isinstance(region, list) or len(region) != 4
                    or any(type(v) is not int for v in region)):
                raise ValueError('atlas_region requires a native RGBA pixel rectangle')
            x, y, width, height = region
            size = material['size']
            if min(x, y) < 0 or min(width, height) <= 0 or x+width > size or y+height > size:
                raise ValueError('atlas_region is outside the texture')
            tile = size >> grid
            if region != [0, 0, size, size] and (
                    not clamp or not tile or any(v % tile for v in region)):
                raise ValueError('atlas_region must align with complete clamp cells')
            from gpu_texture_layout import level_offset
            base = package.read(texture)[-max(512, size*size*2):]
            exponent = size.bit_length()-1
            source_binary = all((struct.unpack_from('<H', base, level_offset(exponent, i, j))[0] & 15) in (0, 15)
                                for j in range(y, y+height) for i in range(x, x+width))
        if blend and rgba and tint[3] == 255 and source_binary:
            words[index * 4 + 1] |= 8
    extra = word_table("MAP_MATERIALS", words)
    # One canonical material may appear as opaque, cutout or blended.
    bindings = min(256, 3*len({tuple(words[i:i+4]) for i in range(0, len(words), 4)}))
    extra += f"pub const MAP_BINDING_CAPACITY:u16={bindings};\n"
    extra += f"pub const MAP_TEXTURE_COUNT:u16={len(textures)};\n"
    if textures:
        extra += f"pub static MAP_TEXTURES: Buf<TextureDesc, {len(textures)}> = Buf::new([\n"
        extra += ",\n".join(textures.values()) + "\n]);\n"
        extra += "pub fn map_texture(id: u16) -> Texture {\n"
        extra += "    Texture::from_native(MAP_TEXTURES[id])\n}\n"
    else:
        extra += "pub fn map_texture(id: u16) -> Texture { halt(0x7a11) }\n"
    return extra, words


def group_words(points, padding):
    axes = list(zip(*points))
    lo, hi = [min(axis) for axis in axes], [max(axis) for axis in axes]
    center = [(a + b) / 2 for a, b in zip(lo, hi)]
    extent = [(b - a) / 2 + padding for a, b in zip(lo, hi)]
    return [word for value in (*center, math.hypot(*extent), *extent) for word in q16(value)]


def cluster_groups(rows):
    """Keep native ranges and stable IDs; stream compact records by spatial cell."""
    cells = {}
    for stable_id, at in enumerate(range(0, len(rows), SOURCE_WORDS)):
        words = rows[at:at + SOURCE_WORDS]
        fixed = struct.unpack('<7i', struct.pack('<14H', *words[:14]))
        center = [round(value / 512) for value in fixed[:3]]
        if any(not -32768 <= value <= 32767 for value in center):
            raise ValueError('group center exceeds signed Q9.7 range')
        extent = [math.ceil((size + abs(value - snapped * 512)) / 512)
                  for value, snapped, size in zip(fixed[:3], center, fixed[4:])]
        radius = math.ceil((fixed[3] + math.hypot(*(value - snapped * 512
                           for value, snapped in zip(fixed[:3], center)))) / 512)
        if any(not 0 <= value <= 65535 for value in [*extent, radius]):
            raise ValueError('group extent exceeds unsigned Q9.7 range')
        if words[16] >= 32768 or words[17] not in (0, 1):
            raise ValueError('group material or billboard flag exceeds compact record')
        record = [*(value & 65535 for value in center), *extent, radius,
                  *words[14:16], words[16] | words[17] << 15, stable_id]
        cell = center[0] // 2048, center[2] // 2048  # 16 render units.
        cells.setdefault(cell, []).append((record, center, extent))
    packed, clusters, counts = [], [], []
    for cell in sorted(cells):
        entries = cells[cell]
        for start in range(0, len(entries), CLUSTER_GROUPS):
            selected = entries[start:start + CLUSTER_GROUPS]
            points = []
            for _, center, extent in selected:
                points.extend(tuple((c + sign * e) / 128 for c, e in zip(center, extent))
                              for sign in (-1, 1))
            clusters.extend((*group_words(points, 0), len(packed), len(selected)))
            counts.append(len(selected))
            for record, _, _ in selected:
                packed.extend(record)
    if len(packed) > 65535:
        raise ValueError('compact group table exceeds the 16-bit word offset range')
    return packed, clusters, counts



def ring_chunks(metadata, maximum):
    """Fixed-size ring chunks enclose both compact boxes and group spheres."""
    if maximum <= 0 or len(metadata) % route_ring.RING_WORDS:
        raise ValueError("invalid ring chunk layout")
    directory = []
    total = len(metadata) // route_ring.RING_WORDS
    for first in range(0, total, maximum):
        count = min(maximum, total - first)
        points, spheres = [], []
        for index in range(first, first + count):
            record = metadata[index * route_ring.RING_WORDS:(index + 1) * route_ring.RING_WORDS]
            center = [route_ring.signed(v) / 128 for v in record[:3]]
            extent = [v / 128 for v in record[3:6]]
            points.extend(tuple(c + sign * e for c, e in zip(center, extent)) for sign in (-1, 1))
            spheres.append((center, record[6] / 128))
        header = group_words(points, 0)
        fixed = struct.unpack('<7i', struct.pack('<14H', *header))
        center = [v / 65536 for v in fixed[:3]]
        radius = max(fixed[3] / 65536, *(math.dist(center, c) + r for c, r in spheres))
        header[6:8] = q16(math.ceil(radius * 65536) / 65536)
        directory.extend([*header, first, count])
    return directory


def opaque_spans(rows, opaque_count, meshlet_count):
    """Index immutable draw spans by their first meshlet, in submission order."""
    spans = [0] * (((meshlet_count + 15) // 16) * 16 * 3)
    owners = {}
    for identity in range(opaque_count):
        at = identity * SOURCE_WORDS
        first, count = rows[at + 14:at + 16]
        if not count or first + count > meshlet_count:
            raise ValueError('opaque span exceeds the meshlet directory')
        record = [first, count, rows[at + 16]]
        previous = spans[first * 3:first * 3 + 3]
        if first in owners and (owners[first] != identity or previous != record):
            raise ValueError('opaque spans need unique first meshlets')
        owners[first] = identity
        spans[first * 3:first * 3 + 3] = record
    return spans


def prepared_ring(rows, opaque_count, ring, position_shift=10, strict=True):
    """One immutable command ring in authored route order."""
    order = list(range(opaque_count)) if ring is None else [
        ring[0][at + 10] for at in range(0, len(ring[0]), route_ring.RING_WORDS)
        if ring[0][at + 10] < opaque_count]
    if sorted(order) != list(range(opaque_count)):
        raise ValueError('opaque command ring must contain each opaque group once')
    # Reorder disjoint groups spatially. Potentially intersecting quantized
    # surfaces retain native order, including LessEqual depth ties.
    margin = 2 * (1 << position_shift) + 256
    bounds = []
    for identity in range(opaque_count):
        values = struct.unpack('<7i', struct.pack('<14H', *rows[identity * SOURCE_WORDS:identity * SOURCE_WORDS + 14]))
        bounds.append([(values[axis] - values[axis + 4] - margin,
                        values[axis] + values[axis + 4] + margin) for axis in range(3)])
    rank = {identity: ordinal for ordinal, identity in enumerate(order)}
    successors, incoming = [[] for _ in order], [0] * opaque_count
    for before in range(opaque_count):
        for after in range(before + 1, opaque_count):
            if all(a[0] <= b[1] and b[0] <= a[1]
                   for a, b in zip(bounds[before], bounds[after])):
                successors[before].append(after)
                incoming[after] += 1
    ready = [(rank[identity], identity) for identity in order if not incoming[identity]]
    heapq.heapify(ready)
    order = []
    while ready:
        _, identity = heapq.heappop(ready)
        order.append(identity)
        for after in successors[identity]:
            incoming[after] -= 1
            if not incoming[after]:
                heapq.heappush(ready, (rank[after], after))
    directory, index, starts = [], [0] * max(1, opaque_count), [0]
    commands = 0
    groups = 0
    for ordinal, identity in enumerate(order):
        at = identity * SOURCE_WORDS
        first, count = rows[at + 14:at + 16]
        cost = 4 + 3 * count
        if strict and cost > 1960:
            raise ValueError('one opaque group exceeds the prepared command segment budget')
        if groups == 256 or commands + cost > 1960:
            starts.append(ordinal)
            commands, groups = 0, 0
        page = len(starts) - 1
        directory.extend([first, count, rows[at + 16], identity, page])
        index[identity] = ordinal
        commands += cost
        groups += 1
    starts.append(opaque_count)
    return directory or [0] * 5, index, starts


def build(output, route_path=None, combined=False, player_aerial=None, player_mesh_vertices=None,
          fragment_catalog=None, track_travel=None):
    recording = os.getenv('TANKRACER_RECORDING', 'reuse')
    dynamic_mode = os.getenv('TANKRACER_DYNAMIC', 'none')
    if dynamic_mode not in ('none', 'vehicles', 'scene'):
        raise ValueError('dynamic must be none, vehicles or scene')
    if dynamic_mode != 'none':
        # Immutable map ranges share the same View as the moving frame tail.
        if recording == 'reuse':
            recording = 'prepared'
    range_limit = int(os.getenv('TANKRACER_RANGE_LIMIT', '0'))
    selection = os.getenv('TANKRACER_PREPARED_SELECTION', 'plans')
    if selection not in ('plans', 'coarse-sphere', 'coarse-sphere-shared', 'coarse-sphere-incremental', 'unit-pvs'):
        raise ValueError('unsupported Prepared selection')
    shared_cutouts = selection == 'coarse-sphere-shared'
    incremental = selection == 'coarse-sphere-incremental'
    unit_pvs = selection == 'unit-pvs'
    visibility = os.getenv('TANKRACER_STATIC_VISIBILITY', 'pvs' if combined else 'precise')
    if visibility not in ('precise', 'pvs'):
        raise ValueError('static visibility must be precise or pvs')
    unit_depth_bounds = unit_pvs and visibility == 'precise'
    trim_range_depths = combined and unit_depth_bounds
    prop_ring = 'live' if combined else os.getenv('TANKRACER_PROP_RING', 'off')
    if prop_ring not in ('off', 'mock', 'live'):
        raise ValueError('prop-ring must be off or mock')
    if prop_ring == 'mock' and (dynamic_mode != 'vehicles' or not unit_pvs):
        raise ValueError('mock prop messages require --dynamic vehicles and --prepared-selection unit-pvs')
    hybrid = selection != 'plans'
    layout = os.getenv('TANKRACER_RANGE_LAYOUT', 'stable' if unit_pvs else 'route')
    if unit_pvs and layout != 'stable':
        raise ValueError('Prepared unit PVS requires stable cutout order')
    if hybrid and range_limit:
        raise ValueError('coarse-sphere modes use a dynamic range budget; omit range-limit')
    if hybrid:
        range_limit = 30
    if recording not in ('always', 'reuse', 'prepared'):
        raise ValueError('recording must be always, reuse or prepared')
    map_path = os.getenv("TANKRACER_MAP_INPUT")
    camera_input = os.getenv("TANKRACER_CAMERA_INPUT")
    if not map_path or not camera_input:
        raise ValueError("the static map build requires --map and --camera")
    map_data = Path(map_path).read_bytes()
    camera_data = Path(camera_input).read_bytes()
    route_path = route_path or os.getenv("TANKRACER_ROUTE_INPUT")
    route_input = read_json(route_path) if route_path else None
    if prop_ring != 'off' and route_input is None:
        raise ValueError('the prop ring requires an authored route')
    assets = Sources(output)
    if combined:
        add_race_hud(assets)
    with zipfile.ZipFile(io.BytesIO(map_data)) as package:
        source = json.loads(package.read("scene.json"))
        if source["version"] != 1:
            raise ValueError("unsupported static scene version")
        materials = source["materials"]
        material_code, material_words = read_materials(assets, package, materials)
    origin = vector(source.get("origin", (0, 0, 0)), 3, "world origin")
    scale = vector([source.get("scale", 0.125)], 1, "render scale")[0]
    shift = source.get("position_shift", 10)
    billboard_shift = source.get("billboard_position_shift", shift)
    exact_anchor = source.get("billboard_exact_anchor", False)
    if type(billboard_shift) is not int or not 0 <= billboard_shift <= 31:
        raise ValueError("billboard_position_shift must be an integer in 0..31")
    if type(exact_anchor) is not bool:
        raise ValueError("billboard_exact_anchor must be a bool")
    far = vector([source.get("far", 110)], 1, "render far")[0]
    display = vector([source.get("display_distance", far)], 1, "display distance")[0]
    if scale <= 0 or type(shift) is not int or not 0 <= shift <= 31 or not 0 < far < 200:
        raise ValueError("expected positive scale, position_shift in 0..31 and 0 < far < 200")
    if not 0 < display <= far:
        raise ValueError('display_distance must be positive and within the projection far plane')
    policy = POLICIES[os.getenv("TANKRACER_POLICY", "cull")]
    records, rows, inventory = [], [], []
    opaque_count = 0
    queued = {False: [], True: []}
    for group in source["groups"]:
        material = group["material"]
        if type(material) is not int or not 0 <= material < len(materials):
            raise ValueError("group has an invalid material index")
        queued[bool(materials[material].get("blend", False))].append(group)
    for blended, groups in queued.items():
        if not blended:
            # Preserve original order among blended sort units.
            groups.sort(key=lambda group: group["material"])
            opaque_count = len(groups)
        for group in groups:
            mat = group["material"]
            material = materials[mat]
            textured = material.get("texture") is not None and not material.get('vertex_color', False)
            billboard = bool(group.get("billboard", False))
            if billboard and (not textured or not blended):
                raise ValueError("vertical billboard needs a textured blended material")
            group_shift = billboard_shift if billboard else shift
            atlas_bounds = None
            if textured and material.get('atlas_region') is not None:
                x, y, width, height = material['atlas_region']
                size = material['size']
                # Allow a one-unit interpolation truncation at internal lower edges.
                atlas_bounds = [((start * 65536) // size + int(start != 0),
                                 (end * 65536) // size)
                                for start, end in ((x, x + width), (y, y + height))]
            geometry, points, triangles = read_geometry(
                group, textured, billboard, origin, scale, group_shift, exact_anchor, atlas_bounds,
            )
            if group.get("bounds_geometry") is not None:
                _, original_bounds, _ = read_geometry(
                    group["bounds_geometry"], textured, billboard, origin, scale, group_shift, exact_anchor,
                )
                points.extend(original_bounds)
            first = len(records)
            records.extend(geometry)
            row = group_words(points, (1 << group_shift) / 65536)
            rows.extend((*row, first, len(geometry), mat, int(billboard)))
            inventory.append(dict(name=group.get("name"), material=mat, billboard=billboard,
                                  triangles=triangles, meshlets=len(geometry)))
    spans = opaque_spans(rows, opaque_count, len(records))
    assets.bytes("MAP_OPAQUE_SPANS", struct.pack(f"<{len(spans)}H", *spans))
    packed, clusters, cluster_counts = cluster_groups(rows)
    ranks, rank_sectors, pitch_thresholds = alpha_order.build(packed, opaque_count)
    if range_limit:
        ranks, rank_sectors = bytes(128), 1
    assets.bytes('MAP_ALPHA_RANKS', ranks)
    alpha_triangles = b''
    if combined and visibility == 'precise':
        original_alpha = Path(map_path).parent / 'scene.zip'
        with zipfile.ZipFile(original_alpha) as package:
            alpha_source = json.loads(package.read('scene.json'))
        assets.sources.add(original_alpha)
        alpha_triangles = alpha_order.triangle_bounds(alpha_source, origin, scale)
    assets.bytes('MAP_ALPHA_TRIANGLE_BOUNDS', alpha_triangles or bytes(128))
    ring = None
    if route_input is not None:
        ring = route_ring.build_ring(route_input[0], packed, opaque_count, origin, scale, display,
                                     include_blended=True)
        assets.bytes("MAP_RING_GROUP_DATA", struct.pack(f"<{len(ring[0])}H", *ring[0]))
    # Match the spatial cluster count and keep the runtime chunk division a shift.
    chunk_groups = CLUSTER_GROUPS
    scratch_words = max(CLUSTER_GROUPS * GROUP_WORDS, chunk_groups * route_ring.RING_WORDS)
    chunk_directory = [0] if ring is None else ring_chunks(ring[0], chunk_groups)
    if ring is not None:
        ring[2].update(coarse_chunk_groups=chunk_groups,
                       coarse_chunk_count=len(chunk_directory) // CLUSTER_WORDS,
                       coarse_chunk_bytes=len(chunk_directory) * 2,
                       scope="all static candidate metadata; no command reordering")
    location_cells, location_lists, location = route_ring.build_location_grid(
        [] if ring is None else ring[1], scale, 0 if ring is None else ring[2]['camera_corridor'])
    if ring is not None:
        ring[2]['location_grid'] = location
    command_ring, command_index, command_pages = prepared_ring(
        rows, opaque_count, ring, shift, strict=recording == 'prepared')
    assets.bytes('MAP_OPAQUE_RING', struct.pack(f'<{len(command_ring)}H', *command_ring))
    mesh_asset(assets, records)
    assets.bytes("MAP_GROUP_DATA", struct.pack(f"<{len(packed)}H", *packed))
    cameras, camera_fps, camera_loop_ms = camera_path.expand(camera_path.read(camera_data))
    camera_words = [w for camera in cameras for w in view_words(camera, origin, scale)]
    assets.bytes("MAP_CAMERA_DATA", struct.pack(f"<{len(camera_words)}H", *camera_words))
    if hybrid:
        if ring is None or recording != 'prepared' or policy == 0:
            raise ValueError('coarse-sphere requires Prepared recording, culling and a route')
        if not unit_pvs:
            pvs, pvs_info = view_pvs.build_coarse(ring[0], location, scale,
                                                 location_cells, location_lists, ring[1])
    else:
        pvs, pvs_info = view_pvs.build([] if ring is None or range_limit else ring[0], location, scale,
                                      [location_lists[offset] != 0 for offset in location_cells])
    if not unit_pvs:
        assets.bytes('MAP_VIEW_PVS', pvs)
    range_info = dict(limit=0, pages=1, units=1, columns=1, rows=1,
                      origin_q16=[0,0], inverse_q16=65536, heading_first_sector=0,
                      plan_first_sector=0, plan_words=16, packed_ranges=False, shared_opaque=False)
    range_units, range_draws = [dict(first=0,count=0,page=0,kind=0)], [0,0,0,0]
    range_data = bytes(128)
    if range_limit:
        if recording != 'prepared' or ring is None or policy == 0:
            raise ValueError('bounded ranges require Prepared recording and a route')
        range_data, range_info, range_units, range_draws = range_pvs.build(
            rows, packed, inventory, opaque_count, material_words, ring, location,
            [location_lists[offset] != 0 for offset in location_cells], scale, shift,
            display, range_limit, layout,
            int(os.getenv('TANKRACER_RANGE_CELL','16')), layout_only=hybrid, shared_cutouts=shared_cutouts,
            separate_cutouts=unit_pvs, mark_group_slices=trim_range_depths)
        if incremental or unit_pvs:
            range_info['selection'] = selection
        if unit_pvs and (combined or dynamic_mode != 'none'):
            # The dynamic solid pass sits between the opaque and cutout ranges.
            range_info['limit'] = 29
            if prop_ring != 'off':
                # Reserve the shared setup and up to two prop ranges.
                range_info['limit'] -= 3
        if not hybrid:
            range_info['validated_camera_count'] = range_pvs.validate_cameras(camera_words, range_info, range_data)
    assets.bytes('MAP_RANGE_PLANS', range_data)
    assets.bytes('MAP_RANGE_DRAWS', struct.pack(f'<{len(range_draws)}H',*range_draws))
    unit_words = [v for u in range_units for v in (u['first'],u['count'],u['page'],u['kind'])]
    unit_data = unit_words if hybrid else [0]*4
    assets.bytes('MAP_RANGE_UNIT_DATA', struct.pack(f'<{len(unit_data)}H', *unit_data))
    select_index = [0]*len(inventory)
    if hybrid:
        for unit, value in enumerate(range_units):
            for identity in value['ids']:
                select_index[identity] = unit
    if unit_pvs:
        pvs, pvs_info = view_pvs.build_units(
            ring[0], location, scale, location_cells, location_lists, ring[1],
            select_index, len(range_units), display)
        if (combined and visibility == 'pvs' and not trim_range_depths
                and not shared_cutouts and range_info['shared_opaque']
                and not range_info['split_blocks'] and range_info['limit'] <= 26
                and len(range_units) <= 511 and pvs_info['block_count'] == 4):
            pvs, pvs_info = range_pvs.bake_pvs_roots(
                pvs, pvs_info, range_units, range_draws, material_words, range_info['limit'])
        assets.bytes('MAP_VIEW_PVS', pvs)
    if unit_depth_bounds:
        depths = range_pvs.unit_depth_bounds(packed, range_units)
        assets.bytes('MAP_UNIT_DEPTH_BOUNDS', depths)
        range_info['depth_bounds_bytes'] = len(depths)
    yaw_sectors = pvs_info.get('yaw_sectors', view_pvs.YAW_SECTORS)
    extra = "use crate::dsl_rt::*;\n"
    if not unit_depth_bounds:
        extra += 'pub const MAP_UNIT_DEPTH_BOUNDS:AssetBytes=MAP_RANGE_DRAWS;\n'
    props_info = None
    if prop_ring != 'off':
        if combined:
            props_input = Path(__file__).resolve().parent.parent / 'assets/england/opaque-props.zip'
            assets.sources.add(props_input)
        else:
            props_input = Path(os.environ['TANKRACER_PROP_RING_INPUT'])
        props_code, props_info = prop_ring_assets.build(
            assets, props_input, ring[1], ring[2], origin, scale,
            route_input[0]['source']['scene_sha256'], native_materials=combined,
            excluded_rows=live_fragment_assets.shatter_objects(fragment_catalog)
            if combined and fragment_catalog is not None else ())
        extra += props_code
    else:
        extra += prop_ring_assets.disabled()
    candidates = os.getenv('TANKRACER_CANDIDATES', 'route')
    if candidates not in ('clusters', 'route'):
        raise ValueError('candidates must be clusters or route')
    if visibility == 'pvs' and (not pvs_info['enabled'] or candidates != 'route'
                                or not policy or (range_limit and not unit_pvs)):
        raise ValueError('PVS-only visibility requires fine route PVS with the cull policy')
    safe_corridor = 0 if ring is None else max(0, ring[2]['camera_corridor'] - scale)
    constants = dict(
        MAP_PVS_ENABLED=int(pvs_info['enabled']),
        MAP_PVS_ONLY=int(visibility == 'pvs'),
        MAP_PVS_COARSE=int(hybrid and not unit_pvs),
        MAP_PVS_UNITS=int(unit_pvs),
        MAP_PVS_BAKED=int(bool(pvs_info.get('baked_ranges'))),
        MAP_PVS_MASK_WORDS=pvs_info['mask_words'],
        MAP_PVS_ROOT_SHIFT=pvs_info['root_sector_shift'],
        MAP_PVS_MASK_BLOCKS=pvs_info['block_count'],
        MAP_PVS_HEADING_FIRST_SECTOR=pvs_info['heading_first_sector'],
        MAP_PVS_ROOT_FIRST_SECTOR=pvs_info['root_first_sector'],
        MAP_PVS_BLOCK_FIRST_SECTOR=pvs_info['block_first_sector'],
        MAP_PVS_YAW_SECTORS=yaw_sectors,
        ALPHA_RANK_SECTORS=rank_sectors,
        ALPHA_PITCH_COUNT=len(alpha_order.PITCH_DEGREES),
        ALPHA_TRIANGLE_COUNT=len(alpha_triangles) // 16,
        TANKRACER_ROUTE_CANDIDATES=int(candidates == 'route'),
        RING_GROUP_WORDS=route_ring.RING_WORDS, RING_SEGMENT_WORDS=route_ring.SEGMENT_WORDS,
        RING_CHUNK_GROUPS=chunk_groups,
        ROUTE_LOCATION_GRID=int(location['enabled']),
        ROUTE_LOCATION_COLUMNS=location['columns'], ROUTE_LOCATION_ROWS=location['rows'],
        ROUTE_LOCATION_ORIGIN_X_LOW=location['origin_q16'][0] & 65535,
        ROUTE_LOCATION_ORIGIN_X_HIGH=(location['origin_q16'][0] >> 16) & 65535,
        ROUTE_LOCATION_ORIGIN_Z_LOW=location['origin_q16'][1] & 65535,
        ROUTE_LOCATION_ORIGIN_Z_HIGH=(location['origin_q16'][1] >> 16) & 65535,
        ROUTE_LOCATION_END_X_LOW=location['end_q16'][0] & 65535,
        ROUTE_LOCATION_END_X_HIGH=(location['end_q16'][0] >> 16) & 65535,
        ROUTE_LOCATION_END_Z_LOW=location['end_q16'][1] & 65535,
        ROUTE_LOCATION_END_Z_HIGH=(location['end_q16'][1] >> 16) & 65535,
        ROUTE_LOCATION_INVERSE_LOW=location['inverse_step_q16'] & 65535,
        ROUTE_LOCATION_INVERSE_HIGH=(location['inverse_step_q16'] >> 16) & 65535,
        MAP_RING_ACCEPT_LOW=q16(safe_corridor)[0], MAP_RING_ACCEPT_HIGH=q16(safe_corridor)[1],
        MAP_RING_ACCEPT_SQUARED_LOW=q16(safe_corridor * safe_corridor)[0],
        MAP_RING_ACCEPT_SQUARED_HIGH=q16(safe_corridor * safe_corridor)[1],
        TANKRACER_REUSE=int(recording == 'reuse'),
        TANKRACER_PREPARED=int(recording == 'prepared'),
        MAP_SHARED_OPAQUE_STATE=int(len({(m.get('texture'), m.get('clamp', False),
                                           m.get('rgba', m.get('blend', False)), m.get('mipmaps', False), m.get('atlas_grid_log2', 0))
                                          for m in materials if not m.get('blend', False)}) == 1),
        OPAQUE_MASK_WORDS=((len(range_units)+15)//16 if hybrid else max(1, (opaque_count + 15) // 16) if recording == 'prepared'
                           else (len(records) + 15) // 16),
        OPAQUE_DRAW_WORDS=4 if recording == 'prepared' else 3,
        TANKRACER_POLICY=policy, GROUP_COUNT=len(inventory), GROUP_WORDS=GROUP_WORDS,
        GROUP_SCRATCH_WORDS=scratch_words, OPAQUE_COUNT=opaque_count,
        CLUSTER_COUNT=len(cluster_counts), CLUSTER_WORDS=CLUSTER_WORDS,
        CAMERA_COUNT=len(cameras),
        CAMERA_FPS=camera_fps, CAMERA_LOOP_MS=camera_loop_ms,
        RING_SEGMENT_COUNT=0 if ring is None else ring[2]["segment_count"],
        RING_GROUP_COUNT=0 if ring is None else ring[2]["group_count"],
        MAP_FAR_LOW=q16(far)[0], MAP_FAR_HIGH=q16(far)[1],
        MAP_DISPLAY_LOW=q16(display)[0], MAP_DISPLAY_HIGH=q16(display)[1],
    )
    for name, value in constants.items():
        extra += f"pub const {name}:u16={value};\n"
    if incremental:
        # Compact group centers use units of 1/128. Integer bounds on their
        # world-space coordinates give exact integer products in the motion test.
        centers = [ring[0][axis::route_ring.RING_WORDS] for axis in range(3)]
        center_bounds = [(math.floor(min(map(route_ring.signed, axis)) / 128),
                          math.ceil(max(map(route_ring.signed, axis)) / 128))
                         for axis in centers]
    else:
        center_bounds = [(0, 0)] * 3
    for name, (low, high) in zip('XYZ', center_bounds):
        extra += f'pub const RANGE_CENTER_{name}:i16={(low + high) // 2};\n'
        extra += f'pub const RANGE_EXTENT_{name}:u16={(high - low + 1) // 2};\n'
    range_constants = dict(RANGE_HYBRID=int(hybrid), RANGE_SHARED_CUTOUT=int(shared_cutouts),
        RANGE_INCREMENTAL=int(incremental), RANGE_CHUNKS=len(chunk_directory) // CLUSTER_WORDS,
        RANGE_LIMIT=range_info['limit'], RANGE_COLUMNS=range_info['columns'],
        RANGE_ROWS=range_info['rows'], RANGE_HEADING_FIRST=range_info['heading_first_sector'],
        RANGE_PLAN_FIRST=range_info['plan_first_sector'], RANGE_PLAN_WORDS=range_info['plan_words'],
        RANGE_PACKED=int(range_info['packed_ranges']),
        RANGE_SHARED_OPAQUE=int(range_info['shared_opaque']),
        RANGE_ORIGIN_X_LOW=range_info['origin_q16'][0]&65535,
        RANGE_ORIGIN_X_HIGH=(range_info['origin_q16'][0]>>16)&65535,
        RANGE_ORIGIN_Z_LOW=range_info['origin_q16'][1]&65535,
        RANGE_ORIGIN_Z_HIGH=(range_info['origin_q16'][1]>>16)&65535,
        RANGE_INVERSE_LOW=range_info['inverse_q16']&65535,
        RANGE_INVERSE_HIGH=(range_info['inverse_q16']>>16)&65535)
    for name,value in range_constants.items():
        extra += f'pub const {name}:u16={value};\n'
    extra += f'pub const RANGE_PAGES:usize={range_info["pages"]};\n'
    if range_limit:
        # Prepared draws share the pass's View and Scene. Each draw can append
        # at most one 128-byte World sector, which includes the material response.
        # Slice marks and finish only change the command stream.
        draws_by_page = [0] * range_info['pages']
        for unit in range_units:
            draws_by_page[unit['page']] += unit['count']
        page_push_bytes = [min(65408, count * 128) for count in draws_by_page]
        storage_bytes = sum(8192 + size for size in page_push_bytes)
        range_info['prepared_push_bytes'] = page_push_bytes
    else:
        page_push_bytes = [65408]
        storage_bytes = (len(command_pages)-1) * 40960
    extra += 'pub fn map_range_push_bytes(page:u16)->u16 {\n'
    for page, size in enumerate(page_push_bytes[:-1]):
        extra += f'    if page == {page} {{ return {size}; }}\n'
    extra += f'    {page_push_bytes[-1]}\n}}\n'
    extra += f'pub const PREPARED_STORAGE_BYTES:usize={storage_bytes};\n'
    extra += f'pub const RANGE_UNITS:u16={len(range_units)};\n'
    extra += f'pub const MAP_TRIM_RANGE_DEPTHS:u16={int(trim_range_depths)};\n'
    split_blocks = range_info.get('split_blocks', [])
    extra += f'pub const RANGE_SPLIT_WORDS:u16={sum(2 for _ in split_blocks)};\n'
    extra += word_table('MAP_RANGE_SPLIT_BLOCKS',
                        [v for ids in split_blocks for v in (ids[0], ids[-1]+1)] or [0])
    extra += word_table('MAP_RANGE_UNITS', [0]*4 if hybrid else unit_words)
    # The fallback maps group IDs to Prepared units. Store eight ten-bit IDs in
    # five words to leave room for both live command lists in the selection bank.
    packed_ids = hybrid and max(select_index, default=0) < 1024
    extra += f'pub const MAP_PACKED_SELECT_IDS:u16={int(packed_ids)};\n'
    if packed_ids:
        compact = []
        for first in range(0, len(select_index), 8):
            ids = (select_index[first:first + 8] + [0] * 8)[:8]
            compact.extend((ids[i] & 255) | ((ids[i + 1] & 255) << 8) for i in range(0, 8, 2))
            compact.append(sum((unit >> 8) << (i * 2) for i, unit in enumerate(ids)))
        extra += word_table('MAP_RANGE_SELECT_INDEX', compact)
    else:
        extra += word_table('MAP_RANGE_SELECT_INDEX', select_index if hybrid else [0])
    page_first = [
        next(i for i,u in enumerate(range_units) if u['page']==page)
        for page in range(range_info['pages'])] + [len(range_units)]
    extra += word_table('MAP_RANGE_PAGE_FIRST', page_first)
    # Each page has at most ceil(units / 2) disjoint visible runs.
    run_words = sum(2 * ((end - first + 1) // 2)
                    for first, end in zip(page_first, page_first[1:]))
    extra += f'pub const RANGE_RUN_WORDS:u16={run_words};\n'
    extra += word_table('MAP_RANGE_PAGE_GROUP',[
        next(u.get('group', 0) for u in range_units if u['page']==page)
        for page in range(range_info['pages'])])
    extra += word_table('MAP_RANGE_PAGE_KIND',[
        next(u['kind'] for u in range_units if u['page']==page)
        for page in range(range_info['pages'])])
    extra += f"pub const MAP_PREPARED_PAGES:usize={len(command_pages) - 1};\n"
    extra += word_table('MAP_OPAQUE_RING_INDEX', [0] if hybrid else command_index)
    extra += word_table('MAP_OPAQUE_RING_PAGE', command_ring[4::5] if recording == 'prepared' and not hybrid else [0])
    extra += word_table('MAP_PREPARED_PAGE_FIRST', command_pages)
    extra += word_table('MAP_ALPHA_PITCH_THRESHOLDS', pitch_thresholds)
    extra += word_table('MAP_PVS_QUADRANT', [w for i in range(yaw_sectors//4+1)
                         for v in (math.sin(i*2*math.pi/yaw_sectors), math.cos(i*2*math.pi/yaw_sectors))
                         for w in q16(v)])
    extra += word_table("MAP_CLUSTERS", clusters)
    extra += word_table("MAP_RING_SEGMENTS", [0] if ring is None else ring[1])
    extra += word_table("MAP_RING_CHUNKS", chunk_directory)
    extra += word_table("MAP_ROUTE_LOCATION_CELLS", location_cells)
    extra += word_table("MAP_ROUTE_LOCATION_LISTS", location_lists)
    if ring is None:
        extra += "pub const MAP_RING_GROUP_DATA:AssetBytes=MAP_GROUP_DATA;\n"
    extra += material_code
    cutouts = [i for i in range(opaque_count, len(inventory))
               if material_words[inventory[i]['material'] * 4 + 1] & 8]
    cutout_ranks = [0]
    # Hybrid selection takes cutouts from Prepared ranges in draw order.
    if not hybrid:
        cutouts.sort(key=lambda i: (material_words[inventory[i]['material'] * 4], i))
        cutout_ranks = [0] * max(1, len(inventory) - opaque_count)
        for rank, identity in enumerate(cutouts):
            cutout_ranks[identity - opaque_count] = rank
    extra += f'pub const MAP_CUTOUT_COUNT:u16={len(cutouts)};\n'
    extra += word_table('MAP_CUTOUT_RANKS', cutout_ranks)
    dynamic_info = dict(scope='none')
    if combined:
        dynamic_code, dynamic_info = live_assets.build(
            assets, Path(__file__).resolve().parent.parent / 'assets/england',
            props_info['object_rows'] if props_info else (), player_aerial, player_mesh_vertices,
            fragment_catalog, track_travel, scale)
        extra += dynamic_code
    elif dynamic_mode != 'none':
        dynamic_code, dynamic_info = dynamic_assets.build(
            assets, os.environ['TANKRACER_DYNAMIC_INPUT'], camera_data, len(cameras), scale)
        extra += dynamic_code
    else:
        extra += dynamic_assets.disabled(len(cameras))
    extra += word_table('MAP_LIVE_ORIGIN', [word for axis in origin for word in q16(axis * scale)])
    lo, hi = q16(scale)
    centered = all(q16(axis * scale) == (0, 0) for axis in origin)
    extra += f"pub const MAP_SCALE_LO: u16 = {lo};\npub const MAP_SCALE_HI: u16 = {hi};\n"
    extra += f"pub const MAP_CENTERED: bool = {str(centered).lower()};\n"
    stage = dict(bytes=0)
    if combined:
        fragment_scratch = dynamic_info['fragment_scratch_words']
        if fragment_scratch and (fragment_scratch > scratch_words or not unit_pvs):
            raise ValueError('live fragments must fit the Prepared selection group scratch')
        if dynamic_info['vehicle_scratch_words'] > scratch_words or not unit_pvs:
            raise ValueError('live vehicle mesh updates must fit the Prepared selection group scratch')
        if dynamic_info['surface_scratch_words'] > scratch_words or not unit_pvs:
            raise ValueError('live surfaces must fit the Prepared selection group scratch')
        if dynamic_info['alpha_profile_words'] > scratch_words or not unit_pvs:
            raise ValueError('live alpha face bounds must fit the Prepared selection group scratch')
        if scratch_words < 16 * 22:
            raise ValueError('sixteen chimney sprites must fit the Prepared selection group scratch')
        pvs_words = 14 if hybrid and not unit_pvs else (pvs_info['block_count'] * 10 + yaw_sectors + 17) & ~15
        # Group reads, planning temporary ranges and live geometry use occur
        # in that order. The prior PVS mask persists in a separate slice.
        scratch = dict(groups=max(scratch_words, run_words), mask=constants['OPAQUE_MASK_WORDS'],
                       pvs=pvs_words, ranges=constants['OPAQUE_MASK_WORDS'])
        extra, stage = render_stage.prepare(assets, extra, hybrid, incremental,
                                            len(inventory), len(range_units), scratch, heap=True)
    else:
        extra, stage = render_stage.prepare(assets, extra, False, False, 0, 0)
    manifest = assets.write_manifest("tankracer_static.rs", sources=[__file__, export_route.__file__, route_ring.__file__, alpha_order.__file__, view_pvs.__file__, range_pvs.__file__, camera_path.__file__, dynamic_assets.__file__, live_assets.__file__, prop_ring_assets.__file__, render_stage.__file__], extra=extra)
    manifest.update(candidate_source=candidates, static_visibility=visibility, render_stage=stage,
                    map_sha256=hashlib.sha256(map_data).hexdigest(),
                    dynamic=dynamic_info,
                    view_pvs=pvs_info,
                    range_pvs=range_info,
                    camera_sha256=hashlib.sha256(camera_data).hexdigest(),
                    camera_playback=dict(frames_per_second=camera_fps, loop_ms=camera_loop_ms),
                    origin=origin, render_scale=scale, position_shift=shift, display_distance=display,
                    selection=dict(group_record_bytes=GROUP_WORDS * 2,
                                   group_asset_bytes=len(packed) * 2,
                                   cluster_count=len(cluster_counts),
                                   cluster_directory_bytes=len(clusters) * 2,
                                   group_scratch_bytes=scratch_words * 2,
                                   cluster_groups=cluster_counts, camera_asset_bytes=len(camera_words) * 2),
                    groups=inventory, camera_cases=[c.get("label", str(i))
                                                   for i, c in enumerate(cameras, 1)])
    if props_info is not None:
        manifest["prop_ring"] = props_info
    if "billboard_position_shift" in source or "billboard_exact_anchor" in source:
        manifest["billboard_encoding"] = dict(position_shift=billboard_shift,
                                               exact_anchor=exact_anchor)
    if route_input is not None:
        route, route_hash = route_input
        result = write_json_atomic(output / "route.json", pack_route(route, origin, scale))
        ring_result = write_json_atomic(output / "route-ring.json", ring[2])
        manifest["route_ring"] = dict(file="route-ring.json", group_count=ring[2]["group_count"],
                                      max_candidates=ring[2]["max_candidates"], **ring_result)
        manifest["route"] = dict(file="route.json", input_sha256=route_hash,
                                 points=len(route["points"]), main_loop=len(route["main_loop"]), **result)
    write_json_atomic(output / "assets.json", manifest, indent=2)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--route", type=Path, help="optional authored tankracer.route.v1 JSON")
    try:
        args = parser.parse_args()
        build(args.output, args.route)
    except (ValueError, TypeError, KeyError, OSError, zipfile.BadZipFile) as error:
        parser.exit(1, f"static map: {error}\n")
