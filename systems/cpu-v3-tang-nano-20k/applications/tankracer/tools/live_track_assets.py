"""Keep the archived track draw ranges and store only animated native V words."""
import struct
from pathlib import Path


PHASES = 40
VERTEX_WORDS = 60
PATCH_WORDS = 80


def append(assets, slots, tracks, travel, original, source_draws, source_mesh,
           descriptor, textures, rows, draws, mesh, relocations):
    assets.sources.add(Path(__file__))
    offsets = dict(descriptor['sector_pointers'])

    def native_model(model):
        first, count, *meta = original[model]
        packets = []
        for index, length, *material in source_draws[first:first + count]:
            for entry in range(index, index + length):
                directory = descriptor['directory_offset'] + entry * 4
                offset = offsets[directory]
                size = (1 + struct.unpack_from('<H', source_mesh, directory + 2)[0]) * 128
                packets.append((material, source_mesh[offset:offset + size]))
        return meta, packets

    patches = []
    patch_starts = []
    for pair in tracks:
        for variants in pair:
            metadata, base = native_model(variants[0])
            animated = set()
            phases = []
            for model in variants:
                variant_metadata, variant = native_model(model)
                if metadata != variant_metadata:
                    raise ValueError('archived track phases have different bounds or phase masks')
                cursor = 0
                values = {}
                for (material, reference), (other, packet) in zip(base, variant, strict=True):
                    if material != other or len(packet) != len(reference) or packet[0] != reference[0]:
                        raise ValueError('archived track phases have different draw materials or topology')
                    remaining = bytearray(packet)
                    for vertex in range(packet[0]):
                        v = 138 + vertex * 12
                        values[(cursor + v) // 2] = struct.unpack_from('<H', packet, v)[0]
                        if packet[v:v + 2] != reference[v:v + 2]:
                            animated.add((cursor + v) // 2)
                        remaining[v:v + 2] = reference[v:v + 2]
                    if remaining != reference:
                        raise ValueError('archived track phases must differ only in native V words')
                    cursor += len(packet)
                phases.append(values)
            animated = sorted(animated)
            if len(animated) != VERTEX_WORDS:
                raise ValueError(f'expected {VERTEX_WORDS} animated track vertices, got {len(animated)}')
            patch_starts.append(len(patches))
            groups = {}
            for word in animated:
                base_v = phases[0][word] >> 8
                five_steps = phases[1][word] >> 8 == (base_v + 2) & 255
                for phase, values in enumerate(phases):
                    v = (base_v + (2 * (phase % 5) if five_steps else 32 * (phase & 7))) & 255
                    if values[word] != (v << 8) + 128 - (v >> 7):
                        raise ValueError('archived track V differs from its original phase rule')
                groups.setdefault((five_steps, base_v), []).append(word)
            local = [0, 0, max(animated)]
            for flat in (False, True):
                for (kind, base_v), offsets_for_v in sorted(groups.items()):
                    if kind == flat:
                        local.append(len(offsets_for_v) << 8 | base_v)
                        local.extend(offsets_for_v)
                local[int(flat)] = len(local)
            if len(local) > PATCH_WORDS or local[2] >= 16384:
                raise ValueError('track V groups exceed the patch record or page span')
            patches.extend(local + [0] * (PATCH_WORDS - len(local)))

    slot_words = []
    patch_base = len(slots) * 10
    for type_index in slots:
        for side, variants in enumerate(tracks[type_index]):
            first, count, *metadata = original[variants[0]]
            row = len(rows) // 10
            rows.extend(struct.pack('<5H', len(draws), count, *metadata))
            slot_words.extend((row, len(mesh) // 128, patch_base + patch_starts[type_index * 2 + side]))
            for index, length, texture, *material in source_draws[first:first + count]:
                draws.append((len(relocations), length, textures[texture], *material))
                for entry in range(index, index + length):
                    source = descriptor['directory_offset'] + entry * 4
                    offset = offsets[source]
                    sectors = struct.unpack_from('<H', source_mesh, source + 2)[0]
                    packet = source_mesh[offset:offset + (sectors + 1) * 128]
                    directory = len(relocations) * 4
                    struct.pack_into('<HH', mesh, directory, 0, sectors)
                    relocations.append((directory, len(mesh)))
                    mesh.extend(packet)
    if travel is None:
        travel = [0] * (len(slots) * 2)
    if len(travel) != len(slots) * 2:
        raise ValueError('expected one starting travel counter per track')
    payload = struct.pack(f'<{len(slot_words)}H{len(travel)}I{len(patches)}H',
                          *slot_words, *travel, *patches)
    assets.bytes('LIVE_TRACK_DATA', payload)
