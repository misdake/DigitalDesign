//! Persistent authored pickups in the property page and one shared effects page.
#![link_cseg = "vehicle"]
use super::*;
pub const FLIGHT_WORD: u16 = 8200;
pub const FLIGHT_WORDS: u16 = 1620;
static PICKUP_MATERIALS: Buf<u16, 4> = Buf::new([5, 0, 6, 0]);
pub struct Pickups {
    pub enabled: bool,
    pub bindings: Array<u16>,
    pub dense_first: u16,
    pub flights: Array<u16>,
    pub airborne: Buf<u16, 30>,
    pub meta: Array<u16>,
    pub page: u16,
    pub motion_page: u16,
    pub effects_page: u16,
    pub quads: quad_pool::Pool,
    pub lines: Array<effect_pool::Pool>,
    pub sine: Array<i16>,
}
pub struct PickupContact {
    pub vehicle: scenery_contact::Vehicle,
    pub target: u16,
    pub own: u16,
    pub inventory: Array<u16>,
    pub mode: fix32,
    pub number: fix32,
    pub camera: Array<u16>,
}
pub fn pickup_index(store: &Pickups, object: u16) -> u16 {
    if !store.enabled {
        return 65535;
    }
    if store.dense_first != 65535 {
        if object >= store.dense_first && object - store.dense_first < 30 {
            return object - store.dense_first;
        }
        return 65535;
    }
    let mut i = 0u16;
    let mut selected = 65535u16;
    while i < 30 {
        if store.bindings[i * 26] == object {
            selected = i;
            break;
        }
        i += 1;
    }
    selected
}
fn pickup_actor(
    store: &Pickups,
    index: u16,
    components: &scenery_contact::Components,
    world: &scene_world::World,
    state: &scene_parent::State,
) -> scene_parent::Actor {
    let row = at(store.bindings, (index * 26) as i16);
    let mut actor =
        scene_auxiliaries::actor(row, components, world, &state.resources, store.motion_page);
    actor.kind = 3;
    actor.has_state = true;
    actor.state = at(store.flights, (index * 54) as i16);
    actor
}
fn save_pickup(actor: &scene_parent::Actor) {
    attitude::put(at(actor.definition, 8), 0, actor.fragments.private_mesh);
    let mut row = actor.definition;
    row[11u16] = actor.fragments.motion.count;
}

