"""Load finished native GPU resources and emit their link-time declarations."""
import hashlib
import json
import os
import re
import struct
import zipfile
from pathlib import Path


# Use the immediate recorder when only a few groups are active.
WORLD_PALETTE_MIN_GROUPS = 8
WORLD_PALETTE_MAX_KEYS = 64


def native_directory(scene):
    directory = {}
    for row in scene['resources']:
        symbol = row['symbol']
        if not re.fullmatch(r'[A-Z][A-Z0-9_]*', symbol) or symbol in directory:
            raise ValueError('invalid or duplicate native resource symbol')
        directory[symbol] = row
    return directory


def native_payload(package, row):
    data = package.read(row['file'])
    if len(data) != row['bytes'] or hashlib.sha256(data).hexdigest() != row['sha256']:
        raise ValueError(f'native payload differs from its manifest for {row["symbol"]}')
    return data


def material_table(name, textures, colored=False):
    entries = ['UnlitMaterial::colored()'] if colored else []
    entries.extend(
        f'UnlitMaterial::textured({symbol},TextureAddressMode::ClampToEdge)'
        for symbol in textures
    )
    return (
        f'pub static {name}:Buf<UnlitMaterial,{len(entries)}>=Buf::new(['
        + ','.join(entries) + ']);\n'
    )


def depth_tint_run(rows, meshlet_count):
    if not 2 <= len(rows) <= 8:
        return False
    material = rows[0][2]
    if any(length != 1 or first >= meshlet_count or texture != material
           for first, length, texture, _, _ in rows):
        return False
    # Both ordinary tint and the runtime half-color form need a new World.
    half_colors = [((rg >> 1) & 0x7f7f, (ba & 0xff00) | ((ba & 255) >> 1))
                   for _, _, _, rg, ba in rows]
    return all(left != right for left, right in zip(half_colors, half_colors[1:]))


def binary_base_alpha(payload, size):
    # Native levels run smallest first. Filtered mip edges may have fractional alpha.
    base = payload[-max(512, size * size * 2):]
    return all((pixel & 15) in (0, 15) for pixel, in struct.iter_unpack('<H', base))


def is_mask_texture(texture, payload):
    return texture['pixel_format'] == 'Rgba4444' and binary_base_alpha(payload, texture['size'])


def phase_layout(models, draws, model_count, material_count, meshlet_count=None, *, cutout_materials=()):
    if len(models) != model_count * 10 or len(draws) % 16:
        raise ValueError('invalid native draw and model layout')
    batches = tuple(struct.iter_unpack('<8H', draws))
    packed_models = bytearray()
    packed_draws = bytearray()
    for first, count, mask, radius, distance in struct.iter_unpack('<5H', models):
        if first + count > len(batches):
            raise ValueError('model draw range exceeds its table')
        phases = [[], [], []]
        source_mask = 0
        for batch in batches[first:first + count]:
            if batch[2] >= material_count:
                raise ValueError('native draw uses an invalid material index')
            phase = batch[5]
            if phase >= len(phases):
                raise ValueError('invalid native draw phase')
            source_mask |= 1 << phase
            # Cutouts still blend at filtered edges, but solid texels write depth.
            if phase == 2 and batch[2] in cutout_materials and batch[4] >> 8 == 255:
                phase = 1
            phases[phase].append(batch[:5])
        if source_mask != mask:
            raise ValueError('model draw phase mask disagrees with its batches')
        start = len(packed_draws) // 10
        if (start + count) * 5 > 65535:
            raise ValueError('model draw batches exceed the runtime word offset')
        # Publish direct word starts so the recorder can select one range.
        opaque, cutout, alpha = map(len, phases)
        if meshlet_count is not None and (opaque | cutout | alpha) >= 0x0400:
            raise ValueError('native draw count exceeds the retained draw-count field')
        opaque_word, cutout_word = opaque, cutout
        if meshlet_count is not None:
            if depth_tint_run(phases[0], meshlet_count):
                opaque_word |= 0x8000
            if depth_tint_run(phases[1], meshlet_count):
                cutout_word |= 0x8000
        packed_models.extend(struct.pack('<8H', start * 5, (start + opaque) * 5,
                                         (start + opaque + cutout) * 5,
                                         opaque_word, cutout_word, alpha, radius, distance))
        for phase in phases:
            for batch in phase:
                packed_draws.extend(struct.pack('<5H', *batch))
    return packed_models, packed_draws


