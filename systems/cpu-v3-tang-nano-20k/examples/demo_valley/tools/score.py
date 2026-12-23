"""Store the soundtrack in two non-contiguous spans of 8 KiB PCM pages."""

import numpy as np

from music import SAMPLES, soundtrack

PAGE = 8192
INTRO = 0x020000
INTRO_PAGES = 48
SCORE = 0x4E0000
SILENCE = 0x3F0000
PAGES = (2 * SAMPLES + PAGE - 1) // PAGE


# One very short, softly struck note or chord per page. The maximum of
# three overlapping cues plus the mono score stays below signed full scale.
CUES = {
    "ON": (587.33, 880.00),
    "OFF": (659.26, 440.00),
    "PAUSE": (369.99, 293.66),
    "RESUME": (440.00, 659.26),
    "RESET": (587.33, 739.99, 880.00),
}


def cue(notes):
    t = np.arange(PAGE // 2) / 48000
    sound = np.zeros_like(t)
    for index, pitch in enumerate(notes):
        age = np.maximum(t - index * 0.017, 0)
        phase = 2 * np.pi * pitch * age
        envelope = (1 - np.exp(-age * 1100)) * np.exp(-age * 58)
        sound += envelope * (np.sin(phase) + 0.22 * np.sin(2.01 * phase))
    sound *= np.clip((0.082 - t) / 0.014, 0, 1)
    return np.rint(sound * (3400 / abs(sound).max())).astype("<i2").tobytes()


def layout():
    constants = dict(
        INTRO_PAGE=INTRO // PAGE,
        INTRO_PAGES=INTRO_PAGES,
        SCORE_PAGE=SCORE // PAGE,
        SCORE_PAGES=PAGES,
        SILENT_PAGE=SILENCE // PAGE,
    )
    constants.update({f"CUE_{key}": SILENCE // PAGE + i for i, key in enumerate(CUES, 1)})
    return "".join(f"pub const {key}: u16 = {value};\n" for key, value in constants.items())


def bake(out):
    mono = soundtrack()
    assert mono.size == SAMPLES
    pcm = mono.tobytes().ljust(PAGES * PAGE, b"\0")
    split = INTRO_PAGES * PAGE
    assert SCORE + len(pcm) - split <= 0x800000
    effects = bytes(PAGE) + b"".join(cue(notes) for notes in CUES.values())
    assert SILENCE + len(effects) <= 0x400000
    assert np.abs(mono.astype(np.int32)).max() + 3 * 3400 < 32768
    for name, addr, data in [
        ("feedback", SILENCE, effects),
        ("intro", INTRO, pcm[:split]),
        ("score", SCORE, pcm[split:]),
    ]:
        path = out / (name + ".bin")
        path.write_bytes(data)
        yield path, addr
