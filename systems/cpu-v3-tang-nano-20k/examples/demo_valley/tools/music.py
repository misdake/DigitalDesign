"""A 36-second loop of soft chords, plucked notes and short echoes."""

import numpy as np

RATE = 48000
SAMPLES = RATE * 36
# Each row spans 4.5 seconds. The left hand sustains across the next chord.
PHRASES = [
    ((38, 57, 64), (69, 76, 78, 81)),
    ((43, 59, 62), (71, 74, 81, 78)),
    ((35, 54, 62), (66, 74, 76, 71)),
    ((40, 55, 62), (67, 71, 78, 76)),
    ((43, 59, 66), (71, 74, 78, 81)),
    ((38, 57, 64), (69, 76, 74, 66)),
    ((43, 59, 62), (67, 74, 81, 83)),
    ((38, 57, 66), (78, 76, 74)),
]


def soundtrack():
    track = np.zeros(SAMPLES)

    def tone(start, note, gain, duration, pad=False):
        first = round(RATE * start)
        segment = track[first : first + round(RATE * duration)]
        t = np.arange(len(segment)) / RATE
        phase = t * (2 * np.pi * 440 * 2 ** ((note - 69) / 12))
        if pad:
            envelope = np.sin(np.pi * t / duration) ** 2
            wave = np.sin(phase) + 0.35 * np.sin(phase + 2 * np.pi * 0.48 * t)
            wave += 0.1 * np.sin(2 * phase)
        else:
            envelope = (1 - np.exp(-95 * t)) * np.exp(-4 * t / duration)
            envelope *= np.clip((duration - t) * 9, 0, 1)
            wave = np.sin(phase) + 0.32 * np.exp(-4 * t) * np.sin(2.002 * phase)
            wave += 0.13 * np.exp(-7 * t) * np.sin(4.02 * phase)
        segment += gain * envelope * wave

    for i, (chord, melody) in enumerate(PHRASES):
        for note, gain in zip(chord, (0.061, 0.035, 0.029)):
            tone(i * 4.5, note, gain, 6, pad=True)
        for j, note in enumerate(melody):
            start = i * 4.5 + 0.4 + (0, 0.75, 1.875, 2.625)[j]
            tone(start, note, (0.093, 0.055, 0.075, 0.046)[j], 2.7)
            tone(start + 0.56, note, 0.016, 2.4)
    for start in (16, 17.73, 21.1):
        tone(start, 86, 0.049, 0.42)
    t = np.arange(SAMPLES) / RATE
    track *= np.clip(t / 0.6, 0, 1) * np.clip((36 - t) / 1.8, 0, 1)
    return np.rint(track * (21800 / np.max(np.abs(track)))).astype("<i2")
