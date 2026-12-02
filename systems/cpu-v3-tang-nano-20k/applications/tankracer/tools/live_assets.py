"""Link native ENGLAND models and private vehicle position records."""
import hashlib
import json
import struct
import zipfile

import alpha_order
import dynamic_assets
import live_fragment_assets
import live_sprite_assets
import live_track_assets
import spark_assets


def append_private_mesh(model_rows, draws, mesh, relocations, model, points, changed=None,
                        surface=False, reuse=False):
    """Keep native topology, draw ranges, materials and UVs in each mutable copy."""
    if not 0 < len(points) == len(set(map(tuple, points))):
        raise ValueError('invalid or ambiguous authored vertex positions')
    first, count, mask, radius, distance = struct.unpack_from('<5H', model_rows, model * 10)
    variant_draws = draws[first:first + count]
    if not reuse:
        model_rows.extend(struct.pack('<5H', len(draws), count, mask, radius, distance))
    vertex_map = [len(points) * 3, 0]
    for index, mesh_count, *material in variant_draws:
        if not surface and mesh_count != 1:
            raise ValueError('private vehicle draw must fit one native meshlet')
        entries = []
        start = index if reuse else len(relocations)
        for meshlet in range(index, index + mesh_count):
            offset = relocations[meshlet][1]
            size = (1 + struct.unpack_from('<H', mesh, meshlet * 4 + 2)[0]) * 128
            packet = mesh[offset:offset + size]
            x, y, z, shift = struct.unpack_from('<iiiI', packet, 16)
            step = 1 << shift
            if shift < 6 or (not surface and shift != 6) or any(v % step for v in (x, y, z)):
                raise ValueError('native packet needs the authored position grid')
            source = {}
            for i, point in enumerate(points):
                key = tuple(round(v * 64 / step) * step for v in point)
                source[key] = i * 3 if key not in source else None
            ids = []
            for i in range(packet[0]):
                packed, = struct.unpack_from('<I', packet, 128 + i * 12)
                point = tuple(base + ((packed >> (10 * axis)) & 1023) * step
                              for axis, base in enumerate((x, y, z)))
                author = source.get(point)
                if author is None:
                    raise ValueError('native model vertex has no unique authored vertex')
                ids.append(author)
            if changed is not None and changed.isdisjoint(ids):
                start = meshlet
                continue
            if reuse:
                entries.extend((offset // 128, len(ids), *ids))
                continue
            entries.extend((len(mesh) // 128, len(ids), *ids))
            directory = len(relocations) * 4
            struct.pack_into('<HH', mesh, directory, 0, size // 128 - 1)
            relocations.append((directory, len(mesh)))
            mesh.extend(packet)
        if not reuse:
            draws.append((start, mesh_count, *material))
        if surface:
            vertex_map[1] += 1
            vertex_map.extend((mesh_count, len(entries), *entries))
        elif entries:
            vertex_map[1] += 1
            vertex_map.extend(entries)
    return vertex_map


def alpha_faces(draws, mesh, offsets):
    """Recover the native alpha triangles that delimit light runs."""
    seen = set()
    for first, count, _, _, _, phase, *_ in draws:
        if phase != 2:
            continue
        for index in range(first, first + count):
            base = offsets[index * 4]
            count_vertices, count_triangles, _, index_offset = struct.unpack_from('<4B', mesh, base)
            x, y, z, shift = struct.unpack_from('<iiiI', mesh, base + 16)
            data = base + 128
            vertices = []
            for vertex in range(count_vertices):
                pos, = struct.unpack_from('<I', mesh, data + vertex * 12)
                vertices.append(tuple(v + (((pos >> (axis * 10)) & 1023) << shift)
                                      for axis, v in enumerate((x, y, z))))
            for face in range(count_triangles):
                packed, = struct.unpack_from('<Q', mesh, data + ((index_offset & 127) + face // 3) * 8)
                packed >>= 18 * (face % 3)
                points = [vertices[(packed >> (6 * i)) & 63] for i in range(3)]
                key = tuple(sorted(points))
                if key not in seen:
                    seen.add(key)
                    yield points, 1 << shift


def surface_models(output, placed):
    """Map visible deformable objects to the original local geometry catalog."""
    if output is None:
        return []
    geometry_path = output / 'player-mesh-catalog.bin'
    geometry = geometry_path.read_bytes()
    word = lambda i: struct.unpack_from('<H', geometry, i * 2)[0]
    if (word(0), word(1)) != (0x4d52, 1):
        raise ValueError('unsupported live mesh catalog')
    directory = word(7)
    if word(2) > (len(geometry) // 2 - directory) // 8:
        raise ValueError('invalid live mesh catalog directory')
    deform = (output / 'deform-bound.bin').read_bytes()
    identities = (output / 'deform-mesh-ids.bin').read_bytes()
    if len(identities) % 2:
        raise ValueError('truncated deformable mesh binding')
    models = []
    for row, (slot,) in enumerate(struct.iter_unpack('<H', identities)):
        obj, count = struct.unpack_from('<HH', deform, row * 80)
        if obj not in placed:
            raise ValueError(f'deformable object {obj} has no authored render model')
        entry = directory + slot * 8
        start = (word(entry + 4) | word(entry + 5) << 16) + 10
        if word(entry) != count:
            raise ValueError(f'deformable object {obj} does not match its catalog vertices')
        points = list(struct.iter_unpack('<3h', geometry[start * 2:(start + count * 3) * 2]))
        if len(points) != count:
            raise ValueError('truncated deformable model geometry')
        models.append((obj, row, points))
    return models

def blast_band_shapes(assets, sine_path):
    sine = struct.unpack('<20480h', sine_path.read_bytes())
    # Start at radius 10, grow by 45 per game millisecond and release above 20480.
    # The 33, 33, 34 ms schedule allows three phases at birth.
    radii = set()
    for phase in range(3):
        age = 0
        while True:
            elapsed = (phase + age) * 100 // 3 - phase * 100 // 3
            inner = 10 + 45 * elapsed
            if inner > 20480:
                break
            radii.add(inner)
            age += 1
    radii = sorted(radii)

    def trunc_q12(value):
        return -(abs(value) >> 12) if value < 0 else value >> 12

    payload = bytearray()
    for inner in radii:
        for i in range(13):
            angle = i * 5461 >> 2
            for radius in (inner, inner - (inner >> 2)):
                payload += struct.pack('<hh', trunc_q12(radius * sine[4096 + angle]),
                                       trunc_q12(radius * sine[angle]))
    assets.bytes('LIVE_BAND_SHAPES', payload)
    # Each three-tick period adds 100 ms. Emit the five offsets in that
    # period as immediates so the replay build needs no resident key table.
    start = radii[0]
    period = 45 * 100
    offsets = [radius - start for radius in radii if radius < start + period]
    if any(radius != start + period * (i // len(offsets)) + offsets[i % len(offsets)]
           for i, radius in enumerate(radii)):
        raise ValueError('blast band radii do not follow the fixed-tick period')
    source = [f'pub const LIVE_BAND_SHAPE_COUNT:u16={len(radii)};\n',
              f'pub const LIVE_BAND_RADIUS_START:u16={start};\n',
              f'pub const LIVE_BAND_RADIUS_PERIOD:u16={period};\n',
              f'pub const LIVE_BAND_PERIOD_SHAPES:u16={len(offsets)};\n',
              '#[inline]\npub fn live_band_phase(radius:u16)->u16 {\n']
    for i, offset in enumerate(offsets):
        source.append(f'    if radius=={offset} {{return {i};}}\n')
    source.append('    LIVE_BAND_SHAPE_COUNT\n}\n')
    return ''.join(source)


def build(assets, directory, prop_rows, player_aerial=None, player_mesh_vertices=None,
          fragment_catalog=None, track_travel=None, scale=0.125):
    archive = directory / 'dynamic-scene.zip'
    sprites_path = directory / 'live-sprites.zip'
    sprites = live_sprite_assets.manifest(sprites_path)
    pickup_styles = len(sprites['pickup_lights']['keys'])
    roles_path = directory / 'live-models.json'
    roles = json.loads(roles_path.read_bytes())
    if roles['format'] != 'tankracer.live-model-roles.v1':
        raise ValueError('unsupported live model directory')
    assets.sources.update((archive, roles_path, type(archive)(spark_assets.__file__)))
    vehicle_parts = [model for row in roles['vehicle_parts'] for model in row]
    guns = roles['gun_vertices']
    gun_tips = roles['gun_tips']
    if (len(guns) != len(roles['vehicle_parts']) or any(len(points) != 8 for points in guns)
            or len(set(gun_tips)) != 4 or any(not 0 <= i < 8 for i in gun_tips)):
        raise ValueError('invalid authored opponent gun bindings')
    tracks = roles['track_models']
    if len(tracks) != 4 or any(len(pair) != 2 or any(len(side) != 40 for side in pair) for pair in tracks):
        raise ValueError('live tracks require forty phases per side for each vehicle model')
    if any(side[0] != base for parts, pair in zip(roles['vehicle_parts'], tracks, strict=True)
           for base, side in zip(parts[3:5], pair, strict=True)):
        raise ValueError('live track phase zero must match the base vehicle model')
    track_bases = {side[0] for pair in tracks for side in pair}
    fragments = []
    if fragment_catalog is not None:
        fragments = live_fragment_assets.read_models(fragment_catalog, roles['fragment_textures'])
    fragment_meshlets = sum(len(shape[2]) for _, _, shape in fragments)
    # Role keys and prop_rows both index the zero-based world collider table.
    placed = {int(key): value for key, value in roles['placed'].items()}
    overlap = sorted(placed.keys() & set(prop_rows))
    if overlap:
        raise ValueError(f'world objects assigned to both live models and the prop ring: {overlap}')
    surfaces = surface_models(fragment_catalog, placed)
    weapons = roles['weapons']
    models = {*vehicle_parts, *placed.values(), *weapons.values(), roles['flock'], roles['smoker'],
              roles['parachute'], roles['landed_parachute']}
    if player_aerial is None:
        player_aerial = [0, 0, 0, 0]
    if (len(player_aerial) != 4 or any(type(v) is not int or not -32768 <= v <= 32767
                                      for v in player_aerial) or player_aerial[3] < 0):
        raise ValueError('invalid live player aerial socket and height')
    if player_aerial[3]:
        models.add(roles['player_aerial'])
    models = sorted(models)
    link_model = {value: index for index, value in enumerate(models)}
    with zipfile.ZipFile(archive) as package:
        source = json.loads(package.read('native.json'))
        if (source['format'], source['scope'], source['info']['source_sha256']) != (
                'tankracer.native-scene.v1', 'scene', roles['source_sha256']):
            raise ValueError('live model directory does not match the native scene')
        resources = dynamic_assets.native_directory(source)

        def read(symbol):
            return dynamic_assets.native_payload(package, resources[symbol])

        original = list(struct.iter_unpack('<5H', read('DYN_MODELS')))
        all_draws = list(struct.iter_unpack('<8H', read('DYN_DRAWS')))
        pending, model_rows = [], bytearray()
        track_textures = set()
        for model in models:
            first, count, mask, radius, distance = original[model]
            if model in track_bases:
                track_textures.update(draw[2] - 1 for draw in all_draws[first:first + count] if draw[2])
                # The per-slot track ranges replace these entries, whose indices
                # still keep the seven car roles contiguous.
                model_rows.extend(struct.pack('<5H', len(pending), 0, 0, radius, distance))
                continue
            model_rows.extend(struct.pack('<5H', len(pending), count, mask, radius, distance))
            pending.extend(all_draws[first:first + count])
        used_meshlets = sorted({index for first, count, *_ in pending
                                for index in range(first, first + count)})
        player_models = []
        player_meshlets = 0
        if player_mesh_vertices is not None:
            player_models = [link_model[m] for m in roles['vehicle_parts'][roles['slots'][0]][:3]]
            for model in player_models:
                first, count, *_ = struct.unpack_from('<5H', model_rows, model * 10)
                player_meshlets += sum(draw[1] for draw in pending[first:first + count])
        track_slots = roles['slots']
        track_meshlets = sum(sum(draw[1] for draw in all_draws[first:first + count])
                             for i in track_slots for side in tracks[i]
                             for first, count, *_ in [original[side[0]]])
        mesh = read('DYN_MESH')
        desc = resources['DYN_MESH']
        offsets = dict(desc['sector_pointers'])
        start, count, _, _, _ = original[roles['landed_parachute']]
        alpha_bounds = b''.join(alpha_order.pack_bounds(
            [tuple(coord / 65536 for coord in point) for point in points])
            for points, _ in alpha_faces(all_draws[start:start + count], mesh, offsets))
        rolls_source = placed[124]
        if placed[220] != rolls_source:
            raise ValueError('ROLLS instances must share their source model')
        start, count, mask, _, _ = original[rolls_source]
        if mask != 5:
            raise ValueError('ROLLS needs opaque and ordinary alpha batches')
        rolls_faces = list(alpha_faces(all_draws[start:start + count], mesh, offsets))
        directory_size = len(used_meshlets) + player_meshlets + track_meshlets + fragment_meshlets + 58
        surface_sources = {placed[obj] for obj, _, _ in surfaces}
        surface_users = {obj for obj, _, _ in surfaces}
        if any(model in surface_sources and obj not in surface_users for obj, model in placed.items()):
            raise ValueError('a deformable render template is also used by an immutable world object')
        if surface_sources.intersection(vehicle_parts + [roles[key] for key in
                ('flock', 'smoker', 'parachute', 'landed_parachute', 'player_aerial')]):
            raise ValueError('a deformable render template is also used by a special render role')
        base_meshlets = set()
        for model in models:
            first, count, *_ = original[model]
            used = {i for start, n, *_ in all_draws[first:first + count] for i in range(start, start + n)}
            if model in surface_sources and base_meshlets.intersection(used):
                raise ValueError('two deformable templates share a native meshlet')
            if model in surface_sources:
                base_meshlets.update(used)
        for model in models:
            if model not in surface_sources:
                first, count, *_ = original[model]
                if any(i in base_meshlets for start, n, *_ in all_draws[first:first + count]
                       for i in range(start, start + n)):
                    raise ValueError('a mutable native meshlet is also used by an immutable model')
        for obj, _, _ in surfaces:
            model = placed[obj]
            if model in surface_sources:
                surface_sources.remove(model)
                continue
            first, count, *_ = original[model]
            directory_size += sum(draw[1] for draw in all_draws[first:first + count])
        directory_size += len(track_slots) - 2
        directory_size += sprites['shield']['faces'] + 16 * sprites['flame']['faces'] - 1
        directory_size += spark_assets.MESHLET_COUNT + live_sprite_assets.SMOKE_PAGE_PAIRS
        if fragment_catalog is not None:
            directory_size += 6
        meshlets = bytearray((directory_size * 4 + 127) & ~127)
        relocations = []
        compact = {}
        for index, original_id in enumerate(used_meshlets):
            start = desc['directory_offset'] + original_id * 4
            _, sectors_minus_one = struct.unpack_from('<HH', mesh, start)
            offset = offsets[start]
            end = offset + (sectors_minus_one + 1) * 128
            if end > len(mesh):
                raise ValueError('native meshlet extends beyond its source payload')
            struct.pack_into('<HH', meshlets, index * 4, 0, sectors_minus_one)
            relocations.append((index * 4, len(meshlets)))
            meshlets.extend(mesh[offset:end])
            compact[original_id] = index
        used_textures = sorted({draw[2] - 1 for draw in pending if draw[2]}
                               | track_textures
                               | set(roles['textures'].values())
                               | {key[0] - 1 for _, _, shape in fragments
                                  for key, _, _ in shape[2] if key[0]})
        symbols = [source['textures'][i] for i in used_textures]
        compact_textures = {original_id + 1: index + 1
                            for index, original_id in enumerate(used_textures)}
        compact_textures[0] = 0
        pending = [(compact[first], count, compact_textures[texture], *args)
                   for first, count, texture, *args in pending]
        for symbol in symbols:
            texture = resources[symbol]
            assets.texture(symbol, read(symbol), texture['size'], texture['pixel_format'],
                           mipmaps=texture['mipmaps'])
        player_first = len(model_rows) // 10 if player_models else 65535
        remap = []
        for model, points in zip(player_models, player_mesh_vertices or (), strict=True):
            remap.extend(append_private_mesh(model_rows, pending, meshlets, relocations, model, points))
        gun_map = []
        gun_slots = [65535, 0, 0] * 2
        for shape in track_slots[2:]:
            model = len(model_rows) // 10
            offsets = append_private_mesh(model_rows, pending, meshlets, relocations,
                                          link_model[roles['vehicle_parts'][shape][2]], guns[shape],
                                          {index * 3 for index in gun_tips})
            if offsets[1] != 1:
                raise ValueError('one opponent gun meshlet must contain the moving tip')
            gun_slots.extend((model, len(track_slots) * 3 + len(gun_map), len(offsets)))
            gun_map.extend(offsets)
        gun_map = gun_slots + gun_map
        assets.bytes('LIVE_GUN_MAP', struct.pack(f'<{len(gun_map)}H', *gun_map))
        if remap:
            assets.bytes('LIVE_PLAYER_VERTEX_MAP', struct.pack(f'<{len(remap)}H', *remap))
        surface_data = []
        surface_rows = []
        surface_scratch = 0
        surface_copies = set()
        rolls_models = []
        rolls_indices = bytes()
        for obj, component, points in surfaces:
            model = link_model[placed[obj]]
            first_owner = model not in surface_copies
            private = model if first_owner else len(model_rows) // 10
            offsets = append_private_mesh(model_rows, pending, meshlets, relocations,
                                          model, points, surface=True, reuse=first_owner)
            if placed[obj] == rolls_source:
                if len(points) != 100:
                    raise ValueError('ROLLS needs 100 indexed vertices')
                rolls_models.append(private)
                ids = []
                grids = {}
                for step in {step for _, step in rolls_faces}:
                    grid = {tuple(round(v * 64 / step) * step for v in point): i * 3
                            for i, point in enumerate(points)}
                    if len(grid) != len(points):
                        raise ValueError('ROLLS face vertices must have a unique source index')
                    grids[step] = grid
                for corners, step in rolls_faces:
                    ids.extend(grids[step][corner] for corner in corners)
                packed_indices = struct.pack(f'<{len(ids)}H', *ids)
                if rolls_indices and rolls_indices != packed_indices:
                    raise ValueError('ROLLS instances have different alpha face indices')
                rolls_indices = packed_indices
            surface_copies.add(model)
            surface_rows.extend((component, len(surface_data), private))
            surface_data.extend(offsets)
            at = 2
            while at < len(offsets):
                words = offsets[at + 1]
                surface_scratch = max(surface_scratch, len(points) * 3 + words)
                at += 2 + words
        if surface_rows:
            assets.bytes('LIVE_SURFACE_MAP', struct.pack(
                f'<{len(surface_rows) + len(surface_data)}H', *(surface_rows + surface_data)))
        if fragment_catalog is None:
            rolls_models = [65535, 65535]
        elif len(rolls_models) != 2 or not rolls_indices:
            raise ValueError('expected two deformable ROLLS instances')
        flock_model = link_model[roles['flock']]
        flock = []
        if fragment_catalog is not None:
            path = fragment_catalog / 'flock-initial.bin'
            authored_flocks = struct.unpack('<1060h', path.read_bytes())
            flock_model = len(model_rows) // 10
            for group in range(3):
                for slot in range(2):
                    start = 16 + group * 348 + 292 + slot * 28
                    if authored_flocks[start + 1:start + 4] != (4, 7, 8):
                        raise ValueError('the authored flock does not have two movable wing tips')
                    points = [authored_flocks[i:i + 3] for i in range(start + 4, start + 28, 3)]
                    offsets = append_private_mesh(model_rows, pending, meshlets, relocations,
                                                  link_model[roles['flock']], points)
                    if len(offsets) != 16 or offsets[:2] != [24, 1] or offsets[3] != 12:
                        raise ValueError('each flock model must have one twelve-vertex meshlet')
                    flock.extend(offsets[2:])
        live_track_assets.append(assets, track_slots, tracks, track_travel, original, all_draws,
                                 mesh, desc, compact_textures, model_rows, pending, meshlets, relocations)
        smoker = len(model_rows) // 10
        first, count, mask, radius, distance = struct.unpack_from(
            '<5H', model_rows, link_model[roles['smoker']] * 10)
        meshlet, span, texture, _, ba, phase, *tail = pending[first]
        if (count, mask, span, phase, ba >> 8) != (1, 4, 1, 2, 128):
            raise ValueError('the archived chimney uses one straight-alpha meshlet at half opacity')
        for life in range(129):
            tint = min(255, life * 2)
            model_rows.extend(struct.pack('<5H', len(pending), count, mask, radius, distance))
            pending.append((meshlet, span, texture, tint * 257, (ba & 0xff00) | tint, phase, *tail))
        fragment_code, fragment_scratch = live_fragment_assets.append(
            assets, fragments, compact_textures, model_rows, pending, meshlets, relocations)
        meshlet_count, quad_count, abilities, effect_code = live_sprite_assets.append(
            assets, sprites_path, sprites, meshlets, relocations, len(relocations),
            model_rows, pending, symbols)
        sparks = spark_assets.append(meshlets, relocations, model_rows, pending, scale)
        meshlet_count += spark_assets.MESHLET_COUNT
        meshlet_count = live_sprite_assets.append_smoke_templates(
            assets, meshlets, relocations, meshlet_count, len(symbols) + 1)
        model_count = len(model_rows) // 10
        packed = b''.join(struct.pack('<8H', *row) for row in pending)
        model_rows, draws = dynamic_assets.phase_layout(
            model_rows, packed, model_count, len(symbols) + 1)
        assets.mesh('DYN_MESH', meshlets, 0, meshlet_count, relocations)
        assets.bytes('DYN_MODELS', model_rows + alpha_bounds + rolls_indices)
        assets.bytes('DYN_DRAWS', draws)

    object_limit = 240
    surface_keys = {obj: i for i, (obj, _, _) in enumerate(surfaces)}
    if any(not 0 <= index < object_limit for index in placed):
        raise ValueError('live scene role is outside the authored world')
    rows = [65535] * object_limit
    # A broken placeable may still have a fragment mesh or a pickup parachute.
    for obj in {obj for obj, _, _ in fragments} | set(range(186, 216)):
        rows[obj] = 65534
    for obj, model in placed.items():
        rows[obj] = link_model[model]
    for obj, key in surface_keys.items():
        rows[obj] = 0x8000 | key
    assets.bytes('LIVE_PLACED_MODELS', struct.pack(f'<{object_limit + len(flock)}H', *rows, *flock))
    car_rows = [link_model[roles['vehicle_parts'][index][0]] for index in roles['slots']]
    if any(link_model[m] != car_rows[slot] + part for slot, row in enumerate(roles['slots'])
           for part, m in enumerate(roles['vehicle_parts'][row])):
        raise ValueError('live car parts must be contiguous')
    code = ('use gpu_api::UnlitMaterial;\n'
            'pub const DYNAMIC_ENABLED:u16=1;\n'
            'pub const DYN_FIXED_FRAME:u16=65535;\n'
            'pub const DYN_INSTANCES:u16=112;\n'
            # 80 pickup, 48 projected blast and up to 64 blast sprite faces.
            'pub const LIVE_PROJECTED_LIGHT_FACES:u16=128;\n'
            'pub const LIVE_ALPHA_WORDS:u16=288;\n'
            'static LIVE_ALPHA_PARTS:Buf<u16,288>=Buf::new([0;288]);\n'
            'pub fn live_alpha_parts()->Array<u16> { LIVE_ALPHA_PARTS.as_array() }\n'
            f'pub const DYN_MODEL_COUNT:u16={model_count};\n'
            f'pub const LIVE_MATERIALS:u16={len(symbols) + 1 + live_sprite_assets.SMOKE_PAGES};\n'
            f'pub const LIVE_BLAST_MATERIAL:u16={sprites["blast"]["material"]};\n'
            f'pub const LIVE_QUAD_COUNT:u16={quad_count};\n'
            f'pub const LIVE_PICKUP_STYLE_COUNT:u16={pickup_styles};\n'
            f'pub const LIVE_SMOKER:u16={smoker};\n'
            f'pub const LIVE_SPARK:u16={sparks};\n'
            f'pub const LIVE_FLOCK:u16={flock_model};\n'
            f'pub const LIVE_FLOCK_WORDS:u16={len(flock)};\n'
            f'pub const LIVE_TRACK_SLOT_WORDS:u16={len(track_slots) * 6};\n'
            f'pub const LIVE_TRACK_VERTEX_WORDS:u16={live_track_assets.VERTEX_WORDS};\n'
            f'pub const LIVE_SURFACE_COUNT:u16={len(surfaces)};\n'
            f'pub const LIVE_PROFILE_MODEL:u16={link_model[roles["landed_parachute"]]};\n'
            f'pub const LIVE_PROFILE_FACES:u16={len(alpha_bounds) // 16};\n'
            f'pub const LIVE_PROFILE_ROLLS0:u16={rolls_models[0]};\n'
            f'pub const LIVE_PROFILE_ROLLS1:u16={rolls_models[1]};\n'
            f'pub const LIVE_PROFILE_ROLLS_FACES:u16={len(rolls_indices) // 6};\n'
            'pub fn live_pickup_light_base()->u16 { LIVE_PICKUP_LIGHT_ATLAS.memory.first_sector() }\n'
            'pub fn live_blast_quad_base()->u16 { LIVE_BLAST_QUAD_ATLAS.memory.first_sector() }\n'
            'pub fn live_sprite_tile_base()->u16 { LIVE_SPRITE_TILES.first_sector }\n'
            'pub const DYN_FRAME_INDEX:AssetBytes=MAP_GROUP_DATA;\n'
            'pub static DYN_FRAME_BLOCKS:Buf<AssetBytes,1>=Buf::new([MAP_CAMERA_DATA]);\n'
            'pub fn dynamic_materials()->Array<UnlitMaterial> { halt(0x7c02); }\n')
    code += 'pub fn init_live_materials(mut output:Array<UnlitMaterial>) {\n'
    code += '    output[0u16] = UnlitMaterial::colored();\n'
    for index, symbol in enumerate(symbols, 1):
        code += f'    output[{index}u16] = UnlitMaterial::textured({symbol},TextureAddressMode::ClampToEdge);\n'
    for page in range(live_sprite_assets.SMOKE_PAGES):
        code += f'    let memory = unsafe {{ GpuMemory::from_sectors(LIVE_SPRITE_TILES.first_sector + {page * 1024}, 1024) }};\n'
        code += '    let desc = TextureDesc { memory, size_log2:8, full_mip:false, format:TextureFormat::Rgba4444 };\n'
        code += f'    output[{len(symbols) + 1 + page}u16] = UnlitMaterial::textured(desc, TextureAddressMode::ClampToEdge);\n'
    code += '}\n'
    code += 'pub static LIVE_CAR_MODELS:Buf<u16,9>=Buf::new([' + ','.join(map(str, car_rows)) + ']);\n'
    code += f'pub const LIVE_GUN_TIP_Z:u16={gun_tips[0] * 3 + 2};\n'
    code += (f'pub const LIVE_PLAYER_MESH:u16={player_first};\n'
             f'pub const LIVE_PLAYER_VERTEX_WORDS:u16={len(remap)};\n'
             f'pub const LIVE_PLAYER_SNAPSHOT_WORDS:u16='
             f'{sum(len(points) * 3 for points in (player_mesh_vertices or []))};\n')
    if not surfaces:
        code += 'pub const LIVE_SURFACE_MAP:AssetBytes=MAP_GROUP_DATA;\n'
    if not remap:
        code += 'pub const LIVE_PLAYER_VERTEX_MAP:AssetBytes=MAP_GROUP_DATA;\n'
    aerial_model = link_model.get(roles['player_aerial'], 65535)
    code += f'pub const LIVE_PLAYER_AERIAL:u16={aerial_model};\n'
    code += ('pub static LIVE_AERIAL_SOCKET:Buf<u16,8>=Buf::new([' +
             ','.join(str(word) for value in player_aerial
                      for word in (value & 65535, (value >> 16) & 65535)) + ']);\n')
    for role, model in abilities.items():
        code += f'pub const LIVE_{role.upper()}:u16={model};\n'
    for role in ('parachute', 'landed_parachute'):
        code += f'pub const LIVE_{role.upper()}:u16={link_model[roles[role]]};\n'
    for role, source_model in weapons.items():
        code += f'pub const LIVE_{role.upper()}:u16={link_model[source_model]};\n'
    for role, index in roles['textures'].items():
        code += f'pub const LIVE_{role.upper()}_TEXTURE:TextureDesc={source["textures"][index]};\n'
    rolls_scratch = 300 + min(48, len(rolls_indices) // 2) if rolls_indices else 0
    band_code = blast_band_shapes(assets, fragment_catalog / 'sine.i16.bin') if fragment_catalog else ''
    return code + fragment_code + effect_code + band_code + dynamic_assets.effects_disabled(), dict(
        scope='live-scene', model_count=model_count, meshlets=meshlet_count,
        spark_meshlets=spark_assets.MESHLET_COUNT,
        fragment_objects=len(fragments), fragment_meshlets=fragment_meshlets,
        fragment_scratch_words=fragment_scratch,
        vehicle_scratch_words=len(track_slots) * 6 + max(len(remap), max(gun_slots[2::3]),
                                                        live_track_assets.VERTEX_WORDS * 2),
        alpha_profile_words=max(min(256, len(alpha_bounds) // 2), rolls_scratch),
        surface_scratch_words=surface_scratch, surfaces=len(surfaces),
        texture_count=len(symbols), placed_objects=len(placed),
        source_sha256=hashlib.sha256(archive.read_bytes()).hexdigest())
