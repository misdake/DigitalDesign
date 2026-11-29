"""Pack a verified frame boundary for the ordinary RCC world entry point."""
import json
import struct
from pathlib import Path


def words(values):
    return [word for value in values for word in (value & 65535, (value >> 16) & 65535)]


def write(path, values):
    path.write_bytes(struct.pack(f'<{len(values)}H', *(v & 65535 for v in values)))


def read_words(path):
    data = path.read_bytes()
    return list(struct.unpack(f'<{len(data) // 2}H', data))


def bind_weapon_classes(scene, context_file):
    context = read_words(context_file)
    # The captured factory table retains class slots alongside colliders.
    # The constructor method IDs are independent of the fixture's class IDs.
    method_offsets = [scene[scene[6] + i * 4 + 3] for i in range(scene[4])]
    for header_field, constructor in ((5, 116), (6, 119), (46, 124)):
        classes = [i for i, offset in enumerate(method_offsets) if scene[offset] == constructor]
        if len(classes) != 1:
            raise ValueError(f'expected one recorded class for constructor {constructor}')
        context[header_field] = classes[0]
    write(context_file, context)


def remap_owners(metadata, start, length, by_id):
    for i in range(start + 12, start + length, 6):
        if (metadata[i] >> 2) & 7 == 2:
            metadata[i + 2] = by_id[metadata[i + 2]]


def comparison(snapshot, by_id):
    cars = snapshot['vehicles']
    encoded = words([snapshot['rng']]) + words([x for car in cars for x in car['core']])
    assert len(encoded) == 4722
    encoded += snapshot['clock']
    for car in cars:
        encoded += car['racer'] + words([car['weapon'][0]]) + [car['weapon'][1], 0]
    for car in cars:
        encoded += car['hit_counts'][0] + car['hit_counts'][1]
        for mesh in car['meshes'][:2]:
            encoded += [(mesh['revision'] >> shift) & 65535 for shift in (0, 16, 32, 48)]
    encoded += words(snapshot['impact_pool'])
    scenery = snapshot['scenery'].copy()
    remap_owners(scenery, scenery[5], scenery[6], by_id)
    return encoded + scenery


WEAPON_WORDS = {1: 640, 2: 48, 3: 706, 4: 86}


def player_rows(snapshot, by_id):
    player = snapshot['player'].copy()
    geometry_words = sum(
        3 * (len(car['meshes'][1]['vertices']) + len(car['meshes'][1]['indices']))
        for car in snapshot['vehicles'][:2]
    )
    head = 725 + geometry_words
    visible = head + 68
    for i in range(player[visible + 1]):
        index = visible + 68 + i * 2
        player[index] = by_id[player[index]]
    start = head + 68 + 86 + 250 + 120 + 430 + 1188
    cursor = start
    for _ in range(player[1]):
        cursor += 2 + WEAPON_WORDS[player[cursor + 1]]
    if cursor != len(player):
        raise ValueError('invalid recorded weapon rows')
    return player, start


def fragment_rows(snapshot, out, catalog, pickup_ids):
    fragments = snapshot.get('fragments')
    if fragments is None:
        scenery = snapshot['scenery']
        if any(scenery[i] & 128 for i in range(31, 24 + scenery[3] * 8, 8)):
            raise ValueError('re-export this frame to capture its active fragments')
        return [0, 0, 0, 0]
    base = read_words(out / 'player-mesh-catalog.bin')
    initial = base[2]
    slots = fragments['slots']
    if len(slots) < initial or len(slots) > 128:
        raise ValueError('recorded mesh directory has the wrong capacity')
    sources = catalog['auxiliary_sources']
    actors = fragments['actors']
    private = {r['private']: r['source'] for r in actors}
    names = {slot: name for name, slot in fragments['bindings']}
    free = fragments['free']
    result = [initial, len(slots) - initial, len(free), len(actors)] + free
    for ident in range(initial, len(slots)):
        present, hint, radius, revision = slots[ident]
        name = names.get(ident)
        if present and name is None and ident not in private:
            raise ValueError(f'mesh slot {ident} has no recorded fragment owner')
        source = sources[name or private[ident]] if present else 65535
        key = catalog['names'].index(name) if name is not None else 65535
        result += [source, key, hint, radius]
        result += [(revision >> shift) & 65535 for shift in (0, 16, 32, 48)]
    for row in actors:
        if row['object'] not in pickup_ids:
            raise ValueError(f'fragment object {row["object"]} requires a parent binding')
        source = base[7] + sources[row['source']] * 8
        vertices, faces, index_offset = base[source:source + 3]
        indices = sum(row['indices'], [])
        first_index = base[8] + index_offset
        if len(row['vertices']) != vertices or len(row['indices']) != faces or base[first_index:first_index + len(indices)] != indices:
            raise ValueError('fragment topology differs from the authored model')
        stride = max((len(c) for c in row['centers'] if c is not None), default=0)
        lengths = [len(c) if c is not None else 65535 for c in row['centers']]
        payload = sum(row['vertices'], []) + row['flags']
        payload += sum([(column or []) + [0] * (stride - len(column or [])) for column in row['centers']], [])
        result += [pickup_ids.index(row['object']), row['private'], row['mesh'] if row['mesh'] is not None else 65535,
                   row['active'], len(row['motion']), len(payload), stride] + lengths
        result += row['motion'] + payload
    return result


