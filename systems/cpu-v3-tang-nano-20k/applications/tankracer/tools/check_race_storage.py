"""Verify the map assumptions that allow object IDs to address weapon slots."""
from pathlib import Path
import struct
import tempfile
import unittest

from driving_assets import race_storage


class RaceStorage(unittest.TestCase):
    def test_direct_layout_requires_an_empty_dynamic_suffix(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scene = [0] * (48 + 8 * 240)
            scene[2], scene[4], scene[5] = 240, 48, 8 * 240
            scene[55::8] = [1] * 240

            def write(values, free=0, weapons=0):
                (root / 'scenery.bin').write_bytes(struct.pack(f'<{len(values)}H', *values))
                (root / 'lifetime.bin').write_bytes(struct.pack('<3H', 0, 0, free))
                (root / 'recorded-weapons.bin').write_bytes(struct.pack('<H', weapons))

            write(scene)
            layout = race_storage(root, 272, True)
            self.assertIn('DRIVING_WEAPONS:StaticBuffer=StaticBuffer::new(65536,32768)', layout)
            self.assertIn('DRIVING_DYNAMIC_WORLD:StaticBuffer=StaticBuffer::new(8192,32768)', layout)
            for capacity, free, weapons, transient in (
                (273, 0, 0, 0), (272, 1, 0, 0), (272, 0, 1, 0), (272, 0, 0, 2),
            ):
                scene[-1] = 1 | transient
                write(scene, free, weapons)
                with self.assertRaises(ValueError):
                    race_storage(root, capacity, True)
            # Preloaded qualification cases have their own allocation order.
            self.assertIn('DIRECT_WEAPONS:bool=false;', race_storage(root, 455, False))


if __name__ == '__main__':
    unittest.main()
