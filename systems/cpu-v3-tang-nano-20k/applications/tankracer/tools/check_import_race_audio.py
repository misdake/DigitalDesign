"""Original preservation and reproducible offline audio conversion."""
import json
import tempfile
import unittest
import wave
from pathlib import Path

import numpy as np

import import_race_audio as importer


class AudioImport(unittest.TestCase):
    def test_checked_in_clips_rebuild_from_originals(self):
        original = importer.SOURCE
        expected = importer.verify(original, importer.ROOT)
        with tempfile.TemporaryDirectory() as directory:
            result = importer.convert(original, Path(directory))
            self.assertEqual(result['logical_pages'], 134)
            self.assertEqual(result['physical_pages'], 80)
            for name, clip in result['clips'].items():
                self.assertEqual(clip['sha256'], expected['clips'][name]['sha256'], name)
                self.assertLessEqual(clip['peak'], 29491)
                if clip['loop']:
                    self.assertLess(abs(clip['seam_step']), 2500, name)

    def test_engine_frequency_and_authored_attack(self):
        report = importer.verify(importer.SOURCE, importer.ROOT)
        self.assertEqual(report['engine_frequencies'], [12000+1700*i for i in range(16)])
        self.assertEqual(report['clips']['horn']['source'], 'horn1.wav')
        self.assertEqual(report['total_physical_pages'], 118)
        signal = np.sin(np.arange(80000)*.031)*.4
        shortened, method, fraction = importer.authored_shot(signal, 16384)
        self.assertIn('WSOLA', method)
        self.assertLess(fraction, .95)
        np.testing.assert_allclose(shortened[48:6144], (signal-np.mean(signal))[48:6144])
        self.assertEqual(shortened[-1], 0)

    def test_engine_page_budget_and_all_pitch_transitions(self):
        bank = importer.bank
        pages = []
        for name in bank.ENGINE_NAMES:
            data = bank.read_pcm(importer.ROOT / (name + '.wav'), bank.CLIPS[name] * bank.PAGE, True)
            pages.extend(np.frombuffer(data, dtype='<i2').reshape(-1, bank.PAGE))
        self.assertEqual(len(pages), 32)
        # A change of pitch may leave any page. Check every possible join,
        # including steady playback and wrap, against a 1/32 full-scale step.
        pcm = np.asarray(pages, dtype=np.int32)
        self.assertTrue(np.all(pcm[:, -1] <= 0))
        self.assertTrue(np.all(pcm[:, 0] >= 0))
        self.assertLess(np.max(pcm[:, 0] - pcm[:, -1, None]), 1024)

    def test_loop_join_removes_dc(self):
        signal = np.sin(np.arange(50000) * 0.031) * 0.5 + 0.2
        loop = importer.seamless(signal, 4096)
        self.assertLess(abs(float(np.mean(loop))), 1e-10)
        self.assertLess(abs(float(loop[0] - loop[-1])), 0.05)

    def test_archived_original_is_never_overwritten(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'incoming'
            archive = root / 'archive'
            source.mkdir()
            for name in {v[0] for v in [*importer.PLAN.values(), *importer.EXTRA_PLAN.values()]}:
                with wave.open(str(source / (name + '.wav')), 'wb') as out:
                    out.setparams((1, 2, 22050, 0, 'NONE', ''))
                    out.writeframes(b'\x01\x02' * 400)
            importer.archive(source, archive)
            manifest = json.loads((archive / 'manifest.json').read_text())
            name = next(iter(manifest['samples']))
            path = source / (name + '.wav')
            path.write_bytes(path.read_bytes() + b'changed')
            with self.assertRaisesRegex(ValueError, 'original differs'):
                importer.archive(source, archive)
            for record in manifest['samples'].values():
                self.assertEqual(importer.digest(archive / record['file']), record['sha256'])


if __name__ == '__main__':
    unittest.main()
