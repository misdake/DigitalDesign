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


def bind_weapon_classes(scene, context_file, frame, require_resources):
    context = read_words(context_file)
    # The captured factory table retains class slots alongside colliders.
    # The constructor method IDs are independent of the fixture's class IDs.
    method_offsets = [scene[scene[6] + i * 4 + 3] for i in range(scene[4])]
    for header_field, constructor in ((5, 116), (6, 119), (46, 124)):
        classes = [i for i, offset in enumerate(method_offsets) if scene[offset] == constructor]
        if len(classes) != 1:
            raise ValueError(f'expected one recorded class for constructor {constructor}')
        context[header_field] = classes[0]
    mines = frame.get('mine_parameters')
    homing = frame.get('homing_mesh')
    if mines is not None and len(mines) == 18 and homing is not None:
        context[40:42] = words([homing])
        first = context[26]
        context[first:first + 18] = mines
    elif require_resources:
        raise ValueError('re-export this race state to capture weapon mesh bindings')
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


def fragment_rows(snapshot, out, catalog, pickup_ids, parent_ids):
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
        obj = row['object']
        if obj in pickup_ids:
            owner = pickup_ids.index(obj)
        elif obj in parent_ids:
            owner = 0x8000 | parent_ids.index(obj)
        else:
            raise ValueError(f'fragment object {obj} has no live binding')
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
        result += [owner, row['private'], row['mesh'] if row['mesh'] is not None else 65535,
                   row['active'], len(row['motion']), len(payload), stride] + lengths
        result += row['motion'] + payload
    return result


def player_frame_input(frame):
    control = [0] * 30
    control[0], control[2], control[3], control[26] = frame['raw_dt'], 1, 1, frame['before']['frame'] + 1
    control[27] = 257
    control[29] = (2 << 16) | (frame['input_bits'] & 511)
    camera = frame['before']['camera']
    return words(control), words(camera[0] + camera[2])


def frame_inputs(frame, host_decisions=False):
    before = frame['before']
    cars = before['vehicles']
    if [car['slot'] for car in cars] != [0, 2, 3, 4, 5, 6, 7, 8]:
        raise ValueError('expected eight cars in racer slot order')
    tanks = {e['id']: e for e in frame['trace'] if e['event'] == 'tank'}
    paths = {e['id']: e for e in frame['trace'] if e['event'] == 'opponent-path'}
    decisions = {e['id']: e for e in frame['trace'] if e['event'] == 'opponent-after-decisions'}
    if len(paths) != 7 or len(decisions) != 7:
        raise ValueError('every opponent must have a recorded decision boundary')
    owners = {}
    draws = {}
    fire_at = {}
    scopes = []
    for event in frame['trace']:
        kind = event['event']
        if kind == 'enter':
            phase, owner = event['phase'], event['owner']
            if host_decisions and phase == 'weapon' and scopes:
                parent, decider = scopes[-1]
                if parent == 'opponent-decisions':
                    ident = owners.get(decider)
                    if ident is None or decider != owner or ident in fire_at or paths[ident]['far']:
                        raise ValueError('weapon call does not match its opponent decision')
                    fire_at[ident] = draws.get(ident, 0)
                elif any(parent == 'opponent-decisions' for parent, _ in scopes):
                    raise ValueError('nested opponent weapon calls require an ordered event stream')
            scopes.append((phase, owner))
        elif kind == 'leave':
            scopes.pop()
        elif kind == 'opponent-path':
            owners[scopes[-1][1]] = event['id']
        elif kind == 'random' and event['shared'] and event['phase'] in (
                'opponent-visibility', 'opponent-decisions', 'opponent-tail', 'global-opponents'):
            if not host_decisions or event['phase'] != 'opponent-decisions' or scopes[-1][1] not in owners:
                raise ValueError('recorded AI random draws require ordered replay inputs')
            ident = owners[scopes[-1][1]]
            draws[ident] = draws.get(ident, 0) + 1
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
        if far and not host_decisions and ([x + ((v * frame['raw_dt']) >> 14) for x, v in zip(opponent['position'], opponent['velocity'])]
                    != following['position'] or opponent['velocity'] != following['velocity']):
            raise ValueError('recorded far route refresh requires a replay decision')
        flags = int(far) | (int(current['visible']) << 1)
        entry = current['input']
        if far and host_decisions:
            flags |= 4
            delta = [after - before for before, after in zip(opponent['position'], following['position'])]
            entry = delta + following['velocity'] + [0]
        draw_count = draws.get(ident, 0)
        if ident in fire_at:
            flags |= 8
            before_fire = fire_at[ident]
            after_fire = draw_count - before_fire
            if before_fire > 255 or after_fire > 255:
                raise ValueError('opponent fire exceeds the packed decision RNG counts')
            draw_count = before_fire | (after_fire << 8)
        commands.extend([flags, draw_count])
        commands.extend(words(entry + following['input']))
    control, view = player_frame_input(frame)
    return control, commands, view


def deformable_rows(snapshot, catalog, count):
    data = snapshot['deformable']
    authored = read_words(catalog / 'deform-bound.bin')
    packed = []
    at = 0
    for component in range(count):
        obj, vertices = authored[component * 40:component * 40 + 2]
        dirty, last_vehicle, timer, sampling_dirty, attached = data[at:at + 5]
        shape = data[at + 5:at + 5 + vertices * 3]
        if len(shape) != vertices * 3 or any(not -32768 <= word <= 32767 for word in shape):
            raise ValueError('invalid recorded deformable positions')
        if dirty not in (0, 1) or sampling_dirty not in (0, 1) or attached not in (0, 1):
            raise ValueError('invalid recorded deformable state')
        packed.extend([obj, vertices, *words([dirty, last_vehicle, timer]), sampling_dirty, attached])
        packed.extend(shape)
        at += 5 + len(shape)
    if at != len(data):
        raise ValueError('recording does not match the ENGLAND deformable catalog')
    return packed


