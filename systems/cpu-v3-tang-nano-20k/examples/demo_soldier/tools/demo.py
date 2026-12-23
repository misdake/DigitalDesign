"""Fit two or four influences and build a shared template for all poses."""

from math import sin, cos, radians
import numpy as np
from scene import Scene, ONE, TABLE
from program import programs
from motion import Actor
from pack import clusters, palette_groups
from bake import material
from hangar import hangar


class Demo:
    def __init__(self, path):
        self.actor = a = Actor(path)
        # Limit the worst deformation error at the reference 180-pixel height.
        j, w, k, _ = a.fit(1)
        blocks = clusters(a, 3000, k)
        batches = palette_groups(blocks, j, w)
        self.texture = material(a)
        self.base = hangar()
        self.groups = []
        pos = np.rint(a.p.astype(float) * ONE / 100).astype(int).tolist()
        attr = np.clip(np.rint(a.uv * ONE), 0, 65535).astype(int)
        uv = (attr[:, 0] + (attr[:, 1] << 16)).tolist()
        normals = np.clip(np.rint(a.norm * 512), -512, 511).astype(int) & 1023
        normals = (normals[:, 0] | normals[:, 1] << 10 | normals[:, 2] << 20).tolist()
        for bones, batch in batches:
            ids = sorted(bones)
            local = {b: TABLE + 6 * i for i, b in enumerate(ids)}
            group = []
            for block in batch:
                vs = []
                for i in block["ids"]:
                    # At a shared edge the four-slot path must use the SAME
                    # fitted weights as the adjacent two-slot path.
                    rows = [local[j[i, q]] if weight else TABLE for q, weight in enumerate(w[i])]
                    influences = list(zip(rows, w[i].tolist()))
                    if block["width"] == 2:
                        assert not w[i, 2:].any()
                        tail = (*rows[:2], *w[i, :2].tolist())
                    else:
                        tail = tuple(n for pair in influences for n in pair)
                    vs.append((*pos[i], uv[i], *tail, normals[i], rows[w[i].argmax()]))
                tris = np.array(block["indices"]).reshape(-1, 3).tolist()
                group.append((vs, tris))
            self.groups.append((ids, group))
        for n in (2, 4):
            sel = [m for m in blocks if m["width"] == n]
            print(
                n,
                "influences",
                len(sel),
                "draws",
                sum(len(m["ids"]) for m in sel),
                "vertices",
                sum(len(m["indices"]) for m in sel) // 3,
                "triangles",
                flush=True,
            )
        print("palette sizes", [len(i) for i, _ in self.groups], flush=True)

    def palette(self, clip, frame):
        f = self.actor.playback[clip][frame]
        a = radians(52)  # Fixed presentation angle before the interactive yaw.
        view = np.array([[cos(a), 0, -sin(a), 0], [0, -1, 0, 0.92], [sin(a), 0, cos(a), 0]])
        palette = view @ self.actor.matrices[f]
        palette[:, :, :3] *= 100
        return palette

    def scene(self, clip, frame, camera):
        s = Scene(programs(), self.texture, camera)
        palette = self.palette(clip, frame)
        for ids, draws in self.groups:
            rows = np.rint(palette[ids] * ONE).astype(int).reshape(-1, 2)
            s.table([tuple(row) for row in rows.tolist()])
            for vs, tris in draws:
                s.draw(vs, tris)
            s.finish_group()
        s.shadow()
        return s
