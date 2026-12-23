//! Restore the pre-update owners and apply captured opponent decisions.
#![link_cseg = "frame"]
use super::*;

const DATA_START: u16 = 32;
const CORE_WORDS: u16 = 590;
const BINDING_WORDS: u16 = 268;
const CAR_WORDS: u16 = 1814;
pub const DECISION_WORDS: u16 = 30;

// Allocate once in the level frame. The mapped legacy rows remain valid for
// three owners, and the other five retain stable CPU addresses.
pub fn load(
    storage: &car_rows::Replay,
    state: &mut scene_parent::State,
    player: &mut player_world::Player,
    complete: &mut car_runtime::State,
    impacts: &mut impact::State,
    effects: &mut impact::Context,
) {
    let header: Buf<u16, 32> = Buf::new([0; 32]);
    read(
        header.as_array(),
        DRIVING_REPLAY_RACE,
        fix32::zero(),
        DATA_START,
    );
    state.map.seed = attitude::get(header.as_array(), 0);
    copy(state.map.noise.as_array(), at(header.as_array(), 2), 16);
    player.inventory = storage.inventory.as_array();
    if DRIVING_RACE && !DRIVING_LIVE_OPPONENTS {
        read(
            storage.commands.as_array(),
            DRIVING_REPLAY_COMMANDS,
            fix32::zero(),
            DRIVING_RACE_CARS * DECISION_WORDS,
        );
    }
    let mesh_page = driving_replay_mesh_page();
    let saved = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, mesh_page);
    }
    if DRIVING_REPLAY_MESHES.byte_len_hi != 0 || DRIVING_REPLAY_MESHES.byte_len_lo > DRIVING_MESH_BANK_BYTES {
        halt(0x7fa0);
    }
    read_mapped(
        car_runtime::ptr(0xc000),
        DRIVING_REPLAY_MESHES,
        0,
        DRIVING_REPLAY_MESHES.byte_len_lo / 2,
    );
    unsafe {
        write_dseg_page(3, complete.page);
    }
    copy(
        car_runtime::ptr(0xc000 + 10180),
        at(header.as_array(), 18),
        6,
    );
    let record: Buf<u16, 590> = Buf::new([0; 590]);
    let row = record.as_array();
    let mut cars = state.cars;
    let mut debris = storage.debris.as_array();
    let mut i = 0u16;
    while i < state.car_count {
        let offset = DATA_START + i * CAR_WORDS;
        read(row, DRIVING_REPLAY_RACE, fix32::from_words(offset, 0), CORE_WORDS);
        let car = &mut cars[i];
        driving::load_core(car, row, DRIVING_GUN_WORDS);
        // The core is now installed. Reuse the scratch for the owner bindings.
        read(
            row,
            DRIVING_REPLAY_RACE,
            fix32::from_words(offset + CORE_WORDS, 0),
            BINDING_WORDS,
        );
        car.entity = attitude::get(at(row, 54), 0);
        car.slot = row[56u16];
        car.player = row[57u16] != 0;
        car.visible = row[58u16] != 0;
        car.profile = i;
        car.blast = at(storage.ballast.as_array(), (i * 14) as i16);
        car.collision_profile = at(storage.bounds.as_array(), (i * 26) as i16);
        car.metadata = at(storage.metadata.as_array(), (i * 28) as i16);
        car.input = at(storage.input.as_array(), (i * 26) as i16);
        car.body_selection = at(storage.selection.as_array(), (i * 4) as i16);
        car.body_mesh = car_runtime::ptr(0xc000 + row[223u16]);
        car.body_vertices = row[224u16];
        car.body_faces = row[225u16];
        car.body_page = mesh_page;
        car.turret_mesh = car_runtime::ptr(0xc000 + row[226u16]);
        if i >= 3 {
            car.effects = at(storage.effects.as_array(), ((i - 3) * 956) as i16);
        }
        car.marker = at(player.auxiliary, (i * 36 + 32) as i16);
        copy(car.metadata, row, 28);
        copy(car.input, at(row, 28), 26);
        copy(car.blast, at(row, 59), 14);
        copy(car.collision_profile, at(row, 73), 26);
        copy(at(player.auxiliary, (i * 36) as i16), at(row, 99), 36);
        copy(at(complete.prefixes, (i * 50) as i16), at(row, 135), 50);
        copy(at(player.fields, (i * 30) as i16), at(row, 185), 30);
        copy(at(player.inventory, (i * 4) as i16), at(row, 215), 4);
        copy(car.body_selection, at(row, 219), 4);
        copy(
            at(player.hit_fields.as_array(), (i * 24) as i16),
            at(row, 229),
            24,
        );
        let mut model = player.hit_model.as_array();
        model[i * 7] = 1;
        model[i * 7 + 1] = 1;
        model[i * 7 + 2] = 1;
        model[i * 7 + 3] = 1;
        model[i * 7 + 4] = row[227u16];
        model[i * 7 + 5] = row[228u16];
        model[i * 7 + 6] = row[267u16];
        copy(
            at(player.collision_bounds.as_array(), (i * 14) as i16),
            at(row, 253),
            14,
        );
        read_mapped(
            car.effects,
            DRIVING_REPLAY_RACE,
            offset + CORE_WORDS + BINDING_WORDS,
            956,
        );
        complete.smoke_live.as_array()[i] = vehicle_smoke::live_mask(at(car.effects, 480));
        debris[i] = at(car.effects, 840).as_ptr().addr();
        i += 1;
    }
    complete.shared.owner_slots = state.car_count;
    complete.shared.owners.count = state.car_count;
    complete.shared.owners.rows = debris;
    complete.shared.owners.stride = 0;
    unsafe {
        write_dseg_page(3, saved);
    }
    let mut initial = reference(DRIVING_REPLAY_IMPACTS, fix32::zero(), 3166);
    frame_check::restore_impacts(impacts, effects, &mut initial);
    read(
        player.projectile_params.as_array(),
        DRIVING_REPLAY_WEAPON_PARAMS,
        fix32::zero(),
        61,
    );
    read(
        player.explosion_params.as_array(),
        DRIVING_REPLAY_WEAPON_PARAMS,
        fix32::from_words(61, 0),
        44,
    );
    restore_weapons(&player.weapons, DRIVING_REPLAY_WEAPONS);
    i = 0;
    while i < state.car_count {
        ground::prime(&mut cars[i].ground, &mut state.map);
        i += 1;
    }
}

