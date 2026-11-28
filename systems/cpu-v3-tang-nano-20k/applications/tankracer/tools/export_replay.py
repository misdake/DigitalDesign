"""Replay recorded Rust inputs and publish synchronized, bounded visual captures."""
import argparse
import bisect
import copy
import gzip
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import threading

ROOT = Path(__file__).resolve().parents[1]
REPOSITORY = ROOT.parents[3]
PACKS = dict(DATA='DATA', BRONZE='TANKS/BRONZE', INGAME='INGAME',
             COMMON='COMMON', ENGLAND='LEVELS/ENGLAND')


def encoded(value):
    return json.dumps(value, separators=(',', ':'), ensure_ascii=True, sort_keys=True).encode()


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read_json(path):
    data = path.read_bytes()
    return json.loads(gzip.decompress(data) if data[:2] == b'\x1f\x8b' else data)


def delta(old, new):
    """0 replaces a value, 1 updates object keys, 2 updates fixed array slots."""
    if type(old) is type(new) and old == new:
        return None
    replacement = [0, new]
    if isinstance(old, dict) and isinstance(new, dict):
        changes = {}
        for key, value in new.items():
            patch = delta(old[key], value) if key in old else [0, value]
            if patch is not None:
                changes[key] = patch
        patch = [1, changes, sorted(old.keys() - new.keys())]
    elif isinstance(old, list) and isinstance(new, list) and len(old) == len(new):
        changes = []
        for i, value in enumerate(new):
            patch = delta(old[i], value)
            if patch is not None:
                changes.append([i, patch])
        patch = [2, changes]
    else:
        return replacement
    return patch if len(encoded(patch)) < len(encoded(replacement)) else replacement


def apply(old, patch):
    """Apply one decoded patch in place, returning its possibly replaced root."""
    if patch is None:
        return old
    if patch[0] == 0:
        return copy.deepcopy(patch[1])
    if patch[0] == 1:
        for key in patch[2]:
            del old[key]
        for key, update in patch[1].items():
            old[key] = apply(old.get(key), update)
    elif patch[0] == 2:
        for index, update in patch[1]:
            old[index] = apply(old[index], update)
    else:
        raise ValueError('unknown replay patch opcode')
    return old


def recording(path, reference):
    payload = path.read_bytes()
    data = gzip.decompress(payload) if payload[:2] == b'\x1f\x8b' else payload
    rows = [json.loads(line) for line in data.splitlines()]
    header, operations = rows[0], rows[1:]
    if (header.get('format'), header.get('version'), header.get('engine'),
            header.get('map'), header.get('cup'), header.get('vehicle')) != (
            'tankracer-recording', 2, 'rust-wasm', 0, 0, 1):
        raise ValueError('expected an ENGLAND / BRONZE vehicle 1 Rust recording')
    if header.get('physics') not in ('original', 'orthogonal-v1') or header.get('scene_revision') != 5:
        raise ValueError('unsupported physics or world construction revision')
    fields, initial = header['fields'], header['initial']
    if len(fields) != len(initial) or len(set(fields)) != len(fields):
        raise ValueError('invalid diagnostic schema')
    identities = read_json(reference/'assets/resource-identities.json')
    asset_set = next((s['name'] for s in identities['sets']
                      if s['assets'] == header['assets']), None)
    if identities['format'] != 'tankracer.resource-identities.v1' or asset_set is None:
        raise ValueError('recorded assets are not an identified reference resource set')
    times, wall = [0], 0
    for sequence, row in enumerate(operations, 1):
        if row['sequence'] != sequence or row['time_ms'] < wall:
            raise ValueError('invalid input sequence or wall clock')
        wall = row['time_ms']
        # A clip represents uninterrupted driving, with an unambiguous simulation clock.
        if row['type'] != 'tick' or type(row['dt']) is not int or not 10 <= row['dt'] <= 1000:
            raise ValueError('visual export requires uninterrupted recorded ticks')
        if type(row['inputs']) is not int or not 0 <= row['inputs'] < 2048 or row.get('error'):
            raise ValueError('invalid input or failed recorded update')
        changes = row['changes']
        indices = changes[::2]
        if len(changes) % 2 or len(set(indices)) != len(indices) or any(
                type(i) is not int or not 0 <= i < len(fields) for i in indices):
            raise ValueError('invalid diagnostic changes')
        times.append(times[-1] + row['dt'])
    return header, operations, times, asset_set, sha(payload)


