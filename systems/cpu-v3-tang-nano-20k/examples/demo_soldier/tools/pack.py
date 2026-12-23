"""Bake a fixed mesh layout; only the palette changes between submissions."""

import json
import subprocess
from pathlib import Path
import numpy as np


def clusters(actor, target, keep):
    attr = [actor.uv, actor.norm]
    for clip, frame in [("Walk", 8), ("Run", 4)]:
        pose = actor.matrices[actor.clips[clip][frame]]
        animated = np.einsum("njrc,nc,nj->nr", pose[actor.j, :3, :], actor.xyz, actor.w)
        attr.append(animated / 1.8322)
    payload = dict(
        positions=(actor.p * 0.01).ravel().tolist(),
        attr=np.hstack(attr).ravel().tolist(),
        target=target,
        count=sum(x.size for x in actor.faces),
        keep=keep.tolist(),
        faces=[x.ravel().tolist() for x in actor.faces],
    )
    proc = subprocess.run(
        ["node", str(Path(__file__).with_name("optimize.mjs"))],
        input=json.dumps(payload),
        text=True,
        stdout=subprocess.PIPE,
        check=True,
    )
    return json.loads(proc.stdout)


def palette_groups(blocks, joints, weights):
    # Opaque surfaces permit reordering. Pack by bone-set overlap first.
    groups = []
    for block in blocks:
        ids = block["ids"]
        block["bones"] = set(joints[ids][weights[ids] != 0].tolist())
        assert len(block["bones"]) <= 21
    for b in sorted(blocks, key=lambda b: -len(b["bones"])):
        choices = [g for g in groups if len(g[0] | b["bones"]) <= 21]
        if not choices:
            groups.append((set(), []))
            choices = [groups[-1]]
        g = min(choices, key=lambda g: (len(b["bones"] - g[0]), -len(g[0])))
        g[0].update(b["bones"])
        g[1].append(b)
    return groups
