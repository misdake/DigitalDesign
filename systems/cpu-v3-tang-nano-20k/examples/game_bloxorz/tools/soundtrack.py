"""Original score and stone foley. Bake mono PCM once, stream by page."""
import numpy as np

RATE = 48000
PAGE = 4096  # mono i16 samples
BASE = 0x100000
BAR = 30 * PAGE  # 4/4, 93.75 BPM, exactly 30 hardware pages
TAU = 2 * np.pi


def tone(note, seconds, attack, decay, partials):
    """A struck tine with individually damped overtones, or a muted pluck."""
    t = np.arange(round(seconds * RATE)) / RATE
    phase = TAU * (440 * 2 ** ((note - 69) / 12)) * t
    wave = sum(gain * np.sin(ratio * phase) * np.exp(-t * damping)
               for ratio, gain, damping in partials)
    return wave * (1 - np.exp(-t / attack)) * np.exp(-t / decay) * np.clip((seconds - t) / .04, 0, 1)


KEYS = [(1, 1, 0), (2, .24, 6), (3.01, .16, 9), (5.02, .055, 13)]
BELL = [(1, 1, 0), (2.01, .19, 4), (3.98, .13, 10), (6.03, .08, 17)]
BASS = [(1, 1, 0), (2, .45, 2), (3, .18, 5)]


def mix(track, offset, wave):
    # Wrap decays and delay taps across the loop seam.
    offset %= len(track)
    n = min(len(track) - offset, len(wave))
    track[offset:offset+n] += wave[:n]
    track[:len(wave)-n] += wave[n:]


def quantize(track, peak):
    return np.rint(track * (peak / np.max(np.abs(track)))).astype('<i2')


def score():
    # D minor. The answer shifts up in the middle four bars, then the
    # opening figure returns over a different bass and a suspended ending.
    # Melody times are eighth notes; gaps leave space for the player's rhythm.
    bars = [
        (38, (53, 57, 60, 64), [(0, 69), (3, 72), (4, 74), (7, 76)]),
        (34, (53, 57, 62, 65), [(2, 77), (5, 74)]),
        (41, (53, 57, 60, 67), [(0, 72), (3, 69), (5, 67), (6, 69)]),
        (36, (52, 55, 60, 62), [(1, 64), (4, 67)]),
        (43, (53, 58, 62, 69), [(0, 70), (2, 74), (3, 77), (6, 81)]),
        (38, (53, 57, 62, 64), [(1, 79), (3, 77), (6, 74)]),
        (34, (53, 57, 62, 65), [(0, 72), (3, 74), (5, 69)]),
        (33, (52, 55, 61, 64), [(1, 67), (4, 64), (7, 73)]),
        (38, (53, 57, 60, 64), [(0, 74), (3, 72), (4, 69), (7, 65)]),
        (41, (53, 57, 60, 67), [(2, 67), (5, 69)]),
        (43, (53, 58, 62, 69), [(0, 70), (3, 69), (5, 65), (6, 62)]),
        (36, (52, 55, 60, 62), [(1, 64), (4, 67)]),
    ]
    out = np.zeros(len(bars) * BAR)
    for i, (bass, chord, lead) in enumerate(bars):
        def play(beat, wave):
            mix(out, i * BAR + round(beat * BAR / 8), wave)

        play(0, .64 * tone(bass, 1.8, .009, .51, BASS))
        if i % 4 != 3:
            play(4.5, .33 * tone(bass + 7, .82, .012, .23, BASS))
        for n, degree in enumerate((0, 1, 3, 2, 1, 2, 3, 1)):
            if n in (0, 4) or (i % 4 == 3 and n > 4):
                continue
            play(n + .04 * (n % 2), (.29 if n % 2 else .17) *
                 tone(chord[degree], .9, .004, .22, KEYS))
        for n, note in lead:
            struck = tone(note, 1.8, .005, .41, BELL)
            play(n, (.60 if n % 2 == 0 else .48) * struck)
            play(n + 1.5, .10 * struck)
    # A short, dark room. No silence or hard cut at the page wrap.
    return quantize(out + .105 * np.roll(out, 3463) + .065 * np.roll(out, 5417), 8200)