def frame_inputs(frame):
    before = frame['before']
    cars = before['vehicles']
    if [car['slot'] for car in cars] != [0, 2, 3, 4, 5, 6, 7, 8]:
        raise ValueError('expected eight cars in racer slot order')
    tanks = {e['id']: e for e in frame['trace'] if e['event'] == 'tank'}
    paths = {e['id']: e for e in frame['trace'] if e['event'] == 'opponent-path'}
    decisions = {e['id']: e for e in frame['trace'] if e['event'] == 'opponent-after-decisions'}
    if len(paths) != 7 or len(decisions) != 7:
        raise ValueError('every opponent must have a recorded decision boundary')
    if any(e.get('shared', False) and e.get('phase') in ('opponent-visibility', 'opponent-decisions', 'opponent-tail', 'global-opponents')
           for e in frame['trace']):
        raise ValueError('recorded AI random draws require ordered replay inputs')
    commands = []
    for car in cars:
        ident = car['id']
        opponent = paths.get(ident)
        current = tanks.get(ident, opponent)
        if current is None:
            raise ValueError('missing recorded actor entry')
        following = decisions.get(ident, current)
        far = opponent is not None and opponent['far']
        if opponent is not None and (car['visible'] != opponent['visible'] or car['far'] != far):
            raise ValueError('visibility transitions require opponent wake/rejoin replay')
        if far and ([x + ((v * frame['raw_dt']) >> 14) for x, v in zip(opponent['position'], opponent['velocity'])]
                    != following['position'] or opponent['velocity'] != following['velocity']):
            raise ValueError('recorded far route refresh requires a replay decision')
        commands.extend([int(far) | (int(current['visible']) << 1), 0])
        commands.extend(words(current['input'] + following['input']))
    control = [0] * 30
    control[0], control[2], control[3], control[26] = frame['raw_dt'], 1, 1, before['frame'] + 1
    control[27] = 257
    control[29] = (2 << 16) | (frame['input_bits'] & 511)
    return words(control), commands, words(before['camera'][0] + before['camera'][2])


