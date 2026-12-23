"""Static loading-bay plate. Preloaded into RGB565; not counted as geometry."""

from PIL import Image, ImageDraw
import numpy as np


def hangar(yard=False):
    y, x = np.mgrid[:240, :400]
    glow = np.exp(-(((x - 203) / 138) ** 2) - ((y - 108) / 145) ** 2)
    wall = np.array([12, 21, 30]) + glow[..., None] * [89, 113, 124]
    plate = Image.fromarray(wall.astype("uint8"))
    pen = ImageDraw.Draw(plate)
    for flip in [False, True]:

        def poly(points, c):
            pen.polygon([(399 - u if flip else u, v) for u, v in points], fill=c)

        def box(x0, y0, x1, y1, c):
            poly([(x0, y0), (x1, y0), (x1, y1), (x0, y1)], c)

        box(0, 0, 90, 172, "#172435")
        box(3, 5, 72, 156, "#223345")
        for j in range(9):
            box(5, 13 + 15 * j, 70, 14 + 15 * j, "#132635")
            box(13, 17 + 15 * j, 60, 17 + 15 * j, "#364452")
        poly([(0, 0), (96, 0), (96, 29), (82, 47), (0, 47)], "#101c2d")
        box(0, 47, 88, 48, "#546977")
        box(0, 53, 29, 54, "#e78b46")
        box(0, 59, 12, 59, "#a96947")
        poly([(27, 0), (76, 0), (126, 62), (126, 170), (81, 170), (81, 64)], "#263c4b")
        poly([(45, 0), (59, 0), (113, 66), (113, 168), (99, 168), (99, 66)], "#101f2b")
        poly([(54, 0), (59, 0), (113, 66), (108, 68)], "#57707a")
        box(109, 76, 111, 140, "#96d8dd")
        box(117, 72, 119, 132, "#405e70")
        box(119, 145, 137, 172, "#293f4c")
        box(94, 151, 123, 173, "#1a2c3a")
        box(95, 155, 119, 157, "#956746")
        box(5, 113, 67, 173, "#0f1d2b")
        for j in range(3):
            box(8, 118 + j * 17, 64, 130 + j * 17, "#253748")
            box(15, 119 + j * 17, 58, 120 + j * 17, "#395466")
        box(132, 0, 133, 155, "#536c79")
        box(139, 0, 139, 145, "#7093a0")
        box(150, 0, 160, 2, "#99d0da")
    a = np.array(plate, dtype=float)
    if yard:
        # Push the back wall past the longest patrol path.
        a[:141] = a[np.arange(141) * 172 // 141]
    floor = y >= (141 if yard else 172)
    a[floor] = np.array([28, 43, 54]) + glow[floor, None] * [58, 74, 79]
    for i in [110, 289]:
        lamp = np.exp(-(((x - i) / 9) ** 2) - ((y - 108) / 44) ** 4)
        a += lamp[..., None] * [34, 53, 54]
    for i in range(-4, 5):
        a[(abs(x - 200 - i * (y - 127) * 0.87) < 0.9) & floor] *= 0.63
    for yy in ((143, 147, 152, 159, 170, 188, 224) if yard else (174, 183, 201, 232)):
        a[yy] *= 0.66
        a[yy + 1] *= 1.13
    band = (abs(abs(x - 200) - (y - 125) * 1.48) < 3) & floor
    a[band] = [197, 132, 66]
    a += np.random.default_rng(85).normal(0, 1.8, (240, 400, 1))
    a *= (1 - 0.29 * ((x - 200) / 200) ** 2)[..., None]
    return Image.fromarray(np.clip(a, 0, 255).astype("uint8"))
