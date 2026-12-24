"""Link native ENGLAND models and private vehicle position records."""
import hashlib
import os
import sys
from pathlib import Path
import json
import struct
import zipfile

from mesh_source import PositionEncoding, Vertex

import dynamic_assets
import live_fragment_assets
import live_sprite_assets
import live_track_assets
import pickup_light_assets
import spark_assets


def append_private_mesh(model_rows, draws, mesh, relocations, mutable, model, points, changed=None,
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
            mutable.add(offset if reuse else len(mesh))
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


def split_mutable_meshlets(mesh, relocations, mutable):
    """Append only packets written by game geometry and emit both sector choices."""
    original_bytes = len(mesh)
    rows = []
    for directory, offset in sorted(relocations, key=lambda entry: entry[1]):
        if offset not in mutable:
            continue
        if directory & 3 or offset & 127 or len(mesh) & 127:
            raise ValueError('unaligned mutable meshlet or directory')
        sectors, = struct.unpack_from('<H', mesh, directory + 2)
        end = offset + (1 + sectors) * 128
        if end > original_bytes:
            raise ValueError('mutable meshlet extends beyond the original payload')
        rows.append((directory // 4, offset // 128, len(mesh) // 128))
        mesh.extend(mesh[offset:end])
    if len(rows) != len(mutable):
        raise ValueError('mutable meshlet list does not match the native directory')
    return rows, len(mesh) - original_bytes


def flock_packet(base, points, ids, height):
    """Use the same local position grid as the live wing meshlet writer."""
    points = [tuple(point) for point in points]
    for tip in (4, 7):
        x, _, z = points[tip]
        points[tip] = (x, height, z)
    corners = [points[i // 3] for i in ids]
    origin = [min(axis) for axis in zip(*corners)]
    packet = bytearray(base)
    struct.pack_into('<iiiI', packet, 16, *(value * 64 for value in origin), 6)
    for i, point in enumerate(corners):
        x, y, z = (value - low for value, low in zip(point, origin))
        if max(x, y, z) >= 1024:
            raise ValueError('wing shape exceeds the native position grid')
        struct.pack_into('<I', packet, 128 + i * 12, x | (y << 10) | (z << 20))
    return bytes(packet)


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

def blast_models(sine_path, meshlets, relocations, models, draws, texture):
    # Tiles 0..79 describe annular bands; tiles 80..179 describe radial streaks.
    # Four tiles per tint hold the two authored triangles and their edge variants.
    sine = struct.unpack('<20480h', sine_path.read_bytes())
    directions = [(sine[4096 + (i * 5461 >> 2)] / 4096,
                   sine[i * 5461 >> 2] / 4096) for i in range(13)]
    band = []
    for i in range(12):
        a, b = directions[i:i + 2]
        band.append(((4 * a[0], 4 * a[1], 0), (3 * a[0], 3 * a[1], 0),
                     (3 * b[0], 3 * b[1], 0), (4 * b[0], 4 * b[1], 0)))
    ray = [((4, 4, 0), (4, -4, 0), (-4, -4, 0), (-4, 4, 0))]
    first = len(models) // 10
    for tile in range(0, 180, 4):
        points = []
        for corners in band if tile < 80 else ray:
            for face, indices in enumerate(((0, 2, 3), (0, 1, 2))):
                addr = tile + face
                u, v = (addr % 16) * 16 + 0.5, (addr // 16) * 16 + 0.5
                for corner, uv in zip(indices, ((u, v), (u + 15, v), (u, v + 15))):
                    points.append(Vertex(corners[corner], uv=(uv[0] / 256, uv[1] / 256)))
        start = len(relocations)
        for offset in range(0, len(points), 36):
            chunk = points[offset:offset + 36]
            faces = [(i, i + 1, i + 2) for i in range(0, len(chunk), 3)]
            count = live_sprite_assets.append_geometry(
                meshlets, relocations, len(relocations), chunk, faces,
                encoding=PositionEncoding((-4, -4, 0), 10), cull_negative=False)
            if count != 1:
                raise ValueError("blast template chunk exceeds one meshlet")
        models.extend(struct.pack('<5H', len(draws), 1, 4, 2048, 16384))
        draws.append((start, len(relocations) - start, texture, 65535, 65535, 2, 0, 0))
    return first


def build(assets, directory, prop_rows, player_aerial=None, player_mesh_vertices=None,
          fragment_catalog=None, track_travel=None, scale=0.125):
    profile = os.getenv('TANKRACER_GEOMETRY', 'stock')
    resident = profile in ('resident', 'shared')
    smoke_pages = 1 if resident else live_sprite_assets.SMOKE_PAGES
    if resident:
        assembler = Path(__file__).resolve().parents[5] / 'ip/gpu-v2/src/frontend/vliw/vertex'
        sys.path.insert(0, str(assembler))
        import resident_program
        assets.bytes('LIVE_PARTICLE_TABLES', live_sprite_assets.particle_tables())
        assets.geometry_program('LIVE_GEOMETRY', resident_program.image(shared=profile == 'shared', tail=True))
        assets.sources.update(assembler / name for name in (
            'resident_program.py', 'world_program.py', 'bounds_program.py', 'control64.py',
            'control_rom.v', 't32_program.py'))
    archive = directory / 'dynamic-scene.zip'
    sprites_path = directory / 'live-sprites.zip'
    sprites = live_sprite_assets.manifest(sprites_path)
    ufo_material, = (row['material'] for row in sprites['textures'] if row['name'] == 'ufo')
    pickup_styles = len(sprites['pickup_lights']['keys'])
    pickup_presets = ()
    if fragment_catalog is not None:
        assets.sources.add(type(archive)(pickup_light_assets.__file__))
        pickup_presets = tuple(pickup_light_assets.frames(
            fragment_catalog, scale, sprites['pickup_lights']['keys']))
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
    shatter_rows, shatter_models = [], []
    if fragment_catalog is not None:
        fragments = live_fragment_assets.read_models(fragment_catalog, roles['fragment_textures'])
        shatter_rows, shatter_models = live_fragment_assets.read_shatter(
            fragment_catalog, roles['fragment_textures'])
    fragment_meshlets = sum(len(shape[2]) for _, _, shape in fragments)
    shatter_meshlets = sum(len(records) for _, _, records in shatter_models)
    # Role keys and prop_rows both index the zero-based world collider table.
    placed = {int(key): value for key, value in roles['placed'].items()}
    shatter_ids = {obj for obj, *_ in shatter_rows}
    if shatter_ids:
        props = directory / 'opaque-props.zip'
        assets.sources.add(props)
        with zipfile.ZipFile(props) as package:
            intact = {row['id'] - 1: roles['prop_models'][row['shape']]
                      for row in json.loads(package.read('props.json'))['props']}
        placed.update({obj: intact[obj] for obj in shatter_ids})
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
        beam_first, beam_count, *_ = original[weapons['ufo_beam']]
        beam_draws = all_draws[beam_first:beam_first + beam_count]
        if not beam_draws or any(draw[5] != 2 for draw in beam_draws):
            raise ValueError('the late UFO beam requires only alpha draws')
        beam_meshlets = {i for first, count, *_ in beam_draws for i in range(first, first + count)}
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
        mesh = read('DYN_MESH')
        desc = resources['DYN_MESH']
        track_phases = live_track_assets.gather(
            assets, track_slots, tracks, original, all_draws, mesh, desc)
        track_meshlets = sum(map(len, track_phases[1]))
        offsets = dict(desc['sector_pointers'])
        rolls_source = placed[124]
        if placed[220] != rolls_source:
            raise ValueError('ROLLS instances must share their source model')
        directory_size = (len(used_meshlets) + player_meshlets + track_meshlets + fragment_meshlets
                          + shatter_meshlets + live_sprite_assets.meshlet_capacity(sprites))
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
            if model != weapons['ufo_beam'] and beam_meshlets.intersection(used):
                raise ValueError('UFO beam culling requires private meshlets')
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
        directory_size += spark_assets.MESHLET_COUNT + (0 if resident else live_sprite_assets.SMOKE_PAGE_PAIRS)
        if pickup_presets:
            directory_size += pickup_light_assets.MESHLET_LIMIT + 65
        if fragment_catalog is not None:
            directory_size += 8  # Six private wing fallbacks and two shared flap shapes.
        meshlets = bytearray((directory_size * 4 + 127) & ~127)
        relocations = []
        mutable_meshlets = set()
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
            if original_id in beam_meshlets:
                # Each panel contains the same triangle in both directions.
                # Retain its outward face and let the GPU cull it from behind.
                base = relocations[-1][1]
                vertices, faces, _, indices = struct.unpack_from('<4B', meshlets, base)
                index_start = base + 128 + (indices & 127) * 8
                packed, = struct.unpack_from('<Q', meshlets, index_start)
                outward, inward = packed & 0x3ffff, (packed >> 18) & 0x3ffff
                if (vertices, faces, outward, inward) != (3, 2, 0x2040, 0x1080):
                    raise ValueError('unexpected two-sided UFO beam panel')
                struct.pack_into('<Q', meshlets, index_start, outward)
                meshlets[base + 1] = 1
                meshlets[base + 3] |= 0x80
            compact[original_id] = index
        used_textures = sorted({draw[2] - 1 for draw in pending if draw[2]}
                               | track_textures
                               | set(roles['textures'].values())
                               | {key[0] - 1 for _, _, shape in fragments
                                  for key, _, _ in shape[2] if key[0]}
                               | {key[0] - 1 for _, _, records in shatter_models
                                  for key, _, _ in records if key[0]})
        symbols = [source['textures'][i] for i in used_textures]
        compact_textures = {original_id + 1: index + 1
                            for index, original_id in enumerate(used_textures)}
        compact_textures[0] = 0
        pending = [(compact[first], count, compact_textures[texture], *args)
                   for first, count, texture, *args in pending]
        # Only classify model surfaces. Sprite effects add their own materials below.
        cutout_materials = set()
        for material, symbol in enumerate(symbols, 1):
            texture = resources[symbol]
            payload = read(symbol)
            assets.texture(symbol, payload, texture['size'], texture['pixel_format'],
                           mipmaps=texture['mipmaps'])
            if dynamic_assets.is_mask_texture(texture, payload):
                cutout_materials.add(material)
        player_first = len(model_rows) // 10 if player_models else 65535
        remap = []
        for model, points in zip(player_models, player_mesh_vertices or (), strict=True):
            remap.extend(append_private_mesh(model_rows, pending, meshlets, relocations,
                                              mutable_meshlets, model, points))
        gun_map = []
        gun_models = [65535, 65535]
        gun_words = 0
        for shape in track_slots[2:]:
            model = len(model_rows) // 10
            offsets = append_private_mesh(model_rows, pending, meshlets, relocations, mutable_meshlets,
                                          link_model[roles['vehicle_parts'][shape][2]], guns[shape],
                                          {index * 3 for index in gun_tips})
            if offsets[1] != 1:
                raise ValueError('one opponent gun meshlet must contain the moving tip')
            # Every opponent uses the same tip layout. Index by slot, without
            # a second directory of model IDs, lengths and offsets in RAM.
            if gun_words and len(offsets) != gun_words:
                raise ValueError('opponent gun vertex maps must have a common stride')
            gun_words = len(offsets)
            gun_models.append(model)
            gun_map.extend(offsets)
        assets.bytes('LIVE_GUN_MAP', struct.pack(f'<{len(gun_map)}H', *gun_map))
        if remap:
            assets.bytes('LIVE_PLAYER_VERTEX_MAP', struct.pack(f'<{len(remap)}H', *remap))
        surface_data = []
        surface_rows = []
        surface_scratch = 0
        surface_copies = set()
        rolls_models = []
        for obj, component, points in surfaces:
            model = link_model[placed[obj]]
            first_owner = model not in surface_copies
            private = model if first_owner else len(model_rows) // 10
            offsets = append_private_mesh(model_rows, pending, meshlets, relocations, mutable_meshlets,
                                          model, points, surface=True, reuse=first_owner)
            if placed[obj] == rolls_source:
                if len(points) != 100:
                    raise ValueError('ROLLS needs 100 indexed vertices')
                rolls_models.append(private)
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
        elif len(rolls_models) != 2:
            raise ValueError('expected two deformable ROLLS instances')
        neutral_flock = link_model[roles['flock']]
        flock_model = neutral_flock
        flap_model = neutral_flock
        flock = []
        if fragment_catalog is not None:
            path = fragment_catalog / 'flock-initial.bin'
            authored_flocks = struct.unpack('<1060h', path.read_bytes())
            first, count, mask, radius, distance = struct.unpack_from('<5H', model_rows, neutral_flock * 10)
            meshlet, span, *material = pending[first]
            if (count, span) != (1, 1):
                raise ValueError('the neutral flock model requires one native packet')
            sector_count = 1 + struct.unpack_from('<H', meshlets, meshlet * 4 + 2)[0]
            offset = relocations[meshlet][1]
            base = bytes(meshlets[offset:offset + 128 * sector_count])
            shared = None
            flock_model = len(model_rows) // 10
            for group in range(3):
                for slot in range(2):
                    start = 16 + group * 348 + 292 + slot * 28
                    if authored_flocks[start + 1:start + 4] != (4, 7, 8):
                        raise ValueError('the authored flock does not have two movable wing tips')
                    points = [authored_flocks[i:i + 3] for i in range(start + 4, start + 28, 3)]
                    offsets = append_private_mesh(model_rows, pending, meshlets, relocations, mutable_meshlets,
                                                  neutral_flock, points)
                    if len(offsets) != 16 or offsets[:2] != [24, 1] or offsets[3] != 12:
                        raise ValueError('each flock model must have one twelve-vertex meshlet')
                    flock.extend(offsets[2:])
                    ids = offsets[4:]
                    if flock_packet(base, points, ids, 11) != base:
                        raise ValueError('the authored neutral wing differs from its native packet')
                    shapes = tuple(flock_packet(base, points, ids, height) for height in (-50, 50))
                    if shared is not None and shared != shapes:
                        raise ValueError('the authored flocks cannot share native wing shapes')
                    shared = shapes
            flap_model = len(model_rows) // 10
            for packet in shared:
                index = len(relocations)
                struct.pack_into('<HH', meshlets, index * 4, 0, sector_count - 1)
                relocations.append((index * 4, len(meshlets)))
                meshlets.extend(packet)
                model_rows.extend(struct.pack('<5H', len(pending), 1, mask, radius, distance))
                pending.append((index, 1, *material))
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
        first_fragment = len(relocations)
        fragment_code, fragment_scratch = live_fragment_assets.append(
            assets, fragments, compact_textures, model_rows, pending, meshlets, relocations)
        mutable_meshlets.update(offset for _, offset in relocations[first_fragment:])
        shatter_code = live_fragment_assets.append_shatter(
            shatter_rows, shatter_models, compact_textures, model_rows, pending, meshlets, relocations)
        meshlet_count, quad_count, abilities, effect_code = live_sprite_assets.append(
            assets, sprites_path, sprites, meshlets, relocations, len(relocations),
            model_rows, pending, symbols, pickup_presets, resident)
        sparks = spark_assets.append(meshlets, relocations, model_rows, pending, scale)
        meshlet_count += spark_assets.MESHLET_COUNT
        if pickup_presets:
            symbols.append('LIVE_BLAST_QUAD_ATLAS')
        smoke_meshlet_first = meshlet_count
        if not resident:
            meshlet_count = live_sprite_assets.append_smoke_templates(meshlets, relocations, smoke_meshlet_first)
        abilities['band_preset'] = 65535
        if pickup_presets:
            abilities['band_preset'] = blast_models(
                fragment_catalog / 'sine.i16.bin', meshlets, relocations,
                model_rows, pending, len(symbols))
            meshlet_count = len(relocations)
        first_track = len(model_rows) // 10
        track_models = live_track_assets.append(
            assets, track_slots, track_travel, track_phases, compact_textures,
            model_rows, pending, meshlets, relocations)
        model_count = len(model_rows) // 10
        packed = b''.join(struct.pack('<8H', *row) for row in pending)
        model_rows, draws = dynamic_assets.phase_layout(
            model_rows, packed, model_count, len(symbols) + 1, len(relocations),
            cutout_materials=cutout_materials)
        model_rows = live_track_assets.keep_phase_zero(model_rows, first_track)
        model_count = len(model_rows) // 16
        meshlet_count = len(relocations)
        smoke_row = struct.unpack_from('<8H', model_rows, 16 * abilities['tiled_sprite'])
        if smoke_row[3:] != (0, 0, 1, 448, 16384) or smoke_row[:2] != (smoke_row[2],) * 2:
            raise ValueError('the tiled sprite must have one alpha-only draw')
        abilities['tiled_sprite_draw_word'] = smoke_row[2]
        # The first meshlet in a tint run must establish a prepared World.
        # Mutable pose updates change vertex data, never these header counts.
        if resident and any(not (meshlets[offset] & 127) for _, offset in relocations):
            raise ValueError('a linked World cannot start with an empty meshlet')
        slot_rows, slot_bytes = split_mutable_meshlets(meshlets, relocations, mutable_meshlets)
        slot_ranges = []
        for index, _, _ in slot_rows:
            if slot_ranges and index == sum(slot_ranges[-2:]):
                slot_ranges[-1] += 1
            else:
                slot_ranges.extend((index, 1))
        assets.mesh('DYN_MESH', meshlets, 0, meshlet_count, relocations)
        assets.bytes('LIVE_MESH_SLOTS', b''.join(
            struct.pack('<4H', index, source, target, 0)
            for index, source, target in slot_rows) or bytes(128))
        write_first = slot_rows[0][1] if slot_rows else 0
        write_count = slot_rows[-1][1] - write_first + 1 if slot_rows else 0
        write_map = bytearray(write_count * 2)
        for _, source_sector, target_sector in slot_rows:
            struct.pack_into('<H', write_map, (source_sector - write_first) * 2, target_sector)
        assets.bytes('LIVE_MESH_WRITE_MAP', write_map or bytes(128))
        assets.bytes('DYN_MODELS', model_rows)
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
        rows[obj] = link_model[model] | (0x4000 if obj in shatter_ids else 0)
    for obj, key in surface_keys.items():
        rows[obj] = 0x8000 | key
    assets.bytes('LIVE_PLACED_MODELS', struct.pack(f'<{object_limit + len(flock)}H', *rows, *flock))
    box = [0] * (object_limit // 16)
    for obj, model in placed.items():
        if obj in surface_keys or 186 <= obj < 216:
            continue
        radius, distance = struct.unpack_from('<2h', model_rows, link_model[model] * 16 + 12)
        if 0 <= radius <= 512 and 0 <= distance <= 4800:
            box[obj >> 4] |= 1 << (obj & 15)
    # Resolve the seven pose sources in their publication order. Slot 1 is
    # the finish handoff and retains its absent gun sentinel.
    car_parts = []
    for slot, shape in enumerate(track_slots):
        body, turret, gun, _, _, first, second = (
            link_model[m] for m in roles['vehicle_parts'][shape])
        if slot == 0 and player_models:
            body, turret, gun = range(player_first, player_first + 3)
        elif slot != 0:
            gun = gun_models[slot]
        left, right = track_models[slot * 4:slot * 4 + 4:2]
        car_parts.extend((body, turret, gun, left, right, first, second))
    track_strides = track_models[1::2]
    # 80 pickup, 48 projected blast and up to 64 blast sprite faces.
    instances, projected_faces = 112, 128
    alpha_words = 1 + instances + projected_faces + live_sprite_assets.SHIELD_OWNERS * abilities.pop("shield_faces")
    code = ('use gpu_api::UnlitMaterial;\n'
            'pub const DYNAMIC_ENABLED:u16=1;\n'
            'pub const DYN_FIXED_FRAME:u16=65535;\n'
            f'pub const DYN_INSTANCES:u16={instances};\n'
            f'pub const LIVE_PROJECTED_LIGHT_FACES:u16={projected_faces};\n'
            f'pub const LIVE_ALPHA_WORDS:u16={alpha_words};\n'
            f'pub const DYN_MODEL_COUNT:u16={model_count};\n'
            f'pub const LIVE_MESH_SLOT_ROWS:u16={len(slot_rows)};\n'
            f'pub const LIVE_MESH_RANGE_COUNT:u16={len(slot_ranges) // 2};\n'
            f'pub static LIVE_MESH_RANGES:Buf<u16,{len(slot_ranges) or 2}>=Buf::new({slot_ranges or [0, 0]});\n'
            f'pub const LIVE_MESH_WRITE_FIRST:u16={write_first};\n'
            f'pub const LIVE_MESH_WRITE_COUNT:u16={write_count};\n'
            f'pub const LIVE_SMOKE_MESHLET_FIRST:u16={smoke_meshlet_first};\n'
            f'pub const LIVE_SMOKE_MATERIAL_FIRST:u16={len(symbols) + 1};\n'
            f'pub const LIVE_MATERIALS:u16={len(symbols) + 1 + smoke_pages};\n'
            f'pub const LIVE_BLAST_MATERIAL:u16={sprites["blast"]["material"]};\n'
            f'pub const LIVE_UFO_MATERIAL:u16={ufo_material};\n'
            f'pub const LIVE_QUAD_COUNT:u16={quad_count};\n'
            f'pub const LIVE_PICKUP_STYLE_COUNT:u16={pickup_styles};\n'
            f'pub const LIVE_SMOKER:u16={smoker};\n'
            f'pub const LIVE_SPARK:u16={sparks};\n'
            f'pub const LIVE_FLOCK:u16={flock_model};\n'
            f'pub const LIVE_FLOCK_WORDS:u16={len(flock)};\n'
            f'pub const LIVE_FLOCK_NEUTRAL:u16={neutral_flock};\n'
            f'pub const LIVE_FLOCK_FLAP:u16={flap_model};\n'
            f'pub static LIVE_PLACED_BOX:Buf<u16,15>=Buf::new({box});\n'
            f'pub static LIVE_TRACK_STRIDES:Buf<u16,{len(track_strides)}>=Buf::new({track_strides});\n'
            f'pub const LIVE_SURFACE_COUNT:u16={len(surfaces)};\n'
            'pub const LIVE_ROLLS_VERTEX_WORDS:u16=300;\n'
            '#[static_buffer] pub const LIVE_ROLLS_VERTICES:StaticBuffer=StaticBuffer::new(2400,32768);\n'
            f'pub const LIVE_ROLLS0:u16={rolls_models[0]};\n'
            f'pub const LIVE_ROLLS1:u16={rolls_models[1]};\n'
            'pub fn live_pickup_light_base()->u16 { LIVE_PICKUP_LIGHT_ATLAS.memory.first_sector() }\n'
            'pub fn live_blast_quad_base()->u16 { LIVE_BLAST_QUAD_ATLAS.memory.first_sector() }\n'
            'pub fn live_sprite_tile_base()->u16 { LIVE_SPRITE_TILES.first_sector }\n'
            'pub const DYN_FRAME_INDEX:AssetBytes=MAP_GROUP_DATA;\n'
            'pub static DYN_FRAME_BLOCKS:Buf<AssetBytes,1>=Buf::new([MAP_CAMERA_DATA]);\n'
            'pub fn dynamic_materials()->Array<UnlitMaterial> { halt(0x7c02); }\n')
    code += f'pub const LIVE_RESIDENT:bool={str(resident).lower()};\n'
    code += f"pub const LIVE_RAW:bool={str(profile == 'shared').lower()};\n"
    ray_material = symbols.index('LIVE_BLAST_QUAD_ATLAS') + 1 if pickup_presets else 0
    code += f'pub const LIVE_RAY_MATERIAL:u16={ray_material};\n'
    table = 'LIVE_PARTICLE_TABLES.first_sector' if resident else '0'
    code += 'pub fn live_particle_tables()->u16{' + table + '}\n'
    if not resident:
        code += 'pub const LIVE_GEOMETRY:AssetBytes=MAP_GROUP_DATA;\n'
    code += 'pub fn init_live_materials(mut output:Array<UnlitMaterial>) {\n'
    code += '    output[0u16] = UnlitMaterial::colored();\n'
    for index, symbol in enumerate(symbols, 1):
        code += f'    output[{index}u16] = UnlitMaterial::textured({symbol},TextureAddressMode::ClampToEdge);\n'
    for page in range(smoke_pages):
        code += f'    let memory = unsafe {{ GpuMemory::from_sectors(LIVE_SPRITE_TILES.first_sector + {page * 1024}, 1024) }};\n'
        code += '    let desc = TextureDesc { memory, size_log2:8, full_mip:false, format:TextureFormat::Rgba4444 };\n'
        code += f'    output[{len(symbols) + 1 + page}u16] = UnlitMaterial::textured(desc, TextureAddressMode::ClampToEdge);\n'
    code += '}\n'
    code += f'pub static LIVE_CAR_PARTS:Buf<u16,{len(car_parts)}>=Buf::new({car_parts});\n'
    code += f'pub const LIVE_GUN_WORDS:u16={gun_words};\n'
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
    return code + fragment_code + shatter_code + effect_code + dynamic_assets.effects_disabled(), dict(
        scope='live-scene', model_count=model_count, meshlets=meshlet_count,
        mutable_meshlets=len(slot_rows), mutable_slot_bytes=slot_bytes,
        mesh_slot_metadata_bytes=len(slot_rows) * 8 + write_count * 2 + len(slot_ranges) * 2,
        spark_meshlets=spark_assets.MESHLET_COUNT,
        fragment_objects=len(fragments), fragment_meshlets=fragment_meshlets,
        shatter_objects=len(shatter_rows), shatter_meshlets=shatter_meshlets,
        fragment_scratch_words=fragment_scratch,
        vehicle_scratch_words=max(len(remap), gun_words),
        surface_scratch_words=surface_scratch, surfaces=len(surfaces),
        texture_count=len(symbols), placed_objects=len(placed),
        source_sha256=hashlib.sha256(archive.read_bytes()).hexdigest())
