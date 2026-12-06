"""Link native opaque props and one conservative circular span per route segment."""
import hashlib
import json
import math
import struct
import zipfile

from dynamic_assets import native_directory, native_payload
from route_ring import SEGMENT_WORDS, covering_span, distance_squared, native_fixed, split_span


COMMAND_SECTORS = 32
MOCK_PROP_ID = 132
MOCK_FRAME = 300
MOCK_X = 0.5


def selection(props, directory, origin, scale, corridor):
    segments = []
    for at in range(0, len(directory), SEGMENT_WORDS):
        a = tuple(native_fixed(directory, at + k) / 65536 for k in (2, 4))
        b = tuple(p + native_fixed(directory, at + k) / 65536 for p, k in zip(a, (6, 8)))
        segments.append((a, b))

    def center(prop):
        return tuple((prop['position_q10'][k] / 1024 - origin[k]) * scale for k in (0, 2))

    def key(prop):
        _, segment, t = min((dist, i, t) for i, (a, b) in enumerate(segments)
                            for dist, t in [distance_squared(center(prop), a, b)])
        return segment, t, prop['id']

    props = sorted(props, key=key)
    # Start the physical buffer at the closing arc. The traversal still
    # follows route order through the finish line and into the first sector.
    props = props[-1:] + props[:-1]
    limits = []
    for prop in props:
        radius = prop['radius'] * scale
        depth = prop['distance'] * scale + radius
        # XZ distance is at most the 3D length of a center accepted by the
        # existing camera-space sphere test, independent of heading and pitch.
        limit = math.hypot(depth, depth * .8 + radius, depth * .5 + radius)
        limits.append(limit + corridor + MOCK_X + 1 / 64)
    spans = []
    for a, b in segments:
        required = [i for i, prop in enumerate(props)
                    if distance_squared(center(prop), a, b)[0] <= limits[i] ** 2]
        start, count = covering_span(required, len(props))
        included = {i for first, length in split_span(start, count, len(props))
                    for i in range(first, first + length)}
        if not set(required).issubset(included):
            raise ValueError('prop ring excludes a conservative candidate')
        spans.append((start, count))
    return props, spans


def restore_uvs(mesh, at, source, original):
    if (mesh[at:at + 2] != source[original:original + 2]
            or mesh[at + 3:at + 32] != source[original + 3:original + 32]):
        raise ValueError('prop meshlet layout differs from the authored batch')
    count, triangles, _, index = struct.unpack_from('<4B', mesh, at)
    at += 128
    original += 128
    indices = (index & 127) * 8
    end = indices + (triangles + 2) // 3 * 8
    if mesh[at + indices:at + end] != source[original + indices:original + end]:
        raise ValueError('prop triangle order differs from the authored batch')
    for vertex in range(count & 127):
        dst, src = at + vertex * 12, original + vertex * 12
        if mesh[dst:dst + 8] != source[src:src + 8]:
            raise ValueError('prop vertex geometry or color differs from the authored batch')
        mesh[dst + 8:dst + 12] = source[src + 8:src + 12]


def link_native_materials(assets, path, props, mesh):
    scene_path = path.with_name('dynamic-scene.zip')
    roles_path = path.with_name('live-models.json')
    assets.sources.update((scene_path, roles_path))
    roles = json.loads(roles_path.read_bytes())
    mesh_offsets = dict(props['mesh_relocations'])
    slots = {}
    bindings = []
    texture_bytes = 0
    with zipfile.ZipFile(scene_path) as package:
        scene = json.loads(package.read('native.json'))
        if (scene['format'], scene['scope'], scene['info']['source_sha256'], scene['render_scale']) != (
                'tankracer.native-scene.v1', 'scene', roles['source_sha256'], props['scale']):
            raise ValueError('prop material source does not match the native scene')
        resources = native_directory(scene)
        models = list(struct.iter_unpack('<5H', native_payload(package, resources['DYN_MODELS'])))
        draws = list(struct.iter_unpack('<8H', native_payload(package, resources['DYN_DRAWS'])))
        geometry = resources['DYN_MESH']
        source = native_payload(package, geometry)
        offsets = dict(geometry['sector_pointers'])
        for model, batches in enumerate(props['models']):
            shape, = {prop['shape'] for prop in props['props'] if prop['model'] == model}
            model_id = roles['prop_models'][shape]
            first, count, mask, _, _ = models[model_id]
            if (count, mask) != (len(batches), 1):
                raise ValueError(f'{shape} does not have the authored opaque draw ranges')
            for (meshlet, span, material), draw in zip(batches, draws[first:first + count], strict=True):
                original, size, texture, rg, ba, phase, _, _ = draw
                _, r, g, b, a = props['materials'][material]
                if (span, r | g << 8, b | a << 8, 0) != (size, rg, ba, phase) or not texture:
                    raise ValueError(f'{shape} does not have the authored opaque material')
                for i in range(span):
                    dst = mesh_offsets[(meshlet + i) * 4]
                    src = offsets[geometry['directory_offset'] + (original + i) * 4]
                    restore_uvs(mesh, dst, source, src)
                symbol = scene['textures'][texture - 1]
                if symbol not in slots:
                    desc = resources[symbol]
                    if desc['pixel_format'] != 'Rgb565' or not desc['mipmaps']:
                        raise ValueError(f'{shape} requires the authored RGB565 mip chain')
                    index = slots[symbol] = len(slots)
                    data = native_payload(package, desc)
                    assets.texture(f'PROP_TEXTURE_{index}', data, desc['size'], 'Rgb565', mipmaps=True)
                    texture_bytes += len(data)
                bindings.append(slots[symbol])
    return list(slots), bindings, texture_bytes


