"""Visual replay lifecycle, sparse updates and exact sampling regressions."""
import copy
import hashlib
import json
from pathlib import Path
import random
import unittest

from export_replay import apply, delta, encoded, read_json, select_frames

ROOT = Path(__file__).resolve().parents[1]


class Replay(unittest.TestCase):
    def test_timing_selects_completed_updates_without_simulation_resampling(self):
        times = list(range(0, 60001, 16))
        selected, last = select_frames(times, 0, 60, 30)
        self.assertEqual((len(selected), last), (1800, 3750))
        self.assertEqual(selected[:4], [0, 2, 4, 6])
        for frame, sequence in enumerate(selected):
            time = frame*1000//30
            self.assertLessEqual(times[sequence], time)
            self.assertLess(time, times[sequence+1])
        with self.assertRaisesRegex(ValueError, 'shorter'):
            select_frames(times, 1, 60, 30)
        with self.assertRaisesRegex(ValueError, 'duplicates'):
            select_frames(list(range(0, 2001, 100)), 0, 1, 30)

    def test_sparse_pose_update_entity_removal_and_slot_reuse(self):
        a = {'vehicles': {'0': {'pose': list(range(24)), 'mesh': 'body', 'visible': True}},
             'effects': {'8': {'position': [0, 0, 0], 'size': 5}}, 'overlay': None}
        b = copy.deepcopy(a)
        b['vehicles']['0']['pose'][17] = 12345
        del b['effects']['8']
        b['overlay'] = [255, 0, 0, 80]
        c = copy.deepcopy(b)
        c['effects']['8'] = {'position': [5, 6, 7], 'size': 1}
        c['vehicles']['0']['visible'] = False
        c['overlay'] = None
        value = None
        previous = None
        for state in (a, b, c, c):
            patch = delta(previous, state)
            value = apply(value, json.loads(encoded(patch)))
            self.assertEqual(value, state)
            self.assertEqual(encoded(value), encoded(state))
            previous = state
        self.assertLess(len(encoded(delta(a, b))), len(encoded(b)))

    def test_rebuilt_object_key_order_does_not_affect_state_digest(self):
        a, b = {'b': [1], 'a': 2}, {'a': 2, 'b': [1]}
        self.assertEqual(encoded(a), encoded(b))
        self.assertEqual(apply(True, delta(True, 1)), 1)
        self.assertIs(type(apply(True, delta(True, 1))), int)

    def test_mixed_creation_removal_and_array_edits(self):
        randomizer = random.Random(1729)
        old = {'entities': {}, 'time': 0}
        decoded = copy.deepcopy(old)
        for frame in range(120):
            new = copy.deepcopy(old)
            new['time'] = frame
            key = str(randomizer.randrange(8))
            if frame % 3:
                new['entities'][key] = {'pose': [randomizer.randrange(-10000, 10000) for _ in range(12)],
                                        'visible': frame % 2 == 0, 'material': None}
            else:
                new['entities'].pop(key, None)
            decoded = apply(decoded, delta(old, new))
            self.assertEqual(encoded(decoded), encoded(new))
            old = new

    def test_published_camera_matches_verified_inventory(self):
        assets = ROOT/'assets/england'
        report = read_json(assets/'replay.json')
        camera = read_json(assets/'cameras-replay.json.gz')
        self.assertEqual((report['frame_count'], report['compared_updates'], report['compared_values']),
                         (1800, 3750, 600160))
        self.assertEqual(camera['provenance'], report['provenance'])
        self.assertEqual(len(camera['samples']), report['frame_count'])
        for filename, identity in report['files'].items():
            data = (assets/filename).read_bytes()
            self.assertEqual(len(data), identity['bytes'])
            self.assertEqual(hashlib.sha256(data).hexdigest(), identity['sha256'])


if __name__ == '__main__':
    unittest.main()
