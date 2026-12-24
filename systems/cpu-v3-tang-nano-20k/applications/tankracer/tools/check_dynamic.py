"""Validate finished native assets and their runtime loading contract."""
import hashlib
import json
import math
import os
import re
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile
from dynamic_assets import build, phase_layout
from prop_ring_assets import build as build_prop_ring
from route_ring import fixed_words

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'tools'))
from PIL import Image, ImageChops
from native_asset_source import Sources
from static_assets import add_race_hud
import ui_font
from gpu_texture_layout import level_offset
from bake_sprite_pages import UNKNOWN_PAGE, adjacent_quantization, read_page_directory
from live_assets import blast_models, build as build_live
from live_fragment_assets import append as append_fragments, encode_faces
from live_sprite_assets import append_pickup_presets, bake_light_tiles, pack_light_tiles
import pickup_light_assets
import race_preset
from driving_assets import projected_band_animation

ASSETS=Path(__file__).resolve().parents[1]/'assets/england'


def words(data):
    return list(struct.unpack('<'+'H'*(len(data)//2),data))


class RaceHudAtlas(unittest.TestCase):
    def test_pause_covers_every_existing_banner_pixel(self):
        sheet = Image.open(Path(__file__).resolve().parents[1] / 'assets/hud/race-hud.png')
        alpha = sheet.getchannel('A').point(lambda value: 255 if value >= 128 else 0)
        finish = alpha.crop((0, 96, 96, 128))
        pause = alpha.crop((96, 96, 192, 128))
        self.assertIsNone(ImageChops.difference(finish, pause).getbbox())
        pause_center = pause.crop((24, 0, 72, 32))
        for start in range(0, 192, 48):
            countdown = alpha.crop((start, 64, start + 48, 96))
            self.assertIsNone(ImageChops.subtract(countdown, pause_center).getbbox())

    def test_native_tiles_reassemble_the_race_hud_sheet(self):
        with tempfile.TemporaryDirectory() as tmp:
            assets = Sources(tmp)
            add_race_hud(assets)
            native = ui_font.preview((Path(tmp) / 'race_font.bin').read_bytes())
            sheet = Image.open(Path(__file__).resolve().parents[1] / 'assets/hud/race-hud.png')
            tiles = [(icon * 24 + col * 8, row * 16)
                     for icon in range(9) for row in range(2) for col in range(3)]
            tiles.extend((x, 32) for x in range(0, 152, 8))
            tiles.extend((x, 48) for x in range(0, 144, 8))
            tiles.extend((signal * 48 + col * 8, 64 + row * 16)
                         for signal in range(4) for row in range(2) for col in range(6))
            tiles.extend((banner * 96 + col * 8, 96 + row * 16)
                         for banner in range(2) for row in range(2) for col in range(12))
            for code, (left, top) in enumerate(tiles):
                for y in range(16):
                    for x in range(8):
                        pixel = native.getpixel((code % 16 * 8 + x, code // 16 * 16 + y))
                        source = sheet.getpixel((left + x, top + y))
                        self.assertEqual(ui_font.rgba5551(*pixel), ui_font.rgba5551(*source))


class Capture:
    def __init__(self):
        self.rows = []
        self.sources = set()
    def bytes(self,symbol,data,*,texture=False): self.rows.append((symbol,bytes(data)))
    def texture(self,symbol,data,size,pixel_format,mipmaps=False):
        self.rows.append((symbol,bytes(data)))
        assert pixel_format in ('Rgb565','Rgba4444') and size>0
    def mesh(self,symbol,data,directory_offset,meshlets,sector_pointers):
        self.rows.append((symbol,bytes(data)))
        self.sector_pointers = dict(sector_pointers)
        assert 0 <= directory_offset <= len(data) - meshlets * 4
        assert meshlets > 0 and len(sector_pointers) == meshlets

class NativeAssets(unittest.TestCase):
    def test_live_cutout_requires_solid_tint_and_mask_texture(self):
        model = struct.pack('<5H', 0, 4, 5, 64, 256)
        draws = b''.join(struct.pack('<8H', i, 1, texture, 65535, ba, phase, 0, 0)
                         for i, (texture, ba, phase) in enumerate((
                             (1, 0x80ff, 2), (1, 0xffff, 2), (2, 0xffff, 2), (1, 0xffff, 0))))
        rows, packed = phase_layout(model, draws, 1, 3, cutout_materials={1})
        self.assertEqual(words(rows)[3:6], [1, 1, 2])
        self.assertEqual(words(packed)[::5], [3, 1, 0, 2])

    def test_live_tint_run_flag_requires_distinct_half_colors(self):
        model = struct.pack('<5H', 0, 2, 1, 64, 256)
        first = (0, 1, 0, 0x0202, 0xff02, 0, 0, 0)
        cases = (
            ('distinct tint', (1, 1, 0, 0x0404, 0xff04, 0, 0, 0), 0x8002),
            ('same half-color', (1, 1, 0, 0x0303, 0xff03, 0, 0, 0), 2),
            ('other material', (1, 1, 1, 0x0404, 0xff04, 0, 0, 0), 2),
            ('multiple meshlets', (1, 2, 0, 0x0404, 0xff04, 0, 0, 0), 2),
        )
        for label, second, expected_count in cases:
            with self.subTest(label=label):
                packed = struct.pack('<16H', *first, *second)
                models, draws = phase_layout(model, packed, 1, 2, meshlet_count=3)
                self.assertEqual(words(models), [0, 10, 10, expected_count, 0, 0, 64, 256])
                self.assertEqual(words(draws), [*first[:5], *second[:5]])
                ordinary, _ = phase_layout(model, packed, 1, 2)
                self.assertEqual(words(ordinary)[3], 2)

    def test_pickup_preset_ages_cover_every_tick_and_birth_phase(self):
        ticks = (50,) if race_preset.FPS == 20 else (33, 33, 34)
        step = pickup_light_assets.LIFE_STEP // 128
        for phase in range(len(ticks)):
            life = pickup_light_assets.LIFE
            selected = []
            while life > 0:
                age = 0 if life >> 16 else (((-life & 65535) >> 7) + step // 2) // step
                selected.append(age)
                life -= 192 * ticks[phase]
                phase = (phase + 1) % len(ticks)
            self.assertEqual(selected, list(range(pickup_light_assets.FRAME_COUNT)))
            self.assertEqual(len(selected), 7 if len(ticks) == 1 else 11)

    def test_projected_band_uses_one_grid_for_every_birth_phase(self):
        ticks = (50,) if race_preset.FPS == 20 else (33, 33, 34)
        sectors = 10 if len(ticks) == 1 else 14
        with tempfile.TemporaryDirectory() as tmp:
            directory = projected_band_animation(Path(tmp), [4096] * 20480)
            payload = (Path(tmp) / 'projected-band-points.bin').read_bytes()
        self.assertEqual(len(payload), sectors * 128)
        for phase in range(len(ticks)):
            radius = 10
            for index in range(sectors):
                entry = directory[radius >> 10]
                self.assertEqual(entry >> 10, index)
                expected = struct.unpack_from('<h', payload, index * 128)[0]
                self.assertEqual(expected, 10 + index * 45000 // race_preset.FPS)
                self.assertEqual(expected & 1023, entry & 1023)
                self.assertLessEqual(abs(radius - expected), race_preset.BAND_TOLERANCE)
                radius += 45 * ticks[(phase + index) % len(ticks)]
            self.assertGreaterEqual(radius, 20480)

    def test_pickup_presets_fit_one_atlas_range_without_uv_spill(self):
        with zipfile.ZipFile(ASSETS / 'live-sprites.zip') as package:
            keys = json.loads(package.read('sprites.json'))['pickup_lights']['keys']
        palette = (128, 0, 0, 128, 128, 44, 0, 0, 0, 128, 20, 0, 128, 58, 0,
                   0, 0, 0, 128, 128, 20, 128, 58, 0, 0, 0, 0, 128, 0, 0)
        with tempfile.TemporaryDirectory() as tmp:
            catalog = Path(tmp)
            sine = [round(4096 * math.sin(math.tau * i / 16384)) for i in range(20480)]
            (catalog / 'sine.i16.bin').write_bytes(struct.pack('<20480h', *sine))
            (catalog / 'pickup-config.bin').write_bytes(
                struct.pack('<5i30H', 0, 0, 13631, 11796, 0, *palette))
            presets = tuple(pickup_light_assets.frames(catalog, 0.125, keys))
        # Reserve the directory and leave an unrelated first meshlet before the range.
        native, pointers = bytearray(256), [(0, 128)]
        models, draws = bytearray(), []
        end = append_pickup_presets(native, pointers, 1, models, draws, 2, presets)
        rows, batches = phase_layout(models, b''.join(struct.pack('<8H', *row) for row in draws),
                                     len(presets), 3)
        self.assertEqual(end, len(pointers))
        self.assertLessEqual(end - 1, pickup_light_assets.MESHLET_LIMIT)
        # The legacy draw samples the first red ray triangle in atlas cell (4, 6).
        # This asymmetric cell detects an exchange of the atlas row and column.
        first_ray_uv = struct.unpack_from('<HH', native, pointers[1][1] + 136)
        self.assertEqual(first_ray_uv, (4 * 4096 + 128, 6 * 4096 + 128))
        first_meshlet = 1
        for _, _, at, opaque, cutout, alpha, _, _ in struct.iter_unpack('<8H', rows):
            self.assertEqual((opaque, cutout, alpha), (0, 0, 1))
            first, count, atlas, rg, ba = struct.unpack_from('<5H', batches, at * 2)
            self.assertEqual((first, atlas, rg, ba), (first_meshlet, 2, 65535, 65535))
            self.assertIn(count, (1, 2))
            for packet in range(first, first + count):
                pointer, address = pointers[packet]
                self.assertLessEqual(pointer + 4, 128)
                vertices, triangles = struct.unpack_from('<BB', native, address)
                self.assertEqual(vertices, 3 * triangles)
                self.assertLessEqual(triangles, pickup_light_assets.FACES_PER_MESHLET)
                self.assertFalse(native[address + 3] & 128)
                for face in range(triangles):
                    uv = [struct.unpack_from('<HH', native, address + 136 + (face * 3 + i) * 12)
                          for i in range(3)]
                    cell = tuple(value >> 12 for value in uv[0])
                    self.assertLess(cell[1] * 16 + cell[0], len(keys) * 2)
                    self.assertEqual([tuple(value >> 12 for value in point) for point in uv], [cell] * 3)
                    self.assertEqual([tuple(value & 4095 for value in point) for point in uv],
                                     [(128, 128), (3968, 128), (128, 3968)])
            first_meshlet += count
        self.assertEqual(first_meshlet, end)

    def test_sprite_pages_bind_the_two_live_tile_sources(self):
        with zipfile.ZipFile(ASSETS / 'live-sprites.zip') as package:
            sprites = json.loads(package.read('sprites.json'))
            smoke = package.read(sprites['smoke']['file'])
            blast = package.read(sprites['blast']['file'])
        smoke_pages, blast_pages = read_page_directory(ASSETS / 'sprite-pages.json', smoke, blast)
        self.assertEqual(len(smoke_pages), 512)
        self.assertIn(UNKNOWN_PAGE, smoke_pages)
        self.assertGreater(sum(page != UNKNOWN_PAGE for page in smoke_pages), 100)
        self.assertEqual(blast_pages[7 * 2:7 * 2 + 2], [0, 2])
        a = bytes(512)
        self.assertTrue(adjacent_quantization(a, b'\x11\x11' + a[2:]))
        self.assertFalse(adjacent_quantization(a, b'\x21\x11' + a[2:]))
        self.assertFalse(adjacent_quantization(a, b'\x11\x11\x11\x11' + a[4:]))

    def test_clipped_pickup_wave_matches_the_reference_faces(self):
        recipe = json.loads((ASSETS / 'pickup-atlas-sources.json').read_bytes())
        wave = recipe['inputs']['wave']
        with zipfile.ZipFile(ASSETS / 'live-sprites.zip') as package:
            pickup = json.loads(package.read('sprites.json'))['pickup_lights']
            atlas = package.read(pickup['file'])
        self.assertEqual(hashlib.sha256(atlas).hexdigest(), recipe['atlasSha256'])
        keys = json.dumps(pickup['keys'], separators=(',', ':')) + '\n'
        self.assertEqual(hashlib.sha256(keys.encode()).hexdigest(), recipe['keysSha256'])
        first = pickup['keys'].index(0x300f) * 2
        faces = bytearray()
        for face in range(2):
            slot = first + face
            at = ((slot % 16) * 16 + slot // 16) * 512
            faces.extend(atlas[at:at + 512])
        self.assertEqual(hashlib.sha256(faces).hexdigest(), wave['sha256'])

    def test_projected_blast_atlas_retains_each_baked_variant(self):
        captured = Capture()
        build_live(captured, ASSETS, [])
        native = dict(captured.rows)
        with zipfile.ZipFile(ASSETS / 'live-sprites.zip') as package:
            entry = json.loads(package.read('sprites.json'))['blast_quads']
            source = package.read(entry['file'])
        atlas = native['LIVE_BLAST_QUAD_ATLAS']
        self.assertEqual(len(source), 180 * 512)
        self.assertEqual(len(atlas), 256 * 512)
        for slot in range(256):
            at = ((slot % 16) * 16 + slot // 16) * 512
            expected = source[slot * 512:(slot + 1) * 512] if slot < 180 else bytes(512)
            self.assertEqual(atlas[at:at + 512], expected)

    def test_pool_quad_templates_keep_both_windings(self):
        captured = Capture()
        build_live(captured, ASSETS, [])
        native = dict(captured.rows)
        models, draws = words(native['DYN_MODELS']), words(native['DYN_DRAWS'])
        for _, _, _, _, _, base in struct.iter_unpack('<6H', native['LIVE_QUAD_MODELS']):
            for face in (0, 1):
                alpha = models[(base + face * 4) * 8 + 2]
                first, count = draws[alpha:alpha + 2]
                self.assertEqual(count, 1)
                address = captured.sector_pointers[first * 4]
                corners, indices = struct.unpack_from('<HH', native['DYN_MESH'], address)
                self.assertEqual(corners, 0x0203)
                start = address + 128 + ((indices >> 8) & 127) * 8
                order = struct.unpack_from('<Q', native['DYN_MESH'], start)[0]
                self.assertEqual(order & ((1 << 36) - 1), (0x1080 << 18) | 0x2040)

    def test_shield_uses_one_atlas_and_one_meshlet_per_textured_face(self):
        captured = Capture()
        code, _ = build_live(captured, ASSETS, [])
        native = dict(captured.rows)
        atlas = [name for name, _ in captured.rows
                 if name.startswith('LIVE_SHIELD_') and name.endswith('_ATLAS')]
        self.assertEqual(atlas, ['LIVE_SHIELD_ATLAS'])
        pixels = words(native[atlas[0]])
        self.assertEqual(len(pixels), 64 * 64)
        self.assertEqual({pixel & 15 for pixel in pixels}, {0, 2, 3, 5, 8, 9})
        faces = int(re.search(r'LIVE_SHIELD_SOURCE_FACES:u16=(\d+)', code)[1])
        tints = int(re.search(r'LIVE_SHIELD_TINTS:u16=(\d+)', code)[1])
        self.assertEqual(tints, faces * 9)
        table = words(native['LIVE_SHIELD_TABLES'])
        self.assertEqual(len(table), tints + 4097 * 3)
        meshlets = [table[i + 8] for i in range(0, tints, 9) if table[i]]
        self.assertEqual(meshlets, list(range(len(meshlets))))
        self.assertGreater(len(meshlets), 0)

    def test_ground_lights_share_glow_with_pickups(self):
        captured = Capture()
        build_live(captured, ASSETS, [])
        native = dict(captured.rows)
        quads = {material: (uv, base) for material, *uv, base in
                 struct.iter_unpack('<6H', native['LIVE_QUAD_MODELS'])}
        uv, base = quads[4]
        self.assertEqual(uv, [257, 287, 7967, 7937])
        models, draws = words(native['DYN_MODELS']), words(native['DYN_DRAWS'])
        pickup_draw = models[(quads[6][1] + 3) * 8 + 2]
        for face, corners in enumerate(((0, 1, 2), (0, 2, 3))):
            draw = models[(base + face * 4 + 3) * 8 + 2]
            meshlet, count, texture, rg, ba = draws[draw:draw + 5]
            self.assertEqual((count, texture, rg, ba), (1, draws[pickup_draw + 2], 65535, 65535))
            address = captured.sector_pointers[meshlet * 4]
            native_uv = [struct.unpack_from('<HH', native['DYN_MESH'], address + 136 + i * 12)
                         for i in range(3)]
            self.assertEqual(native_uv, [((uv[i] & 255) * 1024 + 512, (uv[i] >> 8) * 1024 + 512)
                                         for i in corners])

    def test_blast_faces_share_pickup_atlas_with_exact_texel_centers(self):
        captured = Capture()
        code, _ = build_live(captured, ASSETS, [])
        native = dict(captured.rows)
        with zipfile.ZipFile(ASSETS / 'live-sprites.zip') as package:
            sprites = json.loads(package.read('sprites.json'))
            pickup = sprites['pickup_lights']
            original = package.read(pickup['file'])
            blast = package.read(sprites['blast']['file'])
            blast_small = package.read(sprites['blast_small']['file'])
            smoke = package.read(sprites['smoke']['file'])
        atlas = native['LIVE_PICKUP_LIGHT_ATLAS']
        self.assertEqual(len(atlas), len(original))
        self.assertFalse(any(name.startswith('LIVE_BLAST_ATLAS_') for name in native))
        material = int(re.search(
            r'output\[(\d+)u16\] = UnlitMaterial::textured\(LIVE_PICKUP_LIGHT_ATLAS,', code)[1])
        base = int(re.search(r'LIVE_BLAST:u16=(\d+)', code)[1])
        first_tile = len(pickup['keys']) * 2
        _, blast_pages = read_page_directory(ASSETS / 'sprite-pages.json', smoke, blast)
        models, draws = words(native['DYN_MODELS']), words(native['DYN_DRAWS'])
        for frame in range(16):
            alpha = models[(base + frame) * 8 + 2]
            first, count, texture, rg, ba = draws[alpha:alpha + 5]
            left, right = blast_pages[frame * 2:frame * 2 + 2]
            split = UNKNOWN_PAGE not in (left, right) and left != right
            self.assertEqual((count, texture, rg, ba), (1 + split, material, 65535, 65535))
            for face in range(2):
                col = (first_tile + frame * 2 + face) % 16
                row = (first_tile + frame * 2 + face) // 16
                u, v = 4096 * col + 128, 4096 * row + 128
                address = captured.sector_pointers[(first + (face if split else 0)) * 4]
                vertex = address + 136 + (0 if split else face * 36)
                uv = [struct.unpack_from('<HH', native['DYN_MESH'], vertex + corner * 12)
                      for corner in range(3)]
                self.assertEqual(uv, [(u, v), (u + 3840, v), (u, v + 3840)])
        blast_tiles = bake_light_tiles(blast, blast_small, 0.375)
        for slot in range(256):
            col, row = slot % 16, slot // 16
            at = (col * 16 + row) * 512
            index = slot - first_tile
            expected = (blast_tiles[index * 512:(index + 1) * 512] if 0 <= index < 32
                        else original[at:at + 512])
            self.assertEqual(atlas[at:at + 512], expected)

    def test_boost_cross_has_one_meshlet_per_sortable_face(self):
        captured = Capture()
        code, _ = build_live(captured, ASSETS, [])
        base = int(re.search(r'LIVE_BOOST_CROSS:u16=(\d+)', code)[1])
        native = dict(captured.rows)
        models, draws = words(native['DYN_MODELS']), words(native['DYN_DRAWS'])
        for variant in range(4):
            alpha = models[(base + variant) * 8 + 2]
            first, span, _, rg, ba = draws[alpha:alpha + 5]
            self.assertEqual((span, rg, ba), (2, 65535, 120 * 256 + 255))
            for face in range(2):
                address = captured.sector_pointers[(first + face) * 4]
                self.assertEqual(struct.unpack_from('<H', native['DYN_MESH'], address)[0], 0x0103)

    def test_blast_styles_use_one_ordered_draw_with_a_shared_quantization_grid(self):
        mesh, relocations = bytearray(384), [(0, 384)]
        models, draws = bytearray(), []
        with tempfile.TemporaryDirectory() as tmp:
            sine = Path(tmp) / 'sine.i16.bin'
            sine.write_bytes(struct.pack('<20480h', *(
                round(4096 * math.sin(i * math.tau / 16384)) for i in range(20480))))
            self.assertEqual(blast_models(sine, mesh, relocations, models, draws, 17), 0)
        self.assertEqual(len(models), 45 * 10)
        self.assertEqual(len(relocations), 1 + 65)
        for style, draw in enumerate(draws):
            count = 2 if style < 20 else 1
            self.assertEqual(draw[1:], (count, 17, 65535, 65535, 2, 0, 0))
            self.assertEqual(struct.unpack_from('<5H', models, style * 10)[:3], (style, 1, 4))
            for index in range(draw[0], draw[0] + count):
                offset = relocations[index][1]
                vertices, triangles = struct.unpack_from('<2B', mesh, offset)
                self.assertEqual(triangles, 12 if style < 20 else 2)
                self.assertGreaterEqual(vertices, triangles)
                self.assertEqual(struct.unpack_from('<iiiI', mesh, offset + 16), (-(4 << 16), -(4 << 16), 0, 10))

    def test_flame_styles_keep_tiles_and_pack_both_cones_in_one_draw(self):
        captured = Capture()
        code, _ = build_live(captured, ASSETS, [])
        native = dict(captured.rows)
        with zipfile.ZipFile(ASSETS / 'live-sprites.zip') as package:
            flame = json.loads(package.read('sprites.json'))['flame']
            source = package.read(flame['file'])
        shape = json.loads((ASSETS / 'live-ability-meshes.json').read_bytes())['models']['flame4']
        size = flame['faces'] * 16 * 2
        original = pack_light_tiles(source[size:])
        tiles = words(source[:size])
        first = int(re.search(r'LIVE_FLAME_MODEL:u16=(\d+)', code)[1])
        material = int(re.search(
            r'output\[(\d+)u16\] = UnlitMaterial::textured\(LIVE_FLAME_ATLAS,', code)[1])
        models, draws = words(native['DYN_MODELS']), words(native['DYN_DRAWS'])
        atlas = native['LIVE_FLAME_ATLAS']
        for tile in range(flame['tiles']):
            start = level_offset(8, (tile & 15) * 16, (tile >> 4) * 16)
            self.assertEqual(atlas[start:start + 512], original[tile * 512:(tile + 1) * 512])
        for style in range(16):
            model = (first + style) * 8
            alpha = models[model + 2]
            self.assertEqual(models[model + 3:model + 6], [0, 0, 1])
            self.assertEqual(draws[alpha + 1:alpha + 5], [1, material, 65535, 65535])
            address = captured.sector_pointers[draws[alpha] * 4]
            mesh = native['DYN_MESH']
            self.assertEqual(struct.unpack_from('<2B', mesh, address), (54, 36))
            ox, oy, oz, shift = struct.unpack_from('<iiiI', mesh, address + 16)
            self.assertEqual(shift, 6)
            anchor = (style // 4) * 16 + 8
            for output, index in enumerate((*range(9, 18), *range(9))):
                tile = tiles[style * 18 + index]
                x, y = (tile & 15) * 4096, (tile >> 4) * 4096
                uvs = ((x + 128, y + 128), (x + 3967, y + 128), (x + 128, y + 3967))
                for corner, vertex in enumerate(shape['faces'][index]['indices']):
                    at = address + 128 + (output * 3 + corner) * 12
                    packed, = struct.unpack_from('<I', mesh, at)
                    position = tuple(base // 64 + ((packed >> (10 * i)) & 1023)
                                     for i, base in enumerate((ox, oy, oz)))
                    px, py, pz = shape['vertices'][vertex]
                    self.assertEqual(position, (px, py, pz - anchor if pz else 0))
                    self.assertEqual(struct.unpack_from('<HH', mesh, at + 8), uvs[corner])
        ratios = re.search(r'LIVE_FLAME_RATIO:Buf<u16,64>=Buf::new\(\[([0-9,]+)\]\)', code)[1]
        for delta, ratio in enumerate(map(int, ratios.split(','))):
            anchor = (delta // 16) * 16 + 8
            for length in (210, 135):
                self.assertLess(abs((length + anchor) * ratio / 4096 - (length + delta)), 1.7)

    def test_light_bake_weights_rgb_by_opacity_and_preserves_edge_fill(self):
        base = struct.pack('<3H', 0xf000, 0xf000, 0xf004)
        bright = struct.pack('<3H', 0x00f8, 0x00f0, 0x00f8)
        self.assertEqual(words(bake_light_tiles(base, bright, 0.5)), [0x00f4, 0x8080, 0x50a6])

    def test_smoke_tiles_have_neutral_green_fringe(self):
        with zipfile.ZipFile(ASSETS / 'live-sprites.zip') as package:
            smoke = json.loads(package.read('sprites.json'))['smoke']
            pixels = package.read(smoke['file'])
        self.assertEqual(len(pixels), 1024 * 512)
        self.assertEqual(hashlib.sha256(pixels).hexdigest(), smoke['sha256'])
        low_alpha = [value for value, in struct.iter_unpack('<H', pixels) if 1 <= (value & 15) <= 3]
        self.assertTrue(low_alpha)
        excess_green = [value for value in low_alpha
                        if ((value >> 8) & 15) > max(value >> 12, (value >> 4) & 15)]
        self.assertFalse(excess_green, f'{len(excess_green)} low-alpha smoke texels have excess green')

    def test_smoke_draw_templates_reuse_geometry_across_two_pages(self):
        captured = Capture()
        code, _ = build_live(captured, ASSETS, [])
        native = dict(captured.rows)
        first_mesh = int(re.search(r'LIVE_SMOKE_MESHLET_FIRST:u16=(\d+)', code)[1])
        first_material = int(re.search(r'LIVE_SMOKE_MATERIAL_FIRST:u16=(\d+)', code)[1])
        material_count = int(re.search(r'LIVE_MATERIALS:u16=(\d+)', code)[1])
        self.assertEqual(first_material + 2, material_count)
        for local in range(128):
            mesh = first_mesh + local
            packet = captured.sector_pointers[mesh * 4]
            for face in range(2):
                tile = 2 * local + face
                u, v = (tile >> 4) * 4096 + 128, (tile & 15) * 4096 + 128
                corners = [struct.unpack_from('<HH', native['DYN_MESH'],
                           packet + 136 + (face * 3 + i) * 12) for i in range(3)]
                self.assertEqual(corners, [(u, v), (u + 3840, v), (u, v + 3840)])

    def test_smoke_tile_banks_can_be_bound_as_native_atlases(self):
        captured = Capture()
        build_live(captured, ASSETS, [])
        tiles = dict(captured.rows)['LIVE_SPRITE_TILES']
        with zipfile.ZipFile(ASSETS / 'live-sprites.zip') as package:
            manifest = json.loads(package.read('sprites.json'))
            smoke = package.read(manifest['smoke']['file'])
            glow = package.read(manifest['boost_glow']['file'])
            fireball = package.read(manifest['fireball']['file'])
        source = b''.join(bake_light_tiles(smoke[i:i + 131072], smoke[i + 131072:i + 262144],
                                          0.625, smoke=True) for i in (0, 262144))
        self.assertEqual(len(tiles), (256 + 16 + 1) * 1024)
        self.assertEqual(tiles[len(source):-1024], pack_light_tiles(
            bake_light_tiles(glow[:16384], glow[16384:], 0.25)))
        self.assertEqual(tiles[-1024:], pack_light_tiles(fireball[:1024]))
        for value in words(source):
            if value & 15 <= 3:
                self.assertLessEqual((value >> 8) & 15, max(value >> 12, (value >> 4) & 15))
        for tile in range(len(source) // 512):
            bank, local = divmod(tile, 256)
            x, y = (local >> 4) * 16, (local & 15) * 16
            base = bank * 256 * 512
            start = tile * 512
            for dy in range(16):
                address = base + level_offset(8, x, y + dy)
                row = start + dy * 32
                self.assertEqual(tiles[address:address + 32], source[row:row + 32])

    def test_prop_ring_links_one_native_atlas_and_closed_route(self):
        route = json.loads((ASSETS / 'route.json').read_bytes())
        waypoints = {point['name']: point['position'] for point in route['points']}
        loop = [(waypoints[name][0] / 8, waypoints[name][2] / 8)
                for name in route['main_loop']]
        directory = []
        for a, b in zip(loop, loop[1:] + loop[:1]):
            directory.extend((0, 0, *fixed_words(a[0]), *fixed_words(a[1]),
                              *fixed_words(b[0] - a[0]), *fixed_words(b[1] - a[1]), 0, 0))
        captured = Capture()
        _, info = build_prop_ring(
            captured, ASSETS / 'opaque-props.zip', directory,
            dict(segment_count=len(loop), camera_corridor=3), (0, 0, 0), .125,
            route['source']['scene_sha256'])
        self.assertEqual([name for name, _ in captured.rows],
                         ['PROP_MESH', 'PROP_ATLAS', 'PROP_RING_DRAWS',
                          'PROP_RING_ROUTE', 'PROP_RING_POSES'])
        self.assertEqual(info['atlas']['grid_log2'], 2)
        self.assertEqual(info['table_bytes'], len(loop) * 4)
        self.assertEqual(info['pose_bytes'], len(info['props']) * 52)
        poses = words(dict(captured.rows)['PROP_RING_POSES'])
        self.assertEqual(info['draw_counts'], list(poses[25::26]))
        self.assertTrue(any(start + count > len(info['props']) for start, count in info['spans']))
        self.assertLess(info['maximum_selected'], len(info['props']))

        material_capture = Capture()
        code, material_info = build_prop_ring(
            material_capture, ASSETS / 'opaque-props.zip', directory,
            dict(segment_count=len(loop), camera_corridor=3), (0, 0, 0), .125,
            route['source']['scene_sha256'], native_materials=True)
        native = dict(material_capture.rows)
        self.assertIn('pub const PROP_ATLAS_GRID:u16=0;', code)
        self.assertEqual(native['PROP_RING_ROUTE'], dict(captured.rows)['PROP_RING_ROUTE'])
        self.assertEqual(native['PROP_RING_POSES'], dict(captured.rows)['PROP_RING_POSES'])
        slots = words(native['PROP_RING_DRAWS'])[3::4]
        self.assertEqual(set(value >> 8 for value in slots), set(range(len(material_info['textures']))))
        self.assertLess(material_info['texture_bytes'], info['texture_bytes'])
        with zipfile.ZipFile(ASSETS / 'dynamic-scene.zip') as package:
            scene = json.loads(package.read('native.json'))
            resources = {row['symbol']: row['file'] for row in scene['resources']}
            for index, symbol in enumerate(material_info['textures']):
                self.assertEqual(native[f'PROP_TEXTURE_{index}'], package.read(resources[symbol]))

    def test_live_roles_and_prop_ring_use_same_object_rows(self):
        with zipfile.ZipFile(ASSETS / 'opaque-props.zip') as package:
            ring = json.loads(package.read('props.json'))['props']
        prop_rows = [prop['id'] - 1 for prop in ring]
        captured = Capture()
        code, _ = build_live(captured, ASSETS, prop_rows)
        native = dict(captured.rows)
        placed = words(native['LIVE_PLACED_MODELS'])
        self.assertTrue(all(placed[row] == 65535 for row in prop_rows))
        # The lap-two telephone booth has holes, not a translucent surface.
        phone = placed[225]
        self.assertNotEqual(phone, 65535)
        models = words(native['DYN_MODELS'])
        model = models[phone * 8:phone * 8 + 8]
        self.assertEqual(list(model[3:6]), [0, 1, 0])
        self.assertEqual(model[7], 4800)
        for rows, counts in (((75, 76), [6, 0, 0]), ((77,), [6, 0, 0]),
                             ((124, 220), [1, 3, 0]),  # ROLLS body and glass share a cutout texture.
                             ((208, 212), [0, 5, 0]), ((217, 230), [0, 10, 0])):
            placed_model = placed[rows[0]]
            self.assertNotEqual(placed_model, 65535)
            self.assertTrue(all(placed[row] == placed_model for row in rows))
            opaque, cutout, alpha = models[placed_model * 8 + 3:placed_model * 8 + 6]
            # The high bit marks live depth ranges eligible for tint batching.
            self.assertEqual([opaque & 0x7fff, cutout & 0x7fff, alpha], counts)
        guns = words(native['LIVE_GUN_MAP'])

        def table(name):
            match = re.search(rf'{name}:Buf<u16,\d+>=Buf::new\(\[(.*?)\]\)', code)
            return list(map(int, match[1].split(',')))

        parts = table('LIVE_CAR_PARTS')
        strides = table('LIVE_TRACK_STRIDES')
        self.assertEqual(len(parts), 9 * 7)
        self.assertEqual(len(strides), 9 * 2)
        self.assertEqual([i for i, at in enumerate(parts) if at == 65535], [7 + 2])
        self.assertTrue(all(i == 65535 or i * 8 < len(models) for i in parts))
        self.assertEqual(len({parts[slot * 7 + 2] for slot in range(2, 9)}), 7)
        for side, stride in enumerate(strides):
            at = parts[side // 2 * 7 + 3 + side % 2] * 8
            self.assertEqual(stride, models[at + 2] - models[at])

        stride = int(re.search(r'LIVE_GUN_WORDS:u16=(\d+)', code)[1])
        self.assertEqual(len(guns), 7 * stride)
        records = [guns[start:start + stride] for start in range(0, len(guns), stride)]
        self.assertEqual(len(records), 7)
        self.assertEqual(len({record[2] for record in records}), 7)
        for record in records:
            self.assertEqual(list(record[:2]), [24, 1])
            self.assertEqual(record[3], 24)
            self.assertEqual(set(record[4:]), set(range(0, 24, 3)))
        with self.assertRaisesRegex(ValueError, 'assigned to both live models and the prop ring'):
            build_live(Capture(), ASSETS, prop_rows + [80])

    def test_draw_table_rejects_material_outside_linked_templates(self):
        models = struct.pack('<5H', 0, 1, 1, 1, 1)
        draws = struct.pack('<8H', 0, 1, 2, 65535, 65535, 0, 0, 0)
        with self.assertRaisesRegex(ValueError, 'invalid material index'):
            phase_layout(models, draws, 1, 2)

    def test_fragment_remap_keeps_distinct_corners_at_shared_positions(self):
        points = [(0, 0, 0), (16, 0, 0), (0, 16, 0)] * 2
        face = [0] * 19
        face[4] = 4096
        face[5] = 0x7bde
        face[7:10] = [0, 255, 0xff00]
        key, native, remap = encode_faces(points, [0, 1, 2, 3, 4, 5, 0, 1, 2], [0, 0, 64],
                                          face * 3, [('box', [])], {'box': (6, 1)})[0]
        self.assertEqual(key, (7, 65535, 65535, 1))
        self.assertEqual(tuple(native[:2]), (6, 4))
        self.assertEqual(remap, [0, 0, 3, 0, 6, 0, 9, 1, 12, 1, 15, 1])
        # A live upload consumes one contiguous position column. The second
        # column maps each corner to the face that controls its retirement.
        assets = Capture()
        objects = [(0, 10, (18, 3, [(key, native, remap)]))]
        append_fragments(assets, objects, {7: 0}, bytearray(), [], bytearray(128), [])
        layout = words(dict(assets.rows)['LIVE_FRAGMENT_LAYOUT'])
        start, count = layout[:2]
        self.assertEqual(layout[start:start + count],
                         [0, 18, 3, 1, 1, 6, 0, 3, 6, 9, 12, 15, 0, 0, 0, 1, 1, 1])
        # Each preserved face has both windings.
        vertex_units = native[3] & 127
        packed, = struct.unpack_from('<Q', native, 128 + vertex_units * 8)
        self.assertEqual((packed & 0x3ffff, packed >> 18 & 0x3ffff),
                         (1 << 6 | 2 << 12, 2 << 6 | 1 << 12))

    def test_finished_payloads_and_directories(self):
        for name in ['vehicles','dynamic-scene']:
            with zipfile.ZipFile(ASSETS/(name+'.zip')) as package:
                manifest=json.loads(package.read('native.json'))
            camera=(ASSETS/manifest.get('camera_file','cameras-replay.json.gz')).read_bytes()
            captured=Capture()
            with patch.dict(os.environ, {'TANKRACER_REPLAY_FRAME': '65535', 'TANKRACER_AMBIENT': '7'}):
                code,info=build(captured,ASSETS/(name+'.zip'),camera,manifest['frame_count'],.125)
            with zipfile.ZipFile(ASSETS/(name+'.zip')) as package:
                manifest=json.loads(package.read('native.json'))
                linked=[r for r in manifest['resources'] if r['symbol']!='DYN_SHELL']
                self.assertEqual(len(captured.rows),len(linked))
                for (symbol,data),row in zip(captured.rows,linked):
                    self.assertEqual(symbol,row['symbol'])
                    if symbol not in ('DYN_MODELS', 'DYN_DRAWS', 'FX_GROUPS'):
                        self.assertEqual(hashlib.sha256(data).hexdigest(),row['sha256'])
                        self.assertEqual(len(data),row['bytes'])
                native = dict(captured.rows)
                if 'FX_GROUPS' in native:
                    source = [r for r in linked if r['symbol'] == 'FX_GROUPS'][0]
                    groups = tuple(struct.iter_unpack('<4H', package.read(source['file'])))
                    self.assertEqual(len(native['FX_GROUPS']), 6 * len(groups))
                    threshold = int(re.search(r'FX_WORLD_MIN_GROUPS:u16=(\d+);', code)[1])
                    palette = re.search(r'FX_WORLD_KEYS:.*?Buf::new\(\[([\d,]+)\]\)', code)
                    keys = tuple(map(int, palette[1].split(','))) if palette else ()
                    for first, count in struct.iter_unpack('<2H', native['FX_INDEX']):
                        decoded = struct.unpack_from(f'<{count * 3}H', native['FX_GROUPS'], first * 6)
                        for i, (alpha, page, low, high) in enumerate(groups[first:first + count]):
                            self.assertEqual(decoded[i * 2:i * 2 + 2], (low, high))
                            binding = decoded[count * 2 + i]
                            if count >= threshold:
                                binding = keys[binding]
                            self.assertEqual(binding, alpha * 256 + page)
                packed = tuple(struct.iter_unpack('<5H', native['DYN_DRAWS']))
                old_models = struct.iter_unpack('<5H', package.read('assets/dyn_models.bin'))
                old_draws = tuple(struct.iter_unpack('<8H', package.read('assets/dyn_draws.bin')))
                # In these two archives all fully tinted textured alpha draws
                # are masks. Check the asset assumption independently of the packer.
                masks = {d[2] for d in old_draws if d[5] == 2 and d[2] and d[4] >> 8 == 255}
                resources = {r['symbol']: r for r in linked}
                for material in masks:
                    symbol = manifest['textures'][material - 1]
                    texture = resources[symbol]
                    self.assertEqual(texture['pixel_format'], 'Rgba4444')
                    base = native[symbol][-2 * texture['size'] ** 2:]
                    self.assertEqual({byte & 15 for byte in base[::2]}, {0, 15})

                def expected_phase(draw):
                    if draw[5] == 2 and draw[2] in masks and draw[4] >> 8 == 255:
                        return 1
                    return draw[5]

                new_models = struct.iter_unpack('<8H', native['DYN_MODELS'])
                for old, new in zip(old_models, new_models, strict=True):
                    first, count, _, radius, distance = old
                    w0, w1, w2, c0, c1, c2, new_radius, new_distance = new
                    self.assertEqual((radius, distance), (new_radius, new_distance))
                    self.assertEqual((w0 + c0 * 5, w1 + c1 * 5), (w1, w2))
                    for phase, (word, length) in enumerate(zip((w0, w1, w2), (c0, c1, c2), strict=True)):
                        self.assertEqual(word % 5, 0)
                        start = word // 5
                        original = tuple(d[:5] for d in old_draws[first:first + count] if expected_phase(d) == phase)
                        self.assertEqual(packed[start:start + length], original)
            self.assertEqual(info['frames'],manifest['frame_count'])
            self.assertLessEqual(info['maximum_frame_instances'],512)
            self.assertIn('pub const DYNAMIC_ENABLED:u16=1;',code)

    def test_camera_identity_and_fixed_frame_bounds(self):
        path=ASSETS/'dynamic-scene.zip'
        with self.assertRaisesRegex(ValueError,'match'):
            build(Capture(),path,b'wrong camera',300,.125)
        with patch.dict(os.environ,{'TANKRACER_REPLAY_FRAME':'300'}):
            with self.assertRaisesRegex(ValueError,'outside'):
                build(Capture(),path,(ASSETS/'cameras-effects.json.gz').read_bytes(),300,.125)
        with patch.dict(os.environ,{'TANKRACER_REPLAY_FRAME':'130'}):
            code,_=build(Capture(),path,(ASSETS/'cameras-effects.json.gz').read_bytes(),300,.125)
            self.assertIn('pub const DYN_FIXED_FRAME:u16=130;',code)

    def test_effect_selection_keeps_the_recorded_camera_and_models(self):
        path = ASSETS / 'dynamic-scene.zip'
        camera = (ASSETS / 'cameras-effects.json.gz').read_bytes()
        full = Capture()
        subset = Capture()
        with patch.dict(os.environ, {'TANKRACER_EFFECTS': 'all'}):
            code, info = build(full, path, camera, 300, .125)
        self.assertIn('FX_ENABLED:u16=1;', code)
        self.assertIn('effects', info)
        with patch.dict(os.environ, {'TANKRACER_EFFECTS': 'none'}):
            code, info = build(subset, path, camera, 300, .125)
        self.assertIn('FX_ENABLED:u16=0;', code)
        self.assertNotIn('effects', info)
        self.assertEqual(subset.rows, [(key, data) for key, data in full.rows if not key.startswith('FX_')])

    def test_ambient_features_filter_only_their_pose_rows(self):
        path = ASSETS / 'dynamic-scene.zip'
        camera = (ASSETS / 'cameras-effects.json.gz').read_bytes()
        counts = {}
        for mask in (0, 1, 2, 3, 7):
            capture = Capture()
            with patch.dict(os.environ, {'TANKRACER_AMBIENT': str(mask)}):
                _, info = build(capture, path, camera, 300, .125)
            counts[mask] = info['prepared_instances']
            self.assertEqual(info['ambient_mask'], mask)
        with patch.dict(os.environ):
            os.environ.pop('TANKRACER_AMBIENT', None)
            _, defaults = build(Capture(), path, camera, 300, .125)
        self.assertEqual(defaults['ambient_mask'], 0)
        self.assertEqual(defaults['prepared_instances'], counts[0])
        self.assertLess(counts[0], counts[1])
        self.assertLess(counts[0], counts[2])
        self.assertEqual(counts[1] + counts[2], counts[0] + counts[3])
        self.assertEqual(counts[3], counts[7])

    def test_legacy_scene_without_feature_identities_keeps_all_poses(self):
        path = ASSETS / 'dynamic-scene.zip'
        camera = (ASSETS / 'cameras-effects.json.gz').read_bytes()
        with tempfile.TemporaryDirectory() as folder:
            legacy = Path(folder) / 'legacy.zip'
            with zipfile.ZipFile(path) as original, zipfile.ZipFile(legacy, 'w') as output:
                manifest = json.loads(original.read('native.json'))
                feature_file = manifest.pop('instance_features')['file']
                output.writestr('native.json', json.dumps(manifest))
                for name in original.namelist():
                    if name not in ('native.json', feature_file):
                        output.writestr(name, original.read(name))
            with patch.dict(os.environ):
                os.environ.pop('TANKRACER_AMBIENT', None)
                _, info = build(Capture(), legacy, camera, 300, .125)
            self.assertEqual(info['ambient_mask'], 7)
            self.assertEqual(info['prepared_instances'], manifest['info']['prepared_instances'])

    def test_pose_directories(self):
        with zipfile.ZipFile(ASSETS/'dynamic-scene.zip') as package:
            scene=json.loads(package.read('native.json'))
            resources={r['symbol']:package.read(r['file']) for r in scene['resources']}
            self.assertEqual(scene['pose_encoding'],'direct-v1')
            index=words(resources['DYN_FRAME_INDEX'])
            for frame in range(scene['frame_count']):
                at,count=index[frame*2:frame*2+2]
                block=resources[scene['frame_blocks'][frame>>5]]
                records=block[at*2:(at+count*16)*2]
                self.assertEqual(len(records),count*32)
                for token,*_ in struct.iter_unpack('<H9h3i',records):
                    self.assertLess(token&16383,scene['model_count'])

    def test_resident_light_frames_match_native_mesh_directory(self):
        with zipfile.ZipFile(ASSETS / 'dynamic-scene.zip') as package:
            scene = json.loads(package.read('native.json'))
            effects = scene['effects']
            self.assertEqual((effects['blend'], effects['depth'], effects['depth_write']),
                             ('SrcOver', 'LessEqual', False))
            self.assertEqual(effects['format'], 'tankracer.native-effects.v3')
            self.assertEqual(effects['encoding'], 'resident-native-meshlets')
            self.assertEqual(effects['sample_stride'], 1)
            layouts = {r['symbol']: r for r in scene['resources']}
            resources = {s: package.read(r['file']) for s, r in layouts.items()}
            self.assertEqual(effects['atlas_size'], 256)
            self.assertEqual(len(effects['textures']), 3)
            for name in effects['textures']:
                self.assertEqual(len(resources[name]), 256 * 256 * 2)
            groups = list(struct.iter_unpack('<HHi', resources['FX_GROUPS']))
            mesh = layouts['FX_MESH']
            self.assertEqual(mesh['meshlets'], len(groups))
            directory = mesh['directory_offset']
            data = resources['FX_MESH']
            next_index = 0
            for first, count in struct.iter_unpack('<HH', resources['FX_INDEX']):
                self.assertEqual(first, next_index)
                self.assertLessEqual(count, 64)
                previous = 32768 * 65536
                for index in range(first, first + count):
                    alpha, page, depth = groups[index]
                    self.assertTrue(alpha <= 255 and page < len(effects['textures']))
                    self.assertLessEqual(depth, previous + 66)
                    previous = depth
                    pointer, start = mesh['sector_pointers'][index]
                    self.assertEqual(pointer, directory + index * 4)
                    sector, sectors = struct.unpack_from('<HH', data, pointer)
                    self.assertEqual(sector, 0)
                    self.assertTrue(1 <= sectors <= 7 and start % 128 == 0)
                    end = start + (sectors + 1) * 128
                    self.assertLessEqual(end, directory)
                    native = data[start:end]
                    record = words(native)
                    vertices, triangles = record[0] & 255, record[0] >> 8
                    self.assertTrue(0 < triangles <= 16 and vertices == triangles * 3 and record[14] <= 31)
                    self.assertEqual(record[1] & 255, 20)
                    indices = (triangles * 9 + 1) // 2
                    self.assertEqual(record[1] >> 8, indices)
                    for vertex in range(vertices):
                        at = 64 + vertex * 6
                        self.assertEqual(record[at + 2:at + 4], [0, 8176])
                        self.assertTrue(all(128 <= v <= 65408 for v in record[at + 4:at + 6]))
                    for face in range(triangles):
                        at = (64 + indices * 4 + (face // 3) * 4) * 2
                        packed = struct.unpack_from('<Q', native, at)[0]
                        code = (packed >> ((face % 3) * 18)) & ((1 << 18) - 1)
                        self.assertEqual([code & 63, (code >> 6) & 63, code >> 12],
                                         [face * 3, face * 3 + 1, face * 3 + 2])
                next_index = first + count
            self.assertEqual(next_index, len(groups))

if __name__=='__main__': unittest.main()