def fixed_frame(frame_count):
    fixed_frame = int(os.getenv('TANKRACER_REPLAY_FRAME', '65535'))
    if fixed_frame != 65535 and not 0 <= fixed_frame < frame_count:
        raise ValueError('replay-frame is outside the selected example')
    return fixed_frame


def select_ambient(package, scene, payloads, enabled):
    metadata = scene.get('instance_features')
    if metadata is None:
        raise ValueError('scene does not contain ambient instance identities')
    tags = package.read(metadata['file'])
    if (len(tags) != metadata['bytes'] or hashlib.sha256(tags).hexdigest() != metadata['sha256']
            or any(tag not in (0, 1, 2, 4) for tag in tags)):
        raise ValueError('invalid ambient instance identities')
    index = list(struct.iter_unpack('<HH', payloads['DYN_FRAME_INDEX']))
    if len(index) != scene['frame_count'] or sum(count for _, count in index) != len(tags):
        raise ValueError('ambient identities do not match the native instance directory')
    next_tag = 0
    capacity = 1
    kept_total = 0
    directory = bytearray()
    for block, symbol in enumerate(scene['frame_blocks']):
        original = payloads[symbol]
        filtered = bytearray()
        for offset, count in index[block * 32:(block + 1) * 32]:
            end = (offset + count * 16) * 2
            if end > len(original):
                raise ValueError('native instance range exceeds its block')
            start = len(filtered) // 2
            kept = 0
            for row in range(offset * 2, end, 32):
                tag = tags[next_tag]
                next_tag += 1
                if tag == 0 or enabled & tag:
                    filtered.extend(original[row:row + 32])
                    kept += 1
            directory.extend(struct.pack('<HH', start, kept))
            capacity = max(capacity, kept)
            kept_total += kept
        payloads[symbol] = filtered or bytes(128)
    payloads['DYN_FRAME_INDEX'] = directory
    return capacity, kept_total