def build(assets, path, directory, route, origin, scale, scene_sha256, native_materials=False,
          excluded_rows=()):
    with zipfile.ZipFile(path) as archive:
        source = json.loads(archive.read('props.json'))
        if (source['format'], source['scene'], source['scale']) != (
                'tankracer.opaque-props.v1', 'ENGLAND/ENGB', scale):
            raise ValueError('opaque props must match the selected ENGLAND scene and scale')
        if source['scene_sha256'] != scene_sha256:
            raise ValueError('prop and route assets must come from the same authored scene')
        if len(directory) != route['segment_count'] * SEGMENT_WORDS:
            raise ValueError('invalid prop route directory')
        resident = [p for p in source['props'] if p['id'] - 1 not in excluded_rows]
        props, spans = selection(resident, directory, origin, scale, route['camera_corridor'])
        if not 0 < len(props) < 256 or len({p['id'] for p in props}) != len(props):
            raise ValueError('invalid prop identities or ring size')
        meshlets = source['meshlets']
        mesh = bytearray(archive.read('mesh.bin'))
        atlas, = source['textures']
        grid = atlas['grid_log2']
        if not 1 <= grid <= 3 or len(atlas['regions']) < 2:
            raise ValueError('prop ring requires a single clamped RGB565 atlas')
        atlas_info = dict(size=atlas['size'], grid_log2=grid, sources=len(atlas['regions']))
        if native_materials:
            textures, bindings, texture_bytes = link_native_materials(assets, path, source, mesh)
            names = [f'PROP_TEXTURE_{index}' for index in range(len(textures))]
            atlas_info = None
            grid = 0
        else:
            atlas_bytes = archive.read(atlas['file'])
            textures, names = ['PROP_ATLAS'], ['PROP_ATLAS']
            bindings = [0] * sum(map(len, source['models']))
            texture_bytes = len(atlas_bytes)
        assets.mesh('PROP_MESH', bytes(mesh), 0, meshlets, source['mesh_relocations'])
        if not native_materials:
            assets.texture('PROP_ATLAS', atlas_bytes, atlas['size'], 'Rgb565', mipmaps=True)
    if not 0 < len(names) <= 256:
        raise ValueError('prop texture slots must fit the draw record')
    draws = []
    model_ranges = []
    materials = source['materials']
    for model in source['models']:
        first = len(draws)
        for meshlet, count, material in model:
            if not 0 <= meshlet < meshlet + count <= meshlets or not 0 <= material < len(materials):
                raise ValueError('invalid prop mesh range or material')
            texture, r, g, b, a = materials[material]
            if texture != 1 or a != 255 or any(not 0 <= c <= 255 for c in (r, g, b)):
                raise ValueError('every prop draw must use the same opaque atlas')
            slot = bindings[len(draws) // 4]
            draws.extend((meshlet, count, r | g << 8, b | slot << 8))
        if not model:
            raise ValueError('empty prop model')
        model_ranges.append((first, len(model)))
    rows = []
    world_sectors = 0
    for prop in props:
        basis = prop['basis_q12']
        position = [round((v / 1024 - o) * scale * 65536)
                    for v, o in zip(prop['position_q10'], origin)]
        if len(basis) != 9 or len(position) != 3 or not 0 <= prop['model'] < len(model_ranges):
            raise ValueError('invalid prop pose or model identity')
        for axis in range(3):
            for value in [*(basis[axis + i] * 16 for i in (0, 3, 6)), position[axis]]:
                if not -(1 << 31) <= value < (1 << 31):
                    raise ValueError('prop matrix exceeds Q16.16')
                rows.extend((value & 65535, (value >> 16) & 65535))
        first, count = model_ranges[prop['model']]
        rows.extend((first, count))
        world_sectors += count
    mock = next((i for i, p in enumerate(props) if p['id'] == MOCK_PROP_ID), None)
    if mock is None:
        raise ValueError('the mock event refers to a prop outside the opaque ring')
    # The recorder retains World plus its Render/response payloads. Allow two
    # aligned sectors per draw, then verify the actual recorded CB bound.
    push_sectors = world_sectors * 2
    storage = (COMMAND_SECTORS + push_sectors) * 128
    assets.bytes('PROP_RING_DRAWS', struct.pack(f'<{len(draws)}H', *draws))
    assets.bytes('PROP_RING_ROUTE', struct.pack(f'<{len(spans) * 2}H',
                                              *(v for span in spans for v in span)))
    assets.bytes('PROP_RING_POSES', struct.pack(f'<{len(rows)}H', *rows))
    code = f'''mod static_buffer; use static_buffer::StaticBuffer;
pub const RACE_PROP_COUNT:u16={len(props)};
pub const PROP_COMMAND_SECTORS:u16={COMMAND_SECTORS};
pub const PROP_PUSH_SECTORS:u16={push_sectors};
pub const PROP_MOCK_SLOT:u16={mock};
pub const PROP_MOCK_FRAME:u16={MOCK_FRAME};
pub const PROP_ATLAS_GRID:u16={grid};
#[static_buffer]
pub const RACE_PROP_STORAGE:StaticBuffer=StaticBuffer::new({storage},128);
'''
    if native_materials:
        code += f'''#[static_buffer]
pub const RACE_PROP_STORAGE_ALT:StaticBuffer=StaticBuffer::new({storage},128);
pub fn race_prop_sector(second:bool)->u16 {{
    if second {{ RACE_PROP_STORAGE_ALT.first_sector() }} else {{ RACE_PROP_STORAGE.first_sector() }}
}}
'''
    else:
        code += 'pub fn race_prop_sector(second:bool)->u16 { RACE_PROP_STORAGE.first_sector() }\n'
    # The archive stores authored entity IDs. World collider rows are zero-based.
    object_ids = [prop['id'] - 1 for prop in props]
    code += f'pub static PROP_OBJECT_IDS:Buf<u16,{len(object_ids)}>=Buf::new([{",".join(map(str, object_ids))}]);\n'
    masks = {}
    for object_id in object_ids:
        if 0 <= object_id < 240:
            group = object_id >> 4
            masks[group] = masks.get(group, 0) | (1 << (object_id & 15))
    dirty_test = ' || '.join(f'(bits[{group}u16] & {mask}) != 0'
                             for group, mask in sorted(masks.items())) or 'false'
    code += f'pub fn race_props_dirty(bits:Array<u16>)->bool {{ {dirty_test} }}\n'
    code += f'static PROP_TEXTURES:Buf<TextureDesc,{len(names)}>=Buf::new([{",".join(names)}]);\n'
    code += 'pub fn race_prop_texture(slot:u16)->TextureDesc { PROP_TEXTURES[slot] }\n'
    info = dict(source_sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                origin=origin, scale=scale, props=[p['id'] for p in props], object_rows=object_ids,
                draw_counts=[model_ranges[p['model']][1] for p in props], excluded=source['excluded'],
                command_sectors=COMMAND_SECTORS, spans=spans, maximum_selected=max(count for _, count in spans),
                table_bytes=len(spans) * 4, pose_bytes=len(rows) * 2, prepared_bytes=storage,
                prepared_slot1_bytes=storage if native_materials else 0,
                atlas=atlas_info, textures=textures, texture_bytes=texture_bytes,
                mock_id=MOCK_PROP_ID, mock_frame=MOCK_FRAME)
    return code, info


def disabled():
    return '''pub const RACE_PROP_COUNT:u16=0;
pub const PROP_COMMAND_SECTORS:u16=0;
pub const PROP_PUSH_SECTORS:u16=0;
pub const PROP_MOCK_SLOT:u16=0;
pub const PROP_MOCK_FRAME:u16=0;
pub const PROP_ATLAS_GRID:u16=0;
pub const PROP_RING_POSES:AssetBytes=MAP_GROUP_DATA;
pub const PROP_MESH:MeshDesc=TRACK_MESH;
pub const PROP_RING_ROUTE:AssetBytes=MAP_GROUP_DATA;
pub static PROP_OBJECT_IDS:Buf<u16,1>=Buf::new([0]);
pub fn race_props_dirty(bits:Array<u16>)->bool { false }
pub const PROP_RING_DRAWS:AssetBytes=MAP_GROUP_DATA;
pub fn race_prop_texture(slot:u16)->TextureDesc { halt(0x7e10); }
pub fn race_prop_sector(second:bool)->u16 { halt(0x7e10); }
'''