def select_frames(times, start_ms, seconds, fps):
    if not 1 <= seconds <= 60 or not 1 <= fps <= 60 or seconds*fps > 2730 or start_ms < 0:
        raise ValueError('clip must fit 60 seconds and the 2730-view asset window')
    end = start_ms + seconds*1000
    if end > times[-1]:
        raise ValueError('recording is shorter than the requested clip')
    # Integer arithmetic selects the last fully completed original update; never interpolate poses.
    selected = [bisect.bisect_right(times, start_ms + i*1000//fps)-1
                for i in range(seconds*fps)]
    if len(set(selected)) != len(selected):
        raise ValueError('requested sampling rate duplicates original updates')
    return selected, bisect.bisect_left(times, end)


def build(reference, work):
    project = work/'exporter'
    project.mkdir(parents=True, exist_ok=True)
    dependencies = {'tankracer-assets': 'assets', 'tankracer-game': 'game', 'tankracer-scene': 'scene'}
    manifest = ('[package]\nname="tankracer-replay-export"\nversion="0.1.0"\nedition="2024"\n'
                '[workspace]\n[[bin]]\nname="replay-export"\npath=' +
                json.dumps((ROOT/'tools/replay_export.rs').as_posix()) + '\n[dependencies]\n'
                'serde_json="=1.0.109"\n')
    for name, folder in dependencies.items():
        dependency = 'path=' + json.dumps((reference/'crates'/folder).as_posix())
        if name == 'tankracer-game':
            dependency += ',features=["test-probes"]'
        manifest += name + '={' + dependency + '}\n'
    (project/'Cargo.toml').write_text(manifest, encoding='utf-8')
    subprocess.run(['cargo', 'generate-lockfile', '--offline', '--manifest-path',
                    str(project/'Cargo.toml')], check=True, timeout=60)
    target = REPOSITORY/'target/tankracer-replay-reference-target'
    subprocess.run(['cargo', 'build', '--release', '--offline', '--locked', '--manifest-path',
                    str(project/'Cargo.toml'), '--target-dir', str(target)], check=True, timeout=300)
    return target/'release'/('replay-export.exe' if sys.platform == 'win32' else 'replay-export')


def export(args):
    reference = args.reference.resolve(strict=True)
    source = args.recording.resolve(strict=True)
    header, operations, times, asset_set, source_hash = recording(source, reference)
    selected, last = select_frames(times, args.start_ms, args.seconds, args.fps)
    work = REPOSITORY/'target/tankracer-replay-export'
    work.mkdir(parents=True, exist_ok=True)
    output = args.output.resolve()
    if output.exists():
        raise ValueError('output must be a new directory')
    output.mkdir(parents=True)
    executable = build(reference, work)
    selection = work/'selected.json'
    selection.write_bytes(encoded(selected))
    commands = work/'inputs.txt'
    commands.write_text(''.join(f"tick {r['dt']} {r['inputs']}\n" for r in operations[:last]), encoding='ascii')
    resource_hashes = {name: sha((reference/'assets/game'/folder/'FASTFILE.DAT').read_bytes())
                       for name, folder in PACKS.items()}
    source_hashes = {}
    for folder in ('assets', 'game', 'scene', 'render'):
        for path in sorted((reference/'crates'/folder).rglob('*.rs')):
            source_hashes[path.relative_to(reference).as_posix()] = sha(path.read_bytes())
        path = reference/'crates'/folder/'Cargo.toml'
        source_hashes[path.relative_to(reference).as_posix()] = sha(path.read_bytes())
    provenance = dict(recording_sha256=source_hash, recording_created=header['created'],
                      recorded_asset_set=asset_set, recorded_assets=header['assets'],
                      reference_archives=resource_hashes, reference_sources_sha256=sha(encoded(source_hashes)),
                      exporter_sha256={p.name: sha(p.read_bytes()) for p in
                                       (Path(__file__), ROOT/'tools/replay_export.rs', ROOT/'tools/replay_state.rs')},
                      physics=header['physics'], scene_revision=header['scene_revision'])
    timing = dict(start_ms=args.start_ms, duration_ms=args.seconds*1000,
                  frames_per_second=args.fps, frame_count=len(selected),
                  sampling='last completed recorded update at each uniform presentation time')
    camera = dict(format='tankracer.camera-replay.v1', provenance=provenance, **timing, samples=[])
    dynamic_header = dict(format='tankracer.dynamic-replay.v1', provenance=provenance, **timing,
                          coordinates=dict(basis='source Y-up, Z unreflected', position_units_per_world=1024,
                                           geometry_units_per_world=128, pool_units_per_world=128, matrix_fraction_bits=12),
                          patch_opcodes={'0': 'replace', '1': 'object changes and deleted keys', '2': 'array slot changes'},
                          fields=header['fields'])
    expected = header['initial'][:]
    previous, reconstructed, mesh_cache = None, None, {}
    digest, counts, raw_bytes = hashlib.sha256(), {}, 0
    frame, sequence = 0, -1
    dynamic_path = output/'dynamic-replay.jsonl.gz'
    with commands.open('rb') as stdin, (work/'stderr.txt').open('w') as stderr:
        process = subprocess.Popen([str(executable), str(reference/'assets/game'), str(header['scenery']),
                                    header['physics'], str(header['scene_revision']), str(selection)],
                                   stdin=stdin, stdout=subprocess.PIPE, stderr=stderr)
        watchdog = threading.Timer(300, process.kill)
        watchdog.start()
        try:
            with dynamic_path.open('wb') as packed, gzip.GzipFile(fileobj=packed, filename='', mode='wb',
                                                                 compresslevel=9, mtime=0) as stream:
                for line in process.stdout:
                    row = json.loads(line)
                    if 'fields' in row:
                        if sequence != -1 or row['fields'] != header['fields']:
                            raise ValueError('reference diagnostic schema mismatch')
                        dynamic_header['materials'] = row['materials']
                        stream.write(encoded(dynamic_header) + b'\n')
                        continue
                    sequence += 1
                    if row['sequence'] != sequence:
                        raise ValueError('reference operation count mismatch')
                    if sequence:
                        changes = operations[sequence-1]['changes']
                        for index, value in zip(changes[::2], changes[1::2]):
                            expected[index] = value
                    if row['diagnostics'] != expected:
                        mismatch = [(name, a, b) for name, a, b in zip(header['fields'], expected, row['diagnostics']) if a != b]
                        raise ValueError(f'Rust/recording mismatch at sequence {sequence}: {mismatch[:8]}')
                    state = row['state']
                    if state is None:
                        continue
                    if frame >= len(selected) or sequence != selected[frame]:
                        raise ValueError('unexpected visual capture sequence')
                    meshes = state.pop('mesh_updates')
                    patch = delta(previous, state)
                    reconstructed = apply(reconstructed, patch)
                    if reconstructed != state:
                        raise ValueError(f'visual delta round-trip failed at frame {frame}')
                    mesh_cache.update(meshes)
                    value = dict(frame=frame, sequence=sequence, simulation_ms=times[sequence],
                                 wall_ms=operations[sequence-1]['time_ms'] if sequence else 0,
                                 state=patch, meshes=meshes)
                    stream.write(encoded(value) + b'\n')
                    encoded_state = encoded(state)
                    digest.update(encoded_state + b'\n')
                    raw_bytes += len(encoded_state) + len(encoded(meshes))
                    for category, entries in state.items():
                        if category in ('vehicles', 'objects', 'actors', 'projectiles',
                                        'explosions', 'ufos', 'mines', 'quads', 'lines'):
                            counts[category] = max(counts.get(category, 0), len(entries))
                    for vehicle in state['vehicles'].values():
                        for part in vehicle['parts'].values():
                            if part['mesh'] not in mesh_cache:
                                raise ValueError('vehicle refers to an unpublished mesh')
                    camera['samples'].append(dict(sequence=sequence, simulation_ms=times[sequence], **state['camera']))
                    previous = state
                    frame += 1
                    if frame % 300 == 0:
                        print(f'captured {frame}/{len(selected)} visual frames', flush=True)
            if process.wait(timeout=10) or sequence != last or frame != len(selected):
                raise ValueError('reference export failed or ended early')
        finally:
            watchdog.cancel()
            process.stdout.close()
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)
    errors = (work/'stderr.txt').read_text()
    if errors:
        raise ValueError('reference emitted errors: ' + errors[:2000])
    camera_path = output/'cameras-replay.json.gz'
    camera_path.write_bytes(gzip.compress(encoded(camera), compresslevel=9, mtime=0))
    if read_json(camera_path) != camera:
        raise ValueError('camera compression round-trip failed')
    # Check the actual gzip stream with an independent read, including frame boundaries.
    decoded, roundtrip = None, hashlib.sha256()
    with gzip.open(dynamic_path, 'rt', encoding='utf-8') as stream:
        if json.loads(next(stream)) != dynamic_header:
            raise ValueError('dynamic header round-trip failed')
        for index, line in enumerate(stream):
            row = json.loads(line)
            if row['frame'] != index or row['sequence'] != selected[index]:
                raise ValueError('compressed replay frame order mismatch')
            decoded = apply(decoded, row['state'])
            if decoded['camera'] != {k: camera['samples'][index][k] for k in ('position', 'basis')}:
                raise ValueError('camera and dynamic state diverged')
            roundtrip.update(encoded(decoded) + b'\n')
    if roundtrip.digest() != digest.digest():
        raise ValueError('compressed dynamic state digest mismatch')
    report = dict(format='tankracer.replay-inventory.v1', provenance=provenance, **timing,
                  compared_updates=last, diagnostic_fields=len(expected), compared_values=(last+1)*len(expected),
                  visual_states_sha256=digest.hexdigest(), maximum_records=counts,
                  mesh_identities=len(mesh_cache), uncompressed_visual_bytes=raw_bytes,
                  files={p.name: dict(bytes=p.stat().st_size, sha256=sha(p.read_bytes()))
                         for p in (camera_path, dynamic_path)})
    (output/'replay.json').write_text(json.dumps(report, indent=2)+'\n', encoding='utf-8')
    print(json.dumps(report, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', type=Path, required=True)
    parser.add_argument('--recording', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--start-ms', type=int, default=0)
    parser.add_argument('--seconds', type=int, default=60)
    parser.add_argument('--fps', type=int, default=30)
    export(parser.parse_args())


if __name__ == '__main__':
    main()