// The common lines are initialized at level load. Reload each line that
// differs between models or contains steering and grip fields written in place.
// Both the source rows and the active profile have space for the last line.
pub fn load_profile(out: Array<u16>, owner: u16) {
    let asset = DRIVING_REPLAY_PROFILES;
    let word = owner * 704;
    let sector = asset.first_sector + (word >> 6);
    let offset = ((sector & 255) << 6) + (word & 63);
    if offset > 16384 - 704 || out.as_ptr().addr() & 15 != 0 {
        read(out, asset, fix32::from_words(word, 0), 695);
        return;
    }
    let saved = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, sector >> 8);
    }
    let input = Ptr::from_addr(0xc000 + offset);
    let output = out.as_ptr();
    let lines = unsafe { addr_of(&DRIVING_REPLAY_PROFILE_LINES).as_u16_array() };
    let mut i = 0u16;
    while i < DRIVING_REPLAY_PROFILE_LINE_COUNT {
        let word = lines[i] as i16;
        unsafe {
            dcache_line_copy(input.add(word), output.add(word));
        }
        i += 1;
    }
    dcache_wait();
    unsafe {
        write_dseg_page(3, saved);
    }
}

fn restore_weapons(weapons: &scene_creation::Weapons, asset: AssetBytes) {
    let header: Buf<u16, 2> = Buf::new([0; 2]);
    let h = header.as_array();
    let saved = read_dseg_page(3);
    read(h, asset, fix32::zero(), 1);
    let count = h[0u16];
    let mut cursor = 1u16;
    let mut i = 0u16;
    while i < count {
        read(h, asset, fix32::from_words(cursor, 0), 2);
        let object = h[0u16];
        let kind = h[1u16];
        if kind == 0 || kind > 4 || scene_creation::insert(weapons, object, kind) != fix32::zero() {
            halt(0x7fa2);
        }
        let page = scene_creation::page(
            weapons,
            kind,
            weapons.directory[object * weapons.directory_stride + 1],
        );
        unsafe {
            write_dseg_page(3, page);
        }
        let words = scene_creation::stride(kind);
        read_mapped(
            scene_creation::record(weapons, object, 3),
            asset,
            cursor + 2,
            words,
        );
        cursor += 2 + words;
        i += 1;
    }
    unsafe {
        write_dseg_page(3, saved);
    }
}

