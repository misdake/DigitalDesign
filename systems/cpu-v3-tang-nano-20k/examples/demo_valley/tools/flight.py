"""Flight path, world-space wind and a full terrain strip for offline packing."""

from math import sin, cos, pi
from hills import Valley, H, TABLE

SEED = 8384
PERIOD = 48
DISTANCE = 264
CYCLE = 3 * PERIOD


def camera(t):
    return DISTANCE * sin(2 * pi * (t % PERIOD) / PERIOD)


def orientation(t):
    # Turn slightly later than the camera reverses, no abrupt change of direction.
    phase = 2 * pi * (t % PERIOD) / PERIOD
    angle = (2.8 * sin(phase - 0.40) + 0.55 * sin(2 * phase + 0.40)) * pi / 180
    return cos(angle), sin(angle)


def tracks(rand):
    # Wrap only where the whole group AND the soft footprint are out of view.
    # At higher altitude cloud parallax is stronger and the shadow is broader.
    lanes = [
        (-687, -170, 10),
        (-189, -99, 13),
        (242, 76, 7),
        (-48, 251, 13),
        (113, 426, 10),
        (-274, 343, 7),
        (-1170, 379, 13),
    ]
    for j, (x, y, speed) in enumerate(lanes, -2):
        yield (
            x + 30 * (rand(0, j, 93) - 0.5),
            y + 36 * (rand(0, j, 91) - 0.5),
            0.78 + speed * 0.021 + 0.22 * (rand(0, j, 92) - 0.5),
            speed,
            1.12 + 0.035 * (speed - 7),
        )


class Strip(Valley):
    def __init__(self):
        super().__init__(SEED, 0, -DISTANCE, 0)
        self.north = -DISTANCE
        self.depth = H + 2 * DISTANCE

    def projected(self, x, y, h):
        # Keep a guard band for all camera orientations over the sweep.
        return 200 + (x - 200) * 0.91, (y - h + 120) * self.depth / (self.depth + 144)

    def wavelets(self, batch):
        batch.flush()
        batch.scene.water = len(batch.scene.data)


class Capture:
    def __init__(self):
        self.data = []

    def table(self, rows):
        self.rows = rows

    def draw(self, vertices, triangles):
        out = []
        for x, y, row, a in vertices:
            dy, base, shade, *root = self.rows[row - TABLE]
            c = base + a
            px, py = 200 + x / 1024, 120 + y / 1024 - DISTANCE
            ax, ay, size = (root[0], root[1] - DISTANCE, root[2]) if root else (px, py, 0)
            # Trees have seven consecutive corners in each complete packet.
            style = max(0, min(3, round((size - 8) / 3)))
            flex = 0 if not size else 1 + style * 8 + len(out) % 7
            out.append(
                [
                    px,
                    py + dy / 1024,
                    c & 255,
                    c >> 8 & 255,
                    c >> 16 & 255,
                    -dy / 1024,
                    ax,
                    ay,
                    flex,
                    shade,
                ]
            )
        self.data.append([out, list(triangles)])
