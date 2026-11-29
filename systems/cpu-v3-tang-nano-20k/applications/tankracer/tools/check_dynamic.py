"""Validate finished native assets and their runtime loading contract."""
import hashlib
import json
import os
import re
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch
import zipfile
from dynamic_assets import build, phase_layout
from prop_ring_assets import build as build_prop_ring
from route_ring import fixed_words

ASSETS=Path(__file__).resolve().parents[1]/'assets/england'


def words(data):
    return list(struct.unpack('<'+'H'*(len(data)//2),data))


class Capture:
    def __init__(self): self.rows=[]
    def bytes(self,symbol,data): self.rows.append((symbol,bytes(data)))
    def texture(self,symbol,data,size,pixel_format,mipmaps):
        self.rows.append((symbol,bytes(data)))
        assert pixel_format in ('Rgb565','Rgba4444') and size>0
    def mesh(self,symbol,data,directory_offset,meshlets,sector_pointers):
        self.rows.append((symbol,bytes(data)))
        assert 0 <= directory_offset <= len(data) - meshlets * 4
        assert meshlets > 0 and len(sector_pointers) == meshlets

class NativeAssets(unittest.TestCase):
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
                         ['PROP_MESH', 'PROP_ATLAS', 'PROP_RING_POSES'])
        self.assertEqual(info['atlas']['grid_log2'], 2)
        self.assertEqual(info['table_bytes'], len(loop) * 4)
        self.assertEqual(info['pose_bytes'], len(info['props']) * 52)
        self.assertTrue(any(start + count > len(info['props']) for start, count in info['spans']))
        self.assertLess(info['maximum_selected'], len(info['props']))

    def test_draw_table_rejects_material_outside_linked_templates(self):
        models = struct.pack('<5H', 0, 1, 1, 1, 1)
        draws = struct.pack('<8H', 0, 1, 2, 65535, 65535, 0, 0, 0)
        with self.assertRaisesRegex(ValueError, 'invalid material index'):
            phase_layout(models, draws, 1, 2)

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
                new_models = struct.iter_unpack('<8H', native['DYN_MODELS'])
                for old, new in zip(old_models, new_models, strict=True):
                    first, count, _, radius, distance = old
                    w0, w1, w2, c0, c1, c2, new_radius, new_distance = new
                    self.assertEqual((radius, distance), (new_radius, new_distance))
                    self.assertEqual((w0 + c0 * 5, w1 + c1 * 5), (w1, w2))
                    for phase, (word, length) in enumerate(zip((w0, w1, w2), (c0, c1, c2), strict=True)):
                        self.assertEqual(word % 5, 0)
                        start = word // 5
                        original = tuple(d[:5] for d in old_draws[first:first + count] if d[5] == phase)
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
