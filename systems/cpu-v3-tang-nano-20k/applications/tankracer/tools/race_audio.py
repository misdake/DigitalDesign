"""Bake the Bronze race bank. All sample work is offline, including the placeholders."""
import hashlib
import json
import struct
import wave
from pathlib import Path

RATE = 48000
PAGE = 4096
SOURCE = Path(__file__).resolve().parents[1] / 'assets' / 'audio'
# First page is silent. The numbers below are capacity, not playback delays.
# Bins 10 and 11 cover most of the recorded cruise. Keep short ramps to one page.
ENGINE_HZ = tuple(12000 + 1700 * i for i in range(16))
ENGINE_NAMES = tuple(f'engine_{i:02d}' for i in range(len(ENGINE_HZ)))
ENGINE_PAGES = (2, 1, 1, 1, 1, 1, 1, 1, 3, 3, 5, 4, 3, 3, 1, 1)
CLIPS = dict(zip(ENGINE_NAMES, ENGINE_PAGES, strict=True))
CLIPS.update({
    'skid': 2, 'turret': 1, 'clank': 3, 'crash': 4, 'collide': 3,
    'cannon': 4, 'concussion': 4, 'blast': 6, 'rocket': 5, 'boost': 3,
    'pickup': 3, 'count': 7, 'go': 9, 'horn': 5, 'surface': 2,
})
RESERVED_PAGES = 134 - 1 - sum(CLIPS.values())
BANK_PAGES = 1 + sum(CLIPS.values()) + RESERVED_PAGES
LOOPS = set(ENGINE_NAMES) | {'skid', 'turret'}
BASE_STORAGE_PAGES = 80
SPILL_PAGES = 14



def read_pcm(path, length, loop):
    with wave.open(str(path), 'rb') as src:
        if (src.getnchannels(), src.getframerate(), src.getsampwidth()) != (1, RATE, 2):
            raise ValueError(f'{path.name}: expected mono 48000 Hz PCM16 WAV')
        count = src.getnframes()
        if not 0 < count <= length or (loop and count != length):
            limit = 'exactly' if loop else 'up to'
            raise ValueError(f'{path.name}: expected {limit} {length} samples, got {count}')
        data = src.readframes(count)
        if len(data) != count * 2:
            raise ValueError(f'{path.name}: truncated PCM')
        return data.ljust(length * 2, b'\0')


def placeholder(name, length):
    """Silent development assets until the authored bank is supplied."""
    return bytes(length * 2)


def explosion_hook(source, enabled):
    """Only the application-generated module publishes audio, after successful spawn."""
    if not enabled:
        return source
    anchor = '    entity\n}\npub fn spawn_weapon('
    if source.count(anchor) != 1:
        raise ValueError('Missing successful explosion spawn boundary')
    return source.replace(anchor, '    crate::race_audio::explosion_at(start.position);\n' + anchor)


# Selected from the complete CUP library, independently of the replaceable bank.
# (game name, library file, number of 8 KiB pages). Keep short impact attacks
# on the shared impact voice. Loops are already seamlessly baked.
EXTENSIONS = (
    ('hard_crash', 'extended/hard_crash.wav', 5),
    ('hard_collide', 'extended/hard_collide.wav', 5),
    ('land', 'extended/land.wav', 5),
    ('reverse', 'extended/reverse.wav', 4),
    ('water', 'extended/water.wav', 2),
    ('shield_low', 'extended/shield_low.wav', 1),
    ('shield', 'extended/shield.wav', 1),
    ('shield_high', 'extended/shield_high.wav', 1),
)
# Each reservation is checked against the actual linked instruction extent.
TAIL_PAGES = ((1, 9), (2, 2), (3, 7), (4, 6), (5, 8), (6, 6))
EXTENSION_LOOPS = {'water', 'shield_low', 'shield', 'shield_high'}


def extension_pcm(path, pages, loop):
    if loop:
        return read_pcm(path, pages * PAGE, True)
    with wave.open(str(path), 'rb') as src:
        if (src.getnchannels(), src.getframerate(), src.getsampwidth()) != (1, RATE, 2):
            raise ValueError(f'{path.name}: expected mono 48000 Hz PCM16 WAV')
        frames = pages * PAGE
        pcm = bytearray(src.readframes(frames))
        if src.getnframes() > frames:
            # Taper the cut over the last 35 ms. Keep the attack intact.
            fade = RATE * 35 // 1000
            for i in range(fade):
                at = (frames - 1 - i) * 2
                value, = struct.unpack_from('<h', pcm, at)
                struct.pack_into('<h', pcm, at, round(value * i / fade))
        return pcm.ljust(frames * 2, b'\0')


