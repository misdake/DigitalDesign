"""Link native opaque props and one conservative circular span per route segment."""
import hashlib
import json
import math
import struct
import zipfile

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


def build(assets, path, directory, route, origin, scale, scene_sha256):
    with zipfile.ZipFile(path) as archive:
        source = json.loads(archive.read('props.json'))
        if (source['format'], source['scene'], source['scale']) != (
                'tankracer.opaque-props.v1', 'ENGLAND/ENGB', scale):
            raise ValueError('opaque props must match the selected ENGLAND scene and scale')
        if source['scene_sha256'] != scene_sha256:
            raise ValueError('prop and route assets must come from the same authored scene')
        if len(directory) != route['segment_count'] * SEGMENT_WORDS:
            raise ValueError('invalid prop route directory')
        props, spans = selection(source['props'], directory, origin, scale, route['camera_corridor'])
        if not 0 < len(props) < 256 or len({p['id'] for p in props}) != len(props):
            raise ValueError('invalid prop identities or ring size')
        meshlets = source['meshlets']
        assets.mesh('PROP_MESH', archive.read('mesh.bin'), 0, meshlets, source['mesh_relocations'])
        atlas, = source['textures']
        grid = atlas['grid_log2']
        if not 1 <= grid <= 3 or len(atlas['regions']) < 2:
            raise ValueError('prop ring requires a single clamped RGB565 atlas')
        assets.texture('PROP_ATLAS', archive.read(atlas['file']), atlas['size'], 'Rgb565', mipmaps=True)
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
            draws.extend((meshlet, count, r | g << 8, b))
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
pub fn race_prop_sector()->u16 {{ RACE_PROP_STORAGE.first_sector() }}
'''
    for name, words in (('PROP_RING_SPANS', [v for span in spans for v in span]),
                        ('PROP_RING_DRAWS', draws)):
        code += f'pub static {name}:Buf<u16,{len(words)}>=Buf::new([{",".join(map(str, words))}]);\n'
    code += 'pub fn race_prop_atlas()->TextureDesc { PROP_ATLAS }\n'
    info = dict(source_sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                origin=origin, scale=scale, props=[p['id'] for p in props], excluded=source['excluded'],
                spans=spans, maximum_selected=max(count for _, count in spans),
                table_bytes=len(spans) * 4, pose_bytes=len(rows) * 2, prepared_bytes=storage,
                atlas=dict(size=atlas['size'], grid_log2=grid, sources=len(atlas['regions'])),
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
pub static PROP_RING_SPANS:Buf<u16,1>=Buf::new([0]);
pub static PROP_RING_DRAWS:Buf<u16,1>=Buf::new([0]);
pub fn race_prop_atlas()->TextureDesc { halt(0x7e10); }
pub fn race_prop_sector()->u16 { halt(0x7e10); }
'''
