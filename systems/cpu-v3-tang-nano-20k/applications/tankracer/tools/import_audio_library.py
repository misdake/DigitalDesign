"""Archive every CUP sample and prepare an offline candidate library, not a game bank."""
import argparse
import json
import re
import shutil
import subprocess
import sys
import wave
from fractions import Fraction
from pathlib import Path

import numpy as np
import scipy
from scipy.signal import resample_poly

import import_race_audio as shared

ROOT = shared.ROOT / 'library'
RATE = 48000
PAGE = 4096
VERSION = 1
ENGINES = ('enloopb2', 'enloops2', 'enloopg3')
PITCHES = {'idle': 0.70, 'cruise': 1.00, 'rev': 1.35}
LOOPS = {'engine1': 4, 'nuskid1': 6, 'nuwater1': 4, 'shield1': 4, 'turrloop': 4}
NEXT = {'crash4', 'robcrash', 'tankgrnd', 'revback', 'nuwater1', 'shield1'}
IMPACTS = {'tankgrnd', 'crash9', 'collide', 'crash4', 'robcrash', 'clunk7'}
WEAPONS = {'clang3', 'fire1', 'shell4-1', 'homing', 'selfx2', 'expldshl'}
KNOWN_FEEDBACK = {'nuskid1', 'nuwater1', 'shield1', 'revback', 'pickup10',
                  'strtbeep', 'gobeep', 'turrloop', 'splash1'}


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n', encoding='utf-8')


def source_index(path):
    index = json.loads(path.read_text(encoding='utf-8'))
    for name, entry in index['sounds'].items():
        if not re.fullmatch(r'[a-z0-9_-]+', name) or entry['file'] != f'samples/{name}.wav':
            raise ValueError(f'invalid sample path: {name}')
    return index


def capture(upstream, library):
    index_path = upstream / 'audio.json'
    index = source_index(index_path)
    names = set(index['sounds'])
    if names != {p.stem for p in (upstream / 'samples').glob('*.wav')}:
        raise ValueError('CUP sample directory and source index differ')
    originals = library / 'originals'
    originals.mkdir(parents=True, exist_ok=True)
    records = {}
    # Check every input and existing original before copying anything.
    for name in sorted(names):
        path = upstream / index['sounds'][name]['file']
        meta = shared.metadata(path)
        if meta['frames'] <= 0 or meta['sample_rate'] <= 0:
            raise ValueError(f'{name}: empty or invalid original')
        if (meta['frames'], meta['sample_rate']) != (
                index['sounds'][name]['frames'], index['sounds'][name]['sample_rate']):
            raise ValueError(f'{name}: source index does not describe WAV')
        target = originals / path.name
        if target.exists() and shared.digest(target) != shared.digest(path):
            raise ValueError(f'{name}: archived original differs; refusing overwrite')
        records[name] = dict(file=path.name, sha256=shared.digest(path),
                             upstream=f'assets/resources/audio/{index["sounds"][name]["file"]}',
                             **meta)
    target_index = originals / 'source-audio.json'
    if target_index.exists() and shared.digest(target_index) != shared.digest(index_path):
        raise ValueError('archived source index differs; review source changes first')
    for name in sorted(names):
        target = originals / (name + '.wav')
        if not target.exists():
            shutil.copyfile(upstream / index['sounds'][name]['file'], target)
    if not target_index.exists():
        shutil.copyfile(index_path, target_index)
    revision = subprocess.run(['git', '-C', str(upstream), 'rev-parse', 'HEAD'],
                              capture_output=True, text=True, check=False)
    write_json(originals / 'manifest.json', dict(
        format='tankracer.audio.originals.v1', project='TankRacerCUP',
        revision=revision.stdout.strip() if revision.returncode == 0 else None,
        index=dict(file=target_index.name, sha256=shared.digest(target_index),
                   upstream='assets/resources/audio/audio.json'), samples=records))


