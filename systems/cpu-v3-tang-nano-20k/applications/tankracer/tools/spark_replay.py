#!/usr/bin/env python3
"""Extract paired spark and camera samples from Rust-verified recorded race frames."""
import argparse
import json
from pathlib import Path
import struct


def trunc_q12(value):
    return (-1 if value < 0 else 1) * (abs(value) >> 12)


def endpoint(sine, radius, yaw, pitch):
    h = (yaw & 65532) >> 2
    v = (pitch & 65532) >> 2
    horizontal = trunc_q12(radius * sine[h + 4096])
    return (trunc_q12(-radius * sine[h]), trunc_q12(horizontal * sine[v]),
            trunc_q12(horizontal * sine[v + 4096]))


def position(lines, particles, sine):
    # Invert the line pool's final shift. All endpoints of a live batch
    # must share one base point within the intersected eight-unit intervals.
    lower = [-(1 << 31)] * 3
    upper = [(1 << 31) - 1] * 3
    for line, particle in zip(lines, particles):
        for i in range(2):
            delta = endpoint(sine, particle[i], particle[6 + i], particle[4 + i])
            for axis in range(3):
                low = 8 * line[i * 3 + axis] - delta[axis]
                lower[axis] = max(lower[axis], low)
                upper[axis] = min(upper[axis], low + 7)
    if any(a > b for a, b in zip(lower, upper)):
        raise ValueError('recorded endpoints do not share a spark origin')
    return lower, upper


