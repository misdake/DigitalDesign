"""Pack live sprite frames and textured triangle templates for the quad pool."""

import hashlib
import json
import math
import struct
import zipfile
from collections import Counter

from gpu_texture_layout import level_offset
from mesh_source import PositionEncoding, Vertex, encode_mesh
from bake_sprite_pages import UNKNOWN_PAGE, read_page_directory
from pickup_light_assets import FACES_PER_MESHLET

BILLBOARD_POINTS = ((-1, 1, 0), (1, 1, 0), (1, -1, 0), (-1, -1, 0))
BILLBOARD_FACES = ((0, 2, 3), (0, 1, 2))
FLAME_STYLE_COUNT = 16


def manifest(path):
    with zipfile.ZipFile(path) as package:
        result = json.loads(package.read('sprites.json'))
    if result['format'] != 'tankracer.live-sprites.v1':
        raise ValueError('unsupported live sprite directory')
    return result


def meshlet_capacity(package_assets):
    sprites = sum(2 if entry.get('track_spray') else (entry['size'] // entry['step']) ** 2
                  for entry in package_assets['textures'])
    # Eight quad pairs, four boost pairs, sixteen blast pairs
    # with optional splits, the two tile triangles, and the pickup fallback.
    other = 16 + 8 + 32 + 2 + 1
    return sprites + other + FLAME_STYLE_COUNT + package_assets['shield']['faces']


def bake_light_tiles(base, bright, weight, *, smoke=False):
    """Bake one straight-alpha material from the two archived RGBA4444 exposures."""
    result = bytearray(len(base))
    for offset, ((a,), (b,)) in enumerate(zip(struct.iter_unpack('<H', base),
                                              struct.iter_unpack('<H', bright), strict=True)):
        # Interpolate emitted RGB and opacity together. Preserve edge colors
        # at zero alpha so bilinear filtering still sees a filled fringe.
        x, y = (1 - weight) * (a & 15), weight * (b & 15)
        alpha = round(x + y)
        if x + y == 0:
            x, y = 1 - weight, weight
        red, green, blue = (round((x * (a >> shift & 15) + y * (b >> shift & 15)) / (x + y))
                            for shift in (12, 8, 4))
        if smoke and alpha <= 3:
            green = min(green, max(red, blue))
        struct.pack_into('<H', result, offset * 2, red << 12 | green << 8 | blue << 4 | alpha)
    return result


def append(assets, path, package_assets, meshlets, relocations, meshlet_count, model_rows, draws,
           symbols, pickup_presets=(), resident=False):
    assets.sources.add(path)
    entries = [0] * (32 * 4)
    textures = {}
    with zipfile.ZipFile(path) as package:
        for texture in package_assets['textures']:
            material = texture['material']
            size = texture['size']
            step = texture['step']
            exponent = size.bit_length() - 1
            tiles = size // step
            payload = package.read(texture['file'])
            if hashlib.sha256(payload).hexdigest() != texture['sha256']:
                raise ValueError('live sprite payload differs from its manifest')
            symbol = f'LIVE_SPRITE_{material}'
            assets.texture(symbol, payload, size, 'Rgba4444')
            symbols.append(symbol)
            textures[material] = (len(symbols), size)
            model_first = len(model_rows) // 10
            entries[material * 4:material * 4 + 4] = [model_first, tiles, step, 0]
            if texture.get('track_spray'):
                if size != 64 or step != 64:
                    raise ValueError('track spray must use one 64×64 material')
                for u0, u1 in ((1, 63), (63, 1)):
                    points = [Vertex(point, uv=((u + .5) / 64, (v + .5) / 64))
                              for point, (u, v) in zip(BILLBOARD_POINTS,
                                  ((u0, 0), (u1, 0), (u1, 63), (u0, 63)), strict=True)]
                    append_geometry(meshlets, relocations, meshlet_count, points, BILLBOARD_FACES)
                    model_rows.extend(struct.pack('<5H', len(draws), 1, 4, 448, 16384))
                    draws.append((meshlet_count, 1, len(symbols), 65535, 65535, 2, 0, 0))
                    meshlet_count += 1
                continue
            for row in range(tiles):
                for column in range(tiles):
                    x0, y0 = column * step, row * step
                    covered = [(x, y) for y in range(step) for x in range(step)
                               if payload[level_offset(exponent, x0 + x, y0 + y)] & 15]
                    if covered:
                        xs, ys = zip(*covered)
                        # Keep a texel of bilinear support inside this animation tile.
                        low_x, high_x = max(0, min(xs) - 1), min(step - 1, max(xs) + 1)
                        low_y, high_y = max(0, min(ys) - 1), min(step - 1, max(ys) + 1)
                    else:
                        low_x = low_y = 0
                        high_x = high_y = 1
                    points = [Vertex((2 * x / (step - 1) - 1, 1 - 2 * y / (step - 1), 0),
                                     uv=((x0 + x + 0.5) / size, (y0 + y + 0.5) / size))
                              for x, y in ((low_x, low_y), (high_x, low_y),
                                           (high_x, high_y), (low_x, high_y))]
                    append_geometry(meshlets, relocations, meshlet_count, points,
                                    ((0, 1, 2), (0, 2, 3)))
                    append_shades(model_rows, draws, meshlet_count, len(symbols), 448)
                    meshlet_count += 1
        cross = package_assets['boost_cross']
        payload = package.read(cross['file'])
        if len(payload) != 64 * 64 * 2 or hashlib.sha256(payload).hexdigest() != cross['sha256']:
            raise ValueError('boost cross atlas differs from its manifest')
        blast = package_assets['blast']
        blast_payload = package.read(blast['file'])
        if (not 0 < blast['material'] < 32 or blast['material'] in textures
                or len(blast_payload) != 16 * 2 * 512
                or hashlib.sha256(blast_payload).hexdigest() != blast['sha256']):
            raise ValueError('blast tiles differ from their manifest')
        blast_small = package_assets['blast_small']
        blast_small_payload = package.read(blast_small['file'])
        if (len(blast_small_payload) != len(blast_payload)
                or hashlib.sha256(blast_small_payload).hexdigest() != blast_small['sha256']):
            raise ValueError('small blast tiles differ from their manifest')
        blast_quads = package_assets['blast_quads']
        blast_quad_payload = package.read(blast_quads['file'])
        if (len(blast_quad_payload) != 180 * 512
                or hashlib.sha256(blast_quad_payload).hexdigest() != blast_quads['sha256']):
            raise ValueError('blast quad tiles differ from their manifest')
        smoke = package_assets['smoke']
        smoke_payload = package.read(smoke['file'])
        if (len(smoke_payload) != 1024 * 512
                or hashlib.sha256(smoke_payload).hexdigest() != smoke['sha256']):
            raise ValueError('smoke tiles differ from their manifest')
        glow = package_assets['boost_glow']
        glow_payload = package.read(glow['file'])
        if (len(glow_payload) != 64 * 512
                or hashlib.sha256(glow_payload).hexdigest() != glow['sha256']):
            raise ValueError('boost glow tiles differ from their manifest')
        fireball = package_assets['fireball']
        fireball_payload = package.read(fireball['file'])
        if (len(fireball_payload) != 4 * 512
                or hashlib.sha256(fireball_payload).hexdigest() != fireball['sha256']):
            raise ValueError('FIREBALL tiles differ from their manifest')
        flame = package_assets['flame']
        flame_payload = package.read(flame['file'])
        if hashlib.sha256(flame_payload).hexdigest() != flame['sha256']:
            raise ValueError('FLAME4 tiles differ from their manifest')
        pickup = package_assets['pickup_lights']
        pickup_payload = package.read(pickup['file'])
        shield = package_assets['shield']
        shield_payload = package.read(shield['file'])
        if hashlib.sha256(shield_payload).hexdigest() != shield['sha256']:
            raise ValueError('shield light data differs from its manifest')
    assets.bytes('LIVE_SPRITE_MODELS', struct.pack(f'<{len(entries)}H', *entries))
    quad_directory = []
    pickup_uv = (13621, 2613, 2570, 13578)
    ring_uv = (16128, 0, 31, 16159)
    ground_light_uv = (257, 287, 7967, 7937)
    for material, uv in ((5, pickup_uv), (6, pickup_uv), (5, ring_uv), (19, ring_uv),
                         (25, ring_uv), (24, (0, 16128, 16191, 63)),
                         (22, (257, 319, 16191, 16129)), (4, ground_light_uv)):
        # Ground lights (4) and pickup lights (6) share the original GLOW surface.
        texture, size = textures[6 if material == 4 else material]
        first = len(model_rows) // 10
        quad_directory.extend((material, *uv, first))
        for corners in ((0, 1, 2), (0, 2, 3)):
            points = [Vertex(position, uv=(((uv[corner] & 255) + .5) / size,
                                           ((uv[corner] >> 8) + .5) / size))
                      for position, corner in zip(((0, 0, 0), (4, 0, 0), (0, 4, 0)), corners)]
            # The source quad pool renders both sides. The GPU drops the
            # back face, leaving one triangle with the original UV mapping.
            append_geometry(meshlets, relocations, meshlet_count, points, ((0, 1, 2), (0, 2, 1)))
            append_shades(model_rows, draws, meshlet_count, texture, 2048)
            meshlet_count += 1
    assets.bytes('LIVE_QUAD_MODELS', struct.pack(f'<{len(quad_directory)}H', *quad_directory))
    shapes_path = path.parent / 'live-ability-meshes.json'
    assets.sources.update((shapes_path, type(path)(__file__)))
    shapes = json.loads(shapes_path.read_bytes())
    if shapes['format'] != 'tankracer.live-ability-meshes.v1':
        raise ValueError('unsupported ability mesh archive')
    abilities = {'boost_cross': len(model_rows) // 10}
    assets.texture('LIVE_BOOST_CROSS_ATLAS', payload, 64, 'Rgba4444')
    symbols.append('LIVE_BOOST_CROSS_ATLAS')
    # One column per light variant, two original 16x16 triangle tiles per column.
    for variant in range(4):
        meshlet_count = append_billboard(meshlets, relocations, meshlet_count, model_rows,
                                         draws, len(symbols), ((variant, 0), (variant, 1)),
                                         1 / 64, 120, separate_faces=True)
    blast = bake_light_tiles(blast_payload, blast_small_payload, 0.375)
    blast_tiles = install_light_atlas(assets, pickup, pickup_payload, blast)
    atlas = bytearray(256 * 256 * 2)
    for tile in range(len(blast_quad_payload) // 512):
        offset = level_offset(8, (tile % 16) * 16, (tile // 16) * 16)
        atlas[offset:offset + 512] = blast_quad_payload[tile * 512:(tile + 1) * 512]
    if resident and pickup_presets:
        install_ray_tiles(atlas, blast_quad_payload)
    assets.texture('LIVE_BLAST_QUAD_ATLAS', atlas, 256, 'Rgba4444')
    symbols.append('LIVE_PICKUP_LIGHT_ATLAS')
    abilities['pickup_preset'] = len(model_rows) // 10 if pickup_presets else 65535
    abilities['pickup_preset_count'] = len(pickup_presets)
    meshlet_count = append_pickup_presets(meshlets, relocations, meshlet_count, model_rows, draws,
                                         len(symbols), pickup_presets)
    abilities['blast'] = len(model_rows) // 10
    directory = path.with_name('sprite-pages.json')
    assets.sources.update((directory, type(path)(__file__).with_name('bake_sprite_pages.py')))
    smoke_pages, blast_pages = read_page_directory(directory, smoke_payload, blast_payload)
    for face in range(0, len(blast_pages), 2):
        left, right = blast_pages[face:face + 2]
        split = UNKNOWN_PAGE not in (left, right) and left != right
        # encode_mesh accepts UNORM16; supply the reference's exact Q16 texel centers.
        meshlet_count = append_billboard(meshlets, relocations, meshlet_count, model_rows,
                                         draws, len(symbols), blast_tiles[face:face + 2],
                                         256 / 65535, 255, separate_faces=split)
    # The geometry directory follows the original base tiles. Smoke has
    # two source materials, each with 128 shades per exposure.
    smoke_tiles = bytearray()
    pairs = SMOKE_PAGE_PAIRS
    page_bytes = pairs * 1024
    pages = []
    for start in (0, 2 * pairs):
        offset = start * 1024
        smoke_tiles += bake_light_tiles(smoke_payload[offset:offset + page_bytes],
                                        smoke_payload[offset + page_bytes:offset + 2 * page_bytes],
                                        0.625, smoke=True)
        pages.extend(smoke_pages[start:start + pairs])
    glow_tiles = bake_light_tiles(glow_payload[:16384], glow_payload[16384:], 0.25)
    # The first pair holds the original orange close-up texture.
    fireball_tiles = fireball_payload[:1024]
    abilities['tiled_sprite'] = len(model_rows) // 10
    abilities['fireball_tile_pair'] = (len(smoke_tiles) + len(glow_tiles)) // (2 * 512)
    if resident:
        smoke_tiles = fit_quad_tiles(smoke_tiles)
    meshlet_count = append_tiled_sprites(assets, smoke_tiles + glow_tiles + fireball_tiles, meshlets,
                                        relocations, meshlet_count, model_rows, draws)
    abilities['pickup_light'] = len(model_rows) // 10
    meshlet_count = append_pickup_template(meshlets, relocations, meshlet_count, model_rows, draws)
    meshlet_count, flame_code = append_flame(assets, flame, flame_payload, shapes['models']['flame4'],
                                             meshlets, relocations, meshlet_count, model_rows, draws,
                                             symbols)
    abilities['shield'] = len(model_rows) // 10
    abilities['shield_faces'] = len(shapes['models']['shield']['faces'])
    meshlet_count, shield_code = append_shield(
        assets, json.loads(shield_payload), shapes['models']['shield'],
        meshlets, relocations, meshlet_count, model_rows, draws, symbols)
    pages.extend(blast_pages)
    packed_pages = [0] * (len(pages) // 4)
    for index, page in enumerate(pages):
        if page != UNKNOWN_PAGE:
            packed_pages[index // 4] |= (page + 1) << (4 * (index % 4))
    page_code = (
        f'static LIVE_SPRITE_PAGES:Buf<u16,{len(packed_pages)}>=Buf::new(['
        + ','.join(map(str, packed_pages)) + ']);\n'
        'pub fn live_sprite_page(index:u16)->u16 { '
        '(LIVE_SPRITE_PAGES[index >> 2] >> ((index & 3) << 2)) & 15 }\n'
        f'pub fn live_blast_pages(frame:u16)->u16 {{ '
        f'(LIVE_SPRITE_PAGES[{SMOKE_PAGES * SMOKE_PAGE_PAIRS // 4} + (frame >> 1)] >> ((frame & 1) << 3)) & 255 }}\n'
    )
    return meshlet_count, len(quad_directory) // 6, abilities, flame_code + shield_code + page_code


def append_billboard(meshlets, relocations, first, models, draws, texture, tiles, texel_uv, alpha,
                     *, separate_faces=False):
    count = append_billboard_geometry(meshlets, relocations, first, tiles, texel_uv, separate_faces)
    models.extend(struct.pack('<5H', len(draws), 1, 4, 448, 16384))
    draws.append((first, count, texture, 65535, (alpha << 8) | 255, 2, 0, 0))
    return first + count


def append_billboard_geometry(meshlets, relocations, first, tiles, texel_uv, separate_faces):
    points = []
    for (tile_x, tile_y), ids in zip(tiles, BILLBOARD_FACES, strict=True):
        x, y = tile_x * 16 + .5, tile_y * 16 + .5
        uvs = ((x, y), (x + 15, y), (x, y + 15))
        points.extend(Vertex(BILLBOARD_POINTS[i], uv=(u * texel_uv, v * texel_uv))
                      for i, (u, v) in zip(ids, uvs, strict=True))
    if separate_faces:
        count = 0
        for start in (0, 3):
            if append_geometry(meshlets, relocations, first + count, points[start:start + 3], ((0, 1, 2),)) != 1:
                raise ValueError('a split billboard face needs one meshlet')
            count += 1
    else:
        count = append_geometry(meshlets, relocations, first, points, ((0, 1, 2), (3, 4, 5)))
    return count


# Each 256-square smoke page has the same 128 pairs of triangular tiles.
SMOKE_PAGE_PAIRS = 128
SMOKE_PAGES = 2


def append_smoke_templates(meshlets, relocations, first):
    for pair in range(SMOKE_PAGE_PAIRS):
        tiles = [(tile >> 4, tile & 15) for tile in (2 * pair, 2 * pair + 1)]
        count = append_billboard_geometry(meshlets, relocations, first + pair, tiles, 256 / 65535, False)
        if count != 1:
            raise ValueError('a resident smoke card must fit one meshlet')
    return first + SMOKE_PAGE_PAIRS


def install_ray_tiles(atlas, payload):
    """Join the two authored triangles for each of the 25 radial shades."""
    pairs = b''.join(payload[t*512:(t+2)*512] for t in range(80, 180, 4))
    tiles = fit_quad_tiles(pairs)
    for i in range(25):
        tile = 180 + i
        offset = level_offset(8, (tile % 16) * 16, (tile // 16) * 16)
        atlas[offset:offset+512] = tiles[i*512:(i+1)*512]


def particle_tables():
    """Three uniforms followed by two index tables. Rays use smoke winding."""
    data = bytearray()
    for material in ('smoke', 'trail', 'ray'):
        if material == 'ray':
            # Lateral +1..-1, longitudinal -2..0. Pivot is the explosion center.
            scale, left, top, dx, dy, du, dv = 65536, 65536, -131072, -131072, 131072, 3840, 3840 << 16
        elif material == 'smoke':
            scale, left, top, dx, dy, du, dv = 4096, -4096, 4096, 8192, -8192, 3840, 3840 << 16
        else:
            # GLOW nontransparent bounds plus one filtering texel.
            scale, left, top, dx, dy, du, dv = 65536, -61375, 59329, 122752, -120704, 60415, -402718720
        params = [-scale, left, top, dx, dy, -dx, -top, -dy, du, dv]
        data += struct.pack('<26i', 0, 65536, *(x for a in params for x in (a, a)), -1, 0, -du, -du)
    for smoke in (True, False):
        rows = [0] * 11
        for tri in range(32):
            order = BILLBOARD_FACES[(tri & 1) ^ int(not smoke)]
            indices = sum((4 * (tri // 2) + v) << (6 * j) for j, v in enumerate(order))
            rows[tri // 3] |= indices << (18 * (tri % 3))
        data += struct.pack('<11Q', *rows)
    return bytes(data)


def fit_quad_tiles(payload):
    """Fit two triangular light maps to one bilinear RGBA4444 tile per shade."""
    import numpy as np

    channels = np.array([12, 8, 4, 0])
    rgba = np.frombuffer(payload, dtype='<u2').reshape(-1, 512, 1)
    rgba = ((rgba >> channels) & 15).astype(np.float64)

    def taps(x, y, offset=0):
        p, q = (np.rint(v * 3840).astype(int) for v in (x, y))
        base = offset + (p >> 8) + 16 * (q >> 8)
        bottom = (511 * (q & 255)) >> 8
        top = 511 - bottom
        tr, br = (w * (p & 255) >> 8 for w in (top, bottom))
        return [(np.minimum(base + d, offset + 255), w / 511)
                for d, w in zip((0, 1, 16, 17), (top - tr, tr, bottom - br, br))]

    def sample(data, stencil):
        return sum(data[:, i] * w[None, :, None] for i, w in stencil)

    def grid(n, inset):
        y, x = np.indices((n, n)).reshape(2, -1)
        return [(v + inset) / (n - 1 + 2 * inset) for v in (x, y)]

    def reference(x, y):
        right = x > y
        return sample(rgba, taps(np.where(right, x-y, x), np.where(right, y, y-x),
                                 right.astype(int) * 256))

    tile = np.rint(reference(*grid(16, 0)))
    points = grid(60, 0.5)
    target = reference(*points)
    stencil = taps(*points)
    current = sample(tile, stencil)
    weights = np.zeros((256, 3600))
    for index, w in stencil:
        weights[index, np.arange(3600)] += w
    # Alternate scan direction. At fixed alpha the three colors are independent.
    for scan in range(4):
        for i in (range(256) if scan % 2 == 0 else reversed(range(256))):
            at = np.flatnonzero(weights[i])
            w = weights[i, at][None, :]
            ref = target[:, at, :]
            values = current[:, at, :]
            alpha = values[:, :, 3]
            color = values[:, :, :3] - 7.5
            goal = ref[:, :, 3:] * (ref[:, :, :3] - 7.5)
            residual = goal - alpha[:, :, None] * color
            num = (residual * color).sum(2) + 36 * (ref[:, :, 3] - alpha)
            den = (color * color).sum(2) + 36
            delta = (num * w).sum(1) / ((den * w * w).sum(1) + 0.012)
            old = tile[:, i, 3]
            new = np.clip(np.rint(old + delta), 0, 15)
            alpha += (new - old)[:, None] * w
            old[:] = new
            aw = alpha * w
            delta = ((goal - alpha[:, :, None] * color) * aw[:, :, None]).sum(1)
            delta /= ((aw * aw).sum(1) + 0.012)[:, None]
            old = tile[:, i, :3]
            new = np.clip(np.rint(old + delta), 0, 15)
            values[:, :, :3] += (new - old)[:, None, :] * w[:, :, None]
            old[:] = new
            current[:, at, :] = values
    return (tile.astype(int) << channels).sum(2).astype('<u2').tobytes()


def pack_light_tiles(payload):
    sector_order = [level_offset(4, x, y) for y in range(16) for x in range(16)]
    packed = bytearray(len(payload))
    for start in range(0, len(payload), 512):
        for index, target in enumerate(sector_order):
            src = start + index * 2
            packed[start + target:start + target + 2] = payload[src:src + 2]
    return packed


def append_tiled_sprites(assets, payload, meshlets, relocations, first, models, draws):
    assets.bytes('LIVE_SPRITE_TILES', pack_light_tiles(payload), texture=True)
    models.extend(struct.pack('<5H', len(draws), 1, 4, 448, 16384))
    draws.append((first, 2, 0, 65535, 65535, 2, 0, 0))
    uv = ((.5 / 16, .5 / 16), (15.5 / 16, .5 / 16), (.5 / 16, 15.5 / 16))
    for face in BILLBOARD_FACES:
        points = [Vertex(BILLBOARD_POINTS[i], uv=pos) for i, pos in zip(face, uv, strict=True)]
        if append_geometry(meshlets, relocations, first, points, ((0, 1, 2),)) != 1:
            raise ValueError('a sprite tile needs one native triangle meshlet')
        first += 1
    return first


def append_flame(assets, manifest, payload, shape, meshlets, relocations, first, models, draws, symbols):
    faces = shape['faces']
    vertices = shape['vertices']
    if len(faces) != 18 or manifest['faces'] != len(faces):
        raise ValueError('FLAME4 requires the two authored cone surfaces')
    directory = len(faces) * FLAME_STYLE_COUNT * 2
    tiles = payload[directory:]
    tile_ids = list(struct.unpack(f'<{directory // 2}H', payload[:directory]))
    if (not 0 < manifest['tiles'] <= 256 or len(tiles) != manifest['tiles'] * 512
            or any(tile >= manifest['tiles'] for tile in tile_ids)):
        raise ValueError('invalid FLAME4 tile directory')
    packed = pack_light_tiles(tiles)
    atlas = bytearray(256 * 256 * 2)
    for tile in range(manifest['tiles']):
        offset = level_offset(8, (tile & 15) * 16, (tile >> 4) * 16)
        atlas[offset:offset + 512] = packed[tile * 512:(tile + 1) * 512]
    symbol = 'LIVE_FLAME_ATLAS'
    assets.texture(symbol, atlas, 256, 'Rgba4444')
    symbols.append(symbol)

    lengths = (210, 135)
    for index, face in enumerate(faces):
        points = [vertices[i] for i in face['indices']]
        if face['flags'] & 65 != 1 or sorted(point[2] for point in points) != [-lengths[index // 9], 0, 0]:
            raise ValueError('FLAME4 face must be double-sided with one moving tip')
    first_model = len(models) // 10
    for style in range(FLAME_STYLE_COUNT):
        anchor = (style >> 2) * 16 + 8
        geometry, triangles = [], []
        # Ordinary chase views see the short cone behind the long one.
        for index in (*range(9, 18), *range(9)):
            tile = tile_ids[style * len(faces) + index]
            x, y = (tile & 15) << 12, (tile >> 4) << 12
            first_vertex = len(geometry)
            for vertex, (u, v) in zip(faces[index]['indices'], ((128, 128), (3967, 128), (128, 3967)), strict=True):
                px, py, pz = vertices[vertex]
                position = (px / 1024, py / 1024, (pz - anchor if pz else 0) / 1024)
                geometry.append(Vertex(position, uv=((x + u) / 65535, (y + v) / 65535)))
            triangles.extend(((first_vertex, first_vertex + 1, first_vertex + 2),
                              (first_vertex, first_vertex + 2, first_vertex + 1)))
        grid = PositionEncoding(tuple(min(v.position[axis] for v in geometry) for axis in range(3)), 6)
        count = append_geometry(meshlets, relocations, first, geometry, triangles, encoding=grid)
        if count != 1:
            raise ValueError('a FLAME4 style must fit in one native meshlet')
        models.extend(struct.pack('<5H', len(draws), 1, 4, 512, 8192))
        draws.append((first, count, len(symbols), 65535, 65535, 2, 0, 0))
        first += count
    # Center the shared Z scale on the sum of the two source lengths. This
    # gives the two moving tips equal and opposite residual length errors.
    ratios = [round((sum(lengths) + 2 * delta) * 4096 / (sum(lengths) + 2 * ((delta & ~15) + 8)))
              for delta in range(64)]
    code = (f'pub const LIVE_FLAME_MODEL:u16={first_model};\n'
            'pub static LIVE_FLAME_RATIO:Buf<u16,64>=Buf::new([' + ','.join(map(str, ratios)) + ']);\n')
    return first, code


SHIELD_OWNERS = 8


def bake_shield_materials(tiles, palette, transfer):
    def colors(red, green, blue):
        result = []
        for row in palette:
            r, g, b = (min(92, row[i]) for i in (red, green, blue))
            profile = transfer[max(r, g, b)]
            result.append((profile[r] >> 4, profile[g] >> 4,
                           profile[b] >> 4, profile[0] & 15))
        return result

    def selected(variants, rgba):
        for variant, (witness, _) in enumerate(variants):
            if rgba[witness][3] != 0:
                return variant
        return len(variants)

    neutral = colors(16, 33, 50)
    normal = bytearray(8192)
    pairs = []
    alpha_energy = 0
    channel_energy = [0, 0, 0]
    neutral_mask = 0
    for tile, variants in enumerate(tiles):
        branches = [indices for _, indices in variants] + [[0x8000] * 256]
        authored = selected(variants, neutral)
        if authored < len(variants):
            neutral_mask |= 1 << tile
        neutral_indices = branches[authored]
        for i, index in enumerate(neutral_indices):
            r, g, b, a = neutral[index & 32767]
            if index & 32768:
                a = 0
            rgb = (r << 12) | (g << 8) | (b << 4)
            offset = (tile * 256 + i) * 2
            # Lift midtone opacity by one RGBA4444 step while preserving soft edges.
            opacity = a + 1 if 4 <= a <= 11 else a
            struct.pack_into('<H', normal, offset, rgb | opacity)
            alpha_energy += a * a
            for channel, value in enumerate((r, g, b)):
                channel_energy[channel] += (value * a) ** 2
        tile_pairs = []
        for branch in branches:
            counter = Counter((left, right) for left, right in zip(neutral_indices, branch)
                              if not (left | right) & 32768)
            samples = []
            for (left, right), count in counter.items():
                r, g, b, a = neutral[left]
                if a:
                    weight = count * a
                    samples.append((right, weight, weight * r, weight * g, weight * b))
            tile_pairs.append(samples)
        pairs.append(tile_pairs)

    def gain(numerator, denominator):
        return min(255, (numerator + denominator // 2) // max(1, denominator))

    tints = bytearray()
    for packed in range(4096):
        rgba = colors((packed >> 8) & 15, ((packed >> 4) & 15) + 17, (packed & 15) + 34)
        alpha = red = green = blue = mask = 0
        for tile, variants in enumerate(tiles):
            branch = selected(variants, rgba)
            if branch < len(variants):
                mask |= 1 << tile
            for index, wa, wr, wg, wb in pairs[tile][branch]:
                r, g, b, a = rgba[index]
                alpha += wa * a
                red += wr * r * a
                green += wg * g * a
                blue += wb * b * a
        a = gain(alpha * 255, alpha_energy)
        if a:
            r, g, b = (gain(value * 255 * 255, energy * a)
                       for value, energy in zip((red, green, blue), channel_energy))
        else:
            r = g = b = mask = 0
        tints.extend(struct.pack('<BBBBH', r, g, b, a, mask))
    tints.extend(struct.pack('<BBBBH', 255, 255, 255, 255, neutral_mask))
    return normal, tints


def append_shield(assets, data, shape, meshlets, relocations, first, models, draws, symbols):
    palette, transfer, layouts = (data[key] for key in ('paletteRows', 'transfer', 'layouts'))
    vertices, faces = shape['vertices'], shape['faces']
    face_index = data['faceIndex']
    if (data['format'] != 'tankracer.live-shield-light.v1' or len(faces) != len(face_index)
            or not 0 < len(vertices) <= 32 or not 0 < len(faces) * SHIELD_OWNERS <= 512
            or not 0 < len(palette) < 32768 or any(len(row) != 51 for row in palette)
            or [len(row) for row in transfer] != list(range(1, 94))):
        raise ValueError('invalid source shield tables')
    tables = bytearray()

    def place(data):
        offset = len(tables) // 2
        tables.extend(data)
        if len(tables) & 1:
            tables.append(0)
        return offset

    def words(values):
        return b''.join(struct.pack('<H', value & 65535) for value in values)

    tile_data, tiles = [], {}
    for index, versions in enumerate(layouts):
        if not versions:
            continue  # The source texture is transparent in this UV triangle.
        if len(versions) > 2 or len(tiles) >= 16:
            raise ValueError('shield tile directory exceeds the native layout')
        tiles[index] = len(tiles)
        entry = []
        for version in reversed(versions):
            indices = version['indices']
            witness = version['witness']
            if (len(indices) != 256 or not 0 <= witness < len(palette)
                    or any(not 0 <= value <= 65535 or (value & 32767) >= len(palette) for value in indices)):
                raise ValueError('invalid shield edge-fill map')
            entry.append((witness, indices))
        tile_data.append(entry)
    normal, tints = bake_shield_materials(tile_data, palette, transfer)
    assets.texture('LIVE_SHIELD_ATLAS', normal, 64, 'Rgba4444')
    face_rows = []
    symbols.append('LIVE_SHIELD_ATLAS')
    shield_models = 0
    first_meshlet = first
    for face, layout in zip(faces, face_index, strict=True):
        if not 0 <= layout < len(layouts):
            raise ValueError('shield face refers to an unknown layout')
        if face['flags'] & 1:
            raise ValueError('shield face must use source single-sided culling')
        ids = face['indices']
        if len(ids) != 3 or any(not 0 <= index < len(vertices) for index in ids):
            raise ValueError('invalid shield source triangle')
        source = [vertices[index] for index in ids]
        a, b = ([x - y for x, y in zip(p, source[0])] for p in source[1:])
        normal = [a[1]*b[2] - a[2]*b[1], a[2]*b[0] - a[0]*b[2], a[0]*b[1] - a[1]*b[0]]
        length = math.hypot(*normal)
        if length == 0:
            raise ValueError('degenerate source shield face')
        n = [round(x * 4096 / length) for x in normal]
        plane = round(sum(x * y for x, y in zip(n, source[0])) / 64)
        center = [round(sum(axis) * 64 / 3) for axis in zip(*source)]
        if layout not in tiles or face['flags'] & 64:
            face_rows.extend((0, *n, plane, *center, 65535))
            continue
        tile = tiles[layout]
        face_rows.extend((1 << tile, *n, plane, *center, shield_models))
        x, y = (tile // 4) * 16 + .5, (tile % 4) * 16 + .5
        uv = ((x, y), (x + 15, y), (x, y + 15))
        points = [Vertex(tuple(v / 1024 for v in p), uv=(u / 64, v / 64))
                  for p, (u, v) in zip(source, uv, strict=True)]
        count = append_geometry(meshlets, relocations, first, points, ((0, 2, 1),))
        if count != 1:
            raise ValueError("expected one native meshlet per shield face")
        models.extend(struct.pack('<5H', len(draws), 1, 4, 512, 8192))
        draws.append((first, count, len(symbols), 65535, 65535, 2, 0, 0))
        first += count
        shield_models += 1
    face_directory = place(words(face_rows))
    tint_directory = place(tints)
    if len(tables) > 32768:
        raise ValueError('shield geometry and tint data exceed one DSEG page')
    assets.bytes('LIVE_SHIELD_TABLES', tables)
    constants = dict(TINTS=tint_directory, FACES=face_directory, SOURCE_FACES=len(faces),
                     TABLE_WORDS=len(tables) // 2,
                     OWNERS=SHIELD_OWNERS, FIRST_MESHLET=first_meshlet)
    code = ('mod static_buffer; use static_buffer::StaticBuffer;\n'
            '#[static_buffer] pub const LIVE_SHIELD_BANK:StaticBuffer=StaticBuffer::new(32768,32768);\n'
            'pub fn live_shield_texture_sector()->u16 {\n'
            '    LIVE_SHIELD_ATLAS.memory.first_sector()\n'
            '}\n')
    code += ''.join(f'pub const LIVE_SHIELD_{key}:u16={value};\n' for key, value in constants.items())
    return first, code


def install_light_atlas(assets, pickup, payload, blast):
    keys = pickup['keys']
    if (not keys or keys != sorted(set(keys))
            or any(not 0 < key < 32768 for key in keys)):
        raise ValueError('invalid pickup light style directory')
    if len(payload) != 256 * 256 * 2 or hashlib.sha256(payload).hexdigest() != pickup['sha256']:
        raise ValueError('pickup light atlas differs from its manifest')
    first = len(keys) * 2
    tile_count = len(blast) // 512
    if first + tile_count > 256:
        raise ValueError('pickup and blast tiles exceed the native light atlas')
    # The pickup runtime addresses the original tile positions by style index.
    atlas = bytearray(payload)
    tiles = []
    for face, slot in enumerate(range(first, first + tile_count)):
        x, y = slot % 16, slot // 16
        offset = level_offset(8, x * 16, y * 16)
        if any(atlas[offset:offset + 512]):
            raise ValueError('blast tile overlaps occupied light atlas storage')
        atlas[offset:offset + 512] = blast[face * 512:(face + 1) * 512]
        tiles.append((x, y))
    assets.bytes('LIVE_PICKUP_LIGHT_KEYS', struct.pack(f'<{len(keys)}H', *keys))
    assets.texture('LIVE_PICKUP_LIGHT_ATLAS', atlas, 256, 'Rgba4444')
    return tiles


def append_pickup_template(meshlets, relocations, first, models, draws):
    # A 16x16 tile occupies one native texture macro. Every triangle uses the
    # same UVs, with the recorder binding a read-only view of the selected tile.
    positions = ((0, 0, 0), (4, 0, 0), (0, 4, 0))
    uv = ((.5, .5), (15.5, .5), (.5, 15.5))
    points = [Vertex(pos, uv=(u / 16, v / 16))
              for pos, (u, v) in zip(positions, uv, strict=True)]
    # Rays and waves have opposite winding in the same camera plane. The
    # native rasterizer keeps the front face of this double-sided template.
    count = append_geometry(meshlets, relocations, first, points, ((0, 1, 2), (0, 2, 1)))
    models.extend(struct.pack('<5H', len(draws), 1, 4, 2048, 16384))
    draws.append((first, count, 0, 65535, 65535, 2, 0, 0))
    return first + count


def append_pickup_presets(meshlets, relocations, first, models, draws, texture, presets):
    for vertices, grid, radius in presets:
        start = first
        stride = FACES_PER_MESHLET * 3
        for at in range(0, len(vertices), stride):
            points = vertices[at:at + stride]
            faces = [(i, i + 1, i + 2) for i in range(0, len(points), 3)]
            if append_geometry(meshlets, relocations, first, points, faces, encoding=grid,
                               cull_negative=False) != 1:
                raise ValueError('a pickup preset chunk must fit one native meshlet')
            first += 1
        models.extend(struct.pack('<5H', len(draws), 1, 4, radius, 16384))
        draws.append((start, first - start, texture, 65535, 65535, 2, 0, 0))
    return first


def append_geometry(meshlets, relocations, index, points, triangles, *, encoding=None,
                    cull_negative=True):
    binary, count, pointers = encode_mesh(points, triangles, encoding=encoding,
                                         cull_negative=cull_negative)
    directory_end = relocations[0][1]
    if (index + count) * 4 > directory_end:
        raise ValueError('live effect meshlets exceed reserved directory space')
    for item, (directory, start) in enumerate(pointers):
        _, span = struct.unpack_from('<HH', binary, directory)
        at = (index + item) * 4
        struct.pack_into('<HH', meshlets, at, 0, span)
        relocations.append((at, len(meshlets)))
        meshlets.extend(binary[start:start + (span + 1) * 128])
    return count


def append_shades(models, draws, meshlet, texture, radius):
    for alpha in (72, 128, 184, 255):
        models.extend(struct.pack('<5H', len(draws), 1, 4, radius, 16384))
        draws.append((meshlet, 1, texture, 65535, (alpha << 8) | 255, 2, 0, 0))
