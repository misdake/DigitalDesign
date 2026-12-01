"""Frame-artifact checks for near geometry appearing, disappearing and staying distant."""
import json
from pathlib import Path
import struct
import tempfile
import unittest

from PIL import Image
from compare_frames import compare


def frame(folder, depth, color):
    folder.mkdir()
    image = Image.new('RGB', (400, 240), (0, 0, 0))
    image.putpixel((0, 0), color)
    image.save(folder / 'frame-001.ppm')
    values = [65535] * 96000
    values[0] = depth
    (folder / 'frame-001.d16').write_bytes(struct.pack('<96000H', *values))
    (folder / 'frame-001.json').write_text(json.dumps(dict(
        format='tankracer.frame-output.v1', frame=1, triangles=1, meshlets=1)))


class NearChecks(unittest.TestCase):
    def compare_depths(self, before, after):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            frame(root / 'before', before, (0, 0, 0))
            frame(root / 'after', after, (255, 0, 0))
            return (compare(root / 'before', root / 'after', 12),
                    compare(root / 'before', root / 'after', 12, near_mode='union'))

    def test_new_near_geometry_is_included_by_union(self):
        baseline, union = self.compare_depths(65535, 128)
        self.assertTrue(baseline['near_gate_passed'])
        self.assertFalse(union['near_gate_passed'])
        self.assertEqual(union['rows'][0]['near_rgb_changed'], 1)
        self.assertEqual(union['rows'][0]['near_depth_changed'], 1)

    def test_disappearing_near_geometry_is_detected_by_both(self):
        for result in self.compare_depths(128, 65535):
            self.assertFalse(result['near_gate_passed'])
            self.assertEqual(result['rows'][0]['near_pixels'], 1)

    def test_far_changes_remain_explicit_without_using_near_budget(self):
        for result in self.compare_depths(4096, 8192):
            self.assertTrue(result['near_gate_passed'])
            self.assertEqual(result['rows'][0]['rgb_changed'], 1)
            self.assertEqual(result['rows'][0]['depth_changed'], 1)
            self.assertEqual(result['rows'][0]['near_pixels'], 0)

    def test_effect_region_checks_color_over_clear_depth(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            before, after = root / 'before', root / 'after'
            frame(before, 65535, (0, 0, 0))
            frame(after, 65535, (255, 0, 0))
            inside = compare(before, after, 12, region=(0, 0, 1, 1))
            outside = compare(before, after, 12, region=(1, 0, 2, 1))
            allowed = compare(before, after, 12, region=(0, 0, 1, 1), region_color_budget=1)
            self.assertTrue(inside['near_gate_passed'])
            self.assertFalse(inside['region']['gate_passed'])
            self.assertEqual(inside['rows'][0]['region'],
                             dict(rgb_changed=1, depth_changed=0, maximum_channel_delta=255, pixels=1))
            self.assertTrue(outside['region']['gate_passed'])
            self.assertTrue(allowed['region']['gate_passed'])

    def test_prop_region_has_an_independent_depth_budget(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            before, after = root / 'before', root / 'after'
            frame(before, 4096, (0, 0, 0))
            frame(after, 8192, (0, 0, 0))
            exact = compare(before, after, 12, region=(0, 0, 1, 1))
            allowed = compare(before, after, 12, region=(0, 0, 1, 1), region_depth_budget=1)
            self.assertTrue(exact['near_gate_passed'])
            self.assertFalse(exact['region']['gate_passed'])
            self.assertEqual(exact['rows'][0]['region']['depth_changed'], 1)
            self.assertTrue(allowed['region']['gate_passed'])

    def test_live_rgb565_matches_full_range_workload_ppm(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            before, after = root / 'workload', root / 'live'
            frame(before, 128, (197, 0, 0))
            after.mkdir()
            (after / '00000.d16').write_bytes((before / 'frame-001.d16').read_bytes())
            (after / '00000.rgb565').write_bytes(struct.pack('<H', 24 << 11) + bytes(191998))
            result = compare(before, after, 12, near_mode='union', live_frame=0, region=(0, 0, 1, 1))
            self.assertTrue(result['near_gate_passed'])
            self.assertEqual(result['rows'][0]['rgb_changed'], 0)
            self.assertTrue(result['region']['gate_passed'])
            (after / '00000.rgb565').write_bytes(bytes(192000))
            changed = compare(before, after, 12, color_budget=1, live_frame=0, region=(0, 0, 1, 1))
            self.assertTrue(changed['near_gate_passed'])
            self.assertFalse(changed['region']['gate_passed'])

    def test_two_live_captures_compare_raw_color_and_depth(self):
        with tempfile.TemporaryDirectory() as directory:
            before, after = Path(directory) / 'before', Path(directory) / 'after'
            before.mkdir()
            after.mkdir()
            (before / '00002.rgb565').write_bytes(struct.pack('<H', 24 << 11) + bytes(191998))
            (after / '00004.rgb565').write_bytes(bytes(192000))
            (before / '00002.d16').write_bytes(struct.pack('<H', 100) + bytes(191998))
            (after / '00004.d16').write_bytes(struct.pack('<H', 101) + bytes(191998))
            result = compare(before, after, 12, live_frame=4, reference_live_frame=2,
                             region=(0, 0, 400, 240))
            self.assertEqual(result['rows'][0]['frame'], 2)
            self.assertEqual(result['rows'][0]['live_frame'], 4)
            self.assertEqual(result['rows'][0]['rgb_changed'], 1)
            self.assertEqual(result['rows'][0]['depth_changed'], 1)
            self.assertFalse(result['region']['gate_passed'])


if __name__ == '__main__':
    unittest.main()