def spark_sample(snapshot, sine, launches):
    state = snapshot['after_world']
    pool = state['impact_pool']
    batches = [pool[824 + i * 116:824 + (i + 1) * 116] for i in range(4)]
    active = [(i, b) for i, b in enumerate(batches) if b[3]]
    if not active:
        return None
    if len(active) != 1:
        raise ValueError('spark replay fixture expects a single active batch')
    slot, batch = active[0]
    kind, _, owner, _, age, birth = batch[:6]
    particles = [batch[6 + i * 11:6 + (i + 1) * 11] for i in range(10)]
    handles = [p[8] for p in particles]
    if any(not 0 <= handle < 100 for handle in handles) or len(set(handles)) != 10:
        raise ValueError('spark batch requires ten independent pool lines')
    lines = [pool[8 + 8 * handle:16 + 8 * handle] for handle in handles]
    key = owner, birth
    if key not in launches:
        if birth != snapshot['sequence']:
            raise ValueError('include the emitting frame before other ages of a batch')
        draws = [x['to'] for x in snapshot['trace']
                 if x['event'] == 'random' and x['shared'] and x['source'] == 'impact_particles.rs']
        if len(draws) != 20:
            raise ValueError('expected one recorded ten-particle emission')
        family = int(kind in (1, 2, 5, 6))
        spread = 9100 if kind in (5, 6) else 5460
        yaw = particles[0][6] - ((draws[1] >> 4) & 65535) % spread + spread // 2
        car = next(c for c in state['vehicles'] if c['entity'] == owner)
        launches[key] = dict(template=(draws[0] >> 4) & 3, spin=(draws[1] >> 20) & 15,
                             yaw=yaw, family=family, normal=car['core'][12:15])
    lower, upper = position(lines, particles, sine)
    return dict(launches[key], owner=owner, slot=slot, birth=birth, age=age,
                center=[(a + b) // 2 for a, b in zip(lower, upper)],
                center_lower=lower, center_upper=upper, lines=lines)


def camera(snapshot, label):
    position, forward, basis = snapshot['after']['camera']
    eye = [a / 128 for a in position]
    return dict(label=label, eye=eye,
                target=[a + b / 4096 for a, b in zip(eye, forward)],
                up=[a / 4096 for a in basis[3:6]])


def batches(snapshot):
    pool = snapshot['impact_pool']
    return [pool[824 + i * 116:824 + (i + 1) * 116] for i in range(4)]


def replay_sample(frames, sequence, pool):
    samples = [row['batch'] for row in frames if row['sequence'] == sequence]
    if len(samples) != 1:
        raise ValueError(f'spark replay needs exactly one frame for sequence {sequence}')
    sample = samples[0]
    active = [(slot, b) for slot, b in enumerate(batches(pool)) if b[3]]
    if sample is None:
        if active:
            raise ValueError('spark replay is missing an active impact batch')
        return None
    if len(active) != 1:
        raise ValueError('qualification expects one complete active impact batch')
    slot, batch = active[0]
    kind, _, owner, _, age, birth = batch[:6]
    if (slot, owner, age, birth) != tuple(sample[k] for k in ('slot', 'owner', 'age', 'birth')):
        raise ValueError('spark replay metadata differs from the loaded impact batch')
    if kind not in (1, 2, 5, 6) or sample['family'] != 1:
        raise ValueError('the recorded spark qualifier covers directional sprays')
    return sample


def spray_words(sample, sine):
    yaw = (sample['yaw'] & 65532) >> 2
    roll = sample['spin'] * 1024
    sy, cy = sine[yaw], sine[yaw + 4096]
    ss, cs = sine[roll], sine[roll + 4096]
    return [trunc_q12(cy * cs), trunc_q12(-cy * ss), -sy, ss, cs, 0,
            trunc_q12(sy * cs), trunc_q12(-sy * ss), cy]


def raw_words(values):
    return [part for value in values for part in (value & 65535, (value >> 16) & 65535)]


def pack_visual(sample, sine, field):
    words = [65535] * 64
    if sample is None:
        return words
    first = 16 + sample['template'] * 4 + min(sample['age'] // 16, 3)
    slot = sample['slot'] * 16
    orientation = [value & 65535 for value in spray_words(sample, sine)]
    words[slot:slot + 16] = [first, *orientation, *raw_words(sample[field])]
    return words


def qualification(replay, frame, sine):
    frames = json.loads(Path(replay).read_bytes())
    if frames['format'] != 'tankracer.spark-replay.v1':
        raise ValueError('unsupported spark replay format')
    before, after = frame['before'], frame['after_world']
    sequence = frame['sequence']
    previous = None
    if any(batch[3] for batch in batches(before)):
        previous = replay_sample(frames['frames'], sequence - 1, before)
    current = replay_sample(frames['frames'], sequence, after)
    expected_pool = after['impact_pool'].copy()
    stale = []
    if previous is not None:
        slot = previous['slot']
        batch = batches(before)[slot]
        following = batches(after)[slot]
        if not following[3] or batch[5] == following[5]:
            for i in range(10):
                particle = batch[6 + i * 11:17 + i * 11]
                head, tail, speed, second_speed, pitch, second_pitch, yaw, second_yaw, handle = particle[:9]
                # Alive template batches only retain stale ordinary line
                # positions. Shared aliases and every marker stay canonical.
                if not 2 <= handle < 100 or (speed, pitch, yaw) != (second_speed, second_pitch, second_yaw):
                    continue
                offset = 8 + handle * 8
                if expected_pool[offset + 6:offset + 8] != before['impact_pool'][offset + 6:offset + 8]:
                    raise ValueError(f'ordinary spark line {handle} was reused in this fixture')
                for axis in range(6):
                    if axis != 1 or expected_pool[offset + 1] != -536870912:
                        expected_pool[offset + axis] = before['impact_pool'][offset + axis]
                stale.append(handle)
    return dict(initial=pack_visual(previous, sine, 'center'),
                low=pack_visual(current, sine, 'center_lower'),
                high=pack_visual(current, sine, 'center_upper'),
                expected_pool=expected_pool, stale=stale)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--sine', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('frames', type=Path, nargs='+')
    args = parser.parse_args()
    raw = args.sine.read_bytes()
    sine = struct.unpack('<20480h', raw)
    launches = {}
    frames, cameras = [], []
    for path in args.frames:
        snapshot = json.loads(path.read_bytes())
        if snapshot['verified_updates'] <= 0 or snapshot['verified_fields'] <= 0:
            raise ValueError('spark replay requires a verified recording export')
        sequence = snapshot['sequence']
        label = f'recorded-spark-{sequence}'
        frames.append(dict(label=label, sequence=sequence, raw_dt=snapshot['raw_dt'],
                           batch=spark_sample(snapshot, sine, launches)))
        cameras.append(camera(snapshot, label))
    args.output.mkdir(parents=True, exist_ok=True)
    (args.output / 'spark-replay.json').write_text(
        json.dumps(dict(format='tankracer.spark-replay.v1', frames=frames), indent=2) + '\n')
    (args.output / 'spark-cameras.json').write_text(json.dumps(cameras, indent=2) + '\n')


if __name__ == '__main__':
    main()