pub fn destroy_pickup(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    components: &scenery_contact::Components,
    store: &Pickups,
    entity: fix32,
) -> fix32 {
    spatial::select(&world.grid);
    let object = entities::handle(&state.lifetime.identities, entity);
    let index = pickup_index(store, object.lo_bits());
    if object.hi_bits() != 0 || index == 65535 {
        return integer::from_i16(-1);
    }
    let mut actor = pickup_actor(store, index, components, world, state);
    let status = scene_parent::destroy(scene, state, &mut world.grid, &mut actor, entity);
    save_pickup(&actor);
    status
}
pub fn pickup_contact(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    components: &scenery_contact::Components,
    store: &mut Pickups,
    frame: &PickupContact,
) -> fix32 {
    spatial::select(&world.grid);
    let selected = pickup_index(store, frame.target);
    if selected == 65535 {
        return integer::from_i16(-1);
    }
    let mut actor = pickup_actor(store, selected, components, world, state);
    let class = attitude::get(actor.properties, 0);
    if class < fix32::zero() || class >= fix32::from_words(scene.header[4u16], 0) {
        return integer::from_i16(-1);
    }
    let saved = attitude::get(state.runtime.slot, 0);
    attitude::put(state.runtime.slot, 0, integer::from_i16(24));
    let method = scene.method(class.lo_bits(), 24);
    let mut status = fix32::zero();
    if method.status == 4 {
        return integer::from_i16(-1);
    }
    if method.status == 2 {
        return status;
    }
    if method.status == 1 {
        if method.id != 115 {
            return integer::from_i16(-5);
        }
        let descriptor: Buf<u16, 8> = Buf::new([0; 8]);
        let row = actor.definition;
        let model = mesh_catalog::model(&state.models, row[2u16], descriptor.as_array());
        let result: Buf<u16, 2> = Buf::new([0; 2]);
        let nested: Buf<u16, 2> = Buf::new([0; 2]);
        let v = &frame.vehicle;
        let hit = scene_parent::Hit {
            method: 115,
            auxiliary: scene_fragments::Hit {
                row: at(components.records, (actor.fragments.id * 8) as i16),
                limit: components.work_limit,
                powerup: true,
                name: row[3u16],
                model_status: fix32::zero(),
                model: model,
                has_terrain: true,
                vehicle: v.entity,
                velocity: v.velocity,
                paired_tail: 0,
                has_paired_tail: false,
                result: nested.as_array(),
            },
            result: result.as_array(),
            forward: v.forward,
            minimum_turn: components.minimum_turn,
            maximum_turn: components.maximum_turn,
            current: frame.own,
            mode: frame.mode,
            dt: v.dt,
            sine: store.sine,
        };
        let mut collection = scene_pickups::Collection {
            inventory: frame.inventory,
            amounts: at(store.meta, 40),
            cooldown: at(state.cars[frame.own].suspension, 66),
            lights: pickup_light::State {
                banks: unsafe { Ptr::from_addr(0xc000).as_u16_array() },
            },
            context: pickup_light::Context {
                camera: frame.camera,
                materials: PICKUP_MATERIALS.as_array(),
                tuning: at(store.meta, 4),
                sine: store.sine,
            },
            quads: view_of(&mut store.quads),
            lines: store.lines,
            effects_page: store.effects_page,
            frame: frame.number,
            follow: state.cars[frame.own].player,
        };
        status = scene_pickups::collect(
            scene,
            state,
            &mut world.grid,
            &mut actor,
            &hit,
            &mut collection,
        );
        if RACE_AUDIO && status == fix32::zero() && frame.own == state.slots[0u16] {
            race_audio::pickup();
        }
        save_pickup(&actor);
    }
    if status == fix32::zero() {
        attitude::put(state.runtime.slot, 0, saved);
    }
    status
}
fn tick_pickup_fragments(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    components: &scenery_contact::Components,
    store: &Pickups,
    frame: &scenery_contact::Frame,
) -> fix32 {
    let selected = pickup_index(store, frame.object);
    let mut actor = pickup_actor(store, selected, components, world, state);
    let result: Buf<u16, 2> = Buf::new([0; 2]);
    let row = at(components.records, (frame.object * 8) as i16);
    let step = scene_parent::Frame {
        auxiliary: scene_fragments::Frame {
            entity: attitude::get(actor.fragments.collider, 0),
            dt: frame.dt,
            mode: fix32::zero(),
            sine: store.sine,
            result: result.as_array(),
        },
        result: result.as_array(),
        group: frame.number,
        player: at(state.cars[state.slots[0u16]].motion, 18),
        has_player: true,
        peer: frame.peer_basis,
        has_peer: frame.peer_valid,
        tuning: at(components.config, row[2u16] as i16),
        angle: components.tables.angle,
        inverse_cosine: unsafe { addr_of(&DRIVING_INVERSE_COSINE).as_i16_array() },
    };
    let status = scene_parent::auxiliary_tick(scene, state, &mut world.grid, &mut actor, &step);
    save_pickup(&actor);
    status
}
pub fn pickup_tick(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    components: &scenery_contact::Components,
    store: &Pickups,
    frame: &scenery_contact::Frame,
) -> fix32 {
    spatial::select(&world.grid);
    let selected = pickup_index(store, frame.object);
    let missing = fix32::from_words(65535, 65535);
    if selected == 65535 {
        return missing;
    }
    let definition = unsafe {
        store
            .bindings
            .as_ptr()
            .add((selected * 26) as i16)
            .as_u16_array()
    };
    let object = definition[0u16];
    let properties = unsafe {
        world
            .properties
            .as_ptr()
            .add((object * 16) as i16)
            .as_u16_array()
    };
    // A landed, fully revealed pickup only spins inside its visibility box.
    // Keep the external basis in sync even when the spin is culled.
    let collider = at(world.colliders, (object * 60) as i16);
    // Dormant pickups can only wake on the player entering their XZ box.
    // Keep flashing and active debris on the full path. A positive timer
    // is decremented once. On expiry the full path sees an already zero timer.
    if crate::LIVE_RACE_EFFECTS && properties[8u16] & 5 == 0 && definition[10u16] == 0 {
        let core = at(store.flights, (selected * 54) as i16);
        let player = at(state.cars[state.slots[0u16]].motion, 18);
        if powerup::waiting(core, at(collider, 2), player, frame.dt) {
            vehicle_pose::copy_basis(at(collider, 26), at(collider, 8));
            attitude::put(collider, 29, fix32::from_words(1, 0));
            return fix32::zero();
        }
    }
    if properties[8u16] & 9 == 9
        && store.airborne.as_array()[selected] == 0
        && !powerup::spin_visible(at(collider, 2), frame.camera, definition[24u16])
    {
        vehicle_pose::copy_basis(at(collider, 26), at(collider, 8));
        attitude::put(collider, 29, fix32::from_words(1, 0));
        return fix32::zero();
    }
    let class = attitude::get(properties, 0);
    if class < fix32::zero() || class >= fix32::from_words(scene.header[4u16], 0) {
        return missing;
    }
    let saved = attitude::get(state.runtime.slot, 0);
    attitude::put(state.runtime.slot, 0, fix32::from_words(12, 0));
    let method = scene.method(class.lo_bits(), 12);
    if method.status == 4 {
        return missing;
    }
    if method.status == 2 {
        return fix32::zero();
    }
    if method.status == 1 {
        if method.id != 114 {
            return fix32::from_words(65531, 65535);
        }
        let core = unsafe {
            store
                .flights
                .as_ptr()
                .add((selected * 54) as i16)
                .as_u16_array()
        };
        let collider_ptr = collider.as_ptr();
        let flight = powerup::State {
            core: core,
            parachute: unsafe { core.as_ptr().add(28).as_u16_array() },
        };
        let flags = unsafe { properties.as_ptr().add(8).as_u16_array() };
        let pose = powerup::Pose {
            basis: unsafe { collider_ptr.add(8).as_u16_array() },
            position: unsafe { collider_ptr.add(2).as_u16_array() },
        };
        let entity = attitude::get(collider, 0);
        let motion = powerup::Frame {
            dt: frame.dt,
            number: frame.number,
            entity: entity,
            player: unsafe {
                state.cars[state.slots[0u16]]
                    .motion
                    .as_ptr()
                    .add(18)
                    .as_u16_array()
            },
            camera: frame.camera,
            visibility: definition[24u16],
            auxiliary_active: definition[10u16] != 0,
            separation: attitude::get(store.meta, 0),
            diameter: attitude::get(store.meta, 1),
            sine: store.sine,
            angle: components.tables.angle,
        };
        let action = if race_timing::advance(store, selected, &flight, &pose, flags, &motion) {
            fix32::zero()
        } else {
            powerup::phase(&flight, &pose, flags, &motion, &mut state.map)
        };
        // The external basis is published even when the flight phase fails.
        let external_basis = unsafe { collider_ptr.add(26).as_u16_array() };
        vehicle_pose::copy_basis(external_basis, pose.basis);
        let activate = fix32::from_words(1, 0);
        attitude::put(collider, 29, activate);
        if action < fix32::zero() {
            return action;
        }
        if action == activate {
            let status =
                scene_pickups::activate(state, &mut world.grid, object, collider, unsafe {
                    definition.as_ptr().add(6).as_u16_array()
                });
            if status != fix32::zero() {
                return status;
            }
            race_timing::activate(store, selected, object, &flight, &pose, &motion);
        } else if action == fix32::from_words(2, 0) {
            let status = tick_pickup_fragments(scene, state, world, components, store, frame);
            if status != fix32::zero() {
                return status;
            }
        }
        powerup::finish_frame(&flight, flags, frame.dt);
    }
    attitude::put(state.runtime.slot, 0, saved);
    fix32::zero()
}
pub fn fade_pickups(store: &mut Pickups, car: &driving::Car, number: fix32, dt: fix32) -> fix32 {
    if !store.enabled {
        return fix32::zero();
    }
    let frame = pickup_light::Frame {
        target: car.entity,
        position: at(car.motion, 18),
        number: number,
        dt: dt,
    };
    let saved = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, store.effects_page);
    }
    let state = pickup_light::State {
        banks: unsafe { Ptr::from_addr(0xc000).as_u16_array() },
    };
    let status = pickup_light::fade(
        &state,
        &frame,
        at(store.meta, 4),
        &mut store.quads,
        &store.lines[0u16],
    );
    unsafe {
        write_dseg_page(3, saved);
    }
    status
}

// Vehicles skipped by the tick list or the rail path leave their existing
// light in world space. Age only the banks their vehicle tick did not handle.
pub fn fade_unupdated_pickups(
    store: &mut Pickups, identities: &entities::State, updated: u16, input: Array<u16>,
) -> fix32 {
    if !store.enabled {
        return fix32::zero();
    }
    let saved = read_dseg_page(3);
    unsafe { write_dseg_page(3, store.effects_page); }
    let banks = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    let mut index = 0u16;
    let mut status = fix32::zero();
    while index < 2 && status == fix32::zero() {
        let bank = at(banks, (index * 816) as i16);
        let entity = pickup_light::owner(bank);
        if entity >= fix32::zero() {
            let owner = entities::binding(identities, entity);
            if owner.kind != 2 || updated & (1u16 << owner.index.lo_bits()) == 0 {
                status = pickup_light::fade_without_vehicle(
                    bank, fix32::load_words(input, 52), fix32::load_words(input, 0),
                    at(store.meta, 4), &mut store.quads, &store.lines[0u16],
                );
            }
        }
        index += 1;
    }
    unsafe { write_dseg_page(3, saved); }
    status
}
