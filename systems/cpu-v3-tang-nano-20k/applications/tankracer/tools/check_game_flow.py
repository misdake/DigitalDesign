"""Run one continuous Tank Racer clip on the CPU and functional GPU simulator."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys

from capture_camera import camera_samples


def verify(out, start, count):
    summary = json.loads((out / 'run' / 'summary-instruction.json').read_text())
    assets = json.loads((out / 'app' / 'tankracer-driving-assets' / 'assets.json').read_text())
    if (assets['recorded_sequence'] != start or assets['recorded_updates'] != count
            or not any(r['symbol'] == 'MAP_LIVE_BODY_BYTES' for r in assets['resources'])):
        raise RuntimeError('combined image is missing the requested recording span or live player body')
    if (summary['halt_signal'] != 0x600d or summary['cpu_fault'] is not None
            or summary['gpu_error'] or summary['gpu_busy'] or not summary['front_valid']
            or summary['accepted_gpu_submissions'] != count or summary['presented_swaps'] != count):
        raise RuntimeError(f'combined clip did not complete: {summary}')
    print(f'Combined race clip passed: {count} updates and presents, {assets["recorded_ms"]} ms')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', type=Path, required=True, help='Rust reference Cargo.toml')
    parser.add_argument('--recording', type=Path, required=True, help='Verified ENGLAND TRR2 file')
    parser.add_argument('--output', type=Path, required=True, help='Fresh directory inside this checkout')
    parser.add_argument('--start', type=int, default=385)
    parser.add_argument('--count', type=int, default=27)
    args = parser.parse_args()
    if args.start < 1 or not 1 <= args.count <= 96:
        parser.error('start must be positive and count must be in 1..96')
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
    cameras = list(camera_samples(recording, args.start, 1, args.count))
    if len(cameras) != args.count:
        raise ValueError('recording ended before the camera clip')
    camera_path = clip / 'cameras.json'
    camera_path.write_text(json.dumps(cameras) + '\n', encoding='utf-8')
    subprocess.run(['cargo', 'run', '--release', '-p', 'cpu-v3-tools', '--bin', 'cpu-v3-app', '--',
                    'build', 'bench-tankracer-combined', '--scope', 'world', '--case', '4', '--steps', '1',
                    '--reference', str(reference), '--race-frame', str(clip / 'recorded-frame.json'),
                    '--camera', str(camera_path), '--out', str(app)],
                   cwd=repo, check=True, timeout=720)
    memory = json.loads((app / 'application.build.json').read_text())['target']
    if not memory['static_words'] <= memory['heap_begin'] < (
            memory['heap_begin'] + memory['heap_words']) <= memory['stack_top'] <= 0x8000:
        raise RuntimeError(f'combined static data, heap and stack layout is invalid: {memory}')
    subprocess.run(['cargo', 'run', '--release', '-p', 'cpu-v3-tang-nano-20k', '--bin',
                    'cpu-v3-display-sim', '--', '--cpu-mode', 'instruction', '--package',
                    str(app / 'cpu-v3-boot.bin'), '--artifact', str(app), '--out-dir', str(run),
                    '--frames', '2000', '--max-cpu-steps', '100000000', '--ppm'],
                   cwd=repo, check=True, timeout=480)
    verify(out, args.start, args.count)


if __name__ == '__main__':
    main()