def bake_extensions(output, library, resources, spill):
    payload = bytearray(spill)
    paths = []
    for name, file, pages in EXTENSIONS:
        path = library / file
        paths.append(path)
        payload.extend(extension_pcm(path, pages, name in EXTENSION_LOOPS))
    stride = PAGE * 2
    mapping = []
    for segment, count in TAIL_PAGES:
        if segment not in range(1, 7) or not 0 < count < 16:
            raise ValueError('invalid race audio tail')
        end = (segment + 1) * 16
        first = end - count
        begin = len(mapping) * stride
        data = payload[begin:begin + count * stride]
        if len(data) != count * stride:
            raise ValueError('short race audio tail')
        path = output / f'audio_tail_{segment}.bin'
        path.write_bytes(data)
        resources.append(dict(file=path.name, symbol=f'AUDIO_TAIL_{segment}',
                              address=first * stride, bytes=len(data),
                              sha256=hashlib.sha256(data).hexdigest()))
        mapping.extend(range(first, end))
    if len(set(mapping)) != len(mapping) or len(mapping) * stride != len(payload):
        raise ValueError('incorrect race audio tail reservations')
    return mapping, paths


def bake(output, enabled, source=SOURCE, *, resources=None):
    """Stable logical offsets; absent clips alias the immutable silent page."""
    import os
    mode = os.environ.get('TANKRACER_RATE_AUDIO', '')
    if mode not in ('', 'engine', 'engine-shield', 'engine-sequence'):
        raise ValueError('TANKRACER_RATE_AUDIO must be empty, engine, engine-shield or engine-sequence')
    if mode and not enabled:
        raise ValueError('rate audio requires live input with the 30fps preset')
    if enabled and mode in ('engine', 'engine-shield', 'engine-sequence'):
        import rate_audio
        import sys
        return rate_audio.bake_engine(output, source, resources, sys.modules[__name__],
                                      shield=mode != 'engine', sequence=mode == 'engine-sequence')
    if BANK_PAGES > 255 or sum(ENGINE_PAGES) != 32 or min(ENGINE_PAGES) < 1:
        raise ValueError('invalid logical page count or engine budget')
    bank = bytearray(PAGE * 2) if enabled else bytearray()
    code = [f'pub const RACE_AUDIO:bool={str(enabled).lower()};',
            'pub const RACE_RATE_AUDIO:bool=false;',
            'pub const RACE_RATE_SHIELD:bool=false;',
            'pub const RACE_RATE_START:bool=false;',
            'pub const RACE_RATE_STREAM:bool=false;',
            'pub const START_RATE_INITIAL:u16=0;',
            'pub const SFX_RATE_START:u16=0;',
            'pub const SFX_STREAM:u16=0;',
            'pub const SFX_FLAP:u16=0;',
            'pub const FLAP_DELAY_MS:u16=0;',
            'pub const STREAM_SAMPLE_LO:u16=0;',
            'pub const STREAM_SAMPLE_HI:u16=0;',
            'pub const SFX_RATE_SHIELD:u16=0;',
            'pub const SHIELD_RATE_COEFFICIENT:u16=0;',
            'pub const SHIELD_RATE_SHIFT:u16=0;',
            'pub const SHIELD_RATE_ROUND:u16=0;',
            'pub const SHIELD_RATE_INITIAL:u16=0;',
            'pub const SFX_RATE_ENGINE:u16=513;',
            'pub const ENGINE_RATE_COEFFICIENT:u16=0;',
            'pub const ENGINE_RATE_SHIFT:u16=0;',
            'pub const ENGINE_RATE_ROUND:u16=0;',
            'pub const ENGINE_RATE_INITIAL:u16=0;',
            f'pub const RACE_AUDIO_PAGES:u16={BANK_PAGES};',
            f'pub const ENGINE_BINS:u16={len(ENGINE_NAMES)};']
    mapping = [0]
    physical = 1
    inputs = []
    first = 1
    for name, pages in CLIPS.items():
        path = source / (name + '.wav')
        length = pages * PAGE
        playback = pages
        if enabled:
            if path.is_file():
                pcm = read_pcm(path, length, name in LOOPS)
                with wave.open(str(path), 'rb') as src:
                    playback = (src.getnframes() + PAGE - 1) // PAGE
                bank.extend(pcm[:playback * PAGE * 2])
                mapping.extend(range(physical, physical + playback))
                mapping.extend([0] * (pages - playback))
                physical += playback
                inputs.append(path)
            else:
                mapping.extend([0] * pages)
        if not enabled:
            mapping.extend([0] * pages)
        # Capacity determines stable placement; actual frames determine playback.
        code.append(f'pub const SFX_{name.upper()}:u16={first | ((first+playback)<<8)};')
        first += pages
    mapping.extend([0] * RESERVED_PAGES)
    first += RESERVED_PAGES
    engine_clips = ','.join('SFX_' + name.upper() for name in ENGINE_NAMES)
    code.append(f'pub static ENGINE_CLIPS:Buf<u16,{len(ENGINE_NAMES)}>=Buf::new([{engine_clips}]);')
    code.append(f'pub const RACE_BANK_LIMIT:u16={first};')
    for name, _, pages in EXTENSIONS:
        code.append(f'pub const SFX_{name.upper()}:u16={first | ((first+pages)<<8)};')
        first += pages
    if first > 255:
        raise ValueError('race audio cursor overflow')
    if enabled and resources is not None:
        stride = PAGE * 2
        spill = bank[BASE_STORAGE_PAGES * stride:]
        if len(spill) > SPILL_PAGES * stride:
            raise ValueError('base spill exceeds the approved CSEG reservations')
        spill = spill.ljust(SPILL_PAGES * stride, b'\0')
        extra, selected = bake_extensions(output, source, resources, spill)
        # Byte tokens <128 are absolute CSEG pages; >=128 encode base offsets.
        mapping = [128 + page if page < BASE_STORAGE_PAGES
                   else extra[page - BASE_STORAGE_PAGES] for page in mapping]
        mapping.extend(extra[SPILL_PAGES:])
        inputs.extend(selected)
        bank = bank[:BASE_STORAGE_PAGES * stride]
        physical = len(bank) // stride
    else:
        mapping = [128 + page for page in mapping]
    # The tag preserves byte-sized mapping and relocatable base assets.
    mapping.extend([128] * (first - len(mapping)))
    if len(mapping) != first or max(mapping) > 255:
        raise ValueError('invalid race page map')
    packed = [lo | hi << 8 for lo, hi in zip(mapping[::2], (mapping + [0])[1::2])]
    code.append('pub static RACE_PAGE_MAP:Buf<u16,' + str(len(packed))
                + '>=Buf::new([' + ','.join(map(str, packed)) + ']);')
    code.append(f'pub const RACE_AUDIO_PHYSICAL_PAGES:u16={physical};')
    if enabled:
        # Preserve rebuild provenance in the exported application snapshot.
        if (source / 'import.json').is_file():
            report = json.loads((source / 'import.json').read_text())
            archive = source / 'library' / 'originals'
            inputs.extend([source / 'import.json', archive / 'manifest.json',
                           archive / 'source-audio.json',
                           Path(__file__).with_name('import_race_audio.py')])
            selected = {layer['source'] for clip in report['clips'].values()
                        for layer in clip['render_layers']}
            inputs.extend(archive / name for name in sorted(selected))
            inputs = [path for path in inputs if path.is_file()]
        if len(bank) > 255 * PAGE * 2:
            raise ValueError('sound bank exceeds byte-sized page offsets')
        path = output / 'race.pcm'
        path.write_bytes(bank)
        code.append('#[asset(align=8192)] pub const RACE_PCM:AssetBytes='
                    f'AssetBytes::new(include_bytes!({json.dumps(path.as_posix())}));')
    else:
        code.append('pub const RACE_PCM:AssetBytes=AssetBytes{'
                    'first_sector:0,sector_count:0,byte_len_lo:0,byte_len_hi:0};')
    return '\n'.join(code) + '\n', inputs
