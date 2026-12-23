"""Read the two skinned meshes and the common, uniformly sampled Mixamo clips."""

from io import BytesIO
import json
import struct
import numpy as np
from PIL import Image
from scipy.spatial.transform import Rotation


class Actor:
    def __init__(self, path):
        blob = path.read_bytes()
        magic, version, size, offset = struct.unpack_from("<4I", blob)
        assert magic == 0x46546C67 and version == 2 and size == len(blob)
        g = json.loads(blob[20 : 20 + offset])
        data = memoryview(blob)[28 + offset :]

        def get(i):
            a = g["accessors"][i]
            v = g["bufferViews"][a["bufferView"]]
            dtype = np.dtype(
                {5121: "u1", 5123: "<u2", 5125: "<u4", 5126: "<f4"}[a["componentType"]]
            )
            n = dict(SCALAR=1, VEC2=2, VEC3=3, VEC4=4, MAT4=16)[a["type"]]
            return np.ndarray(
                (a["count"], n),
                dtype,
                data,
                offset=v.get("byteOffset", 0) + a.get("byteOffset", 0),
                strides=(v.get("byteStride", n * dtype.itemsize), dtype.itemsize),
            ).copy()

        skin = g["skins"][0]
        joints = skin["joints"]
        self.names = [g["nodes"][j]["name"].split(":")[-1] for j in joints]
        ibm = get(skin["inverseBindMatrices"]).reshape(-1, 4, 4).transpose(0, 2, 1)
        parts = []
        self.faces = []
        for node in g["nodes"]:
            if "mesh" not in node:
                continue
            sk = g["skins"][node["skin"]]
            remap = np.array([joints.index(j) for j in sk["joints"]])
            assert np.allclose(
                get(sk["inverseBindMatrices"]).reshape(-1, 4, 4).transpose(0, 2, 1), ibm[remap]
            )
            for pr in g["meshes"][node["mesh"]]["primitives"]:
                a = pr["attributes"]
                self.faces.append(
                    get(pr["indices"]).reshape(-1, 3).astype(int) + sum(len(p[0]) for p in parts)
                )
                parts.append(
                    (
                        get(a["POSITION"]),
                        get(a["NORMAL"]),
                        get(a["TEXCOORD_0"]),
                        remap[get(a["JOINTS_0"])],
                        get(a["WEIGHTS_0"]),
                    )
                )
                tex = g["materials"][pr["material"]]["pbrMetallicRoughness"]["baseColorTexture"]
                assert tex.get("texCoord", 0) == 0 and tex["index"] == 1
        self.p, self.norm, self.uv, self.j, self.w = [np.vstack(group) for group in zip(*parts)]
        self.w = self.w.astype(float)
        self.w /= self.w.sum(axis=1, keepdims=True)
        v = g["bufferViews"][g["images"][g["textures"][1]["source"]]["bufferView"]]
        start = v.get("byteOffset", 0)
        self.texture = Image.open(BytesIO(data[start : start + v["byteLength"]])).convert("RGB")
        nodes = g["nodes"]
        parent = {c: i for i, n in enumerate(nodes) for c in n.get("children", [])}
        self.clips = {}
        self.playback = {}
        transforms = []
        for anim in g["animations"]:
            if anim["name"] == "TPose":
                continue
            times = get(anim["samplers"][0]["input"]).ravel()
            n = len(times)
            assert np.allclose(times * 30, np.arange(n))
            channels = {}
            for ch in anim["channels"]:
                s = anim["samplers"][ch["sampler"]]
                assert get(s["input"]).size == n and s["interpolation"] == "LINEAR"
                channels[ch["target"]["node"], ch["target"]["path"]] = get(s["output"])
            # Insert local-space half frames before composing the hierarchy.
            # Normalized shortest-arc midpoints are exact SLERP at t=0.5.
            for key, v in channels.items():
                a, b = v[:-1], v[1:]
                if key[1] == "rotation":
                    b = np.where((a * b).sum(axis=1, keepdims=True) < 0, -b, b)
                samples = np.empty((2 * n - 1, v.shape[1]), dtype=float)
                samples[::2], samples[1::2] = v, (a + b) / 2
                channels[key] = samples
            n = 2 * n - 1
            world = []
            for i, node in enumerate(nodes):

                def value(k):
                    return channels.get((i, k), np.tile(node[k], (n, 1)))

                local = np.tile(np.eye(4), (n, 1, 1))
                local[:, :3, :3] = (
                    Rotation.from_quat(value("rotation")).as_matrix() * value("scale")[:, None, :]
                )
                local[:, :3, 3] = value("translation")
                world.append(world[parent[i]] @ local if i in parent else local)
            base = sum(map(len, transforms))
            self.playback[anim["name"]] = range(base, base + n - 1)
            self.clips[anim["name"]] = range(base, base + n, 2)
            transforms.append(np.stack([world[j] for j in joints], axis=1) @ ibm)
        self.matrices = np.concatenate(transforms)
        self.xyz = np.column_stack([self.p, np.ones(len(self.p))])

    def speed(self, clip):
        """Measure +Z boot slip near the floor. The rig faces -Z."""
        frames = self.clips[clip]
        dominant = self.j[np.arange(len(self.j)), self.w.argmax(1)]
        speeds = []
        for side in ("Left", "Right"):
            feet = [self.names.index(side + joint) for joint in ("Foot", "ToeBase")]
            ids = np.isin(dominant, feet)
            bones = self.matrices[frames.start : frames.stop : frames.step, self.j[ids], :3, :]
            points = np.einsum("fnjrc,nc,nj->fnr", bones, self.xyz[ids], self.w[ids])
            y = points[:, :, 1]
            planted = np.maximum(y[:-1], y[1:]) < y.min() + 0.045
            speeds.append(float(np.median(np.diff(points[:, :, 2], axis=0)[planted]) * 30))
        assert 0 < min(speeds) and abs(speeds[0] - speeds[1]) < 0.1
        return sum(speeds) / 2

    def fit(self, threshold):
        # Test all pairs from a vertex's original influences. A single least
        # squares weight is used for all clips. Keep originals over tolerance.
        joints = self.j.copy()
        weights = self.w.copy()
        keep = np.zeros(len(joints), bool)
        error = np.zeros(len(joints))
        original = self.matrices[[i for clip in self.clips.values() for i in clip]]
        for ids in np.array_split(np.arange(len(joints)), 32):
            M = original[:, self.j[ids], :3, :]
            pts = np.einsum("fnjrc,nc->fnjr", M, self.xyz[ids])
            ref = np.einsum("fnjr,nj->fnr", pts, self.w[ids])
            best = np.full(len(ids), np.inf)
            for a in range(3):
                for b in range(a + 1, 4):
                    d = pts[:, :, a] - pts[:, :, b]
                    r = ref - pts[:, :, b]
                    w = np.clip(
                        (d * r).sum(axis=(0, 2)) / np.maximum(1e-20, (d * d).sum(axis=(0, 2))), 0, 1
                    )
                    w = np.rint(w * 65536) / 65536
                    err = ((r - w[None, :, None] * d) ** 2).sum(axis=2)
                    cost = err.sum(axis=0)
                    mask = (cost < best) & (self.w[ids, a] > 0) & (self.w[ids, b] > 0)
                    ii = ids[mask]
                    best[mask] = cost[mask]
                    error[ii] = np.sqrt(err.max(axis=0)[mask]) * 180 / 1.8322
                    joints[ii, :2] = self.j[ii][:, [a, b]]
                    weights[ii] = 0
                    weights[ii, 0] = w[mask]
                    weights[ii, 1] = 1 - w[mask]
        keep = error > threshold
        joints[keep] = self.j[keep]
        weights[keep] = self.w[keep]
        # Exact Q16 weight sum also makes zero-padded pairs agree across batches.
        weights = np.rint(weights * 65536).astype(int)
        weights[np.arange(len(weights)), weights.argmax(axis=1)] += 65536 - weights.sum(axis=1)
        return joints, weights, keep, error
