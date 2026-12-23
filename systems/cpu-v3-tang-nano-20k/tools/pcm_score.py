"""Store the soundtrack in two non-contiguous spans of 8 KiB PCM pages."""

import numpy as np

from hashlib import sha256

PAGE = 8192
INTRO = 0x020000
INTRO_PAGES = 48
SCORE = 0x4E0000
SILENCE = 0x3F0000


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


def layout(samples):
    constants = dict(
        INTRO_PAGE=INTRO // PAGE,
        INTRO_PAGES=INTRO_PAGES,
        SCORE_PAGE=SCORE // PAGE,
        SCORE_PAGES=(samples * 2 + PAGE - 1) // PAGE,
    )
    return declarations(constants) + feedback_layout()


def feedback_layout():
    constants = dict(SILENT_PAGE=SILENCE // PAGE)
    constants.update({f"CUE_{key}": SILENCE // PAGE + i for i, key in enumerate(CUES, 1)})
    return declarations(constants)


def declarations(constants):
    return "".join(f"pub const {key}: u16 = {value};\n" for key, value in constants.items())


def feedback():
    return bytes(PAGE) + b"".join(cue(notes) for notes in CUES.values())


def bake(out, mono):
    pages = (mono.size * 2 + PAGE - 1) // PAGE
    pcm = mono.tobytes().ljust(pages * PAGE, b"\0")
    split = INTRO_PAGES * PAGE
    assert SCORE + len(pcm) - split <= 0x800000
    effects = feedback()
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


def resource(path, address):
    return dict(
        file=path.name,
        address=address,
        bytes=path.stat().st_size,
        sha256=sha256(path.read_bytes()).hexdigest(),
    )