def install(path: Path, out: Path, catalog, context_file, spark_replay=None):
    frame = json.loads(path.read_text())
    before, after = frame['before'], frame['after_world']
    if frame['version'] != 1 or before['frame'] + 1 != after['frame']:
        raise ValueError('expected a verified race boundary')
    cars = before['vehicles']
    by_id = {car['id']: i for i, car in enumerate(cars)}
    clip = [frame, *frame.get('continuation', [])]
    if not 1 <= len(clip) <= 96 or (len(clip) > 1 and spark_replay is not None):
        raise ValueError('expected up to 96 race updates or a single spark qualification update')
    controls, commands, views = [], [], []
    for offset, tick in enumerate(clip):
        if (tick['sequence'] != frame['sequence'] + offset
                or tick['before']['frame'] != before['frame'] + offset
                or [car['id'] for car in tick['before']['vehicles']] != list(by_id)):
            raise ValueError('recorded race inputs must be contiguous with stable racer identities')
        try:
            control, decision, view = frame_inputs(tick)
        except ValueError as error:
            raise ValueError(f'frame {tick["sequence"]}: {error}') from error
        controls.extend(control)
        commands.extend(decision)
        views.extend(view)
    scene = read_words(path.with_name('recorded-frame-scene.bin'))
    if scene[3] < 240 or scene[3] != before['scenery'][3]:
        raise ValueError('inconsistent recorded scene rows')
    bind_weapon_classes(scene, context_file)
    metadata = read_words(path.with_name('recorded-frame-identity.bin'))
    remap_owners(metadata, 0, len(metadata), by_id)
    write(out / 'identity.bin', metadata)
    for name in ('live', 'lifetime'):
        data = path.with_name(f'recorded-frame-{name}.bin').read_bytes()
        (out / ('scenery.bin' if name == 'live' else 'lifetime.bin')).write_bytes(data)

    race = words([before['rng']]) + before['noise'] + words(before['camera'][1])
    race.extend([0] * (32 - len(race)))
    meshes = []
    profiles = []
    for car in cars:
        collision = car['collision']
        row = words(car['core']) + car['metadata'] + car['input_state']
        row += words([car['entity']]) + [car['slot'], int(car['player']), int(car['visible'])]
        row += words(car['blast'])
        row += words([car['meshes'][0]['radius']] + sum(collision['bounds'], []) + sum(collision['overlap'], []))
        row += words([collision['impact_cooldown'], collision['timer']] + collision['tank_delta'] + collision['ground_delta'])
        row += sum(car['damage'], [])
        row += words([collision['material'], collision['deformable'] if collision['deformable'] is not None else -1,
                      collision['impact_accumulator'], collision['size'], collision['obstacle_impulse']])
        row += car['prefix'] + car['racer'] + words([car['weapon'][0]]) + [car['weapon'][1], 0]
        row += car['damage_vertices'][0]
        for mesh, selected in zip(car['meshes'], car['damage_vertices']):
            row += [len(meshes), len(mesh['vertices']), len(mesh['indices'])]
            meshes += selected + sum(mesh['vertices'], []) + sum(mesh['indices'], []) + sum(mesh['normals'], [])
        row += car['hit_counts'][0] + car['hit_counts'][1]
        for mesh in car['meshes'][:2]:
            row += [(mesh['revision'] >> shift) & 65535 for shift in (0, 16, 32, 48)]
        row += car['prefix'][16:20]
        row += words(sum(collision['projectile_bounds'], []) + [car['meshes'][0]['radius'] * 16])
        source_bounds = car['meshes'][0].get('source_bounds')
        if source_bounds is None:
            raise ValueError('re-export this frame to capture the explosion attachment extent')
        row.append(source_bounds[1][2])
        assert len(row) == 858
        row += car['effects']
        assert len(row) == 1814
        race += row
        profile = car['physics_profile']
        if len(profile) != 695:
            raise ValueError('unexpected recorded physics profile size')
        profiles += profile + [0] * 9
    write(out / 'recorded-race.bin', race)
    write(out / 'recorded-commands.bin', commands)
    write(out / 'recorded-profiles.bin', profiles)
    write(out / 'recorded-meshes.bin', meshes)
    write(out / 'recorded-before.bin', comparison(before, by_id))
    if spark_replay is not None:
        from spark_replay import qualification
        sine = struct.unpack('<20480h', (out / 'sine.i16.bin').read_bytes())
        checks = qualification(spark_replay, frame, sine)
        after = dict(after, impact_pool=checks.pop('expected_pool'))
        frame['spark_qualification'] = checks
    write(out / 'recorded-expected.bin', comparison(after, by_id))
    write(out / 'recorded-impacts.bin', [0] * 590 + words(before['impact_pool']))
    projectile, explosion = frame.get('projectile_parameters'), frame.get('explosion_parameters')
    if projectile is None or explosion is None or len(projectile) != 61 or len(explosion) != 44:
        raise ValueError('re-export this frame to capture its projectile and explosion parameters')
    write(out / 'recorded-weapon-params.bin', projectile + explosion)
    write(out / 'frames-0.bin', controls)
    write(out / 'recorded-scene.bin', scene)
    write(out / 'complete-initial-0.bin', before['effect_pool'])
    write(out / 'prefix-initial-0.bin', cars[0]['prefix'] + cars[1]['prefix'] + before['prefix_shared'])
    player, weapon_start = player_rows(before, by_id)
    fixed = player[:weapon_start]
    fixed[:2] = [weapon_start, 0]
    write(out / 'player-0.bin', fixed)
    write(out / 'recorded-weapons.bin', [player[1]] + player[weapon_start:])
    player_after, weapon_start_after = player_rows(after, by_id)
    write(out / 'recorded-weapons-after.bin', [player_after[1]] + player_after[weapon_start_after:])
    write(out / 'clock-0.bin', before['clock'])
    write(out / 'world-view-0.bin', views)
    bindings = read_words(out / 'player-pickup-bindings.bin')
    write(out / 'recorded-fragments.bin', fragment_rows(before, out, catalog, bindings[::26]))
    write(out / 'recorded-fragments-after.bin', fragment_rows(after, out, catalog, bindings[::26]))
    for filename, snapshot in (('player-pickup-flights.bin', before), ('recorded-flights.bin', after)):
        flights = dict(snapshot['pickup_flights'])
        if not flights.keys() <= set(bindings[::26]):
            raise ValueError('unknown recorded pickup owner')
        write(out / filename, words([x for i in bindings[::26] for x in flights.get(i, [0] * 27)]))
    case = read_words(out / 'cases.bin')
    case[0] = 8
    case[7:16] = [0, 65535, 1, 2, 3, 4, 5, 6, 7]
    case[16:18] = before['scenery'][13:15]
    case[20:24] = [len(clip), 1, 0, 65535]
    write(out / 'cases.bin', case)
    return frame
