"""Export camera samples in the recording's world coordinates."""

import argparse
import gzip
import json
from pathlib import Path

from camera_path import recording_view


def camera_samples(path, start, step, count, *, integer_pose=False):
    open_trace = gzip.open if path.suffix == '.gz' else open
    with open_trace(path, 'rt', encoding='utf-8') as stream:
        header = json.loads(next(stream))
        if header['format'] != 'tankracer-recording' or header['version'] != 2:
            raise ValueError('expected a TRR2 recording')
        fields = header['fields']
        position = [fields.index(f'camera_position[{i}]') for i in range(3)]
        matrix = [fields.index(f'camera_matrix[{i}]') for i in range(9)]
        watched = set(position + matrix)
        state = {i: header['initial'][i] for i in watched}
        stop = start + (count - 1) * step
        for line in stream:
            row = json.loads(line)
            sequence = row['sequence']
            if sequence > stop:
                break
            changes = iter(row['changes'])
            for index, value in zip(changes, changes):
                if index in watched:
                    state[index] = value
            if sequence >= start and (sequence - start) % step == 0:
                eye = [state[i] for i in position]
                basis = [state[i] for i in matrix]
                view = recording_view(eye, basis, f'recorded-{sequence}')
                if integer_pose:
                    view['integer_pose'] = [v >> 3 for v in eye] + basis
                yield view


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('recording', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--start', type=int, required=True)
    parser.add_argument('--step', type=int, default=2)
    parser.add_argument('--count', type=int, default=64)
    args = parser.parse_args()
    if args.start < 1 or args.step < 1 or args.count < 1:
        parser.error('start, step, and count must be positive')
    samples = list(camera_samples(args.recording, args.start, args.step, args.count))
    if len(samples) != args.count:
        parser.error(f'recording yielded {len(samples)} of {args.count} requested samples')
    args.output.write_text(json.dumps(samples, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
