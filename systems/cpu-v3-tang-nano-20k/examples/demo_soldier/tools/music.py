"""Original soldier score. Synthesize note events once at build time."""

import numpy as np

sr = 48000
SAMPLES = 36 * sr


def soundtrack():
    rng = np.random.default_rng(521)
    a = np.zeros((SAMPLES, 2))
    tau = np.pi * 2

    def hit(at, length, kind, f=100, g=1, pan=0):
        off = round(at * sr)
        t = np.arange(min(len(a) - off, round(length * sr))) / sr
        if not len(t):
            return
        env = 1 - np.exp(-t * 600)
        p = tau * f * t
        if kind == "pad":
            voice = (np.sin(p) + 0.36 * np.sin(1.005 * p) + 0.29 * np.sin(2 * p)) * np.sin(
                np.pi * t / length
            ) ** 2
        elif kind == "key":
            voice = (
                (np.sin(p + 0.64 * np.sin(2 * p) * np.exp(-5 * t)) + 0.23 * np.sin(2 * p))
                * np.exp(-4 * t / length)
                * env
            )
        elif kind == "bass":
            voice = (
                np.tanh(1.15 * np.sin(p) + 0.29 * np.sin(2 * p)) * np.exp(-3 * t / length) * env
            )
        elif kind == "drum":
            voice = np.sin(tau * (f * t + 2.8 * (1 - np.exp(-42 * t)))) * np.exp(-19 * t) * env
        elif kind == "hat":
            raw = rng.normal(size=len(t))
            voice = np.diff(raw, prepend=0) * np.exp(-52 * t) * env
        else:
            raise ValueError(kind)
        voice *= np.minimum(1, (length - t) * 45) * g
        a[off : off + len(t)] += voice[:, None] * np.array([1 - pan, 1 + pan])

    def hz(n):
        return 440 * 2 ** ((n - 69) / 12)

    for bar in range(13):
        start = 0.18 + bar * 2.8
        root, notes = [
            (38, [57, 60, 65, 64]),
            (34, [53, 57, 62, 60]),
            (41, [57, 60, 67, 65]),
            (36, [55, 60, 64, 62]),
        ][bar % 4]
        if bar == 12:
            root, notes = 38, [57, 62, 65, 69]
        for k, n in enumerate(notes[:3]):
            hit(start, 3.45, "pad", hz(n - 12), 0.065, (k - 1) * 0.38)
        for k in range(4):
            t = start + k * 0.7
            if t >= 35:
                continue
            hit(t, 0.66, "bass", hz(root + (12 if k == 3 else 0)), 0.14 if k != 1 else 0.08)
            hit(t, 0.36, "drum", 47, 0.24 if k % 2 == 0 else 0.12)
            if bar in [2, 3, 11, 12] and k % 2:
                continue
            hit(t + 0.175 * (k % 2), 1.1, "key", hz(notes[k]), 0.073, (-1) ** k * 0.32)
            hit(
                t + 0.53 + 0.175 * (k % 2),
                0.94,
                "key",
                hz(notes[k]),
                0.018,
                (-1) ** (k + 1) * 0.3,
            )
            if bar in range(4, 11):
                hit(t + 0.35, 0.12, "hat", g=0.024)
    t = np.arange(len(a)) / sr
    a *= (np.clip(t / 0.55, 0, 1) * np.clip((36 - t) / 2, 0, 1))[:, None]
    mono = a.mean(axis=1)
    return np.rint(mono * (21800 / np.max(abs(mono)))).astype("<i2")
