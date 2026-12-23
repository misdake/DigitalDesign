"""Cloud optical depth seen from above. Four independent patches in one RGBA4444 atlas."""

from functools import lru_cache
import numpy as np


def patch(seed):
    rng = np.random.default_rng(seed)
    y, x = np.mgrid[-1:1:128j, -1:1:128j]

    def noise(n):
        a = rng.normal(size=(n + 2, n + 2))
        px, py = (x + 1) * (0.5 * n), (y + 1) * (0.5 * n)
        i, j = px.astype(int), py.astype(int)
        u, v = px - i, py - j
        u = u * u * (3 - 2 * u)
        v = v * v * (3 - 2 * v)
        return (1 - v) * ((1 - u) * a[j, i] + u * a[j, i + 1]) + v * (
            (1 - u) * a[j + 1, i] + u * a[j + 1, i + 1]
        )

    def warp():
        return 0.068 * noise(6) + 0.034 * noise(14) + 0.017 * noise(32) + 0.007 * noise(61)

    u, v = x + warp(), y + warp() + x * rng.uniform(-0.38, 0.38)
    d = np.zeros_like(x)
    for i in range(16):
        cx = rng.uniform(-0.59, 0.59)
        cy = rng.uniform(-0.39, 0.39)
        w = rng.uniform(0.12, 0.32)
        h = rng.uniform(0.10, 0.36)
        d += rng.uniform(0.32, 0.95) * np.exp(-(((u - cx) / w) ** 2) - ((v - cy) / h) ** 2)
    d += 0.22 * np.exp(-((u / 0.68) ** 2) - (v / 0.56) ** 2)
    d *= np.clip(1 + 0.19 * noise(9) + 0.11 * noise(27) + 0.046 * noise(53), 0.05, 2)
    d *= np.clip((1 - np.maximum(abs(x), abs(y))) * 4.5, 0, 1)
    # Sun above left, cool ambient light underneath each billow.
    dy, dx = np.gradient(np.sqrt(d))
    light = np.clip(0.61 + 2.9 * (dy + dx * 0.75), 0, 1)
    a = np.rint(13 * (1 - np.exp(-1.04 * d))).astype(int)
    r = np.rint(12 + 3 * light).astype(int)
    g = np.rint(13 + 2 * light).astype(int)
    return (r << 12) | (g << 8) | 240 | a


@lru_cache(maxsize=1)
def atlas():
    p = [patch(1821 + i) for i in range(4)]
    return np.block([p[:2], p[2:]]).astype("<u2")


def tiled_clouds():
    return atlas().reshape(16, 16, 16, 16).transpose(2, 0, 1, 3).tobytes()


def tiled_shadows():
    # Match each cloud tile and filter independently. Keep soft edges and
    # the clearings between lobes instead of using a solid footprint.
    a = np.zeros((64, 64), dtype="<u2")
    grid = atlas()
    for top in (0, 32):
        for left in (0, 32):
            tile = grid[top * 4 : top * 4 + 128, left * 4 : left * 4 + 128]
            alpha = (tile & 15).reshape(32, 4, 32, 4).mean((1, 3))
            for axis in (0, 1):
                for _ in range(4):
                    v = np.swapaxes(alpha, axis, 0)
                    v = np.pad(v, ((1, 1), (0, 0)))
                    alpha = np.swapaxes((v[:-2] + 2 * v[1:-1] + v[2:]) * 0.25, 0, axis)
            a[top : top + 32, left : left + 32] = 0x2350 | np.rint(alpha * 0.46).astype("<u2")
    return a.reshape(4, 16, 4, 16).transpose(2, 0, 1, 3).tobytes()