pub fn deformed_surfaces(mut components: Array<deform_contact::Component>) {
    let asset = DRIVING_REPLAY_RACE;
    let header: Buf<u16, 10> = Buf::new([0; 10]);
    let row = header.as_array();
    let saved = read_dseg_page(3);
    let mut cursor = DATA_START + DRIVING_RACE_CARS * CAR_WORDS;
    let mut i = 0u16;
    while i < DRIVING_DEFORM_COUNT {
        let component = &mut components[i];
        read(row, asset, fix32::from_words(cursor, 0), 10);
        if row[0u16] != component.object || row[1u16] != component.mesh.vertex_count {
            halt(0x7f42);
        }
        component.state.dirty = fix32::load_words(row, 2);
        component.state.last_vehicle = fix32::load_words(row, 4);
        component.state.sound_timer = fix32::load_words(row, 6);
        component.sampling.dirty = row[8u16];
        component.sampling.attached = row[9u16] != 0;
        let count = component.mesh.vertex_count * 3;
        if component.mesh.vertex_page != 65535 {
            unsafe { write_dseg_page(3, component.mesh.vertex_page) };
        }
        read_mapped(unsafe { component.mesh.vertices.as_ptr().as_u16_array() },
                    asset, cursor + 10, count);
        unsafe { write_dseg_page(3, saved) };
        cursor += 10 + count;
        i += 1;
    }
}

