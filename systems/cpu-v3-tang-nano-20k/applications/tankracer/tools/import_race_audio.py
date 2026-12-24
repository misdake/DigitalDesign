"""Archive CUP originals and rebuild the mono PCM race bank entirely offline."""
import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import wave
from fractions import Fraction
from pathlib import Path

import numpy as np
import scipy
from scipy.signal import resample_poly

import race_audio as bank

VERSION = 3
ROOT = Path(__file__).resolve().parents[1] / 'assets/audio'
SOURCE = ROOT / 'library' / 'originals'
PLAN = {name: ('enloopb2', bank.CLIPS[name], hz / 22050) for name, hz in zip(bank.ENGINE_NAMES, bank.ENGINE_HZ)}
PLAN.update({
    'skid': ('nuskid1', 4, 1.0), 'turret': ('turrloop', 4, 1.0),
    'clank': ('clang3', 3, 1.0), 'crash': ('crash9', 5, 1.0),
    'collide': ('collide', 4, 1.0), 'cannon': ('fire1', 5, 1.0),
    'concussion': ('shell4-1', 8, 1.0), 'blast': ('expldshl', 10, 1.0),
    'rocket': ('homing', 9, 1.0), 'boost': ('selfx2', 7, 1.0),
    'pickup': ('pickup10', 4, 1.0), 'count': ('strtbeep', 8, 1.0),
    'go': ('gobeep', 10, 1.0), 'horn': ('horn1', 10, 1.0),
    'surface': ('clunk7', 4, 1.0),
})
PLAN = {name: (original, bank.CLIPS[name], pitch)
        for name, (original, _, pitch) in PLAN.items()}
EXTRA_PLAN = {
    'hard_crash': ('crash4', 5, 1.0), 'hard_collide': ('robcrash', 5, 1.0),
    'land': ('tankgrnd', 5, 1.0), 'reverse': ('revback', 4, 1.0),
    'water': ('nuwater1', 2, 1.0),
    'shield_low': ('shield1', 1, 18000 / 22050),
    'shield': ('shield1', 1, 1.0), 'shield_high': ('shield1', 1, 27000 / 22050),
}



def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def metadata(path):
    with wave.open(str(path), 'rb') as src:
        if src.getnchannels() != 1 or src.getsampwidth() != 2 or src.getcomptype() != 'NONE':
            raise ValueError(f'{path.name}: expected mono PCM16 original')
        return dict(frames=src.getnframes(), sample_rate=src.getframerate(),
                    channels=src.getnchannels(), bits=src.getsampwidth() * 8)


