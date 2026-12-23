"""Original voyager score. Synthesize note events once at build time."""

import numpy as np

sr = 48000
SAMPLES = 1600 * sr // 30


def soundtrack():
    n = SAMPLES
    mix = np.zeros((n, 2))
    beat = 5 / 6

    def note(at, length, key, gain, pan, bell=False):
        start = round(at * beat * sr)
        size = min(n - start, round(length * beat * sr))
        if size <= 0:
            return
        t = np.arange(size) / sr
        freq = 440 * 2 ** ((key - 69) / 12)
        x = t * 2 * np.pi * freq
        if bell:
            env = (1 - np.exp(-t * 57)) * np.exp(-t / 1.32)
            s = np.sin(x + 0.9 * np.sin(x * 2.003) * np.exp(-t * 4)) + 0.13 * np.sin(
                3.01 * x
            ) * np.exp(-t * 2)
        else:
            env = np.sin(np.pi * np.arange(size) / size) ** 1.65
            s = (
                0.55 * np.sin(x)
                + 0.32 * np.sin(x * 1.0021)
                + 0.32 * np.sin(x * 0.9975)
                + 0.12 * np.sin(x * 2)
            )
        body = s * env * gain * np.minimum(1, (size - np.arange(size)) / (0.035 * sr))
        mix[start : start + size] += body[:, None] * np.sqrt([0.5 - pan / 2, 0.5 + pan / 2])

    chords = [
        (38, 45, 57, 64, 66),
        (35, 42, 57, 62, 66),
        (31, 43, 54, 59, 62),
        (33, 45, 52, 59, 62),
        (35, 42, 54, 62, 69),
        (31, 43, 57, 62, 66),
        (33, 45, 52, 59, 64),
        (38, 45, 57, 64, 66),
    ]
    for i, chord in enumerate(chords):
        for j, key in enumerate(chord):
            note(
                8 * i + j * 0.14,
                11.6,
                key,
                [0.21, 0.13, 0.072, 0.074, 0.06][j],
                [-0.03, 0.06, -0.45, 0.5, -0.63][j],
            )
        for j in range(8):
            if i in (0, 7) and j > 3:
                continue
            note(8 * i + j, 1.15, chord[1 + (j % 3)] + 12, 0.028, (-1) ** j * 0.4, True)
    for when, key in [
        (1, 74),
        (2.5, 81),
        (5, 78),
        (9.5, 76),
        (11, 74),
        (14.3, 83),
        (17, 81),
        (18.5, 78),
        (21, 74),
        (23.1, 81),
        (26, 76),
        (29, 73),
        (32, 74),
        (33.4, 85),
        (36, 81),
        (38, 78),
        (40, 76),
        (42.6, 83),
        (46, 81),
        (49, 76),
        (50.5, 74),
        (53, 69),
        (57, 74),
        (58.5, 81),
        (60, 78),
    ]:
        note(when, 5, key, 0.118, 0.31 * np.sin(when), True)
    for delay, gain in [(0.31, 0.23), (0.475, 0.21), (0.79, 0.14), (1.17, 0.10), (1.57, 0.08)]:
        k = round(delay * sr)
        mix[k:] += mix[:-k, ::-1].copy() * gain
    mix *= np.minimum(1, (n - np.arange(n)) / (sr * 3.0))[:, None] ** 1.5
    mix = np.tanh(mix * 0.88 / np.abs(mix).max())
    mono = mix.mean(axis=1)
    return np.rint(mono * (21800 / np.max(abs(mono)))).astype("<i2")


def bake(assets):
    """Fourfold oversampling on the CPU leaves room for all the planetary maps."""
    import pcm_score as pcm

    # Sample at 12 kHz. The score bandwidth is low, use a windowed sinc
    # before decimation and a signed square-root compander for quiet tails.
    t = np.arange(-32, 33)
    filt = np.sinc(t * 0.22) * np.hanning(t.size)
    samples = np.convolve(soundtrack(), filt / filt.sum(), mode="same")[::4]
    peak = 21800
    codes = np.sign(samples) * np.sqrt(abs(samples) / peak) * 127
    codes = np.clip(np.rint(codes), -127, 127).astype(np.int8)
    assert codes.size == 625 * 1024
    idx = np.arange(256).astype(np.int8).astype(float)
    lut = np.rint(idx * abs(idx) * (peak / 127**2)).astype(np.uint16)
    base = 0x020000
    pages = pcm.SILENCE + len(pcm.feedback())
    assert pages + 2 * pcm.PAGE == 0x400000
    for name, address, data in [
        ("compact", base, codes.tobytes()),
        ("feedback", pcm.SILENCE, pcm.feedback()),
        ("decode", pages, bytes(2 * pcm.PAGE)),
    ]:
        path = assets.output / (name + ".bin")
        path.write_bytes(data)
        assets.resources.append(pcm.resource(path, address))
    return (
        pcm.feedback_layout()
        + pcm.declarations(
            dict(
                MUSIC_BANK=base // 32768,
                MUSIC_LENGTH=codes.size // 1024,
                PLAYBACK_PAGE=pages // pcm.PAGE,
            )
        )
        + "pub static MUSIC_LUT: Buf<u16, 256> = Buf::new(["
        + ",".join(map(str, lut))
        + "]);\n"
    )