def build(assets, path, camera_data, frame_count, scale):
    frame = fixed_frame(frame_count)
    effect_selection = os.getenv('TANKRACER_EFFECTS', 'all')
    if effect_selection not in ('all', 'none'):
        raise ValueError('effects must be all or none')
    ambient_option = os.getenv('TANKRACER_AMBIENT')
    ambient = int(ambient_option) if ambient_option is not None else 0
    if not 0 <= ambient <= 7:
        raise ValueError('ambient feature mask must fit three bits')
    with zipfile.ZipFile(path) as package:
        scene = json.loads(package.read('native.json'))
        effects = scene.get('effects') if effect_selection == 'all' else None
        if (scene['format'] != 'tankracer.native-scene.v1' or scene['scope'] not in ('vehicles', 'scene')
                or scene['camera_sha256'] != hashlib.sha256(camera_data).hexdigest()
                or scene['frame_count'] != frame_count or scene['render_scale'] != scale):
            raise ValueError('native resources must match the selected camera and scene scale')
        if not 0 < scene['model_count'] < 16384 or not 0 < scene['maximum_frame_instances'] <= 512:
            raise ValueError('native resource directory exceeds runtime capacity')
        layouts = native_directory(scene)
        symbols = {symbol: row['kind'] for symbol, row in layouts.items()}
        payloads = {symbol: native_payload(package, row) for symbol, row in layouts.items()}
        if symbols.get('DYN_MODELS') != 'bytes' or symbols.get('DYN_DRAWS') != 'bytes':
            raise ValueError('missing native model or draw table')
        blocks, textures = scene['frame_blocks'], scene['textures']
        if len(blocks) != (frame_count+31)//32 or any(symbols.get(s) != 'bytes' for s in blocks):
            raise ValueError('invalid native frame-block directory')
        if any(symbols.get(s) != 'texture' for s in textures):
            raise ValueError('invalid native texture directory')
        info = dict(scene['info'])
        instances = scene['maximum_frame_instances']
        if scene['scope'] == 'scene':
            if ambient_option is None and 'instance_features' not in scene:
                ambient = 7
            info['ambient_mask'] = ambient
        if ambient != 7 and scene['scope'] == 'scene':
            instances, kept = select_ambient(package, scene, payloads, ambient)
            info.update(maximum_frame_instances=instances, prepared_instances=kept,
                        frame_bytes=sum(len(payloads[symbol]) for symbol in blocks))
        cutout_materials = {i for i, symbol in enumerate(textures, 1)
                            if is_mask_texture(layouts[symbol], payloads[symbol])}
        payloads['DYN_MODELS'], payloads['DYN_DRAWS'] = phase_layout(
            payloads['DYN_MODELS'], payloads['DYN_DRAWS'], scene['model_count'], len(textures) + 1,
            cutout_materials=cutout_materials)
        extra = (f'pub const DYNAMIC_ENABLED:u16=1;\n'
                 f'pub const DYN_FIXED_FRAME:u16={frame};\n'
                 f'pub const DYN_INSTANCES:u16={instances};\n'
                 f'pub const DYN_MODEL_COUNT:u16={scene["model_count"]};\n')
        extra += f'pub static DYN_FRAME_BLOCKS:Buf<AssetBytes,{len(blocks)}>=Buf::new([' + ','.join(blocks) + ']);\n'
        extra += LIVE_MATERIALS_DISABLED
        extra += material_table('DYN_MATERIALS', textures, colored=True)
        extra += 'pub fn dynamic_materials()->Array<UnlitMaterial> { DYN_MATERIALS.as_array() }\n'
        if effects:
            if (effects['format'] != 'tankracer.native-effects.v3'
                    or effects['camera_sha256'] != scene['camera_sha256']
                    or effects['frame_count'] != frame_count
                    or effects['sample_stride'] not in (1, 2)
                    or effects['blend'] != 'SrcOver' or effects['depth'] != 'LessEqual'
                    or effects['depth_write'] or effects['screen_flash']
                    or effects.get('encoding') != 'resident-native-meshlets'
                    or effects['atlas_size'] != 256
                    or not 0 < effects['atlas_pages'] <= 8
                    or effects['atlas_pages'] != len(effects['textures'])):
                raise ValueError('native light resources violate the RCC rendering contract')
            extra += f'pub const FX_ENABLED:u16=1;\npub const FX_SAMPLE_STRIDE:u16={effects["sample_stride"]};\n'
            samples = (frame_count+effects['sample_stride']-1)//effects['sample_stride']
            if (symbols.get('FX_INDEX') != 'bytes' or symbols.get('FX_GROUPS') != 'bytes'
                    or symbols.get('FX_MESH') != 'mesh' or len(payloads['FX_INDEX']) != samples * 4):
                raise ValueError('invalid native light frame directory')
            if len(payloads['FX_GROUPS']) != layouts['FX_MESH']['meshlets'] * 8:
                raise ValueError('native light groups must correspond to the mesh directory')
            source = tuple(struct.iter_unpack('<4H', payloads['FX_GROUPS']))
            linked = bytearray()
            keys = {}
            placements = []
            end = 0
            for first, count in struct.iter_unpack('<HH', payloads['FX_INDEX']):
                if first != end or count > 64 or first + count > len(source):
                    raise ValueError('invalid native light frame range')
                rows = source[first:first + count]
                for _, _, low, high in rows:
                    linked.extend(struct.pack('<2H', low, high))
                for alpha, page, _, _ in rows:
                    if alpha > 255 or page >= effects['atlas_pages']:
                        raise ValueError('native light group uses an invalid atlas or alpha')
                    binding = (alpha << 8) | page
                    if count >= WORLD_PALETTE_MIN_GROUPS:
                        placements.append((len(linked), keys.setdefault(binding, len(keys))))
                    linked.extend(struct.pack('<H', binding))
                end += count
            if end != len(source) or end * 3 > 65535:
                raise ValueError('native light frames must address the complete mesh directory')
            if 0 < len(keys) <= WORLD_PALETTE_MAX_KEYS:
                for word, key in placements:
                    struct.pack_into('<H', linked, word, key)
                palette_min = WORLD_PALETTE_MIN_GROUPS
            else:
                keys.clear()
                palette_min = 65535
            payloads['FX_GROUPS'] = linked
            values=effects['textures']
            if any(symbols.get(s) != 'texture' for s in values):
                raise ValueError('invalid native light atlas directory')
            for symbol in values:
                row = layouts[symbol]
                if row['size'] != 256 or row['pixel_format'] != 'Rgba4444' or row['mipmaps']:
                    raise ValueError('native light atlas must be base-level RGBA4444')
            extra += f'pub const FX_ATLAS_COUNT:u16={len(values)};\n'
            extra += f'pub const FX_WORLD_COUNT:u16={len(keys)};\n'
            extra += f'pub const FX_WORLD_MIN_GROUPS:u16={palette_min};\n'
            if keys:
                extra += (f'pub static FX_WORLD_KEYS:Buf<u16,{len(keys)}>=Buf::new(['
                          + ','.join(map(str, keys)) + ']);\n')
                extra += 'pub fn effect_world_keys()->Array<u16> { FX_WORLD_KEYS.as_array() }\n'
                extra += f'pub static FX_WORLD_WORDS:Buf<u16,{len(keys)*6}>=Buf::new([0;{len(keys)*6}]);\n'
                extra += 'pub fn effect_world_words()->Array<u16> { FX_WORLD_WORDS.as_array() }\n'
            else:
                extra += 'pub fn effect_world_keys()->Array<u16> { halt(0x7d30); }\n'
                extra += 'pub fn effect_world_words()->Array<u16> { halt(0x7d30); }\n'
            extra += material_table('FX_MATERIALS', values)
            extra += 'pub fn effect_materials()->Array<UnlitMaterial> { FX_MATERIALS.as_array() }\n'
        else:
            extra += effects_disabled()
        if not effects:
            info.pop('effects', None)
        for row in scene['resources']:
            symbol = row['symbol']
            data = payloads[symbol]
            if not effects and symbol.startswith('FX_'):
                continue
            if row['kind'] == 'bytes':
                # Older replay packages include a vehicle compositing directory.
                if symbol != 'DYN_SHELL':
                    assets.bytes(symbol, data)
            elif row['kind'] == 'texture':
                assets.texture(symbol, data, row['size'], row['pixel_format'], mipmaps=row['mipmaps'])
            elif row['kind'] == 'mesh':
                assets.mesh(symbol, data, row['directory_offset'], row['meshlets'], row['sector_pointers'])
            else:
                raise ValueError('unknown native resource kind')
        info['source_sha256'] = hashlib.sha256(Path(path).read_bytes()).hexdigest()
        return extra, info


