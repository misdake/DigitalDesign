"""Stable logical clips, physical silence aliases and exact playback extents."""
import re
import tempfile
import unittest
import wave
from pathlib import Path

import race_audio as audio


def wave_file(path, samples, rate=audio.RATE, channels=1):
    with wave.open(str(path), 'wb') as out:
        out.setparams((channels, 2, rate, 0, 'NONE', ''))
        out.writeframes(b'\x11\x22' * samples * channels)


def page_map(code):
    words = re.search(r'RACE_PAGE_MAP:.*?\[([\d,]+)\]', code)[1]
    return [byte for word in map(int, words.split(',')) for byte in (word & 255, word >> 8)]


class RaceAudio(unittest.TestCase):
    def test_complete_bank_maps_all_134_pages(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, pages in audio.CLIPS.items():
                wave_file(root / (name + '.wav'), pages * audio.PAGE)
            code, inputs = audio.bake(root, True, root)
            self.assertEqual(len(inputs), len(audio.CLIPS))
            self.assertEqual((root / 'race.pcm').stat().st_size, 94 * audio.PAGE * 2)
            mapping = page_map(code)
            self.assertEqual(mapping[:134], list(range(128, 222)) + [128] * 40)

    def test_bank_and_partial_replacement(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            original, waves = audio.bake(root, True, root)
            self.assertEqual(waves, [])
            bank = (root / 'race.pcm').read_bytes()
            stride = 2 * audio.PAGE
            self.assertEqual(len(bank), stride)
            self.assertEqual(bank[:stride], bytes(stride))
            self.assertIn('#[asset(align=8192)]', original)
            first = 1
            for name, pages in audio.CLIPS.items():
                address = int(re.search(rf'SFX_{name.upper()}:u16=(\d+);', original)[1])
                self.assertEqual(address & 255, first)
                self.assertEqual(address >> 8, first + pages)
                self.assertFalse(any(bank))
                first += pages
            self.assertEqual(first + audio.RESERVED_PAGES, 134)
            wave_file(root / 'engine_00.wav', audio.PAGE * 2)
            wave_file(root / 'count.wav', 95)
            replacement, sources = audio.bake(root, True, root)
            mapping = page_map(replacement)
            self.assertEqual(mapping[1:4], [129, 130, 128])
            for name in audio.CLIPS:
                old = int(re.search(rf'SFX_{name.upper()}:u16=(\d+);', original)[1])
                new = int(re.search(rf'SFX_{name.upper()}:u16=(\d+);', replacement)[1])
                self.assertEqual(old & 255, new & 255)
            count = int(re.search(r'SFX_COUNT:u16=(\d+);', replacement)[1])
            self.assertEqual((count >> 8) - (count & 255), 1)
            self.assertEqual([p.name for p in sources], ['engine_00.wav', 'count.wav'])
            expected = bytearray(stride * 4)
            expected[stride:3 * stride] = b'\x11\x22' * audio.PAGE * 2
            start = 3 * stride
            expected[start:start + stride] = (b'\x11\x22' * 95).ljust(stride, b'\0')
            self.assertEqual((root / 'race.pcm').read_bytes(), expected)

    def test_bad_clips_are_not_silently_replaced(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            path = root / 'engine_00.wav'
            for samples, rate, channels in [(8191, 48000, 1), (8193, 48000, 1),
                                             (8192, 44100, 1), (8192, 48000, 2)]:
                wave_file(path, samples, rate, channels)
                with self.assertRaisesRegex(ValueError, 'engine_00.wav'):
                    audio.bake(root, True, root)
            wave_file(path, 4097)
            with self.assertRaisesRegex(ValueError, 'engine_00.wav'):
                audio.read_pcm(path, 4096, False)

    def test_multi_page_loop_and_spawn_hook(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wave_file(root / 'skid.wav', audio.PAGE * audio.CLIPS['skid'])
            code, _ = audio.bake(root, True, root)
            clip = int(re.search(r'SFX_SKID:u16=(\d+);', code)[1])
            self.assertEqual((clip >> 8) - (clip & 255), audio.CLIPS['skid'])
        source = (Path(__file__).resolve().parents[1] / 'rcc/scene_explosions.rs').read_text()
        self.assertEqual(audio.explosion_hook(source, False), source)
        self.assertEqual(audio.explosion_hook(source, True).count('crate::race_audio::explosion_at(start.position);'), 1)
        with self.assertRaises(ValueError):
            audio.explosion_hook('changed source', True)

    def test_selected_cup_extensions_match_boot_pages(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            resources = []
            code, inputs = audio.bake(root, True, resources=resources)
            mapping = page_map(code)
            self.assertEqual(len(resources), 6)
            pages = {}
            for resource in resources:
                offset = resource['address']
                data = (root / resource['file']).read_bytes()
                self.assertEqual(offset % 8192, 0)
                self.assertEqual((offset + len(data)) % 131072, 0)
                for i in range(0, len(data), 8192):
                    page = (offset + i) // 8192
                    self.assertNotIn(page, pages)
                    self.assertTrue(16 <= page < 112)
                    pages[page] = data[i:i+8192]
            self.assertEqual(len(pages), 38)
            self.assertEqual({p for p in mapping if p < 128}, set(pages))
            # Reconstruct every base WAV through tagged relative / absolute tokens.
            bank = (root / 'race.pcm').read_bytes()
            self.assertEqual(len(bank), audio.BASE_STORAGE_PAGES * 8192)
            def reconstruct(first, end):
                return b''.join(bank[(token-128)*8192:(token-127)*8192]
                                if token >= 128 else pages[token]
                                for token in mapping[first:end])
            for name, count in audio.CLIPS.items():
                clip = int(re.search(rf'SFX_{name.upper()}:u16=(\d+);', code)[1])
                self.assertEqual(reconstruct(clip & 255, clip >> 8),
                                 audio.read_pcm(audio.SOURCE / (name+'.wav'), count*audio.PAGE, name in audio.LOOPS))
            for name, file, count in audio.EXTENSIONS:
                clip = int(re.search(rf'SFX_{name.upper()}:u16=(\d+);', code)[1])
                first, end = clip & 255, clip >> 8
                self.assertEqual(end - first, count)
                path = audio.SOURCE / file
                self.assertIn(path, inputs)
                actual = b''.join(pages[i] for i in mapping[first:end])
                self.assertEqual(actual, audio.extension_pcm(path, count, name in audio.EXTENSION_LOOPS))
                self.assertTrue(any(actual))

    def test_non_live_declarations_need_no_bank(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            declarations, inputs = audio.bake(root, False, root)
            self.assertEqual(inputs, [])
            self.assertIn('RACE_AUDIO:bool=false', declarations)
            self.assertNotIn('include_bytes!', declarations)
            self.assertFalse((root / 'race.pcm').exists())


if __name__ == '__main__':
    unittest.main()
