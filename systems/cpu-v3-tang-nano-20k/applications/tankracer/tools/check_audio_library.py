"""Candidate reproducibility, original safety and the selected-bank boundary."""
import json
import shutil
import tempfile
import unittest
import wave
from pathlib import Path

import import_audio_library as library
import race_audio as bank


class AudioLibrary(unittest.TestCase):
    def test_all_originals_and_existing_bank_sources_are_preserved(self):
        manifest, index = library.verify_originals(library.ROOT)
        self.assertEqual(len(manifest['samples']), 85)
        self.assertEqual(set(manifest['samples']), set(index['scopes']['expanded']))
        legacy = library.shared.ROOT / 'source'
        old = json.loads((legacy / 'manifest.json').read_text())
        for name, entry in old['samples'].items():
            self.assertEqual(library.shared.digest(legacy / entry['file']),
                             manifest['samples'][name]['sha256'])

    def test_selection_tracks_spilled_pages_and_premixed_sources(self):
        report = library.verify(library.ROOT)
        selected = report['selected_bank_snapshot']
        self.assertEqual(selected['logical_pages'], 158)
        self.assertEqual(selected['physical_pages'], 118)
        for source, clip in [('crash9', 'hard_crash'), ('collide', 'hard_collide'),
                             ('horn1', 'horn'), ('turrloop', 'turret')]:
            self.assertIn(clip, report['samples'][source]['selected_bank_outputs'])

    def test_every_conversion_rebuilds_and_tampering_is_detected(self):
        expected = library.verify(library.ROOT)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            shutil.copytree(library.ROOT / 'originals', root / 'originals')
            actual = library.convert(root)
            self.assertEqual(len(actual['samples']), 85)
            self.assertEqual(len(actual['outputs']), 99)
            for relative, item in actual['outputs'].items():
                self.assertEqual(item['sha256'], expected['outputs'][relative]['sha256'], relative)
                self.assertLessEqual(item['peak'], 29491, relative)
                meta = library.shared.metadata(root / relative)
                self.assertEqual((meta['channels'], meta['bits'], meta['sample_rate']), (1, 16, 48000))
                if item['loop']:
                    self.assertEqual(item['frames'] % library.PAGE, 0)
                    self.assertLess(abs(item['seam_step']), 2500, relative)
                else:
                    source = json.loads((root / 'originals/manifest.json').read_text())['samples'][item['source']]
                    self.assertEqual(item['frames'], (source['frames'] * 48000 + source['sample_rate'] - 1)
                                     // source['sample_rate'])
            library.verify(root)
            path = root / next(iter(actual['outputs']))
            data = bytearray(path.read_bytes())
            data[-1] ^= 1
            path.write_bytes(data)
            with self.assertRaisesRegex(ValueError, 'converted hash changed'):
                library.verify(root)

    def test_capture_preflight_refuses_changed_original_without_partial_additions(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            incoming = root / 'incoming'
            archive = root / 'archive'
            (incoming / 'samples').mkdir(parents=True)

            def wav(name):
                with wave.open(str(incoming / 'samples' / (name + '.wav')), 'wb') as output:
                    output.setparams((1, 2, 22050, 0, 'NONE', ''))
                    output.writeframes(b'\x01\x02' * 200)

            def index(names):
                library.write_json(incoming / 'audio.json', dict(
                    sounds={name: dict(file=f'samples/{name}.wav', frames=200, sample_rate=22050)
                            for name in names}, scopes=dict(expanded=names), menu_sounds=[]))

            for name in ['crash4', 'shield1']:
                wav(name)
            index(['crash4', 'shield1'])
            library.capture(incoming, archive)
            before = (archive / 'originals/manifest.json').read_bytes()
            wav('aaa')
            index(['aaa', 'crash4', 'shield1'])
            path = incoming / 'samples/crash4.wav'
            path.write_bytes(path.read_bytes() + b'changed')
            with self.assertRaisesRegex(ValueError, 'archived original differs'):
                library.capture(incoming, archive)
            self.assertFalse((archive / 'originals/aaa.wav').exists())
            self.assertEqual((archive / 'originals/manifest.json').read_bytes(), before)
            library.verify_originals(archive)

    def test_candidate_files_do_not_enter_the_selected_bank(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            selected = root / 'selected'
            selected.mkdir()
            for name in bank.CLIPS:
                source = bank.SOURCE / (name + '.wav')
                if source.exists():
                    shutil.copyfile(source, selected / source.name)
            with_library = root / 'with-library'
            without_library = root / 'without-library'
            with_library.mkdir()
            without_library.mkdir()
            a, _ = bank.bake(with_library, True)
            b, _ = bank.bake(without_library, True, source=selected)
            self.assertEqual((with_library / 'race.pcm').read_bytes(),
                             (without_library / 'race.pcm').read_bytes())
            self.assertEqual(a.split('#[asset')[0], b.split('#[asset')[0])


if __name__ == '__main__':
    unittest.main()