LIVE_MATERIALS_DISABLED = (
    'pub const LIVE_MESH_SLOT_ROWS:u16=0;\n'
    'pub const LIVE_MESH_RANGE_COUNT:u16=0;\n'
    'pub static LIVE_MESH_RANGES:Buf<u16,2>=Buf::new([0,0]);\n'
    'pub const LIVE_MESH_SLOTS:AssetBytes=MAP_GROUP_DATA;\n'
    'pub const LIVE_MESH_WRITE_COUNT:u16=0;\n'
    'pub const LIVE_MESH_WRITE_FIRST:u16=0;\n'
    'pub const LIVE_MESH_WRITE_MAP:AssetBytes=MAP_GROUP_DATA;\n'
    'pub const LIVE_MATERIALS:u16=0;\n'
    'pub const LIVE_UFO_BEAM:u16=65535;\n'
    'pub const LIVE_ROLLS0:u16=65535;\n'
    'pub const LIVE_ROLLS1:u16=65535;\n'
    'pub const LIVE_ROLLS_VERTEX_WORDS:u16=0;\n'
    'pub const LIVE_FIREBALL_TILE_PAIR:u16=65535;\n'
    'pub const LIVE_SHIELD_SOURCE_FACES:u16=0;\n'
    'pub const LIVE_SHIELD_OWNERS:u16=0;\n'
    'pub const LIVE_PICKUP_STYLE_COUNT:u16=0;\n'
    'pub const LIVE_PICKUP_LIGHT:u16=0;\n'
    'pub const LIVE_PICKUP_PRESET:u16=65535;\n'
    'pub const LIVE_PICKUP_PRESET_COUNT:u16=0;\n'
    'pub const LIVE_BAND_PRESET:u16=65535;\n'
    'pub const LIVE_PROJECTED_LIGHT_FACES:u16=0;\n'
    'pub const LIVE_ALPHA_WORDS:u16=0;\n'
    'pub fn live_shield_texture_sector()->u16 {0}\n'
    'pub fn init_live_materials(output:Array<UnlitMaterial>) {}\n'
    'pub fn live_pickup_light_base()->u16 {0}\n'
    'pub fn live_blast_quad_base()->u16 {0}\n'
    'pub const LIVE_TILED_SPRITE_DRAW_WORD:u16=65535;\n'
    'pub const LIVE_SMOKE_MESHLET_FIRST:u16=0;\n'
    'pub fn live_particle_tables()->u16{0}\n'
    'pub const LIVE_RESIDENT:bool=false;\n'
    'pub const LIVE_RAW:bool=false;\n'
    'pub const LIVE_RAY_MATERIAL:u16=0;\n'
    'pub const LIVE_SMOKE_MATERIAL_FIRST:u16=0;\n'
    'pub fn live_sprite_tile_base()->u16 {0}\n'
    'pub fn live_sprite_page(_index:u16)->u16 {0}\n'
    'pub fn live_blast_pages(_frame:u16)->u16 {0}\n'
)


