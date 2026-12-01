//! Bounded source-answer reads and short-lived driving verification scratch.
#![link_cseg = "frame"]
use super::*;
pub struct Reference {
    pub asset: AssetBytes,
    pub offset: fix32,
    pub words: u16,
    pub block: u16,
    pub cache: Buf<u16, 64>,
}
pub fn reference(asset: AssetBytes, offset: fix32, words: u16) -> Reference {
    Reference {
        asset: asset,
        offset: offset,
        words: words,
        block: 65535,
        cache: Buf::new([0; 64]),
    }
}
pub fn reference_seek(expected: &mut Reference, asset: AssetBytes, offset: fix32, words: u16) {
    expected.asset = asset;
    expected.offset = offset;
    expected.words = words;
    expected.block = 65535;
}
pub fn word(expected: &mut Reference, index: u16) -> u16 {
    if index >= expected.words {
        halt(0x7f34);
    }
    let block = index & 65472;
    if block != expected.block {
        let mut count = expected.words - block;
        if count > 64 {
            count = 64;
        }
        read(
            expected.cache.as_array(),
            expected.asset,
            expected.offset + fix32::from_words(block, 0),
            count,
        );
        expected.block = block;
    }
    expected.cache[index - block]
}
fn value(expected: &mut Reference, index: u16) -> fix32 {
    let lo = word(expected, index * 2);
    fix32::from_words(lo, word(expected, index * 2 + 1))
}
pub fn expect_value(actual: fix32, expected: &mut Reference, index: u16) {
    if actual != value(expected, index) {
        unsafe {
            addr_of(&DRIVING_FIELD).write(0, index * 2);
        }
        halt(0x8000 + index * 2);
    }
}
pub fn expect_word(actual: u16, expected: &mut Reference, index: u16) {
    if actual != word(expected, index) {
        unsafe {
            addr_of(&DRIVING_FIELD).write(0, index);
        }
        halt(0x8000 + index);
    }
}
pub fn expect_block(actual: Array<u16>, expected: &mut Reference, base: u16, count: u16) {
    let mut i = 0u16;
    while i < count {
        if actual[i] != word(expected, base + i) {
            unsafe {
                addr_of(&DRIVING_FIELD).write(0, base + i);
            }
            halt(0x8000 + base + i);
        }
        i += 1;
    }
}
pub fn check_car(car: &mut driving::Car, expected: &mut Reference, base: u16) {
    if car.visible {
        expect_block(car.attitude, expected, base, 58);
        expect_block(car.suspension, expected, base + 58, 88);
    } else {
        // Packed diagnostic columns alias these authoritative fields. Read them
        // at capture time instead of copying state between update branches.
        expect_block(car.attitude, expected, base, 48);
        expect_value(attitude::get(car.drive, 14), expected, base / 2 + 24);
        expect_value(attitude::get(car.drive, 13), expected, base / 2 + 25);
        expect_block(at(car.attitude, 52), expected, base + 52, 6);
        expect_block(car.suspension, expected, base + 58, 88);
    }
    if car.visible && !DRIVING_RACE {
        expect_block(car.drive, expected, base + 146, 32);
    } else {
        // Later dispatches such as projectile hits can write live motion after
        // a visible car has published its drive-stage scratch.
        let mut i = 0u16;
        while i < 16 {
            let mut actual = attitude::get(car.drive, i);
            if i >= 3 && i < 6 {
                actual = attitude::get(car.attitude, 18 + i);
            } else if i == 9 {
                actual = attitude::get(car.motion, 15);
            } else if i == 12 {
                actual = attitude::get(car.motion, 14);
            }
            expect_value(actual, expected, base / 2 + 73 + i);
            i += 1;
        }
    }
    expect_block(car.motion, expected, base + 178, 32);
    expect_block(car.boost, expected, base + 210, 8);
    expect_block(car.tracks, expected, base + 218, 48);
    expect_block(
        unsafe { view_of(&mut car.ground).as_ptr().as_u16_array() },
        expected,
        base + 266,
        206,
    );
    expect_block(car.articulation.as_array(), expected, base + 472, 8);
    expect_block(car.lean.as_array(), expected, base + 480, 8);
    expect_block(car.hull.as_array(), expected, base + 488, 24);
    let mut i = 0u16;
    while i < 12 {
        expect_value(
            integer::from_i16(car.hull[24 + i] as i16),
            expected,
            base / 2 + 256 + i,
        );
        i += 1;
    }
    expect_value(
        fix32::from_words(car.hull[36u16], 0),
        expected,
        base / 2 + 268,
    );
    let mut ready = fix32::zero();
    if car.ready {
        ready = integer::from_i16(1);
    }
    expect_value(ready, expected, base / 2 + 269);
    expect_value(car.turret_z, expected, base / 2 + 270);
    i = 0;
    while i < DRIVING_GUN_WORDS {
        expect_value(integer::from_i16(car.gun[i]), expected, base / 2 + 271 + i);
        i += 1;
    }
}
fn check_mesh(target: &damage::Target, expected: &mut Reference, flags: u16, vertices: u16) {
    let mut i = 0u16;
    while i < 10 {
        expect_value(fix32::from_words(target.state[i], 0), expected, flags + i);
        i += 1;
    }
    let saved = read_dseg_page(3);
    if target.mesh.page != 65535 && target.mesh.page != saved {
        unsafe {
            write_dseg_page(3, target.mesh.page);
        }
    }
    i = 0;
    while i < DRIVING_BODY_VERTICES * 3 {
        expect_value(
            integer::from_i16(target.mesh.vertices[i]),
            expected,
            vertices + i,
        );
        i += 1;
    }
    i = 0;
    while i < DRIVING_BODY_FACES * 3 {
        expect_value(
            integer::from_i16(target.mesh.normals[i]),
            expected,
            vertices + DRIVING_BODY_VERTICES * 3 + i,
        );
        i += 1;
    }
    if unsafe { Ptr::from_addr(0xc000 + car_runtime::BODY_END_WORD - 1).read(0) } != 0x38b1 {
        halt(0x7f5a);
    }
    if read_dseg_page(3) != saved {
        unsafe {
            write_dseg_page(3, saved);
        }
    }
}
pub fn check_surfaces(components: Array<deform_contact::Component>, expected: &mut Reference) {
    let mut i = 0u16;
    let mut offset = 0u16;
    while i < DRIVING_DEFORM_COUNT {
        let c = &components[i];
        expect_value(c.state.dirty, expected, offset);
        expect_value(c.state.last_vehicle, expected, offset + 1);
        expect_value(c.state.sound_timer, expected, offset + 2);
        expect_value(fix32::from_words(c.sampling.dirty, 0), expected, offset + 3);
        let mut attached = fix32::zero();
        if c.sampling.attached {
            attached = integer::from_i16(1);
        }
        expect_value(attached, expected, offset + 4);
        offset += 5;
        let saved_page = read_dseg_page(3);
        if c.mesh.vertex_page != 65535 {
            unsafe {
                write_dseg_page(3, c.mesh.vertex_page);
            }
        }
        let mut j = 0u16;
        while j < c.mesh.vertex_count * 3 {
            expect_value(integer::from_i16(c.mesh.vertices[j]), expected, offset);
            offset += 1;
            j += 1;
        }
        unsafe {
            write_dseg_page(3, saved_page);
        }
        i += 1;
    }
    if offset != DRIVING_SURFACE_VALUES {
        halt(0x7f10);
    }
}
// Compare every canonical impact word while retaining only one particle row.
pub fn check_impacts(
    state: &mut impact::State,
    cooldown: Array<u16>,
    context: &mut impact::Context,
    expected: &mut Reference,
) {
    let mut i = 0u16;
    while i < 4 {
        expect_value(fix32::zero(), expected, 295 + i);
        i += 1;
    }
    expect_value(attitude::get(context.seed, 0), expected, 299);
    expect_value(state.next, expected, 300);
    expect_value(attitude::get(cooldown, 0), expected, 301);
    expect_value(context.pool.count, expected, 302);
    let saved = effect_pool::select(&context.pool);
    let guards = unsafe { Ptr::from_addr(0x8000).as_u16_array() };
    if guards[IMPACT_LINES_WORD - 1] != 0x1a4b
        || guards[IMPACT_LINES_WORD + IMPACT_LINE_WORDS] != 0x4b1a
        || guards[IMPACT_BATCHES_WORD - 1] != 0x5b6c
        || guards[IMPACT_GUARD_WORD] != 0x6c5b
    {
        halt(0x7f5a);
    }
    // Slots zero and one are also reached through quad 160. Check their
    // complete aliased records, and all markers and colors, exactly.
    expect_block(context.pool.lines, expected, 606, 32);
    let mut line = 2u16;
    while line < 100 {
        let base = 606 + line * 16;
        let coordinates = at(context.pool.lines, (line * 16) as i16);
        let mut coord = 0u16;
        while coord < 6 {
            let actual = attitude::get(coordinates, coord);
            let want = value(expected, (base >> 1) + coord);
            if actual != want && (actual == effect_pool::free() || want == effect_pool::free()
                || (actual != want + integer::from_i16(1) && actual != want - integer::from_i16(1))) {
                expect_value(actual, expected, (base >> 1) + coord);
            }
            coord += 1;
        }
        expect_block(at(coordinates, 12), expected, base + 12, 4);
        line += 1;
    }
    effect_pool::restore(saved);
    expect_block(
        unsafe { view_of(&mut context.pool.overflow).as_ptr().as_u16_array() },
        expected,
        2206,
        16,
    );
    expect_block(context.pool.exhausted, expected, 2222, 16);
    let row: Buf<u16, 22> = Buf::new([0; 22]);
    let mut cursor = 2238u16;
    let batch_page = impact::select(state);
    i = 0;
    while i < 4 {
        let batch = &mut state.batches[i];
        impact_capture::write_batch(batch, row.as_array());
        expect_block(row.as_array(), expected, cursor, 12);
        cursor += 12;
        let mut j = 0u16;
        while j < 10 {
            impact_capture::write_particle(&mut batch.particles[j], row.as_array());
            expect_block(row.as_array(), expected, cursor, 22);
            cursor += 22;
            j += 1;
        }
        i += 1;
    }
    effect_pool::restore(batch_page);
}
pub fn check_spark_rows(rows: Array<u16>) {
    let low = driving_spark_low();
    let high = driving_spark_high();
    let lower = low.as_array();
    let upper = high.as_array();
    let mut slot = 0u16;
    while slot < 4 {
        let at = slot * 16;
        let key = lower[at];
        if rows[at] != key {
            halt(0x7f8a);
        }
        if key != 65535 {
            let mut i = 1u16;
            while i < 10 {
                if rows[at + i] != lower[at + i] {
                    halt(0x7f8b);
                }
                i += 1;
            }
            while i < 16 {
                let index = at + i;
                let lo = fix32::load_words(lower, index);
                let hi = fix32::load_words(upper, index);
                let coordinate = fix32::load_words(rows, at + i);
                if coordinate < lo || coordinate > hi {
                    halt(0x7f8c);
                }
                i += 2;
            }
        }
        slot += 1;
    }
}