def archive(source, destination):
    """Never overwrite an archived original with different bytes."""
    destination.mkdir(parents=True, exist_ok=True)
    records = {}
    for name in sorted({v[0] for v in [*PLAN.values(), *EXTRA_PLAN.values()]}):
        original = source / (name + '.wav')
        target = destination / original.name
        if target.exists() and digest(target) != digest(original):
            raise ValueError(f'{target.name}: archived original differs; review the source archive first')
        if not target.exists():
            shutil.copyfile(original, target)
        records[name] = dict(file=target.name, sha256=digest(target),
                             upstream=f'assets/resources/audio/samples/{target.name}',
                             **metadata(target))
    revision = subprocess.run(['git', '-C', str(source), 'rev-parse', 'HEAD'],
                              capture_output=True, text=True, check=False)
    manifest = dict(format='tankracer.audio.originals.v1', project='TankRacerCUP',
                    revision=revision.stdout.strip() if revision.returncode == 0 else None,
                    samples=records)
    (destination / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')


def read_original(path):
    meta = metadata(path)
    with wave.open(str(path), 'rb') as src:
        samples = np.frombuffer(src.readframes(src.getnframes()), dtype='<i2').astype(np.float64) / 32768
    ratio = Fraction(bank.RATE, meta['sample_rate'])
    return resample_poly(samples, ratio.numerator, ratio.denominator)


def seamless(samples, frames):
    overlap = min(1024, frames // 4)
    needed = frames + overlap
    if len(samples) < needed:
        samples = np.tile(samples, (needed + len(samples) - 1) // len(samples) + 1)
        first = 0
    else:
        first = (len(samples) - needed) // 2
    section = samples[first:first + needed]
    loop = section[:frames].copy()
    blend = (1 - np.cos(np.linspace(0, np.pi, overlap))) / 2
    loop[:overlap] = section[frames:frames + overlap] * (1 - blend) + loop[:overlap] * blend
    loop -= np.mean(loop)
    # Start each variant near zero; the join itself follows adjacent source samples.
    crossing = np.flatnonzero((loop[:-1] <= 0) & (loop[1:] > 0)) + 1
    if len(crossing):
        at = crossing[np.argmin(np.abs(loop[crossing]) + np.abs(loop[crossing - 1]))]
        loop = np.roll(loop, -int(at))
    return loop


def one_shot(samples, frames):
    peak = np.max(np.abs(samples))
    active = np.flatnonzero(np.abs(samples) >= peak * 0.004)
    first = max(0, int(active[0]) - 96) if len(active) else 0
    output = samples[first:first + frames].copy()
    output -= np.mean(output)
    output = np.pad(output, (0, frames - len(output)))
    fade = min(1680, frames // 8)
    output[-fade:] *= (1 + np.cos(np.linspace(0, np.pi, fade))) / 2
    output[:48] *= np.linspace(0, 1, 48)
    return output


def engine_loop(samples, pages, hz):
    """Bake a contiguous run with a rising zero crossing at every page edge."""
    samples = samples - samples.mean()
    grid = np.arange(len(samples))
    left = np.flatnonzero((samples[:-1] <= 0) & (samples[1:] > 0))
    if len(left) < 2:
        raise ValueError('engine sample has no usable rising crossings')
    zeros = left - samples[left] / (samples[left + 1] - samples[left])

    # Try each crossing as a start. Choose the closest crossing to each
    # subsequent page boundary, without accumulating phase error.
    starts = zeros[zeros + pages * bank.PAGE <= zeros[-1]]
    if not len(starts):
        raise ValueError('engine sample too short for selected loop')
    goal = starts[:, None] + bank.PAGE * np.arange(pages + 1)
    right = np.searchsorted(zeros, goal).clip(1, len(zeros) - 1)
    lo, hi = zeros[right - 1], zeros[right]
    cuts = np.where(goal - lo < hi - goal, lo, hi)
    stretch = np.diff(cuts) / bank.PAGE - 1

    # Prefer small pitch errors and a similar slope on either side of every
    # join. The Bronze source's strongest low tone is near 165 Hz at 22050 Hz.
    offsets = np.array([-20, -6, 6, 20])
    target = 1.25 * np.sin(2 * np.pi * 165 * hz / 22050 * offsets / bank.RATE)
    edge = np.interp(cuts[..., None] + offsets, grid, samples) / samples.std()
    cost = np.mean((stretch / .012) ** 2, axis=1) + np.mean((edge - target) ** 2, axis=(1, 2))
    best = cuts[cost.argmin()]
    # Center each sample half a step from the crossing. This also keeps a
    # jump between unrelated RPM bins continuous without a runtime crossfade.
    phase = (np.arange(bank.PAGE) + .5) / bank.PAGE
    return np.interp(best[:-1, None] + np.diff(best)[:, None] * phase, grid, samples).ravel()


def compress_release(samples, frames):
    """Offline WSOLA: preserve the first 128 ms and shorten the complete release."""
    from scipy.signal import correlate
    attack = min(6144, frames // 2)
    if len(samples) <= frames:
        return np.pad(samples, (0, frames-len(samples)))
    source = samples[attack:]
    target = frames-attack
    window, hop, search = 2048, 512, 192
    out = np.zeros(target+window)
    weights = np.zeros_like(out)
    taper = np.maximum(np.hanning(window), 1e-5)
    ratio = max(1.0, (len(source)-window) / max(1, target-window))
    previous = 0
    for at in range(0, target, hop):
        expected = min(max(0, len(source)-window), round(at*ratio))
        chosen = expected
        if at:
            overlap = min(window-hop, target-at)
            reference = out[at:at+overlap] / np.maximum(weights[at:at+overlap], 1e-8)
            low = max(previous+1, expected-search)
            high = min(len(source)-window, expected+search)
            if high >= low and overlap > 32:
                region = source[low:high+overlap]
                score = correlate(region, reference, mode='valid', method='fft')
                power = np.convolve(region*region, np.ones(overlap), mode='valid')
                chosen = low + int(np.argmax(score / np.sqrt(np.maximum(power, 1e-12))))
        block = source[chosen:chosen+window]
        block = np.pad(block, (0, window-len(block)))
        out[at:at+window] += block*taper
        weights[at:at+window] += taper
        previous = chosen
    result = np.concatenate([samples[:attack], (out/np.maximum(weights, 1e-8))[:target]])
    return result


def authored_shot(samples, frames):
    centered = samples - np.mean(samples)
    power = centered*centered
    end = min(len(samples), int(np.searchsorted(np.cumsum(power), np.sum(power)*0.997))+1680)
    material = centered[:end]
    retained = float(np.sum(power[:min(frames,len(power))]) / max(float(np.sum(power)), 1e-12))
    if len(material) > frames and retained < .95:
        result = compress_release(material, frames)
        method = 'attack-preserving offline WSOLA release'
    else:
        result = np.pad(material[:frames], (0, max(0, frames-len(material))))
        method = 'authored timing with tapered low-energy tail'
    fade = min(1680, frames//8)
    result[-fade:] *= (1+np.cos(np.linspace(0,np.pi,fade)))/2
    result[:48] *= np.linspace(0,1,48)
    return result, method, retained


def convert(source, output):
    manifest = json.loads((source / 'manifest.json').read_text())
    originals = {}
    needed = {v[0] for v in [*PLAN.values(), *EXTRA_PLAN.values()]} | {'crash9', 'collide'}
    for name in needed:
        meta = manifest['samples'][name]
        path = source / meta['file']
        if digest(path) != meta['sha256']:
            raise ValueError(f'{path.name}: original hash changed')
        originals[name] = read_original(path)
    if set(PLAN) != set(bank.CLIPS):
        raise ValueError('import plan and logical bank differ')
    output.mkdir(parents=True, exist_ok=True)
    prepared, policies = {}, {}
    for name, (original, pages, pitch) in {**PLAN, **EXTRA_PLAN}.items():
        samples = originals[original]
        # Original strong contacts play both the ordinary and hard attacks.
        layers = [dict(source=original+'.wav', gain=1.0)]
        if name in ('hard_crash', 'hard_collide'):
            light = 'crash9' if name == 'hard_crash' else 'collide'
            first_gain, hard_gain = ((.6676,.3338) if name == 'hard_crash' else (.9537,.7153))
            length = max(len(samples),len(originals[light]))
            samples = np.pad(samples,(0,length-len(samples)))*hard_gain + np.pad(originals[light],(0,length-len(originals[light])))*first_gain
            layers = [dict(source=light+'.wav',gain=first_gain),dict(source=original+'.wav',gain=hard_gain)]
        factor = Fraction(str(pitch)).limit_denominator(48000)
        if factor != 1:
            samples = resample_poly(samples, factor.denominator, factor.numerator)
        frames = pages * bank.PAGE
        loop = name in bank.LOOPS or name in bank.EXTENSION_LOOPS
        if name in bank.ENGINE_NAMES:
            result = engine_loop(samples, pages, round(pitch * 22050))
            method, retained = 'page-aligned rising crossings', 1.0
        elif loop:
            result, method, retained = seamless(samples,frames), 'offline seamless source loop', 1.0
        else:
            result, method, retained = authored_shot(samples,frames)
        prepared[name] = result
        policies[name] = dict(method=method,render_layers=layers,original_prefix_energy_fraction=retained)
    # A single common scale preserves authored loudness relationships.
    common_gain = min(1.0, .90/max(float(np.max(np.abs(v))) for v in prepared.values()))
    clips = {}
    for name, samples in prepared.items():
        original, pages, pitch = (PLAN if name in PLAN else EXTRA_PLAN)[name]
        pcm = np.rint(samples * common_gain * 32767).astype('<i2')
        relative = name+'.wav' if name in PLAN else 'extended/'+name+'.wav'
        path = output/relative
        path.parent.mkdir(parents=True,exist_ok=True)
        with wave.open(str(path),'wb') as out:
            out.setparams((1,2,bank.RATE,0,'NONE',''));out.writeframes(pcm.tobytes())
        clips[name] = dict(file=relative,source=original+'.wav',source_sha256=manifest['samples'][original]['sha256'],
                           sha256=digest(path),frames=len(pcm),pages=pages,logical_capacity=pages,
                           loop=name in bank.LOOPS or name in bank.EXTENSION_LOOPS,pitch=pitch,
                           rms=float(np.sqrt(np.mean(pcm.astype(float)**2))),peak=int(np.max(np.abs(pcm.astype(np.int32)))),
                           seam_step=int(pcm[0])-int(pcm[-1]),storage='base' if name in PLAN else 'extension',**policies[name])
    report = dict(format='tankracer.audio.import.v2',converter_version=VERSION,
                  converter_sha256=digest(__file__),python=sys.version.split()[0],numpy=np.__version__,scipy=scipy.__version__,
                  sample_rate=bank.RATE,logical_pages=bank.BANK_PAGES,physical_pages=bank.BASE_STORAGE_PAGES,
                  base_render_pages=1+sum(v[1] for v in PLAN.values()),
                  tail_pages=sum(count for _, count in bank.TAIL_PAGES),
                  total_physical_pages=bank.BASE_STORAGE_PAGES+sum(count for _, count in bank.TAIL_PAGES),
                  extension_pages=sum(v[1] for v in EXTRA_PLAN.values()),common_gain=common_gain,
                  selected_cup=0,selected_vehicle=1,engine_frequencies=list(bank.ENGINE_HZ),
                  engine_frequency_rule='12000 + ((abs(rpm) * 1700) >> 14); countdown RPM while not driving through frame 200',
                  clips=clips)
    (output/'import.json').write_text(json.dumps(report,indent=2)+'\n')
    return report


def verify(source, output):
    manifest = json.loads((source/'manifest.json').read_text())
    report = json.loads((output/'import.json').read_text())
    for entry in report['clips'].values():
        if digest(source/entry['source']) != entry['source_sha256']:
            raise ValueError('source hash changed')
        path = output/entry['file']
        if digest(path) != entry['sha256'] or metadata(path)['frames'] != entry['frames']:
            raise ValueError('converted clip changed')
        bank.read_pcm(path,entry['pages']*bank.PAGE,entry['loop'])
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--capture-source', type=Path, help='CUP samples directory; preserve exact originals first')
    parser.add_argument('--source', type=Path, default=SOURCE)
    parser.add_argument('--output', type=Path, default=ROOT)
    parser.add_argument('--verify', action='store_true')
    args = parser.parse_args()
    if args.capture_source:
        if (args.source / 'source-audio.json').exists():
            raise ValueError('Use import_audio_library.py to update the complete source archive')
        archive(args.capture_source, args.source)
    report = verify(args.source, args.output) if args.verify else convert(args.source, args.output)
    logical = report['logical_pages'] + report['extension_pages']
    print(f"{len(report['clips'])} clips, {logical} logical / {report['total_physical_pages']} physical pages "
          f"({report['physical_pages']} contiguous + {report['tail_pages']} in CSEG tails)")


if __name__ == '__main__':
    main()
