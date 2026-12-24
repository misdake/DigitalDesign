"""Bounded independent packed-loop and physical-bank regressions."""
import hashlib
import json
import math
import os
import re
import struct
import tempfile
import unittest
import wave
from pathlib import Path
from unittest.mock import patch

import numpy as np
import race_audio as legacy
import rate_audio as rate


def declarations(text):
    return {name: int(value) for name, value in
            re.findall(r'pub const (\w+):u16=(\d+);', text)}


def inspect_bank(folder, resources, text):
    blob = (folder / 'race.pcm').read_bytes()
    storage = {128 + n: blob[n * 8192:(n + 1) * 8192] for n in range(len(blob) // 8192)}
    allowed = {p for segment, count in legacy.TAIL_PAGES
               for p in range((segment + 1) * 16 - count, (segment + 1) * 16)}
    if 'RACE_RATE_START:bool=true' in text:
        allowed.update((55, 56, 87, 105))
    for resource in resources:
        blob = (folder / resource['file']).read_bytes()
        assert len(blob) == resource['bytes']
        assert hashlib.sha256(blob).hexdigest() == resource['sha256']
        assert resource['address'] + resource['bytes'] == ((resource['address'] // 131072) + 1) * 131072
        for n in range(len(blob) // 8192):
            page = resource['address'] // 8192 + n
            assert page in allowed and page not in storage
            storage[page] = blob[n * 8192:(n + 1) * 8192]
    table = []
    raw = re.search(r'RACE_PAGE_MAP:Buf<u16,\d+>=Buf::new\(\[([^]]*)]', text)[1]
    for pair in map(int, raw.split(',')):
        table.extend((pair & 255, pair >> 8))
    values = declarations(text)
    logical = max(value >> 8 for name, value in values.items() if name.startswith('SFX_'))
    return values, table[:logical], storage


class PackedRateTests(unittest.TestCase):
    def test_all_endpoint_pairs_and_wrap(self):
        points = np.array([(n * 71 + n // 13) % 256 - 128 for n in range(16384)])
        blob = rate.pack(points)
        self.assertEqual(len(blob), 65536)
        for burst in range(2048):
            for offset in range(16):
                got = struct.unpack_from('bb', blob, burst * 32 + offset * 2)
                at = (burst * 8 + offset) & 16383
                self.assertEqual(got, (points[at], points[(at + 1) & 16383]))

    def test_dma_window_bounds(self):
        for sub in range(65536):
            for step in (0, 1, 667, 1186, 3750, 4095):
                self.assertLess((sub + 15 * step) >> 13, 16)

    def test_short_loops_and_original_identity(self):
        original = json.loads((rate.ORIGINALS / 'manifest.json').read_text())['samples']
        for name, (low, high, _) in rate.PLAN.items():
            file = rate.ORIGINALS / (name + '.wav')
            self.assertEqual(rate.sha(file.read_bytes()), original[name]['sha256'])
            _, _, record = rate.convert(file, low, high, .63)
            self.assertLessEqual(rate.exact_step(high, record['virtual_frames']), 4095)
            self.assertEqual(record['virtual_frames'], record['original_frames'] * record['repeat'])
            if name in ('nuskid1', 'turrloop'):
                self.assertEqual(record['repeat'], 2)

    def test_reciprocal_all_unsigned_hz(self):
        coefficient, bits = rate.fixed_coefficient(28281)
        self.assertLess(coefficient * 65535 + (1 << (bits - 1)), 1 << 32)
        for hz in range(65536):
            self.assertLessEqual(abs(rate.fast_step(hz, coefficient, bits)
                                     - min(4095, rate.exact_step(hz, 28281))), 1)

    def test_all_profiles_fit_the_original_physical_reservations(self):
        for mode in ('engine', 'engine-shield', 'engine-sequence'):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as tmp:
                output, resources = Path(tmp), []
                with patch.dict(os.environ, {'TANKRACER_RATE_AUDIO': mode}):
                    text, _ = legacy.bake(output, True, resources=resources)
                values, table, storage = inspect_bank(output, resources, text)
                self.assertEqual(len(storage), 122 if mode == 'engine-sequence' else 118)
                self.assertEqual(storage[table[0]], bytes(8192))
                self.assertEqual(table[1], 24)
                self.assertEqual(b''.join(storage[p] for p in range(24, 32)),
                                 (output / 'rate-loops/enloopb2.rate').read_bytes())
                self.assertTrue(all(page in storage for page in table))
                self.assertIn('asset(align=8192)', text)
                summary = json.loads((output / 'rate-bank.json').read_text())
                self.assertEqual(summary['maximum_extra_alignment_pages'], 0)
                restored = summary['restored_pcm']
                self.assertGreater(restored['cannon']['stored_energy_fraction'], .9994)
                self.assertGreater(restored['land']['retained_prefix_energy'], .98)
                if mode == 'engine-shield':
                    self.assertEqual(table[values['SFX_RATE_SHIELD'] & 255], 88)
                    self.assertEqual(b''.join(storage[p] for p in range(88, 96)),
                                     (output / 'rate-loops/shield1.rate').read_bytes())
                if mode == 'engine-sequence':
                    self.assertIn('RACE_RATE_SHIELD:bool=true', text)
                    self.assertEqual(table[values['SFX_RATE_SHIELD'] & 255], 56)
                    self.assertEqual(b''.join(storage[p] for p in range(56, 64)),
                                     (output / 'rate-loops/shield1.rate').read_bytes())
                    self.assertGreater(restored['clank']['stored_energy_fraction'], .99999)
                    self.assertEqual(table[values['SFX_RATE_START'] & 255], 88)
                    self.assertEqual(b''.join(storage[p] for p in range(88, 96)),
                                     (output / 'rate-loops/start-sequence.rate').read_bytes())
                    self.assertGreater(restored['boost']['stored_energy_fraction'], .9997)
                    self.assertEqual(restored['flap']['pages'], 1)
                    sequence = summary['start_sequence']
                    self.assertEqual([i['at_ms'] for i in sequence['layers']], [0, 992, 1984, 2992])
                    self.assertEqual(sequence['step'], 667)
                for name in ('skid', 'turret', 'crash', 'collide', 'concussion', 'rocket', 'horn', 'surface'):
                    clip = values['SFX_' + name.upper()]
                    got = b''.join(storage[table[i]] for i in range(clip & 255, clip >> 8))
                    if mode == 'engine-sequence' and name == 'skid':
                        a, b = np.frombuffer(got, '<i2').reshape(2, 4096).astype(float)
                        self.assertLess(abs(np.corrcoef(a, b)[0, 1]), .5)
                        self.assertEqual(a[0], b[0])
                        self.assertEqual(a[-1], b[-1])
                        self.assertLess(abs(a[0] - a[-1]), 4096)
                        continue
                    want = legacy.read_pcm(legacy.SOURCE / (name + '.wav'),
                                           legacy.CLIPS[name] * 4096, name in legacy.LOOPS)
                    self.assertEqual(got, want, name)

    def test_countdown_images_are_suppressed_and_go_is_unchanged(self):
        from scipy.signal import welch
        gain = json.loads((rate.ROOT / 'import.json').read_text())['common_gain']
        raw = np.zeros(201216)
        for at, name in [(0, 'strtbeep'), (992, 'strtbeep'), (1984, 'strtbeep'), (2992, 'gobeep')]:
            with wave.open(str(rate.ORIGINALS / (name + '.wav'))) as wav:
                hz = wav.getframerate()
                data = np.frombuffer(wav.readframes(wav.getnframes()), '<i2').astype(float)
            data = rate.resample_poly(data, 48000 // math.gcd(48000, hz), hz // math.gcd(48000, hz))
            raw[at * 48:at * 48 + len(data)] += data
        old = np.clip(np.rint(rate.resample(raw, 16384) * gain / 256), -128, 127).astype(np.int8)
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            info = rate.start_sequence(out, rate.ROOT, gain)
            new = np.fromfile(out / 'start-sequence.points', np.int8)
        keep = info['countdown_filter']['unchanged_from_point']
        np.testing.assert_array_equal(new[keep:], old[keep:])
        self.assertTrue(np.all(np.abs(new[keep - 8:keep + 8]) <= 1))
        phase = np.arange(4800, 36000, dtype=np.int64) * 667 % (1 << 27)
        index, fraction = phase >> 13, (phase >> 6) & 127
        powers = []
        for points in (old, new):
            lo = points[index].astype(np.int64) * 256
            hi = points[(index + 1) % 16384].astype(np.int64) * 256
            decoded = lo + (((hi - lo) * fraction) >> 7)
            hz, power = welch(decoded.astype(float), 48000, nperseg=16384)
            powers.append(power)
        images = (hz >= 2450) & (hz <= 2750)
        fundamental = (hz >= 400) & (hz <= 480)
        self.assertLess(np.sum(powers[1][images]) / np.sum(powers[0][images]), .01)
        ratio = np.sum(powers[1][fundamental]) / np.sum(powers[0][fundamental])
        self.assertLess(abs(10 * np.log10(ratio)), .2)

    def test_invalid_mode_and_incompatible_preset_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            for mode in ('guess', 'engine'):
                with patch.dict(os.environ, {'TANKRACER_RATE_AUDIO': mode}):
                    with self.assertRaises(ValueError):
                        legacy.bake(Path(tmp), False)
            with patch.dict(os.environ, {'TANKRACER_RATE_AUDIO': ''}):
                code, _ = legacy.bake(Path(tmp), False)
                self.assertIn('RACE_RATE_AUDIO:bool=false', code)


if __name__ == '__main__':
    unittest.main()