pub fn fragments(
    state: &mut scene_parent::State,
    pickups: &Pickups,
    world_page: u16,
    asset: AssetBytes,
    check: bool,
) {
    let scratch: Buf<u16, 10> = Buf::new([0; 10]);
    let row = scratch.as_array();
    read(row, asset, fix32::zero(), 4);
    let base = row[0u16];
    if base == 0 {
        return;
    }
    let extra = row[1u16];
    let free = row[2u16];
    let count = row[3u16];
    let store = &mut state.resources;
    if base + extra > store.capacity
        || free > extra
        || (check && (store.count != base + extra || store.free_count != free))
        || (!check && (store.count != base || store.free_count != 0))
    {
        halt(0x7fa4);
    }
    let size = (asset.byte_len_lo >> 1) | (asset.byte_len_hi << 15);
    let mut expected = reference(asset, fix32::zero(), size);
    let mut cursor = 4 + free;
    let model_data: Buf<u16, 8> = Buf::new([0; 8]);
    let mut id = base;
    while id < base + extra {
        read(row, asset, fix32::from_words(cursor, 0), 8);
        let source = row[0u16];
        let key = row[1u16];
        let mut slot = at(store.records, (id * 13) as i16);
        if check {
            if slot[0u16] & 1 != (source != 65535) as u16 {
                halt(0x7fa5);
            }
            expect_block(at(slot, 1), &mut expected, cursor + 2, 2);
            expect_block(at(slot, 4), &mut expected, cursor + 4, 4);
        } else {
            if source == 65535 {
                store.count += 1;
            } else {
                let model = mesh_catalog::model(&state.models, source, model_data.as_array());
                let installed = if key == 65535 {
                    scene_meshes::create(store, &model, false)
                } else {
                    scene_meshes::bind(store, key, &model)
                };
                if installed != fix32::from_words(id, 0) {
                    halt(0x7fa5);
                }
            }
            slot[1u16] = row[2u16];
            slot[2u16] = row[3u16];
            copy(at(slot, 4), at(row, 4), 4);
        }
        cursor += 8;
        id += 1;
    }
    if free != 0 {
        if check {
            expect_block(store.free, &mut expected, 4, free);
        } else {
            read(store.free, asset, fix32::from_words(4, 0), free);
            store.free_count = free;
        }
    }
    let saved = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, pickups.motion_page);
    }
    let mut i = 0u16;
    while i < count {
        read(row, asset, fix32::from_words(cursor, 0), 10);
        let owner = row[0u16];
        let private = row[1u16];
        let mesh = row[2u16];
        let motion_words = row[4u16];
        let payload_words = row[5u16];
        if private >= store.count
            || motion_words < 8
            || cursor + 10 + motion_words + payload_words > size
        {
            halt(0x7fa6);
        }
        let faces = (motion_words - 8) / 16;
        let view = scene_meshes::view(store, private, false);
        if !view.valid
            || view.page != pickups.motion_page
            || (motion_words - 8) % 16 != 0
            || view.mesh.center_stride != row[6u16]
            || payload_words
                != view.mesh.vertex_count * 3 + view.mesh.triangle_count + row[6u16] * 3
        {
            halt(0x7fa6);
        }
        let offset = if owner & 0x8000 != 0 {
            let index = owner & 0x7fff;
            if index >= state.actor_count {
                halt(0x7fa6);
            }
            let mut actors = state.actors;
            let fragments = &mut actors[index].fragments;
            if faces > fragments.motion_capacity || fragments.motion_page != view.page {
                halt(0x7fa6);
            }
            let offset = fragments.motion.header.as_ptr().addr() - 0xc000;
            unsafe { write_dseg_page(3, world_page) };
            let own_mesh = fragments.current_mesh;
            let own_active = fragments.active;
            if check {
                if own_mesh[0u16] != mesh || fragments.private_mesh.lo_bits() != private
                    || own_active[0u16] != row[3u16] || fragments.motion.count != faces
                {
                    halt(0x7fa6);
                }
            } else {
                let mut mesh_row = own_mesh;
                mesh_row[0u16] = mesh;
                mesh_row[1u16] = if mesh == 65535 { 65535 } else { 0 };
                let mut active_row = own_active;
                active_row[0u16] = row[3u16];
                fragments.private_mesh = fix32::from_words(private, 0);
                fragments.motion.count = faces;
            }
            unsafe { write_dseg_page(3, view.page) };
            offset
        } else {
            if owner >= 30 {
                halt(0x7fa6);
            }
            let mut binding = at(pickups.bindings, (owner * 26) as i16);
            if faces > binding[4u16] {
                halt(0x7fa6);
            }
            if check {
                if binding[6u16] != mesh || binding[8u16] != private
                    || binding[10u16] != row[3u16] || binding[11u16] != faces
                {
                    halt(0x7fa6);
                }
            } else {
                binding[6u16] = mesh;
                binding[7u16] = if mesh == 65535 { 65535 } else { 0 };
                binding[8u16] = private;
                binding[9u16] = 0;
                binding[10u16] = row[3u16];
                binding[11u16] = faces;
            }
            binding[5u16]
        };
        let motion = scene_fragments::motion(offset, faces);
        let payload = unsafe { view.mesh.vertices.as_ptr().as_u16_array() };
        if check {
            expect_block(motion.header, &mut expected, cursor + 10, motion_words);
            expect_block(
                payload,
                &mut expected,
                cursor + 10 + motion_words,
                payload_words,
            );
        } else {
            read_mapped(motion.header, asset, cursor + 10, motion_words);
            read_mapped(payload, asset, cursor + 10 + motion_words, payload_words);
        }
        expect_block(view.mesh.center_lengths, &mut expected, cursor + 7, 3);
        cursor += 10 + motion_words + payload_words;
        i += 1;
    }
    unsafe {
        write_dseg_page(3, saved);
    }
    if cursor != size {
        halt(0x7fa6);
    }
}