def verify_originals(library):
    originals = library / 'originals'
    manifest = json.loads((originals / 'manifest.json').read_text(encoding='utf-8'))
    index_file = originals / manifest['index']['file']
    if shared.digest(index_file) != manifest['index']['sha256']:
        raise ValueError('archived source index changed')
    index = source_index(index_file)
    if set(manifest['samples']) != set(index['sounds']):
        raise ValueError('original manifest and source index differ')
    if {p.stem for p in originals.glob('*.wav')} != set(manifest['samples']):
        raise ValueError('unlisted or missing original WAV')
    for name, entry in manifest['samples'].items():
        path = originals / entry['file']
        if shared.digest(path) != entry['sha256']:
            raise ValueError(f'{name}: original hash changed')
        if shared.metadata(path) != {k: entry[k] for k in
                                     ('frames', 'sample_rate', 'channels', 'bits')}:
            raise ValueError(f'{name}: original format changed')
    return manifest, index


def role(name, menus):
    if name in ENGINES:
        return 'vehicle engine'
    if name in WEAPONS:
        return 'weapon or explosion'
    if name in IMPACTS:
        return 'contact or impact'
    if name in KNOWN_FEEDBACK:
        return 'vehicle or race feedback'
    if re.fullmatch(r'horn[1-5]', name):
        return 'vehicle horn'
    if name in menus:
        return 'menu interface'
    return 'map or object audio; select with its actual scene'


def encode(samples, target=0.18):
    rms = float(np.sqrt(np.mean(samples * samples)))
    peak = float(np.max(np.abs(samples)))
    scale = min(target / max(rms, 1e-12), 0.9 / max(peak, 1e-12))
    return np.rint(samples * scale * 32767).astype('<i2')


def write_pcm(library, relative, pcm, original, loop=False, pitch=1.0):
    path = library / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), 'wb') as output:
        output.setparams((1, 2, RATE, 0, 'NONE', ''))
        output.writeframes(pcm.tobytes())
    return dict(file=relative, source=original, frames=len(pcm),
                playback_pages=(len(pcm) + PAGE - 1) // PAGE,
                sha256=shared.digest(path), loop=loop, pitch=pitch,
                rms=float(np.sqrt(np.mean(pcm.astype(float) ** 2))),
                peak=int(np.max(np.abs(pcm.astype(np.int32)))),
                seam_step=int(pcm[0]) - int(pcm[-1]))


