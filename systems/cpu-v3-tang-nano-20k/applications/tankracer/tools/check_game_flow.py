"""Run one continuous Tank Racer clip on the CPU and functional GPU simulator."""

import argparse
import csv
import gzip
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys

from capture_camera import camera_samples


def verify(out, start, count):
    summary = json.loads((out / 'run' / 'summary-instruction.json').read_text())
    assets = json.loads((out / 'app' / 'tankracer-driving-assets' / 'assets.json').read_text())
    if (assets['recorded_sequence'] != start or assets['recorded_updates'] != count
            or not any(r['symbol'] == 'DYN_MODELS_BYTES' for r in assets['resources'])):
        raise RuntimeError('combined image is missing the requested recording span or live model directory')
    if (summary['halt_signal'] != 0x600d or summary['cpu_fault'] is not None
            or summary['gpu_error'] or summary['gpu_busy'] or not summary['front_valid']
            or summary['accepted_gpu_submissions'] != count or summary['presented_swaps'] != count):
        raise RuntimeError(f'combined clip did not complete: {summary}')
    print(f'Combined race clip passed: {count} updates and presents, {assets["recorded_ms"]} ms')


def host_fixture(clip, out, cameras):
    boot = out / 'boot'
    boot.mkdir()
    for path in clip.glob('recorded-frame-*.bin'):
        shutil.copyfile(path, boot / path.name)
    race = json.loads((clip / 'recorded-frame.json').read_text())
    frames = [race, *race.pop('continuation', [])]
    snapshot = boot / 'recorded-frame.json'
    snapshot.write_text(json.dumps(race) + '\n', encoding='utf-8')
    camera = boot / 'camera.json'
    camera.write_text(json.dumps(cameras[:1]) + '\n', encoding='utf-8')
    return snapshot, camera, frames


def run_host_fixture(repo, out, app, frames, cameras, capture=False, sim_only=False, capture_planes=False):
    sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'tools'))
    from static_assets import view_words
    from recorded_frame_pack import frame_inputs, player_frame_input, words as pose_words

    asset_dir = app / 'tankracer-driving-assets'
    render = json.loads((asset_dir / 'render/assets.json').read_text())
    replay = json.loads((asset_dir / 'assets.json').read_text())
    has_yaw = replay.get('host_opponent_yaw_words') == 8 and all(
        'turret_yaw' in car for frame in frames for car in frame['before']['vehicles'])
    words = []
    for frame, camera in zip(frames, cameras, strict=True):
        if replay.get('native_opponents'):
            control, world_camera = player_frame_input(frame)
            decisions = []
        else:
            control, decisions, world_camera = frame_inputs(frame, host_decisions=True)
        view = view_words(camera, render['origin'], render['render_scale'])
        words.extend([2 if has_yaw else 1, *control, *decisions])
        if has_yaw:
            words.extend(car['turret_yaw'] & 65535 for car in frame['before']['vehicles'])
        words.extend([*world_camera, *view, *pose_words(camera['integer_pose'])])
    input_file = out / 'input.bin'
    input_file.write_bytes(struct.pack(f'<{len(words)}H', *words))
    subprocess.run(['cargo', 'run', '--release', '-p', 'cpu-v3-tang-nano-20k', '--bin',
                    'tankracer-game-flow', '--', str(app), str(input_file),
                    *([str(out / 'frames')] if capture else []),
                    *(['--sim-only'] if sim_only else []),
                    *(['--capture-planes'] if capture_planes else [])],
                   cwd=repo, check=True, timeout=480)