pub fn check_weapons(weapons: &scene_creation::Weapons, count: u16, asset: AssetBytes) {
    let size = (asset.byte_len_lo >> 1) | (asset.byte_len_hi << 15);
    let mut expected = reference(asset, fix32::zero(), size);
    let mut cursor = 1u16;
    let mut seen = 0u16;
    let mut object = 0u16;
    let saved = read_dseg_page(3);
    while object < count {
        let kind = scene_creation::component_kind(weapons, object);
        if kind != 0 {
            let slot = weapons.directory[object * weapons.directory_stride + 1];
            let page = scene_creation::page(weapons, kind, slot);
            let words = scene_creation::stride(kind);
            mark(0x5100 | kind);
            expect_word(object, &mut expected, cursor);
            expect_word(kind, &mut expected, cursor + 1);
            unsafe {
                write_dseg_page(3, page);
            }
            expect_block(
                scene_creation::record(weapons, object, 3),
                &mut expected,
                cursor + 2,
                words,
            );
            seen += 1;
            cursor += 2 + words;
        }
        object += 1;
    }
    expect_word(seen, &mut expected, 0);
    if cursor != size {
        halt(0x7fa3);
    }
    unsafe {
        write_dseg_page(3, saved);
    }
}

pub fn current(car: &mut driving::Car, command: Array<u16>) -> bool {
    car.visible = command[0u16] & 2 != 0;
    if !DRIVING_HOST_REPLAY || command[0u16] & 4 == 0 {
        copy(at(car.metadata, 2), at(command, 2), 14);
    }
    command[0u16] & 1 != 0
}

pub fn advance_far(car: &driving::Car, command: Array<u16>) -> bool {
    if !DRIVING_HOST_REPLAY || command[0u16] & 4 == 0 {
        return false;
    }
    let mut axis = 0u16;
    while axis < 6 {
        fix32::store_words(
            car.motion,
            18 + axis,
            fix32::load_words(car.motion, 18 + axis) + fix32::load_words(command, 2 + axis),
        );
        fix32::store_words(car.motion, axis, fix32::load_words(command, 8 + axis));
        axis += 2;
    }
    true
}

pub fn opponent_random(mut seed: fix32, mut count: u16) -> fix32 {
    while count != 0 {
        seed = random::next(seed);
        count -= 1;
    }
    seed
}

pub fn next(car: &driving::Car, command: Array<u16>) {
    copy(at(car.metadata, 2), at(command, 16), 14);
}

pub fn opponent_yaw(state: &scene_parent::State, input: Array<u16>, effects_page: u16) {
    let saved = read_dseg_page(3);
    unsafe { write_dseg_page(3, effects_page); }
    let mut owner = 0u16;
    while owner < state.car_count {
        let car = &state.cars[owner];
        if !car.player {
            fix32::store_words(car.effects, 912, integer::from_i16(input[owner] as i16));
        }
        owner += 1;
    }
    unsafe { write_dseg_page(3, saved); }
}

pub fn check(
    state: &mut scene_parent::State,
    player: &player_world::Player,
    impacts: &mut impact::State,
    effects: &mut impact::Context,
    asset: AssetBytes,
) {
    let mut expected = reference(asset, fix32::zero(), 5160);
    expect_value(state.map.seed, &mut expected, 0);
    let mut cars = state.cars;
    let mut i = 0u16;
    while i < state.car_count {
        mark(0x5000 | i);
        check_car(&mut cars[i], &mut expected, 2 + i * 590);
        let offset = 4728 + i * 34;
        expect_block(
            at(player.fields, (i * 30) as i16),
            &mut expected,
            offset,
            30,
        );
        expect_block(
            at(player.inventory, (i * 4) as i16),
            &mut expected,
            offset + 30,
            4,
        );
        expect_block(
            at(player.hit_fields.as_array(), (i * 24) as i16),
            &mut expected,
            5000 + i * 20,
            20,
        );
        i += 1;
    }
    mark(0x5008);
    expect_block(player.clock.as_array(), &mut expected, 4722, 6);
    let mut expected = reference(asset, fix32::from_words(4570, 0), 3166);
    frame_check::check_impacts(impacts, player.auxiliary, effects, &mut expected);
}

pub fn check_scene(
    state: &scene_parent::State,
    world: &scene_world::World,
    scene: &scene_query::Scene,
    live: Array<u16>,
    asset: AssetBytes,
) {
    let saved = read_dseg_page(3);
    let expected = ExpectedScene {
        asset,
        offset: fix32::from_words(7736, 0),
    };
    check_live(
        live,
        &state.lifetime,
        &state.runtime,
        world,
        scene,
        &expected,
    );
    unsafe {
        write_dseg_page(3, saved);
    }
}
