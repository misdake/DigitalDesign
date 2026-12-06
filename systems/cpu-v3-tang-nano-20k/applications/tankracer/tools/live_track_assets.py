"""Keep all archived track phases in shared immutable draw ranges."""
import struct
from pathlib import Path


PHASES = 40


def gather(assets, slots, tracks, original, source_draws, source_mesh, descriptor):
    assets.sources.add(Path(__file__))
    offsets = dict(descriptor["sector_pointers"])
    payloads = {}
    phases_by_track = {}
    for type_index in dict.fromkeys(slots):
        for side, variants in enumerate(tracks[type_index]):
            if len(variants) != PHASES:
                raise ValueError("each track requires forty archived phases")
            phases = []
            reference = None
            for model in variants:
                first, count, *meta = original[model]
                draws = []
                binding = []
                for first_mesh, length, *material in source_draws[first:first + count]:
                    packets = []
                    for entry in range(first_mesh, first_mesh + length):
                        directory = descriptor["directory_offset"] + entry * 4
                        sectors = struct.unpack_from("<H", source_mesh, directory + 2)[0]
                        offset = offsets[directory]
                        packet = bytes(source_mesh[offset:offset + (sectors + 1) * 128])
                        packets.append((sectors, packet))
                    payload = tuple(packets)
                    payloads.setdefault(payload, None)
                    draws.append((payload, material))
                    binding.append((length, material))
                signature = (meta, binding)
                if reference is None:
                    reference = signature
                elif reference != signature:
                    raise ValueError("track phases have different draw bindings or bounds")
                phases.append((meta, draws))
            phases_by_track[type_index, side] = phases
    return phases_by_track, payloads


def append(assets, slots, travel, gathered, textures, rows, draws, mesh, relocations):
    phases_by_track, payloads = gathered
    for packets in payloads:
        payloads[packets] = len(relocations)
        for sectors, packet in packets:
            directory = len(relocations) * 4
            struct.pack_into("<HH", mesh, directory, 0, sectors)
            relocations.append((directory, len(mesh)))
            mesh.extend(packet)
    models = {}
    first_model = len(rows) // 10
    for key, phases in phases_by_track.items():
        models[key] = (first_model + len(models), 5 * len(phases[0][1]))
        for meta, batches in phases:
            rows.extend(struct.pack("<5H", len(draws), len(batches), *meta))
            for packets, (texture, *material) in batches:
                draws.append((payloads[packets], len(packets), textures[texture], *material))
    if travel is None:
        travel = [0] * (len(slots) * 2)
    if len(travel) != len(slots) * 2:
        raise ValueError("expected one starting travel counter per track")
    assets.bytes("LIVE_TRACK_DATA", struct.pack(f"<{len(travel)}I", *travel))
    return [value for slot in slots for side in range(2) for value in models[slot, side]]


def keep_phase_zero(rows, first_track):
    # All forty consecutive draw groups remain selectable from the base row.
    # Only the base phase participates in model visibility and its descriptor cache.
    first = first_track * 16
    return rows[:first] + b"".join(rows[at:at + 16] for at in range(first, len(rows), PHASES * 16))