#[inline(never)]
pub fn check_snapshot(
    actors: Array<driving::Car>,
    aux: Array<u16>,
    peers: &tank_response::World,
    impacts: &mut impact::State,
    effects: &mut impact::Context,
    expected: &mut Reference,
) {
    let mut actors = actors;
    check_car(&mut actors[0u16], expected, 0);
    check_car(&mut actors[1u16], expected, 3566);
    check_impacts(
        impacts,
        peers.vehicles[0u16].impact.cooldown,
        effects,
        expected,
    );
    check_mesh(&peers.vehicles[0u16].damage, expected, 1583, 1596);
    check_mesh(&peers.vehicles[1u16].damage, expected, 2086, 2096);
    expect_value(attitude::get(aux, 1), expected, 1779);
    expect_value(attitude::get(aux, 18), expected, 2078);
    expect_value(attitude::get(aux, 19), expected, 2079);
    let mut i = 0u16;
    while i < 3 {
        expect_value(attitude::get(aux, 5 + i), expected, 1593 + i);
        expect_value(attitude::get(aux, 2 + i), expected, 1780 + i);
        expect_value(attitude::get(aux, 20 + i), expected, 2080 + i);
        expect_value(attitude::get(aux, 23 + i), expected, 2083 + i);
        expect_value(attitude::get(aux, 13 + i), expected, 2279 + i);
        expect_value(attitude::get(aux, 31 + i), expected, 2282 + i);
        i += 1;
    }
    expect_value(attitude::get(aux, 16), expected, 2286);
    expect_value(attitude::get(aux, 17), expected, 2287);
    expect_value(attitude::get(aux, 34), expected, 2288);
    expect_value(attitude::get(aux, 35), expected, 2289);
    if attitude::get(effects.seed, 0) != value(expected, DRIVING_STATE_VALUES) {
        unsafe {
            addr_of(&DRIVING_FIELD).write(0, DRIVING_STATE_VALUES * 2);
        }
        halt(0x7f05);
    }
}

