"""Index the original native track variants without rebuilding their geometry."""

import argparse
import copy
import gzip
import hashlib
import json
from pathlib import Path
import zipfile


def track_uvs(geometry, travel):
    """The rendering exporter's authored pointer groups from 434C60."""
    geometry = copy.deepcopy(geometry)
    counts = [0] * 4
    phase = travel >> 17
    for face in geometry['faces']:
        nx, ny, _ = face['normal']
        flat = -1001 < nx < 1001
        if flat and (abs(nx) >= 64 or ny <= -3500):
            continue
        values = [uv[1] for uv in face['uv']]
        low, high = min(values), max(values)
        for uv in face['uv']:
            lower = uv[1] == low
            group = int(flat) * 2 + int(lower)
            if counts[group] >= (24 if flat else 6):
                continue
            counts[group] += 1
            base = ((low if lower else high) // 10) * 10 if flat else (0 if group == 0 else 31)
            uv[1] = (base + (phase % 5) * 2 if flat else base + (phase & 7) * 32) % 256
    return geometry


def digest(geometry):
    encoded = json.dumps(geometry, separators=(',', ':'), ensure_ascii=True, sort_keys=True).encode()
    return hashlib.sha256(encoded).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('capture', type=Path, help='Original dynamic-replay.jsonl.gz')
    parser.add_argument('scene', type=Path, help='Original dynamic-scene.zip with scene.json')
    parser.add_argument('roles', type=Path, help='Current live-models.json')
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    roles = json.loads(args.roles.read_bytes())
    if hashlib.sha256(args.scene.read_bytes()).hexdigest() != roles['source_sha256']:
        raise ValueError('track variants must come from the same exported scene as the live models')
    with zipfile.ZipFile(args.scene) as package:
        models = json.loads(package.read('scene.json'))['models']
    by_source = {model['source_sha256']: i for i, model in reversed(list(enumerate(models)))
                 if model['category'] == 'vehicle'}
    with gzip.open(args.capture, 'rt', encoding='utf-8') as capture:
        header = json.loads(next(capture))
        if header['format'] != 'tankracer.dynamic-replay.v1':
            raise ValueError('unsupported dynamic capture')
        meshes = json.loads(next(capture))['meshes']
    by_track = {}
    for key, entry in meshes.items():
        if not key.startswith('vehicle:') or key.split(':')[-1] not in ('3', '4'):
            continue
        geometry = entry['geometry']
        variants = [by_source[digest(track_uvs(geometry, phase << 17))] for phase in range(40)]
        if len(set(variants)) != 40:
            raise ValueError('track must have all forty phases')
        by_track[variants[0]] = variants
    roles['track_models'] = [[by_track[parts[3]], by_track[parts[4]]] for parts in roles['vehicle_parts']]
    args.output.write_text(json.dumps(roles, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