def compare_reference(out, recording):
    with (out / 'trajectory.csv').open(newline='', encoding='utf-8') as trace:
        reader = csv.DictReader(trace)
        measured = {int(row['sequence']): row for row in reader}
        measured_fields = reader.fieldnames or []
    if not measured:
        raise ValueError('capture has no trajectory')
    distances = []
    body_distances = []
    body_matrix_matches = 0
    rng_matches = 0
    open_trace = gzip.open if recording.suffix == '.gz' else open
    with open_trace(recording, 'rt', encoding='utf-8') as source:
        header = json.loads(next(source))
        position = [header['fields'].index(f'base_position[{axis}]') for axis in range(3)]
        rng = header['fields'].index('rng')
        body_position = [f'body_position[{axis}]' for axis in range(3)]
        body_matrix = [f'body_matrix[{component}]' for component in range(9)]
        body_keys = body_position + body_matrix
        body = {}
        if all(key in header['fields'] and key in measured_fields for key in body_keys):
            body = {key: header['fields'].index(key) for key in body_keys}
        reference = {index: header['initial'][index] for index in (*position, rng, *body.values())}
        end = max(measured)
        for line in source:
            row = json.loads(line)
            sequence = row['sequence']
            if sequence > end:
                break
            changes = iter(row['changes'])
            for index, value in zip(changes, changes):
                if index in reference:
                    reference[index] = value
            if sequence in measured:
                sample = measured[sequence]
                distance = math.dist([int(sample[axis]) for axis in 'xyz'],
                                     [reference[index] for index in position])
                distances.append((sequence, distance))
                if body:
                    body_distances.append(math.dist([int(sample[key]) for key in body_position],
                                                    [reference[body[key]] for key in body_position]))
                    body_matrix_matches += all(int(sample[key]) == reference[body[key]] for key in body_matrix)
                rng_matches += int(sample['rng']) == (reference[rng] & 0xffffffff)
    if len(distances) != len(measured):
        raise ValueError('capture extends beyond the reference recording')
    maximum_frame, maximum = max(distances, key=lambda row: row[1])
    result = dict(frames=len(distances), first_sequence=distances[0][0],
                  last_sequence=distances[-1][0], rng_matches=rng_matches,
                  position_rms_raw=math.sqrt(sum(d*d for _, d in distances)/len(distances)),
                  position_max_raw=maximum, position_max_sequence=maximum_frame,
                  position_last_raw=distances[-1][1])
    if body_distances:
        result.update(body_position_max_raw=max(body_distances), body_matrix_matches=body_matrix_matches)
    (out / 'reference-comparison.json').write_text(json.dumps(result, indent=2) + '\n', encoding='utf-8')
    print(f'Rust recording: max position difference {maximum:.2f} raw units, '
          f'RNG matched {rng_matches}/{len(distances)} frames')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', type=Path, required=True, help='Rust reference Cargo.toml')
    parser.add_argument('--recording', type=Path, required=True, help='Verified ENGLAND TRR2 file')
    parser.add_argument('--output', type=Path, required=True, help='Fresh directory inside this checkout')
    parser.add_argument('--host-replay', action='store_true', help='Feed inputs from the host and compare sim with native emu')
    parser.add_argument('--capture', action='store_true', help='Capture every frame of a host replay as PPM')
    parser.add_argument('--sim-only', action='store_true', help='Skip native CPU samples for a short capture')
    parser.add_argument('--capture-planes', action='store_true', help='Also save row-major RGB565 and D16')
    parser.add_argument('--start', type=int)
    parser.add_argument('--count', type=int)
    args = parser.parse_args()
    if args.capture and not args.host_replay:
        parser.error('--capture requires --host-replay')
    if args.sim_only and not args.capture:
        parser.error('--sim-only requires --capture')
    if args.capture_planes and not args.capture:
        parser.error('--capture-planes requires --capture')
    if args.start is None:
        args.start = 7751 if args.capture else (897 if args.host_replay else 385)
    if args.count is None:
        args.count = 625 if args.capture else (29 if args.host_replay else 27)
    max_count = 1024 if args.host_replay else 96
    if args.start < 1 or not 1 <= args.count <= max_count:
        parser.error(f'start must be positive and count must be in 1..{max_count}')
    reference = args.reference.resolve(strict=True)
    recording = args.recording.resolve(strict=True)
    out = args.output.resolve()
    repo = Path(__file__).resolve().parents[5]
    if not out.is_relative_to(repo) or out.exists():
        parser.error('output must be a fresh directory inside this checkout')
    out.mkdir(parents=True)
    clip = out / 'clip'
    app = out / 'app'
    run = out / 'run'
    env = dict(os.environ, TANKRACER_REFERENCE=str(reference), TANKRACER_RECORDING=str(recording),
               PYTHONUTF8='1')
    subprocess.run([sys.executable, '-B', str(Path(__file__).with_name('driving_assets.py')),
                    '--output', str(clip), '--recorded-frame', str(args.start),
                    '--recorded-count', str(args.count)], env=env, cwd=repo, check=True, timeout=480)
    cameras = list(camera_samples(recording, args.start, 1, args.count,
                                  integer_pose=args.host_replay))
    if len(cameras) != args.count:
        raise ValueError('recording ended before the camera clip')
    snapshot = clip / 'recorded-frame.json'
    camera_path = clip / 'cameras.json'
    camera_path.write_text(json.dumps(cameras) + '\n', encoding='utf-8')
    if args.host_replay:
        snapshot, camera_path, frames = host_fixture(clip, out, cameras)
    subprocess.run(['cargo', 'run', '--release', '-p', 'cpu-v3-tools', '--bin', 'cpu-v3-app', '--',
                    'build', 'bench-tankracer-combined', '--scope', 'world', '--case', '4', '--steps', '1',
                    '--reference', str(reference), '--race-frame', str(snapshot),
                    '--camera', str(camera_path), '--out', str(app),
                    *(['--host-replay', '1'] if args.host_replay else [])],
                   cwd=repo, check=True, timeout=720)
    memory = json.loads((app / 'application.build.json').read_text())['target']
    if not memory['static_words'] <= memory['heap_begin'] < (
            memory['heap_begin'] + memory['heap_words']) <= memory['stack_top'] <= 0x8000:
        raise RuntimeError(f'combined static data, heap and stack layout is invalid: {memory}')
    if args.host_replay:
        run_host_fixture(repo, out, app, frames, cameras, args.capture, args.sim_only, args.capture_planes)
        if args.capture:
            compare_reference(out, recording)
        return
    subprocess.run(['cargo', 'run', '--release', '-p', 'cpu-v3-tang-nano-20k', '--bin',
                    'cpu-v3-display-sim', '--', '--cpu-mode', 'instruction', '--package',
                    str(app / 'cpu-v3-boot.bin'), '--artifact', str(app), '--out-dir', str(run),
                    '--frames', '2000', '--max-cpu-steps', '100000000', '--ppm'],
                   cwd=repo, check=True, timeout=480)
    verify(out, args.start, args.count)


if __name__ == '__main__':
    main()