// Resume independently owned live state; derived car views are already bound.
// This runs outside the measured physical update and never copies answer frames.
pub fn restore_snapshot(
    mut actors: Array<driving::Car>,
    aux: Array<u16>,
    player: &player_world::Player,
    impacts: &mut impact::State,
    effects: &mut impact::Context,
    saved: &mut Reference,
) {
    restore_impacts(impacts, effects, saved);
    let mut i = 0u16;
    while i < 2 {
        let target = collision_car(&mut actors[i], player, i, at(aux, (i * 36) as i16));
        let mut flags = 1583u16;
        let mut vertices = 1596u16;
        if i != 0 {
            flags = 2086;
            vertices = 2096;
        }
        let mut state = target.damage.state;
        let mut k = 0u16;
        while k < 10 {
            state[k] = value(saved, flags + k).lo_bits();
            k += 1;
        }
        let previous = read_dseg_page(3);
        unsafe {
            write_dseg_page(3, target.damage.mesh.page);
        }
        let mut mesh = target.damage.mesh;
        k = 0;
        while k < DRIVING_BODY_VERTICES * 3 {
            mesh.vertices[k] = value(saved, vertices + k).lo_bits() as i16;
            k += 1;
        }
        k = 0;
        while k < DRIVING_BODY_FACES * 3 {
            mesh.normals[k] =
                value(saved, vertices + DRIVING_BODY_VERTICES * 3 + k).lo_bits() as i16;
            k += 1;
        }
        unsafe {
            write_dseg_page(3, previous);
        }
        i += 1;
    }
}

