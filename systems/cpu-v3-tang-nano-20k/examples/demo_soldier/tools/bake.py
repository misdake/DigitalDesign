"""Bake a single directional rig into diffuse UVs, once, before playback."""

from PIL import Image
import numpy as np
from scipy.ndimage import distance_transform_edt


def unit(a):
    return a / np.maximum(np.linalg.norm(a, axis=-1, keepdims=True), 1e-8)


def material(actor):
    # Use the original high-resolution triangles. In the reference gait,
    # an arm actually hangs down instead of sticking out in a T.
    n = actor.texture.width
    data = np.asarray(actor.texture, dtype=float)
    maps = np.asarray(actor.normal_map, dtype=float) / 127.5 - 1
    tex = actor.uv.astype(float) * n - 0.5
    tri = np.concatenate(actor.faces)
    uv = tex[tri]
    u, v = (uv[:, 1] - uv[:, 0]).T
    s, t = (uv[:, 2] - uv[:, 0]).T
    area = u * t - v * s
    a = actor.p[tri[:, 1]] - actor.p[tri[:, 0]]
    b = actor.p[tri[:, 2]] - actor.p[tri[:, 0]]
    T = unit((a * t[:, None] - b * v[:, None]) * np.sign(area[:, None]))
    B = unit((b * u[:, None] - a * s[:, None]) * np.sign(area[:, None]))
    # Rasterize texel ownership. Interpolate and shade the valid texels in bulk.
    owner = np.full((n, n), -1, dtype=np.int32)
    weights = np.zeros((n, n, 3), np.float32)
    lo = np.maximum(0, np.ceil(uv.min(axis=1)).astype(int))
    hi = np.minimum(n - 1, np.floor(uv.max(axis=1)).astype(int))
    for i in np.where(abs(area) > 1e-5)[0]:
        l, h = lo[i], hi[i]
        if np.any(h < l):
            continue
        x = np.arange(l[0], h[0] + 1)[None, :] - uv[i, 0, 0]
        y = np.arange(l[1], h[1] + 1)[:, None] - uv[i, 0, 1]
        r = (x * t[i] - y * s[i]) / area[i]
        q = (y * u[i] - x * v[i]) / area[i]
        yy, xx = np.where((q >= 0) & (r >= 0) & (q + r <= 1))
        k = yy + l[1], xx + l[0]
        owner[k] = i
        weights[k] = np.stack((1 - r - q, r, q), axis=2)[yy, xx]
    basis = actor.matrices[actor.clips["Walk"][5], :, :3, :3] * 100
    matrices = np.einsum("njik,nj->nik", basis[actor.j], actor.w)
    light = unit(np.array([-0.52, 0.78, -0.45]))
    half = unit(light + np.array([-0.73, 0, -0.68]))
    ground = np.zeros_like(data)
    ys, xs = np.where(owner >= 0)
    for Y, X in zip(np.array_split(ys, 20), np.array_split(xs, 20)):
        batch = owner[Y, X]
        bary = weights[Y, X]
        N = unit(np.einsum("nij,ni->nj", actor.norm[tri[batch]], bary))
        tangent = unit(T[batch] - N * (T[batch] * N).sum(1, keepdims=True))
        bitangent = np.cross(N, tangent)
        bitangent *= np.sign((bitangent * B[batch]).sum(1, keepdims=True))
        nx, ny, nz = maps[Y, X].T
        N = unit(N * nz[:, None] + 0.9 * (tangent * nx[:, None] - bitangent * ny[:, None]))
        transform = np.einsum("njab,nj->nab", matrices[tri[batch]], bary)
        N = unit(np.einsum("nij,nj->ni", transform, N))
        diffuse = np.maximum(N @ light, 0)
        spec = np.maximum(0, N @ half) ** 18
        edge = np.maximum(0, N @ unit(np.array([0.87, 0.45, 0.56]))) ** 4
        ground[Y, X] = (
            data[Y, X] * (0.59 + 0.63 * diffuse[:, None])
            + spec[:, None] * [36, 33, 26]
            + edge[:, None] * [22, 36, 45]
        )
    nearest = distance_transform_edt(owner < 0, return_distances=False, return_indices=True)
    padded = ground[tuple(nearest)]
    return Image.fromarray(np.clip(padded, 0, 255).astype("uint8")).resize(
        (512, 512), Image.Resampling.LANCZOS
    )
