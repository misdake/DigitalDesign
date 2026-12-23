"""Wind affects flexible props only. The terrain has no traveling deformation."""

from math import sin, cos, exp, pi
from struct import pack

BREEZE = 150


def phase(x, y):
    return round((x + 0.62 * y) / 28) % 16


def field(tick):
    rows = []
    for flex in (0.43,):
        for lane in range(16):
            a = 2 * pi * (tick / BREEZE - lane / 16)
            front = exp(4 * (cos(a) - 1))
            swing = sin(2 * a + 0.5) + 0.48 * sin(5 * a + 1.2)
            bend = 4.5 * front + 1.25 * swing
            rows.append(
                (round(1024 * flex * (0.27 * bend + 0.05 * bend * bend)), round(1024 * bend * flex))
            )
    return b"".join(pack("<ii", *r) for r in rows)


def crowns(tick):
    # Each tree stores a root and a silhouette index. Bend the tops first,
    # then let the vertex program scale both shape and sway about that root.
    rows = []
    for size, lane, width in [(8, 0, 0.33), (11, 9, 0.25), (14, 4, 0.30), (17, 13, 0.28)]:
        a = 2 * pi * (tick / BREEZE - lane / 16)
        bend = 2.8 * exp(4 * (cos(a) - 1)) + 1.0 * sin(2 * a + 0.5) + 0.52 * sin(5 * a + 1.2)
        for u, v in (
            (0, 0),
            (-1, 0.24),
            (-0.55, 0.57),
            (-0.10, 1),
            (0.49, 0.54),
            (1, 0.21),
            (-0.12, 0.30),
            (0, 0),
        ):
            dx = (u * width + 0.17 * v * v * bend) * size
            dy = (-v + 0.035 * v * v * abs(bend)) * size
            rows.append((round(1024 * dy), round(1024 * dx)))
    return b"".join(pack("<ii", *r) for r in rows)