pub fn restore_impacts(
    impacts: &mut impact::State,
    effects: &mut impact::Context,
    saved: &mut Reference,
) {
    impacts.next = value(saved, 300);
    attitude::put(effects.seed, 0, value(saved, 299));
    effects.pool.count = value(saved, 302);
    let page = effect_pool::select(&effects.pool);
    read(
        effects.pool.lines,
        saved.asset,
        fix32::from_words(606, 0),
        1600,
    );
    effect_pool::restore(page);
    read(
        unsafe { view_of(&mut effects.pool.overflow).as_ptr().as_u16_array() },
        saved.asset,
        fix32::from_words(2206, 0),
        16,
    );
    read(
        effects.pool.exhausted,
        saved.asset,
        fix32::from_words(2222, 0),
        16,
    );
    let row: Buf<u16, 22> = Buf::new([0; 22]);
    let mut cursor = 2238u16;
    let page = impact::select(impacts);
    let mut i = 0u16;
    while i < 4 {
        read(
            row.as_array(),
            saved.asset,
            fix32::from_words(cursor, 0),
            12,
        );
        cursor += 12;
        let b = &mut impacts.batches[i];
        b.kind = attitude::get(row.as_array(), 0);
        b.corner = attitude::get(row.as_array(), 1);
        b.owner = attitude::get(row.as_array(), 2);
        b.active = attitude::get(row.as_array(), 3) != fix32::zero();
        b.age = attitude::get(row.as_array(), 4);
        b.frame = attitude::get(row.as_array(), 5);
        let mut j = 0u16;
        while j < 10 {
            read(
                row.as_array(),
                saved.asset,
                fix32::from_words(cursor, 0),
                22,
            );
            cursor += 22;
            let p = &mut b.particles[j];
            p.distance[0u16] = attitude::get(row.as_array(), 0).lo_bits() as i16;
            p.distance[1u16] = attitude::get(row.as_array(), 1).lo_bits() as i16;
            copy(p.speed.as_array(), at(row.as_array(), 4), 4);
            copy(p.pitch.as_array(), at(row.as_array(), 8), 4);
            copy(p.yaw.as_array(), at(row.as_array(), 12), 4);
            p.line = attitude::get(row.as_array(), 8);
            copy(p.colors.as_array(), at(row.as_array(), 18), 4);
            if b.active {
                impact::restore_direction(p, effects.sine);
            }
            j += 1;
        }
        i += 1;
    }
    effect_pool::restore(page);
}
