"""Offline assets for the provisional two-lane packed-loop rate ABI.

PCM16 one-shots stay in the existing bank. This format is NOT ordinary PCM8:
each DMA burst contains sixteen overlapping endpoint pairs at a stride of eight.
"""
import argparse
import hashlib
import json
import math
import struct
import sys
import wave
from pathlib import Path

import numpy as np
import scipy
from scipy.signal import butter, resample, resample_poly, sosfiltfilt

POINTS = 16384
BYTES = 65536
PHASE = 1 << 27
RATE = 48000
PAGE_BYTES = 8192
ROOT = Path(__file__).resolve().parents[1] / 'assets/audio'
ORIGINALS = ROOT / 'library/originals'
PLAN = {
    'enloopb2': (12000, 40000, 'selected engine'),
    'enloopg3': (12000, 40000, 'other cup engine; prepared only'),
    'enloops2': (12000, 40000, 'other cup engine; prepared only'),
    'shield1': (15000, 30000, 'lane 3 in shield and sequence profiles'),
    'nuskid1': (22050, 22050, 'fixed pitch; keep PCM16 in game'),
    'nuwater1': (22050, 22050, 'fixed pitch; keep PCM16 in game'),
    'turrloop': (22050, 22050, 'fixed pitch; keep PCM16 in game'),
}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def exact_step(hz, virtual_frames):
    denominator = RATE * virtual_frames
    return (PHASE * hz + denominator // 2) // denominator


def fixed_coefficient(virtual_frames):
    # The low 32-bit integer product plus rounding bias must never overflow.
    for bits in range(24, 15, -1):
        denominator = RATE * virtual_frames
        coefficient = ((PHASE << bits) + denominator // 2) // denominator
        if coefficient * 65535 + (1 << (bits - 1)) < 1 << 32:
            return coefficient, bits
    raise ValueError('no safe reciprocal coefficient')


def fast_step(hz, coefficient, bits):
    return min(4095, (hz * coefficient + (1 << (bits - 1))) >> bits)


def pack(points):
    if len(points) != POINTS or min(points) < -128 or max(points) > 127:
        raise ValueError('expected 16384 signed 8-bit points')
    payload = bytearray(BYTES)
    for burst in range(2048):
        for offset in range(16):
            index = (burst * 8 + offset) & (POINTS - 1)
            at = burst * 32 + offset * 2
            payload[at] = int(points[index]) & 255
            payload[at + 1] = int(points[(index + 1) & (POINTS - 1)]) & 255
    return bytes(payload)


def convert(source, minimum_hz, maximum_hz, gain):
    data = source.read_bytes()
    with wave.open(str(source), 'rb') as wav:
        if (wav.getnchannels(), wav.getsampwidth(), wav.getcomptype()) != (1, 2, 'NONE'):
            raise ValueError(f'{source}: expected original mono PCM16')
        frames, hz = wav.getnframes(), wav.getframerate()
        pcm = np.frombuffer(wav.readframes(frames), dtype='<i2').astype(np.float64)
    if frames < 2 or len(pcm) != frames:
        raise ValueError('empty or truncated source')
    # A short loop cannot advance fast enough at step<=4095. Repeating whole
    # periods offline preserves its audible pitch and keeps runtime work fixed.
    repeat = max(1, math.ceil(PHASE * maximum_hz / (RATE * frames * 4095)))
    virtual_frames = frames * repeat
    # Fourier resampling treats the complete original as periodic. No invented
    # content, short excerpt, phase rotation, per-variant normalization or RNG.
    points = np.clip(np.rint(resample(np.tile(pcm, repeat), POINTS) * gain / 256),
                     -128, 127).astype(np.int8)
    payload = pack(points)
    coefficient, bits = fixed_coefficient(virtual_frames)
    maximum_step_error = max(abs(fast_step(f, coefficient, bits) - exact_step(f, virtual_frames))
                             for f in range(minimum_hz, maximum_hz + 1))
    return payload, points, dict(
        source=source.name, source_sha256=sha(data), original_frames=frames,
        original_hz=hz, repeat=repeat, virtual_frames=virtual_frames,
        minimum_hz=minimum_hz, maximum_hz=maximum_hz,
        maximum_supported_hz=4095 * RATE * virtual_frames / PHASE,
        initial_step=fast_step(12000 if source.stem.startswith('enloop') else hz,
                               coefficient, bits),
        coefficient=coefficient, coefficient_bits=bits,
        maximum_reciprocal_error_steps=maximum_step_error,
        hz_per_step=RATE * virtual_frames / PHASE,
        bytes=len(payload), pages=8, alignment=65536, gain=gain,
        payload_sha256=sha(payload), points_sha256=sha(points.tobytes()))


def prepare(output, originals=ORIGINALS, gain=None):
    output.mkdir(parents=True, exist_ok=True)
    if gain is None:
        gain = json.loads((ROOT / 'import.json').read_text())['common_gain']
    manifest = dict(format='tankracer.packed-loop-rate.v1', points=POINTS,
                    phase_bits=27, step_bits=12, lanes=[0, 3], rate=RATE,
                    converter_sha256=sha(Path(__file__).read_bytes()),
                    numpy=np.__version__, scipy=scipy.__version__, loops={})
    for name, (lo, hi, use) in PLAN.items():
        payload, points, info = convert(originals / (name + '.wav'), lo, hi, gain)
        (output / (name + '.rate')).write_bytes(payload)
        (output / (name + '.points')).write_bytes(points.tobytes())
        info['selection'] = use
        manifest['loops'][name] = info
    (output / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    return manifest


def start_sequence(output, source, gain):
    """Re-record only the four existing start cues, with their source timing."""
    sequence = np.zeros(201216, dtype=np.float64)  # 4192 ms, including a quiet guard.
    softened = np.zeros_like(sequence)
    count_end = 0
    go_start = 0
    count_filter = butter(6, 1000, fs=RATE, output='sos')
    layers = []
    for at_ms, name in [(0, 'strtbeep'), (992, 'strtbeep'), (1984, 'strtbeep'), (2992, 'gobeep')]:
        file = source / 'library/originals' / (name + '.wav')
        with wave.open(str(file)) as wav:
            samples = np.frombuffer(wav.readframes(wav.getnframes()), dtype='<i2').astype(np.float64)
            hz = wav.getframerate()
        data = resample_poly(samples, RATE // math.gcd(RATE, hz), hz // math.gcd(RATE, hz))
        start = at_ms * 48
        sequence[start:start + len(data)] += data
        if name == 'strtbeep':
            # Linear interpolation of this low-rate table images the original
            # 1.32 kHz harmonic near 2.59 kHz. Remove that harmonic offline;
            # retain the 440 Hz fundamental and its original timing/envelope.
            softened[start:start + len(data)] += sosfiltfilt(count_filter, data)
            count_end = start + len(data)
        else:
            softened[start:start + len(data)] += data
            go_start = start
        layers.append(dict(source=file.name, sha256=sha(file.read_bytes()), at_ms=at_ms))
    points = np.clip(np.rint(resample(sequence, POINTS) * gain / 256), -128, 127).astype(np.int8)
    filtered = np.clip(np.rint(resample(softened, POINTS) * gain / 256), -128, 127).astype(np.int8)
    # Change only the countdown portion. Switch inside the original silent gap
    # so every stored GO point and the remaining quiet guard stay bit-identical.
    preserve_from = ((count_end + go_start) * POINTS) // (2 * len(sequence))
    points[:preserve_from] = filtered[:preserve_from]
    payload = pack(points)
    info = dict(layers=layers, frames=len(sequence), source_hz=RATE, guard_ms=200,
                step=exact_step(RATE, len(sequence)), payload_sha256=sha(payload),
                effective_point_hz=POINTS * RATE / len(sequence), gain=gain,
                countdown_filter=dict(type='Butterworth SOS, forward/backward', order=6,
                                      cutoff_hz=1000, filtered_sources=['strtbeep'],
                                      unchanged_from_point=preserve_from,
                                      policy='suppress interpolation images; preserve GO points exactly'))
    (output / 'start-sequence.rate').write_bytes(payload)
    (output / 'start-sequence.points').write_bytes(points.tobytes())
    (output / 'start-sequence.json').write_text(json.dumps(info, indent=2) + '\n')
    return info


def skid_grains(source, gain):
    """Two independently selectable pages with the same seam in all four orders."""
    from import_race_audio import read_original
    samples = read_original(source)
    samples -= samples.mean()
    # Rejoin the exact adjacent source samples around the central cut.
    # Blend only the outer 4 ms of each grain into that common waveform.
    center = len(samples) // 2
    width = RATE // 250
    theta = np.linspace(0, np.pi / 2, width)
    pages = []
    for start in (len(samples) // 8, len(samples) * 7 // 8 - 4096):
        page = samples[start:start + 4096].copy()
        page[:width] = page[:width] * np.sin(theta) + samples[center:center + width] * np.cos(theta)
        page[-width:] = page[-width:] * np.cos(theta) + samples[center - width:center] * np.sin(theta)
        pages.append(page)
    return np.clip(np.rint(np.concatenate(pages) * gain * 32768), -32768, 32767).astype('<i2').tobytes()


def bake_engine(output, source, resources, legacy, *, shield=False, sequence=False):
    """Opt-in engine migration; stable logical IDs, fewer physical tail pages."""
    if resources is None:
        raise ValueError('rate bank requires explicit linked CSEG tail resources')
    loop_dir = output / 'rate-loops'
    manifest = prepare(loop_dir, source / 'library/originals',
                       json.loads((source / 'import.json').read_text())['common_gain'])
    engine = manifest['loops']['enloopb2']
    shield_info = manifest['loops']['shield1']
    report = json.loads((source / 'import.json').read_text())
    if report.get('selected_cup') != 0:
        raise ValueError('this staged game profile selects cup 0 / enloopb2 only')
    # Only the combined profile needs three independent tables. Reclaim
    # four whole pages from linked code tails; the linker checks each COPY.
    combined = shield and sequence
    shield_page = 56 if combined else 88
    tails = ((1, 9), (2, 2), (3, 9), (4, 6), (5, 9), (6, 7)) if combined else legacy.TAIL_PAGES
    start_info = start_sequence(loop_dir, source, report['common_gain']) if sequence else None
    # The existing CSEG holes already contain aligned 64 KiB regions. Place
    # tables there so the ordinary base asset needs no extra alignment padding.
    packed_pages = {}
    for first_page, name in [(24, 'enloopb2'), *([(shield_page, 'shield1')] if shield else []),
                              *([(88, 'start-sequence')] if sequence else [])]:
        raw = (loop_dir / (name + '.rate')).read_bytes()
        for i in range(8):
            packed_pages[first_page + i] = raw[i * PAGE_BYTES:(i + 1) * PAGE_BYTES]
    rate_engine_tag, rate_shield_tag, rate_start_tag = 1024, 1032, 1040
    silent = 0
    payload = bytearray(PAGE_BYTES)
    mapping = [silent]
    inputs = [Path(__file__), source / 'import.json', source / 'library/originals/manifest.json']
    inputs.extend(source / 'library/originals' / (name + '.wav') for name in PLAN)
    code = ['pub const RACE_AUDIO:bool=true;', 'pub const RACE_RATE_AUDIO:bool=true;',
            f'pub const RACE_RATE_START:bool={str(sequence).lower()};',
            f'pub const RACE_RATE_STREAM:bool={str(sequence).lower()};',
            'pub const STREAM_SAMPLE_LO:u16=6972;',
            'pub const STREAM_SAMPLE_HI:u16=36969;',
            f'pub const START_RATE_INITIAL:u16={start_info["step"] if start_info else 0};',
            f'pub const RACE_RATE_SHIELD:bool={str(shield).lower()};',
            f'pub const SHIELD_RATE_COEFFICIENT:u16={shield_info["coefficient"]};',
            f'pub const SHIELD_RATE_SHIFT:u16={shield_info["coefficient_bits"] - 16};',
            f'pub const SHIELD_RATE_ROUND:u16={1 << (shield_info["coefficient_bits"] - 17)};',
            f'pub const SHIELD_RATE_INITIAL:u16={shield_info["initial_step"]};',
            f'pub const RACE_AUDIO_PAGES:u16={legacy.BANK_PAGES};',
            f'pub const ENGINE_BINS:u16={len(legacy.ENGINE_NAMES)};',
            'pub const SFX_RATE_ENGINE:u16=513;',
            f'pub const ENGINE_RATE_COEFFICIENT:u16={engine["coefficient"]};',
            f'pub const ENGINE_RATE_SHIFT:u16={engine["coefficient_bits"] - 16};',
            f'pub const ENGINE_RATE_ROUND:u16={1 << (engine["coefficient_bits"] - 17)};',
            f'pub const ENGINE_RATE_INITIAL:u16={engine["initial_step"]};']
    # Spend the engine's savings on authored timing, not WSOLA releases.
    restored = {'count': ('strtbeep', 11), 'go': ('gobeep', 12), 'cannon': ('fire1', 14),
                'land': ('tankgrnd', 7), 'blast': ('expldshl', 9 if shield and not sequence else 12),
                'clank': ('clang3', 5 if shield and not sequence else 7)}
    if sequence:
        restored['boost'] = ('selfx2', 14)
    pcm_records = {}
    common_gain = report['common_gain']
    def authored_pcm(name, pages):
        original = source / 'library/originals' / (restored[name][0] + '.wav')
        with wave.open(str(original)) as wav:
            samples = np.frombuffer(wav.readframes(wav.getnframes()), dtype='<i2').astype(np.float64)
            hz = wav.getframerate()
        data = resample_poly(samples, RATE // math.gcd(RATE, hz), hz // math.gcd(RATE, hz))
        length = pages * legacy.PAGE
        retained = float(np.sum(data[:length] ** 2) / max(1, np.sum(data ** 2)))
        if len(data) > length:
            data = data[:length].copy()
            fade = min(1680, length)
            data[-fade:] *= (1 + np.cos(np.linspace(0, np.pi, fade))) / 2
        data = np.pad(data, (0, max(0, length - len(data))))
        pcm = np.clip(np.rint(data * common_gain), -32768, 32767).astype('<i2').tobytes()
        pcm_records[name] = dict(source=original.name, original_sha256=sha(original.read_bytes()),
                                 pages=pages, retained_prefix_energy=retained,
                                 policy='original timing; no time compression', pcm_sha256=sha(pcm))
        inputs.append(original)
        return pcm
    selected_clips = {name: restored[name][1] if name in restored else pages
                      for name, pages in legacy.CLIPS.items()}
    reserved_pages = legacy.BANK_PAGES - 1 - sum(selected_clips.values())
    if reserved_pages < 0:
        raise ValueError('restored clips exceed logical bank capacity')
    first = 1
    for name, pages in selected_clips.items():
        playback = pages
        physical = len(payload) // PAGE_BYTES
        if name in legacy.ENGINE_NAMES:
            # The unused legacy bank slots alias silence. The rate
            # engine uses logical page 1, whose map entry selects packed base 0.
            mapping.extend([rate_engine_tag if first == 1 else silent] + [silent] * (pages - 1))
        elif sequence and name in ('count', 'go'):
            if name == 'count':
                code.append(f'pub const SFX_RATE_START:u16={first | ((first + 1) << 8)};')
                mapping.extend([rate_start_tag] + [silent] * (pages - 1))
            else:
                mapping.extend([silent] * pages)
        else:
            path = source / (name + '.wav')
            if sequence and name == 'skid':
                path = source / 'library/originals/nuskid1.wav'
                pcm = skid_grains(path, common_gain)
                pcm_records[name] = dict(source=path.name, pages=pages, pcm_sha256=sha(pcm),
                                         policy='two source grains with a shared 4 ms seam')
            elif name in restored:
                pcm = authored_pcm(name, pages)
            else:
                pcm = legacy.read_pcm(path, pages * legacy.PAGE, name in legacy.LOOPS)
                with wave.open(str(path)) as wav:
                    playback = (wav.getnframes() + legacy.PAGE - 1) // legacy.PAGE
            # Preserve playback duration while sharing very quiet masked tail
            # pages with silence. Cannon retains >99.95% prefix energy; GO
            # >99.96%. This costs no runtime decoding or sample writes.
            keep = {'cannon': 10, 'go': 11, 'boost': 13}.get(name, playback)
            # Last clang page peaks at 13/32768. Keep its duration via silence.
            if combined and name == 'clank':
                keep = 6
            for page in range(playback):
                if page >= keep:
                    mapping.append(silent)
                else:
                    mapping.append(len(payload) // PAGE_BYTES)
                    payload.extend(pcm[page * PAGE_BYTES:(page + 1) * PAGE_BYTES])
            mapping.extend([silent] * (pages - playback))
            if name in pcm_records and keep < playback:
                pcm_records[name]['silent_tail_pages'] = playback - keep
                data = np.frombuffer(pcm, dtype='<i2').astype(np.float64)
                pcm_records[name]['stored_energy_fraction'] = float(np.sum(data[:keep * legacy.PAGE] ** 2) / np.sum(data ** 2))
            inputs.append(path)
        code.append(f'pub const SFX_{name.upper()}:u16={first | ((first + playback) << 8)};')
        first += pages
    mapping.extend([silent] * reserved_pages)
    first += reserved_pages
    code += ['pub static ENGINE_CLIPS:Buf<u16,16>=Buf::new([' +
             ','.join('SFX_' + n.upper() for n in legacy.ENGINE_NAMES) + ']);',
             f'pub const RACE_BANK_LIMIT:u16={first};']
    for name, file, pages in legacy.EXTENSIONS:
        if name in restored:
            pages = restored[name][1]
        path = source / file
        physical = len(payload) // PAGE_BYTES
        if name == 'shield_low':
            code.append(f'pub const SFX_RATE_SHIELD:u16={first | ((first + 1) << 8)};')
        if shield and name in ('shield_low', 'shield', 'shield_high'):
            mapping.extend([rate_shield_tag] * pages)
        else:
            payload.extend(authored_pcm(name, pages) if name in restored else
                           legacy.extension_pcm(path, pages, name in legacy.EXTENSION_LOOPS))
            mapping.extend(range(physical, physical + pages))
        code.append(f'pub const SFX_{name.upper()}:u16={first | ((first + pages) << 8)};')
        first += pages
        inputs.append(path)
    if not sequence:
        code.extend(['pub const SFX_RATE_START:u16=0;', 'pub const SFX_STREAM:u16=0;'])
    else:
        from import_race_audio import read_original, seamless
        original = source / 'library/originals/stream1.wav'
        samples = read_original(original)
        samples -= np.mean(samples)
        rms = np.sqrt(np.mean(samples ** 2))
        blocks, offsets = [], []
        limit = len(samples) - legacy.PAGE
        for section in range(3):
            choices = []
            for offset in range(section * limit // 3, (section + 1) * limit // 3 + 1, 128):
                block = samples[offset:offset + legacy.PAGE]
                envelope = np.sqrt(np.mean(block.reshape(16, -1) ** 2, axis=1))
                cost = (np.sqrt(np.mean(block ** 2)) / rms - 1) ** 2 + .2 * (envelope.std() / max(1e-9, envelope.mean())) ** 2
                choices.append((cost, offset))
            offset = min(choices)[1]
            block = samples[offset:offset + legacy.PAGE].copy()
            edge = (1 - np.cos(np.linspace(0, np.pi, 24))) / 2
            block[:24] *= edge
            block[-24:] *= edge[::-1]
            blocks.append(block)
            offsets.append(offset)
        data = np.concatenate(blocks)
        pcm = np.clip(np.rint(data * common_gain * 32768), -32768, 32767).astype('<i2').tobytes()
        physical = len(payload) // PAGE_BYTES
        payload.extend(pcm)
        mapping.extend(range(physical, physical + 3))
        code.append(f'pub const SFX_STREAM:u16={first | ((first + 3) << 8)};')
        first += 3
        inputs.append(original)
        pcm_records['stream'] = dict(source=original.name, original_sha256=sha(original.read_bytes()),
                                     pages=3, source_offsets_samples=offsets, policy='three stationary source grains; fixed non-repeating page order; no RNG',
                                     pcm_sha256=sha(pcm))
        original = source / 'library/originals/flap.wav'
        data = read_original(original)
        offset = max(range(0, len(data) - legacy.PAGE, 128),
                     key=lambda i:float(np.sum(data[i:i + legacy.PAGE] ** 2)))
        grain = data[offset:offset + legacy.PAGE].copy()
        fade = (1 - np.cos(np.linspace(0, np.pi, 96))) / 2
        grain[:96] *= fade
        grain[-96:] *= fade[::-1]
        pcm = np.clip(np.rint(grain * common_gain * 32768), -32768, 32767).astype('<i2').tobytes()
        physical = len(payload) // PAGE_BYTES
        payload.extend(pcm)
        mapping.append(physical)
        code.append(f'pub const SFX_FLAP:u16={first | ((first + 1) << 8)};')
        code.append(f'pub const FLAP_DELAY_MS:u16={round(offset * 1000 / RATE)};')
        first += 1
        inputs.append(original)
        pcm_records['flap'] = dict(source=original.name, original_sha256=sha(original.read_bytes()),
                                   pages=1, offset_samples=offset, source_samples=legacy.PAGE,
                                   policy='one delayed excerpt at the original takeoff peak',
                                   pcm_sha256=sha(pcm))
    if not sequence:
        code.extend(['pub const SFX_FLAP:u16=0;', 'pub const FLAP_DELAY_MS:u16=0;'])
    # Fill only approved holes, excluding the packed tables. Each COPY stays
    # contiguous and ends at the original segment boundary.
    base_pages = min(legacy.BASE_STORAGE_PAGES, len(payload) // PAGE_BYTES)
    spill = payload[base_pages * PAGE_BYTES:]
    spill_map = []
    consumed = 0
    storage = dict(packed_pages)
    for segment, capacity in tails:
        end = (segment + 1) * 16
        available = [p for p in range(end - capacity, end) if p not in storage]
        count = min(len(available), len(spill) // PAGE_BYTES - consumed)
        selected = available[-count:] if count else []
        for physical in selected:
            storage[physical] = spill[consumed * PAGE_BYTES:(consumed + 1) * PAGE_BYTES]
            spill_map.append(physical)
            consumed += 1
        used = [p for p in range(end - capacity, end) if p in storage]
        if not used:
            continue
        start = min(used)
        if used != list(range(start, end)):
            raise ValueError('non-contiguous CSEG audio reservation')
        chunk = b''.join(storage[p] for p in used)
        file = output / f'audio_tail_{segment}.bin'
        file.write_bytes(chunk)
        resources.append(dict(file=file.name, symbol=f'AUDIO_TAIL_{segment}',
                              address=start * PAGE_BYTES, bytes=len(chunk), sha256=sha(chunk)))
    if consumed * PAGE_BYTES != len(spill):
        raise ValueError('rate bank exceeds approved tail capacity')
    def token(physical):
        if physical == rate_engine_tag:
            return 24
        if physical == rate_shield_tag:
            return shield_page
        if physical == rate_start_tag:
            return 88
        return 128 + physical if physical < base_pages else spill_map[physical - base_pages]
    mapped = [token(p) for p in mapping]
    if len(mapped) != first or max(mapped) > 255:
        raise ValueError('invalid rate page map')
    pairs = [mapped[i] | ((mapped[i + 1] if i + 1 < first else 0) << 8)
             for i in range(0, first, 2)]
    code += [f'pub static RACE_PAGE_MAP:Buf<u16,{len(pairs)}>=Buf::new([' +
             ','.join(map(str, pairs)) + ']);',
             f'pub const RACE_AUDIO_PHYSICAL_PAGES:u16={base_pages};']
    file = output / 'race.pcm'
    file.write_bytes(payload[:base_pages * PAGE_BYTES])
    code.append('#[asset(align=8192)] pub const RACE_PCM:AssetBytes=AssetBytes::new('
                f'include_bytes!({json.dumps(file.as_posix())}));')
    summary = dict(mode='engine-sequence' if sequence else 'engine-shield' if shield else 'engine', physical_pages=base_pages + len(storage),
                   contiguous_pages=base_pages, tail_pages=len(storage),
                   legacy_physical_pages=118, pages_saved=118 - base_pages - len(storage),
                   base_alignment=8192, maximum_extra_alignment_pages=0,
                   packed_physical_pages={'engine':24, **({'shield':shield_page} if shield else {}), **({'start_sequence':88} if sequence else {})},
                   selected_rate_loops=['enloopb2', 'shield1'] if shield else ['enloopb2'], prepared_loops=list(PLAN),
                   engine=engine, start_sequence=start_info, restored_pcm=pcm_records, pcm_sha256=sha(file.read_bytes()))
    (output / 'rate-bank.json').write_text(json.dumps(summary, indent=2) + '\n')
    return '\n'.join(code) + '\n', inputs


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    result = prepare(args.output)
    print(json.dumps(result, indent=2))