def opponent_state(car, by_id):
    row = car['ai'].copy()
    if row[20]:
        row[21] = by_id[row[21]]
    return row


def install(path: Path, out: Path, catalog, context_file, spark_replay=None,
            *, host_replay=False, cold_start=False, native_ai=False):
    frame = json.loads(path.read_text())
    before = frame['before']
    after = frame.get('after_world')
    if frame['version'] != 1:
        raise ValueError('unsupported race asset version')
    if cold_start:
        if before['frame'] != 0 or after is not None or host_replay or spark_replay is not None:
            raise ValueError('cold race requires an authored frame-zero state')
    elif after is None or before['frame'] + 1 != after['frame']:
        raise ValueError('expected a verified race boundary')
    cars = before['vehicles']
    by_id = {car['id']: i for i, car in enumerate(cars)}
    clip = [frame, *frame.get('continuation', [])]
    if not 1 <= len(clip) <= 96 or (len(clip) > 1 and spark_replay is not None):
        raise ValueError('expected up to 96 race updates or a single spark qualification update')
    controls, commands, views = [], [], []
    if cold_start:
        control = [0] * 30
        control[0], control[2], control[29] = 33, 1, 2 << 16
        controls = words(control)
        views = words(before['camera'][0] + before['camera'][2])
    for offset, tick in enumerate([] if cold_start else clip):
        if (tick['sequence'] != frame['sequence'] + offset
                or tick['before']['frame'] != before['frame'] + offset
                or [car['id'] for car in tick['before']['vehicles']] != list(by_id)):
            raise ValueError('recorded race inputs must be contiguous with stable racer identities')
        try:
            if native_ai:
                control, view = player_frame_input(tick)
                decision = []
            else:
                control, decision, view = frame_inputs(tick, host_decisions=host_replay)
        except ValueError as error:
            raise ValueError(f'frame {tick["sequence"]}: {error}') from error
        controls.extend(control)
        commands.extend(decision)
        views.extend(view)
    source = 'race-start' if cold_start else 'recorded-frame'
    scene = read_words(path.with_name(f'{source}-scene.bin'))
    if scene[3] < 240 or scene[3] != before['scenery'][3]:
        raise ValueError('inconsistent recorded scene rows')
    bind_weapon_classes(scene, context_file, frame, native_ai)
    metadata = read_words(path.with_name(f'{source}-identity.bin'))
    remap_owners(metadata, 0, len(metadata), by_id)
    write(out / 'identity.bin', metadata)
    for name in ('live', 'lifetime'):
        data = path.with_name(f'{source}-{name}.bin').read_bytes()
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
    deform_count = len(read_words(out / 'deform-mesh-ids.bin'))
    race.extend(deformable_rows(before, out, deform_count))
    write(out / 'recorded-race.bin', race)
    if native_ai:
        if [car['slot'] for car in cars] != [0, 2, 3, 4, 5, 6, 7, 8]:
            raise ValueError('authored race has unexpected racer slots')
        if cars[0]['ai'] is not None or any(len(car['ai']) != 30 for car in cars[1:]):
            raise ValueError('authored race is missing opponent state')
        ai = [value for car in cars[1:] for value in opponent_state(car, by_id)]
        write(out / 'race-start-ai.bin', words(ai) + [car['rank'] for car in cars])
        if not cold_start:
            expected = []
            for car in after['vehicles'][1:]:
                expected += words(opponent_state(car, by_id) + car['controls'][:3])
                expected += [car['rank']]
            write(out / 'race-expected-ai.bin', expected)
        tuning = frame['opponent_tuning']
        if len(tuning) != 7 or any(len(row) != 80 for row in tuning):
            raise ValueError('authored race has malformed opponent tuning')
        hot = [frame['opponent_spacing_range'], *frame['opponent_shell_error']]
        hot += [row[column] for row in tuning for column in (71, 78, 79)]
        write(out / 'race-start-tuning.bin', words([value for row in tuning for value in row] + hot))
    else:
        write(out / 'recorded-commands.bin', commands)
    write(out / 'recorded-profiles.bin', profiles)
    write(out / 'recorded-meshes.bin', meshes)
    if not cold_start:
        write(out / 'recorded-before.bin', comparison(before, by_id))
    if spark_replay is not None:
        from spark_replay import qualification
        sine = struct.unpack('<20480h', (out / 'sine.i16.bin').read_bytes())
        frame['spark_qualification'] = qualification(spark_replay, frame, sine)
    if not cold_start:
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
    if not cold_start:
        player_after, weapon_start_after = player_rows(after, by_id)
        write(out / 'recorded-weapons-after.bin', [player_after[1]] + player_after[weapon_start_after:])
    write(out / 'clock-0.bin', before['clock'])
    write(out / 'world-view-0.bin', views)
    bindings = read_words(out / 'player-pickup-bindings.bin')[:30 * 26]
    parent_ids = read_words(out / 'player-parent-bindings.bin')[8::26]
    write(out / 'recorded-fragments.bin',
          fragment_rows(before, out, catalog, bindings[::26], parent_ids))
    if not cold_start:
        write(out / 'recorded-fragments-after.bin',
              fragment_rows(after, out, catalog, bindings[::26], parent_ids))
    flights_to_write = [('player-pickup-flights.bin', before)]
    if not cold_start:
        flights_to_write.append(('recorded-flights.bin', after))
    for filename, snapshot in flights_to_write:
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