def convert(library):
    manifest, index = verify_originals(library)
    outputs = {}
    samples = {}
    # This snapshot describes selection, but does not change the selected bank.
    bank_report = json.loads((shared.ROOT / 'import.json').read_text(encoding='utf-8'))
    selected = {}
    for name, entry in bank_report['clips'].items():
        for layer in entry['render_layers']:
            selected.setdefault(Path(layer['source']).stem, []).append(name)
    for name, original in manifest['samples'].items():
        data = shared.read_original(library / 'originals' / original['file'])
        full = data - np.mean(data)
        # Preserve complete source duration; only 1 ms at each edge is tapered.
        fade = min(48, len(full) // 2)
        if fade:
            ramp = (1 - np.cos(np.linspace(0, np.pi, fade))) / 2
            full[:fade] *= ramp
            full[-fade:] *= ramp[::-1]
        relative = f'pcm/{name}.wav'
        outputs[relative] = write_pcm(library, relative, encode(full), name)
        variants = []
        if name in LOOPS:
            relative = f'loops/{name}.wav'
            pcm = encode(shared.seamless(data, LOOPS[name] * PAGE),
                         0.10 if name == 'turrloop' else 0.12)
            outputs[relative] = write_pcm(library, relative, pcm, name, loop=True)
            variants.append(relative)
        if name in ENGINES:
            prepared = {}
            for speed, pitch in PITCHES.items():
                factor = Fraction(str(pitch))
                pitched = resample_poly(data, factor.denominator, factor.numerator)
                prepared[speed] = shared.seamless(pitched, PAGE)
            level = min(0.18, *(0.9 * np.sqrt(np.mean(v*v)) /
                                np.max(np.abs(v)) for v in prepared.values()))
            for speed, values in prepared.items():
                relative = f'loops/{name}-{speed}.wav'
                outputs[relative] = write_pcm(library, relative, encode(values, level),
                                               name, loop=True, pitch=PITCHES[speed])
                variants.append(relative)
        priority = 0 if name in selected else 1 if name in NEXT else 2 if (
            name in index['menu_sounds'] or name in ENGINES or name.startswith('horn')
            or name in {'splash1', 'clunk7'}) else 3
        samples[name] = dict(original=original['file'], source_sha256=original['sha256'],
                             role=role(name, index['menu_sounds']), priority=priority,
                             scopes=sorted(k for k,v in index['scopes'].items() if name in v),
                             full_output=f'pcm/{name}.wav', loop_outputs=variants,
                             selected_bank_outputs=selected.get(name, []))
    report = dict(format='tankracer.audio.candidates.v1', offline_only=True,
                  converter_version=VERSION, converter_sha256=shared.digest(__file__),
                  shared_converter_sha256=shared.digest(shared.__file__),
                  python=sys.version.split()[0], numpy=np.__version__, scipy=scipy.__version__,
                  sample_rate=RATE, page_samples=PAGE,
                  original_manifest_sha256=shared.digest(library/'originals/manifest.json'),
                  selected_bank_snapshot=dict(file='../import.json', sha256=shared.digest(shared.ROOT/'import.json'),
                                              logical_pages=bank_report['logical_pages'] + bank_report['extension_pages'],
                                              physical_pages=bank_report['total_physical_pages']),
                  samples=samples, outputs=outputs)
    write_json(library/'catalog.json', report)
    write_inventory(library, report)
    return report


def write_inventory(library, report):
    rows = ['# Candidate audio inventory', '',
            'Generated by `import_audio_library.py`; these files are not automatically packed.', '',
            'Priority 0: source used by the current race bank, including premixed layers.',
            'Priority 1: next vehicle-state feedback candidates; requires a matching trigger and voice policy.',
            'Priority 2: select when the matching vehicle, menu or material feature is present.',
            'Priority 3: scene/object-specific; import into a bank only with the corresponding gameplay.', '',
            '| Source | Role | Priority | Full-length pages | Loop variants | Current bank outputs |',
            '| --- | --- | ---: | ---: | --- | --- |']
    for name, item in sorted(report['samples'].items(), key=lambda v:(v[1]['priority'],v[0])):
        full = report['outputs'][item['full_output']]
        loops = ', '.join(f'[{Path(p).stem}]({p}) ({report["outputs"][p]["playback_pages"]} pages)'
                          for p in item['loop_outputs']) or 'Prepare if selected for looping'
        bank = ', '.join(item['selected_bank_outputs']) or 'Not selected'
        rows.append(f'| [{name}](pcm/{name}.wav) | {item["role"]} | {item["priority"]} | '
                    f'{full["playback_pages"]} | {loops} | {bank} |')
    (library/'INVENTORY.md').write_text('\n'.join(rows)+'\n', encoding='utf-8')


def verify(library):
    manifest, _ = verify_originals(library)
    report = json.loads((library/'catalog.json').read_text(encoding='utf-8'))
    if set(report['samples']) != set(manifest['samples']):
        raise ValueError('catalog does not cover every original')
    if shared.digest(library/'originals/manifest.json') != report['original_manifest_sha256']:
        raise ValueError('original manifest changed')
    actual = {p.relative_to(library).as_posix() for folder in ['pcm','loops']
              for p in (library/folder).glob('*.wav')}
    if actual != set(report['outputs']):
        raise ValueError('unlisted or missing converted WAV')
    for relative, entry in report['outputs'].items():
        path = library / relative
        if shared.digest(path) != entry['sha256']:
            raise ValueError(f'{relative}: converted hash changed')
        meta = shared.metadata(path)
        if meta['sample_rate'] != RATE or meta['frames'] != entry['frames']:
            raise ValueError(f'{relative}: converted format or length changed')
        if entry['loop'] and meta['frames'] % PAGE:
            raise ValueError(f'{relative}: loop is not page aligned')
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--capture-source', type=Path,
                        help='CUP audio resource directory containing audio.json and samples/')
    parser.add_argument('--library', type=Path, default=ROOT)
    parser.add_argument('--verify', action='store_true')
    args = parser.parse_args()
    if args.capture_source:
        capture(args.capture_source, args.library)
    report = verify(args.library) if args.verify else convert(args.library)
    size = sum((args.library/p).stat().st_size for p in report['outputs'])
    print(f'{len(report["samples"])} originals, {len(report["outputs"])} converted candidates, '
          f'{size} WAV bytes; selected game bank unchanged')


if __name__ == '__main__':
    main()