class Stone:
    """Layer edge contacts, body vibration and loose grit. Times are in ms."""

    def __init__(self, pages, seed):
        self.wave = np.zeros(pages * PAGE)
        self.rng = np.random.default_rng(seed)

    def burst(self, start, attack, decay, low, high, gain):
        # A broad, damped band instead of a pitched oscillator. Pad before
        # filtering so even a tiny chip has plenty of low-frequency bins.
        pos = round(start * RATE / 1000)
        n = min(round((attack + 6 * decay) * RATE / 1000), len(self.wave) - pos)
        size = 1 << max(10, (n - 1).bit_length())
        f = np.fft.rfftfreq(size, 1 / RATE)
        noise = np.fft.rfft(self.rng.standard_normal(size))
        band = (f / low)**3 / np.sqrt((1 + (f / low)**6) * (1 + (f / high)**6))
        grain = np.fft.irfft(noise * band)[:n]
        t = np.arange(n) * (1000 / RATE)
        env = (1 - np.exp(-t / attack)) * np.exp(-t / decay)
        self.wave[pos:pos+n] += gain * grain * env / np.std(grain)

    def strike(self, at, force, size=1):
        # The sharp edge conducts first, then the slab and floor ring down.
        self.burst(at, .08, 3, 2200, 6100, .43 * force)
        # Short, inharmonic fracture modes give the hard edge a brittle tick.
        pos = round(at * RATE / 1000)
        t = np.arange(min(len(self.wave) - pos, RATE // 15)) / RATE
        for freq, decay in [(693, 93), (1132, 78), (1735, 113), (2621, 171), (3913, 221)]:
            mode = freq * self.rng.uniform(.95, 1.05) / np.sqrt(size)
            self.wave[pos:pos+len(t)] += .31 * force * np.sin(TAU * mode * t) * np.exp(-decay * t)
        self.burst(at + .6, .25, 9 * size, 440 / size, 1480 / size, .56 * force)
        self.burst(at + 1, .7, 19 * size, 145 / size, 390 / size, .46 * force)
        self.burst(at + 2, 1.5, 31 * size, 55 / size, 143 / size, .51 * force)

    def scrape(self, at, length, gain):
        # Nonuniform grains break up the sustained grinding noise.
        self.burst(at, length * .11, length * .52, 270, 1750, .22 * gain)
        for _ in range(3 + int(length / 3)):
            when, mass, level = self.rng.random(3)
            self.burst(at + length * when, .12, .7 + 3.8 * mass,
                       1850 - 1150 * mass, 7200 - 4400 * mass, (.045 + .36 * level**4) * gain)

    def render(self):
        # Early reflections from the stone floor. Soft-limit the first few
        # samples so small chips remain audible under the music.
        wet = self.wave.copy()
        for ms, level in [(8.7, .16), (17.3, -.12), (29.1, .09), (47.3, .065)]:
            delay = round(ms * RATE / 1000)
            wet[delay:] += level * self.wave[:-delay]
        # Diffuse tail after the first bounces. Zero-pad the convolution so
        # the last impact never wraps into the leading scrape.
        t = np.arange(RATE // 6) / RATE
        room = self.rng.standard_normal(len(t)) * (t > .019) * np.exp(-t / .038)
        room = np.convolve(room, np.ones(6), mode='same')
        room *= .29 / np.linalg.norm(room)
        n = len(wet) + len(room) - 1
        echo = np.fft.irfft(np.fft.rfft(room, n) * np.fft.rfft(self.wave, n), n)
        # Round off the treble on larger events as well.
        kernel = np.hanning(21)
        room_mix = np.tanh(.43 * (wet + echo[:len(wet)]))
        return np.convolve(room_mix, kernel / kernel.sum())[:len(wet)]


def landing(seed, size):
    # A roll settles once. Keep the contact short and dry enough for a
    # sequence of four rolls per second, with no rubble or second strike.
    block = Stone(2, seed)
    block.burst(0, 2, 7, 530, 1350, .095)
    block.burst(8, .22, 3.2, 1650, 3150, .13)
    block.burst(9, .35, 4, 810, 1730, .23)
    block.burst(9, .65, 7, 320 / size, 580 / size, .59)
    block.burst(10, 1.3, 10, 145 / size, 300 / size, .38)
    block.burst(11, 2, 15, 65, 135, .24)
    block.burst(17, 1, 8, 270, 630, .10)
    return block.wave


def effects():
    flat = landing(11, 1.08)
    upright = landing(23, .93)

    latch = Stone(2, 31)
    latch.burst(32, 2, 14, 210, 710, .15)
    latch.burst(55, .3, 4, 1100, 2540, .28)
    latch.burst(56, .65, 10, 360, 810, .54)

    split = Stone(3, 43)
    split.strike(3, .82, .62)
    split.scrape(8, 115, 1.05)
    split.strike(92, .71, .76)
    split.strike(147, .65, .74)

    fall = Stone(3, 53)
    fall.scrape(0, 62, .76)
    fall.burst(10, 36, 76, 80, 710, .34)
    for ms, level in [(34, .41), (86, .23), (163, .12)]:
        fall.strike(ms, level, .52)

    entry = Stone(4, 67)
    entry.burst(0, 27, 82, 50, 210, .35)
    entry.scrape(0, 156, .87)
    entry.strike(161, 1, 1.23)
    entry.strike(202, .3, .65)
    entry.scrape(185, 92, .46)

    clear = Stone(7, 79)
    clear.strike(4, .83, .85)
    clear.burst(12, 56, 130, 43, 163, .35)
    clear.scrape(15, 278, .92)
    clear.strike(271, 1, 1.47)
    clear.strike(326, .57, .89)
    clear.scrape(290, 222, .56)
    clear.strike(407, .26, .54)

    return {
        'FLAT': (flat, 6500),
        'UPRIGHT': (upright, 6000),
        'SWITCH': (flat + latch.wave, 7500),
        'SPLIT': (split.render(), 8200),
        'FALL': (fall.render(), 7400),
        'ENTRY': (entry.render(), 7500),
        'CLEAR': (clear.render(), 8500),
    }


def bake(output):
    music = score()
    assert len(music) % PAGE == 0
    data = bytearray(music.tobytes())
    first = BASE // (2 * PAGE)
    silence = first + len(music) // PAGE
    values = dict(MUSIC_PAGE=first, MUSIC_PAGES=silence-first, SILENT_PAGE=silence)
    data.extend(bytes(2 * PAGE))
    for name, (wave, peak) in effects().items():
        assert len(wave) % PAGE == 0 and peak + 8200 < 32768
        wave[-256:] *= np.linspace(1, 0, 256)
        values['CUE_' + name] = first + len(data) // (2 * PAGE)
        values['CUE_' + name + '_PAGES'] = len(wave) // PAGE
        data.extend(quantize(wave, peak).tobytes())
    assert len(data) <= 3 * 1024 * 1024
    path = output / 'soundtrack.bin'
    path.write_bytes(data)
    constants = ''.join(f'pub const {key}:u16={value};\n' for key, value in values.items())
    return dict(kind='audio', file=path.name, address=BASE, bytes=len(data)), constants