def disabled(frame_count):
    # Compile-time constants keep the static benchmark's runtime path intact.
    return ('pub const DYNAMIC_ENABLED:u16=0;\npub const DYN_INSTANCES:u16=0;\n'
            f'pub const DYN_FIXED_FRAME:u16={fixed_frame(frame_count)};\n'
            'pub const DYN_MODEL_COUNT:u16=0;\n'
            'pub const DYN_MESH:MeshDesc=TRACK_MESH;\npub const DYN_DRAWS:AssetBytes=MAP_GROUP_DATA;\n'
            'pub const DYN_MODELS:AssetBytes=MAP_GROUP_DATA;\n'
            'pub const DYN_FRAME_INDEX:AssetBytes=MAP_GROUP_DATA;\n'
            'pub static DYN_FRAME_BLOCKS:Buf<AssetBytes,1>=Buf::new([MAP_CAMERA_DATA]);\n'
            'pub fn dynamic_materials()->Array<UnlitMaterial> { halt(0x7c02); }\n'
            ) + LIVE_MATERIALS_DISABLED + effects_disabled()


def effects_disabled():
    return ('pub const FX_ENABLED:u16=0;\npub const FX_SAMPLE_STRIDE:u16=1;\n'
            'pub const FX_INDEX:AssetBytes=DYN_FRAME_INDEX;\n'
            'pub const FX_GROUPS:AssetBytes=DYN_FRAME_INDEX;\n'
            'pub const FX_MESH:MeshDesc=DYN_MESH;\n'
            'pub const FX_ATLAS_COUNT:u16=0;\n'
            'pub const FX_WORLD_COUNT:u16=0;\n'
            'pub const FX_WORLD_MIN_GROUPS:u16=65535;\n'
            'pub fn effect_world_keys()->Array<u16> { halt(0x7d30); }\n'
            'pub fn effect_world_words()->Array<u16> { halt(0x7d30); }\n'
            'pub fn effect_materials()->Array<UnlitMaterial> { halt(0x7d00); }\n')
