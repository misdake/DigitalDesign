//! Ordered world update over persistent game-owned storage.
#![link_cseg = "frame"]
use super::*;

// The ordered pass has already resolved and range-checked this binding.
pub struct ObjectTick {
    pub frame: Array<u16>,
    pub entity: fix32,
    pub object: u16,
}

impl ObjectTick {
    // The scene polls dormant actors on the low bits of the frame number.
    pub fn phase(&self) -> u16 {
        self.entity.lo_bits() ^ self.frame[52u16]
    }
}

// These views are bound once after construction. They borrow the existing
// owners in place; frame updates neither clone state nor install callbacks.
pub struct Runtime {
    pub parents: Array<scene_parent::State>,
    pub players: Array<player_world::Player>,
    pub pickups: Array<Pickups>,
    pub vehicles: Array<car_runtime::State>,
    pub impacts: Array<impact::State>,
    pub effects: Array<impact::Context>,
    pub surface: Array<deformation::Surface>,
    pub prefix_shared: Array<prefix::Shared>,
    pub components: Array<scenery_contact::Components>,
    pub parent_data: Array<u16>,
    pub deform: Array<deform_contact::Component>,
    pub camera: Array<u16>,
    pub prefix_config: Array<u16>,
    pub prefixes: Array<prefix::State>,
    pub profiles: Array<driving::Config>,
    pub events: Array<u16>,
    pub peer_controls: Array<u16>,
    pub catalog_scratch: Array<u16>,
    pub inverse_cosine: Array<i16>,
    pub entity_limit: u16,
    pub deform_count: u16,
    pub scenery_enabled: bool,
    pub deformation_enabled: bool,
    pub player_enabled: bool,
    pub prefix_enabled: bool,
    pub multiple_vehicles: bool,
}

pub struct Frame {
    pub input: Array<u16>,
    pub decisions: Array<u16>,
    pub ordered: bool,
    pub finishing: bool,
}

fn peer_basis(
    components: &scenery_contact::Components,
    object: u16,
    state: &scene_parent::State,
    world: &scene_world::World,
) -> Array<u16> {
    let row = object * 8;
    let kind = components.records[row];
    let properties = object * 16;
    if (kind == 1 || kind == 3)
        && fix32::load_words(world.properties, properties + 6) != fix32::zero()
        && world.properties[properties + 8] & 2 != 0
    {
        let source = at(components.state, components.records[row + 1] as i16);
        let peer = tick_binding(&state.lifetime.identities, fix32::load_words(source, 8));
        if peer.kind == 2 && peer.index < state.car_count {
            return state.cars[peer.index].attitude;
        }
        if peer.kind == 1 && peer.index < world.count {
            return at(world.colliders, (peer.index * 60 + 8) as i16);
        }
        halt(0x7f19);
    }
    state.cars[state.slots[0u16]].attitude
}

// Live scenery installs three-word identities. Resolve the current row
// after each dispatch: callbacks can recycle IDs or change a binding.
struct TickBinding {
    kind: u16,
    index: u16,
}

fn tick_binding(ids: &entities::State, id: fix32) -> TickBinding {
    if id.hi_bits() != 0
        || id.lo_bits() >= ids.header[0u16]
        || ids.row_words != entities::PACKED_ROWS
    {
        return TickBinding { kind: 0, index: 0 };
    }
    let word = id.lo_bits() * entities::PACKED_ROWS;
    let flags = ids.rows[word];
    let kind = if flags & 1 != 0 { (flags >> 2) & 7 } else { 0 };
    TickBinding {
        kind,
        index: ids.rows[word + 1],
    }
}

struct ParentContact {
    frame: Array<u16>,
    owner: u16,
    parent_data: Array<u16>,
    catalog_scratch: Array<u16>,
    components: Array<scenery_contact::Components>,
    sine: Array<i16>,
}

// Parent resolution can build a mesh model and nest a fragment hit. Only
// parent collisions need this scratch; ordinary queries stay in the tick.
#[inline(never)]
fn parent_contact(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    scenery: &mut scene_world::World,
    v: &scenery_contact::Vehicle,
    selected: u16,
    input: &ParentContact,
) -> fix32 {
    let mut actors = state.actors;
    let actor = &mut actors[selected];
    let class = fix32::load_words(actor.properties, 0);
    let mut status = integer::from_i16(-1);
    if class >= fix32::zero() && class < fix32::from_words(scene.header[4u16], 0) {
        let saved = fix32::load_words(state.runtime.slot, 0);
        fix32::store_words(state.runtime.slot, 0, integer::from_i16(24));
        let method = scene.method(class.lo_bits(), 24);
        if method.status == 0 {
            status = fix32::zero();
            fix32::store_words(state.runtime.slot, 0, saved);
        } else if method.status == 2 {
            status = fix32::zero();
        } else if method.status == 1 {
            let row = at(input.parent_data, (8 + selected * 26) as i16);
            let mut model = scene_meshes::empty_model();
            if row[2u16] != 65535 {
                model = mesh_catalog::model(&state.models, row[2u16], input.catalog_scratch);
            }
            let result: Buf<u16, 2> = Buf::new([0; 2]);
            let nested: Buf<u16, 2> = Buf::new([0; 2]);
            let call = scene_parent::Hit {
                method: method.id,
                auxiliary: scene_fragments::Hit {
                    row: at(
                        input.components[0u16].records,
                        (actor.fragments.id * 8) as i16,
                    ),
                    limit: input.components[0u16].work_limit,
                    powerup: false,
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
                minimum_turn: input.components[0u16].minimum_turn,
                maximum_turn: input.components[0u16].maximum_turn,
                current: input.owner,
                mode: fix32::load_words(input.frame, 2),
                dt: fix32::load_words(input.frame, 0),
                sine: input.sine,
            };
            status = scene_parent::hit(scene, state, &mut scenery.grid, actor, &call);
            if status == fix32::zero() {
                fix32::store_words(state.runtime.slot, 0, saved);
            }
        }
    }
    status
}

struct SceneryImpact {
    frame: Array<u16>,
    own: u16,
    sine: Array<i16>,
}

#[inline(never)]
fn dispatch_scenery_hit(
    runtime: &Runtime,
    scene: &scene_query::Scene,
    scenery: &mut scene_world::World,
    v: scenery_contact::Vehicle,
    hit: &object_query::Hit,
    step: &SceneryImpact,
) -> fix32 {
    let data = step.frame;
    let own = step.own;
    let object = hit.object.lo_bits();
    let mut parent_rows = runtime.parents;
    let mut player_rows = runtime.players;
    let mut pickup_rows = runtime.pickups;
    let state = &mut parent_rows[0u16];
    let player = &mut player_rows[0u16];
    let pickups = &mut pickup_rows[0u16];
    let components = &runtime.components[0u16];
    let selected = driving_parent_index(object);
    if scene_creation::component_kind(&player.weapons, object) == 2 {
        weapon_mines::contact(scene, state, scenery, player, data, object)
    } else if pickup_index(pickups, object) != 65535 {
        let call = PickupContact {
            vehicle: v,
            target: object,
            own: own,
            inventory: at(player.inventory, (own * 4) as i16),
            mode: fix32::load_words(data, 2),
            number: if runtime.player_enabled {
                fix32::load_words(data, 52)
            } else {
                fix32::zero()
            },
            camera: runtime.camera,
        };
        pickup_contact(scene, state, scenery, components, pickups, &call)
    } else if selected == 65535 {
        scenery_contact::method(&v, scene, scenery, components, &mut state.runtime, hit)
    } else {
        let contact = ParentContact {
            frame: data,
            owner: own,
            parent_data: runtime.parent_data,
            catalog_scratch: runtime.catalog_scratch,
            components: runtime.components,
            sine: step.sine,
        };
        parent_contact(scene, state, scenery, &v, selected, &contact)
    }
}

pub fn tick(
    runtime: &mut Runtime,
    c: &driving::Config,
    scene: &scene_query::Scene,
    scenery: &mut scene_world::World,
    frame: &Frame,
    peers: &mut tank_response::World,
) {
    let record = frame.input;
    let mut parent_rows = runtime.parents;
    let state = &mut parent_rows[0u16];
    let mut player_rows = runtime.players;
    let player = &mut player_rows[0u16];
    let mut pickup_rows = runtime.pickups;
    let pickups = &mut pickup_rows[0u16];
    let mut vehicle_rows = runtime.vehicles;
    let complete = &mut vehicle_rows[0u16];
    let mut impact_rows = runtime.impacts;
    let impacts = &mut impact_rows[0u16];
    let mut effect_rows = runtime.effects;
    let effects = &mut effect_rows[0u16];
    let mut surface_rows = runtime.surface;
    let surface = &mut surface_rows[0u16];
    let prefix_shared = &runtime.prefix_shared[0u16];
    let components = &runtime.components[0u16];
    let mut actors = state.cars;
    let mut parent_actors = state.actors;
    let mut deform = runtime.deform;
    let aux = player.auxiliary;
    let mut geo = peers.geometry;
    let saved_slot = fix32::load_words(state.runtime.slot, 0);
    let mut pass = lifecycle::begin(&state.runtime.ticks, components.work_limit);
    let mut updated_pickups = 0u16;
    loop {
        let mut data = record;
        let mut own = data[55u16];
        let mut far_opponent = false;
        if frame.ordered {
            let progress = lifecycle::prepare(&mut state.runtime.ticks, &mut pass);
            if progress == 0 {
                break;
            }
            if progress != 1 {
                halt(0x7f1e);
            }
            let identity = tick_binding(&state.lifetime.identities, pass.current);
            if identity.kind == 1 {
                let entity = pass.current;
                if entity.hi_bits() != 0 || entity.lo_bits() >= runtime.entity_limit {
                    halt(0x7f15);
                }
                let object = identity.index;
                if object >= scenery.count {
                    halt(0x7f16);
                }
                spatial::select(&scenery.grid);
                let mut status = fix32::zero();
                let tick = ObjectTick {
                    frame: data,
                    entity,
                    object,
                };
                let weapon = scene_creation::component_kind(&player.weapons, object);
                if weapon != 0 {
                    status = weapon_world::tick(scene, state, scenery, player, &tick, weapon);
                } else if scene_ambient_world::contains(object) {
                    status = scene_ambient_world::tick(scene, state, scenery, player, &tick);
                } else if scene_flock_world::contains(object) {
                    status = scene_flock_world::tick(scene, state, scenery, player, &tick);
                } else if scene_trains::contains(object) {
                    status = scene_trains::tick(scene, state, scenery, player, &tick);
                } else if weapon_emitters::contains(object) {
                    status = weapon_emitters::tick(scene, state, scenery, player, &tick);
                } else {
                    let frame = scenery_contact::Frame {
                        object: object,
                        dt: fix32::load_words(data, 0),
                        number: if runtime.player_enabled {
                            fix32::load_words(data, 52)
                        } else {
                            fix32::zero()
                        },
                        camera: runtime.camera,
                        peer_basis: peer_basis(components, object, state, scenery),
                        peer_valid: true,
                    };
                    let selected = driving_parent_index(object);
                    if pickup_index(pickups, object) != 65535 {
                        status = pickup_tick(scene, state, scenery, components, pickups, &frame);
                    } else if selected == 65535 {
                        status = scenery_contact::tick(
                            scene,
                            scenery,
                            components,
                            &mut state.runtime,
                            &mut state.map,
                            &frame,
                        );
                    } else {
                        let actor = &mut parent_actors[selected];
                        let row = at(components.records, (object * 8) as i16);
                        let result: Buf<u16, 2> = Buf::new([0; 2]);
                        let nested: Buf<u16, 2> = Buf::new([0; 2]);
                        let tick = scene_parent::Frame {
                            auxiliary: scene_fragments::Frame {
                                entity: entity,
                                dt: fix32::load_words(data, 0),
                                mode: fix32::load_words(data, 2),
                                sine: c.sine,
                                result: nested.as_array(),
                            },
                            result: result.as_array(),
                            group: frame.number,
                            player: at(actors[state.slots[0u16]].motion, 18),
                            has_player: true,
                            peer: frame.peer_basis,
                            has_peer: frame.peer_valid,
                            tuning: at(components.config, row[2u16] as i16),
                            angle: c.angle,
                            inverse_cosine: runtime.inverse_cosine,
                        };
                        status = scene_parent::tick(scene, state, &mut scenery.grid, actor, &tick);
                    }
                }
                if status != fix32::zero() {
                    unsafe {
                        addr_of(&DRIVING_FIELD).write(0, object);
                    }
                    mark(0x4000 | (-status).lo_bits());
                    halt(0x7f17);
                }
                frame_output::scene_changed(object);
                lifecycle::resume(&mut pass, &state.runtime.ticks);
                continue;
            }
            let id = identity.index;
            if identity.kind != 2 || id >= state.car_count {
                halt(0x7f13);
            }
            own = id;
            if DRIVING_RACE && !DRIVING_LIVE_OPPONENTS && own != state.slots[0u16] {
                let decision = at(
                    frame.decisions,
                    (own * recorded_race::DECISION_WORDS) as i16,
                );
                if recorded_race::current(&mut actors[own], decision) {
                    if !recorded_race::advance_far(&actors[own], decision)
                        && fix32::load_words(player.fields, own * 30 + 26) != fix32::zero()
                    {
                        finish_drive::advance_rail(
                            at(actors[own].motion, 18),
                            actors[own].motion,
                            fix32::load_words(record, 0),
                        );
                    }
                    if DRIVING_HOST_REPLAY && decision[1u16] != 0 {
                        state.map.seed =
                            recorded_race::opponent_random(state.map.seed, decision[1u16]);
                    }
                    recorded_race::next(&actors[own], decision);
                    if fix32::load_words(player.fields, own * 30 + 26) != fix32::zero()
                        && finish_driver::progress(state, scenery, player, own, true)
                            != fix32::zero()
                    {
                        halt(0x7fa1);
                    }
                    lifecycle::resume(&mut pass, &state.runtime.ticks);
                    continue;
                }
            }
            if DRIVING_LIVE_OPPONENTS && own != state.slots[0u16] {
                let mut driver = finish_driver::opponent(player, state.slots[0u16], own, record);
                driver.tank_profile = c.spring;
                driver.rank = finish_driver::update_rank(state, player, own);
                let status =
                    finish_driver::before_driver(scene, state, scenery, player, complete, &driver);
                if status < fix32::zero() {
                    unsafe {
                        addr_of(&DRIVING_FIELD).write(0, (-status).lo_bits());
                    }
                    halt(0x7fb1);
                }
                far_opponent = status != fix32::zero();
                if far_opponent && own != data[55u16] && own != state.slots[0u16] {
                    if !runtime.multiple_vehicles {
                        halt(0x7f74);
                    }
                    // The rail tick uses the original dt and the live racer
                    // start flag. It never consumes Tank controls or physics tuning.
                    let driver = finish_driver::opponent(player, state.slots[0u16], own, data);
                    let active = fix32::load_words(player.fields, actors[own].owner * 30 + 26)
                        != fix32::zero();
                    fix32::store_words(state.runtime.slot, 0, integer::from_i16(12));
                    let status =
                        finish_driver::after_rail_driver(state, scenery, player, &driver, active);
                    if status != fix32::zero() {
                        unsafe {
                            addr_of(&DRIVING_FIELD).write(0, (-status).lo_bits());
                        }
                        halt(0x7fb2);
                    }
                    fix32::store_words(state.runtime.slot, 0, saved_slot);
                    lifecycle::resume(&mut pass, &state.runtime.ticks);
                    continue;
                }
            }
            if own != data[55u16] || player.finish_stage >= 2 {
                if !runtime.multiple_vehicles {
                    halt(0x7f74);
                }
                player_world::tank_input(&actors[own], player, record, runtime.peer_controls);
                data = runtime.peer_controls;
            }
            fix32::store_words(state.runtime.slot, 0, integer::from_i16(12));
        }
        if !(DRIVING_LIVE_INPUT && DRIVING_LIVE_OPPONENTS)
            && own == state.slots[0u16]
            && player.finish_stage == 0
            && fix32::load_words(player.fields, own * 30 + 24) == integer::from_i16(3)
        {
            let entity = finish_world::entity(state);
            if entity >= fix32::zero() {
                if finish_world::transfer(state, player, complete, pickups, own, entity)
                    != fix32::zero()
                {
                    halt(0x7f98);
                }
                own = 2;
                fix32::store_words(state.runtime.slot, 0, integer::from_i16(12));
                player_world::tank_input(&actors[own], player, record, runtime.peer_controls);
                data = runtime.peer_controls;
                peers.geometry_count = state.car_count;
                peers.vehicle_count = state.car_count;
                // Finish takeover is the only tick that changes a vehicle's
                // collision bindings. The ordinary descriptors borrow live rows.
                let mut peer_rows = peers.vehicles;
                let mut peer = 0u16;
                while peer < state.car_count {
                    peer_rows[peer] =
                        collision_car(&mut actors[peer], player, peer, at(aux, (peer * 36) as i16));
                    peer += 1;
                }
            }
        }
        let finishing = player.finish_stage != 0 && own == state.slots[0u16];
        let mut far_finish = false;
        if finishing {
            let mut status = fix32::zero();
            if DRIVING_LIVE_INPUT && DRIVING_LIVE_OPPONENTS {
                let driver = finish_driver::Driver::finish(own, data);
                status =
                    finish_driver::before_driver(scene, state, scenery, player, complete, &driver);
            } else {
                status = finish_driver::before(scene, state, scenery, player, complete, data);
            }
            if status < fix32::zero() {
                unsafe {
                    addr_of(&DRIVING_FIELD).write(0, (-status).lo_bits());
                }
                halt(0x7f99);
            }
            far_finish = status == integer::from_i16(1);
            attitude::put(
                data,
                27,
                fix32::from_words(256 | actors[own].visible as u16, own),
            );
        }
        let mut profile = 0u16;
        if DRIVING_EIGHT_CARS {
            if !DRIVING_LIVE_OPPONENTS || own == state.slots[0u16] {
                recorded_race::load_profile(c.spring, own);
            }
        } else {
            profile = actors[own].profile;
        }
        let c = &runtime.profiles[profile];
        let keys = data[58u16] & 511;
        let visibility = data[54u16];
        if visibility & 256 != 0 {
            actors[own].visible = visibility & 1 != 0;
        }
        if data[59u16] & 2 != 0 {
            if !actors[own].player {
                halt(0x7f62);
            }
            let status = player_world::prepare(scene, state, scenery, complete, player, data);
            if status != fix32::zero() {
                unsafe {
                    addr_of(&DRIVING_FIELD).write(0, status.lo_bits());
                }
                halt(0x7f62);
            }
        } else if data[59u16] & 1 != 0 {
            if !complete.enabled {
                halt(0x7f57);
            }
            let status = player_input::sample(complete, &mut actors[own], c, data);
            if status != fix32::zero() {
                unsafe {
                    addr_of(&DRIVING_FIELD).write(0, status.lo_bits());
                }
                halt(0x7f58);
            }
        }
        if RACE_AUDIO && own == state.slots[0u16] {
            race_audio::input(data);
        }
        if !far_finish && !far_opponent {
            updated_pickups |= 1u16 << own;
            if complete.enabled && !actors[own].visible {
                let status = car_runtime::inactive(
                    complete,
                    &mut actors[own],
                    c,
                    &car_runtime::InactiveFrame {
                        input: data,
                        primary: state.slots[0u16],
                        identities: view_of(&mut state.lifetime.identities),
                        opponent_rows: player.opponent_state,
                        finishing,
                        effects_page: player.weapons.effect_page,
                        ground: view_of(&mut state.map),
                    },
                    scenery,
                    effects,
                );
                if status != fix32::zero() {
                    unsafe {
                        addr_of(&DRIVING_FIELD).write(0, status.lo_bits());
                    }
                    halt(0x7f55);
                }
            } else {
                if runtime.prefix_enabled {
                    let prefix_page = read_dseg_page(3);
                    if complete.enabled {
                        unsafe {
                            write_dseg_page(3, complete.page);
                        }
                        copy(
                            runtime.camera,
                            unsafe { Ptr::from_addr(0xc000 + 10174).as_u16_array() },
                            6,
                        );
                    }
                    if complete.enabled {
                        let fields = actors[own].input;
                        fix32::store_words(c.drive, 4, fix32::load_words(fields, 6));
                    }
                    let step = prefix::Frame {
                        dt: fix32::load_words(data, 0),
                        number: fix32::load_words(data, 52),
                        active: fix32::load_words(data, 6) != fix32::zero(),
                        player: actors[own].player,
                        entity: actors[own].entity,
                        camera: runtime.camera,
                        sine: c.sine,
                    };
                    let status = prefix::prepare(
                        &runtime.prefixes[own],
                        prefix_shared,
                        &step,
                        runtime.prefix_config,
                        scene,
                        &state.lifetime.identities,
                    );
                    if RACE_AUDIO && own == state.slots[0u16] {
                        race_audio::prepare(
                            fix32::load_words(runtime.prefixes[own].core, 4),
                            fix32::load_words(runtime.prefixes[own].spin, 0),
                            fix32::load_words(runtime.prefixes[own].spin, 14),
                        );
                    }
                    if complete.enabled {
                        car_runtime::publish_prefix(
                            &actors[own],
                            c,
                            &runtime.prefixes[own],
                            at(player.hit_fields.as_array(), (own * 24 + 20) as i16),
                        );
                    }
                    unsafe {
                        write_dseg_page(3, prefix_page);
                    }
                    if status != fix32::zero() {
                        halt(0x7f50);
                    }
                    fix32::store_words(data, 32, fix32::load_words(actors[own].boost, 6));
                    fix32::store_words(data, 34, fix32::load_words(actors[own].boost, 0));
                    fix32::store_words(data, 36, fix32::load_words(actors[own].boost, 2));
                } else {
                    // The raw physics fixture uses the low command word;
                    // its transport owner is outside the boost input.
                    let command = fix32::load_words(data, 54);
                    fix32::store_words(data, 54, fix32::from_words(command.lo_bits(), 0));
                    vehicle::boost(actors[own].boost, c.drive, data);
                    fix32::store_words(data, 54, command);
                }
                let gun_before: Buf<u16, 5> = Buf::new([0; 5]);
                if runtime.player_enabled {
                    let car = &actors[own];
                    let tail = player_tail::State {
                        gun: car.gun,
                        binding: car.gun_binding,
                        fields: unsafe { Ptr::from_addr(0).as_u16_array() },
                    };
                    player_tail::capture(&tail, gun_before.as_array());
                }
                mark(2);
                let actor_aux = at(aux, (own * 36) as i16);
                let attached = fix32::load_words(actor_aux, 28);
                let selected =
                    deform_contact::attached(deform, runtime.deform_count, scenery, attached);
                let mut status = 0u16;
                if selected == 65535 {
                    if attached != fix32::from_words(65535, 65535) {
                        halt(0x7f0d);
                    }
                    status = driving::contact_and_power(
                        &mut actors[own],
                        c,
                        &mut state.map,
                        data,
                        runtime.events,
                        surface,
                    );
                } else {
                    if !deform_contact::refresh(&mut deform[selected], false) {
                        halt(0x7f43);
                    }
                    status = driving::contact_and_power(
                        &mut actors[own],
                        c,
                        &mut state.map,
                        data,
                        runtime.events,
                        &mut deform[selected].sampling,
                    );
                }
                if status != 0 {
                    unsafe {
                        addr_of(&DRIVING_FIELD).write(0, status);
                    }
                    halt(0x7f04);
                }
                if runtime.scenery_enabled {
                    let car = &mut actors[own];
                    let before = vec3::load_words(car.motion, 0);
                    let v = scenery_contact::Vehicle {
                        entity: car.entity,
                        position: at(car.motion, 6),
                        previous: at(car.motion, 12),
                        base_position: at(car.motion, 18),
                        velocity: car.motion,
                        forward: fix32::load_words(car.drive, 4),
                        reference: car.attitude,
                        external: car.attitude,
                        has_external: true,
                        counters: at(actor_aux, 30),
                        dt: fix32::load_words(data, 0),
                        mode: fix32::load_words(data, 2),
                    };
                    let mut hit = object_query::hit_zero();
                    let mut status = scenery_contact::query(&v, scenery, components, &mut hit);
                    if status == integer::from_i16(1) {
                        let step = SceneryImpact {
                            frame: data,
                            own,
                            sine: c.sine,
                        };
                        status = dispatch_scenery_hit(runtime, scene, scenery, v, &hit, &step);
                    }
                    if status != fix32::zero() {
                        halt(0x7f14);
                    }
                    if hit.code != fix32::zero() && hit.object.hi_bits() == 0 {
                        frame_output::scene_changed(hit.object.lo_bits());
                    }
                    // The fresh hit row stays untouched on a geometric miss.
                    // A threshold-only bounce still changes velocity and sets code.
                    let mut distance = fix32::zero();
                    if hit.code != fix32::zero() {
                        let delta = vec3::load_words(car.motion, 0) - before;
                        distance = integer::distance_xyz(delta.x(), delta.y(), delta.z());
                    }
                    fix32::store_words(actor_aux, 34, distance);
                }
                effects.frame = attitude::get(data, 26);
                let position = at(actors[own].motion, 18);
                let radius = fmul_lo32(
                    fix32::load_words(actors[own].collision_profile, 0),
                    fix32::from_words(64, 0),
                );
                let x = fix32::load_words(position, 0);
                let z = fix32::load_words(position, 4);
                let min_x = x - radius;
                let max_x = x + radius;
                let min_z = z - radius;
                let max_z = z + radius;
                let mut peer = 0u16;
                let mut views = peers.vehicles;
                let mut nearby = false;
                while peer < state.car_count {
                    if peer != own {
                        let car = &mut actors[peer];
                        let peer_position = at(car.motion, 18);
                        let px = fix32::load_words(peer_position, 0);
                        let pz = fix32::load_words(peer_position, 4);
                        if car.ready && px > min_x && px < max_x && pz > min_z && pz < max_z {
                            query_car(car, &mut geo[peer], peers.present, complete.enabled);
                            views[peer].impact.forward = fix32::load_words(car.drive, 4);
                            nearby = true;
                        } else {
                            // A rejected slot still participates in alias validation.
                            geo[peer].ready = fix32::zero();
                        }
                    }
                    peer += 1;
                }
                let car = &mut actors[own];
                let status = if nearby
                    || peers.geometry_count != state.car_count
                    || peers.vehicle_count != state.car_count
                {
                    query_car(car, &mut geo[own], peers.present, complete.enabled);
                    views[own].impact.forward = fix32::load_words(car.drive, 4);
                    let env = tank_response::Environment {
                        mode: fix32::load_words(data, 2),
                        dt: fix32::load_words(data, 0),
                        separation_limit: fix32::zero(),
                    };
                    tank_response::cars(own, peers, &env, impacts, effects)
                } else {
                    let mut active = peers.present[car.owner] != 0 && car.visible;
                    if active && complete.enabled {
                        let saved = read_dseg_page(3);
                        unsafe {
                            write_dseg_page(3, DRIVING_PICKUP_EFFECTS.first_sector() >> 8);
                        }
                        active = fix32::load_words(car.effects, 950) == fix32::zero();
                        unsafe {
                            write_dseg_page(3, saved);
                        }
                    }
                    tank_response::no_candidate(own, car.slot, active, peers)
                };
                if status != fix32::zero() {
                    unsafe {
                        addr_of(&DRIVING_FIELD).write(0, status.lo_bits());
                    }
                    halt(0x7f0a);
                }
                let car = &mut actors[own];
                let current = &mut views[own];
                current.impact.forward = fix32::load_words(car.drive, 4);
                let mut contact = deform_contact::Vehicle {
                    component_count: runtime.deform_count,
                    position: at(car.motion, 6),
                    base_position: at(car.motion, 18),
                    previous: at(car.motion, 12),
                    velocity: car.motion,
                    material: at(actor_aux, 26),
                    attached: at(actor_aux, 28),
                    accumulator: at(actor_aux, 30),
                    corners: at(car.suspension, 4),
                    corner_stride: 6,
                    player: car.player,
                    mode: fix32::load_words(data, 2),
                    dt: fix32::load_words(data, 0),
                    current_slot: state.runtime.slot,
                    impact: current.impact,
                };
                if runtime.deformation_enabled {
                    let status = deform_contact::respond(
                        &mut contact,
                        scene,
                        scenery,
                        deform,
                        impacts,
                        effects,
                    );
                    if status != fix32::zero() {
                        unsafe {
                            addr_of(&DRIVING_FIELD).write(0, status.lo_bits());
                        }
                        halt(0x7f0e);
                    }
                }
                let mut response = ground_response::State {
                    velocity: car.motion,
                    angular: at(car.attitude, 42),
                    points: unsafe { car.ground.points.as_array().as_ptr().as_u16_array() },
                    springs: car.suspension,
                    position: at(car.motion, 18),
                    delta: at(actor_aux, 10),
                    impact: contact.impact,
                    damage: current.damage,
                    mode: fix32::load_words(data, 2),
                };
                let status = ground_response::step(&mut response, impacts, effects);
                if RACE_AUDIO && own == state.slots[0u16] {
                    race_audio::contact(actor_aux, fix32::load_words(car.motion, 26));
                } else if RACE_RATE_AUDIO {
                    race_audio::contact_at(
                        actor_aux,
                        fix32::load_words(car.motion, 26),
                        at(car.motion, 18),
                    );
                }
                if status != 0 {
                    unsafe {
                        addr_of(&DRIVING_FIELD).write(0, status);
                    }
                    halt(0x7f07);
                }
                if complete.enabled {
                    let motion_status =
                        car_runtime::advance(complete, car, c, data, &mut response.impact, effects);
                    if runtime.player_enabled {
                        let post = player_world::finish(
                            state,
                            player,
                            data,
                            gun_before.as_array(),
                            keys,
                            motion_status == fix32::zero(),
                        );
                        if post != fix32::zero() {
                            unsafe {
                                addr_of(&DRIVING_FIELD).write(0, post.lo_bits());
                            }
                            halt(0x7f68);
                        }
                    }
                    if motion_status != fix32::zero() {
                        unsafe {
                            addr_of(&DRIVING_FIELD).write(0, motion_status.lo_bits());
                        }
                        halt(0x7f52);
                    }
                } else {
                    let status = driving::integrate_and_pose(car, c, data);
                    if status != 0 {
                        unsafe {
                            addr_of(&DRIVING_FIELD).write(0, status);
                        }
                        halt(0x7f08);
                    }
                    if fade_pickups(
                        pickups,
                        car,
                        fix32::load_words(data, 52),
                        fix32::load_words(data, 0),
                    ) != fix32::zero()
                    {
                        halt(0x7f50);
                    }
                    let status = impact::tick(
                        impacts,
                        &mut response.impact,
                        fix32::load_words(data, 0),
                        effects,
                    );
                    if status != 0 {
                        unsafe {
                            addr_of(&DRIVING_FIELD).write(0, status);
                        }
                        halt(0x7f09);
                    }
                    driving::finish(car, data);
                }
                if RACE_RATE_AUDIO && own != state.slots[0u16] {
                    race_audio::nearby(own, car.drive, car.motion);
                }
            }
        }
        if finishing {
            let driver = finish_driver::Driver::finish(own, data);
            let status =
                finish_driver::after_driver(scene, state, scenery, player, complete, &driver);
            if status != fix32::zero() {
                unsafe {
                    addr_of(&DRIVING_FIELD).write(0, (-status).lo_bits());
                }
                halt(0x7f9a);
            }
            if player.finish_stage == 1 {
                finish_world::started(state, player);
            }
        }
        if frame.ordered {
            if DRIVING_LIVE_OPPONENTS && own != state.slots[0u16] {
                let driver = finish_driver::opponent(player, state.slots[0u16], own, data);
                let status =
                    finish_driver::after_driver(scene, state, scenery, player, complete, &driver);
                if status != fix32::zero() {
                    unsafe {
                        addr_of(&DRIVING_FIELD).write(0, (-status).lo_bits());
                    }
                    halt(0x7fb2);
                }
            }
            if DRIVING_RACE && !DRIVING_LIVE_OPPONENTS && own != state.slots[0u16] {
                let decision = at(
                    frame.decisions,
                    (own * recorded_race::DECISION_WORDS) as i16,
                );
                if DRIVING_HOST_REPLAY {
                    let mut draws = decision[1u16];
                    if decision[0u16] & 8 != 0 {
                        if data[55u16] != own {
                            halt(0x7f62);
                        }
                        state.map.seed =
                            recorded_race::opponent_random(state.map.seed, draws & 255);
                        let status =
                            player_world::prepare(scene, state, scenery, complete, player, data);
                        if status != fix32::zero() {
                            unsafe {
                                addr_of(&DRIVING_FIELD).write(0, status.lo_bits());
                            }
                            halt(0x7f62);
                        }
                        draws >>= 8;
                    }
                    if draws != 0 {
                        state.map.seed = recorded_race::opponent_random(state.map.seed, draws);
                    }
                }
                recorded_race::next(&actors[own], decision);
                if fix32::load_words(player.fields, own * 30 + 26) != fix32::zero()
                    && finish_driver::progress(
                        state,
                        scenery,
                        player,
                        own,
                        own != 2 || player.finish_stage == 0,
                    ) != fix32::zero()
                {
                    halt(0x7fa1);
                }
            }
            fix32::store_words(state.runtime.slot, 0, saved_slot);
            lifecycle::resume(&mut pass, &state.runtime.ticks);
        } else {
            if frame.finishing {
                fix32::store_words(state.runtime.slot, 0, saved_slot);
            }
            break;
        }
    }
    if frame.ordered {
        if fade_unupdated_pickups(pickups, &state.lifetime.identities, updated_pickups, record)
            != fix32::zero()
        {
            halt(0x7f50);
        }
        if drain(scene, runtime, scenery) != fix32::zero() {
            halt(0x7f18);
        }
    }
}

fn drain(
    scene: &scene_query::Scene,
    runtime: &mut Runtime,
    world: &mut scene_world::World,
) -> fix32 {
    let state = &mut runtime.parents[0u16];
    let weapons = &mut runtime.players[0u16].weapons;
    let pickups = &mut runtime.pickups[0u16];
    let components = &runtime.components[0u16];
    let mut pass = lifecycle::begin_drain(state.lifetime.limit);
    loop {
        let event = lifecycle::pop(&mut state.runtime.queues, &mut pass, state.lifetime.limit);
        if event.status == 0 {
            break;
        }
        if event.status != 1 {
            return integer::from_i16(-1);
        }
        let mut weapon = false;
        if entities::handle_kind(&state.lifetime.identities, event.id) == 1 {
            let id = entities::handle(&state.lifetime.identities, event.id);
            weapon = id.hi_bits() == 0
                && id.lo_bits() < weapons.object_capacity
                && scene_creation::component_kind(weapons, id.lo_bits()) != 0;
        }
        if weapon {
            let status = scene_creation::dispatch(
                scene,
                &mut state.lifetime,
                &mut state.runtime,
                world,
                weapons,
                &scene_creation::Call {
                    entity: event.id,
                    slot: 5,
                },
            );
            if status != fix32::zero() {
                return status;
            }
            if event.destroy && entities::present(&state.lifetime.identities, event.id) {
                let mut slot = 2u16;
                while slot < 4 {
                    let status = scene_creation::dispatch(
                        scene,
                        &mut state.lifetime,
                        &mut state.runtime,
                        world,
                        weapons,
                        &scene_creation::Call {
                            entity: event.id,
                            slot,
                        },
                    );
                    if status != fix32::zero() {
                        return status;
                    }
                    slot += 1;
                }
                entities::finish_destroy(&state.lifetime.identities);
            }
            continue;
        }
        let status = scene_lifecycle::stop(
            scene,
            &mut state.lifetime,
            &mut state.runtime,
            &mut world.grid,
            event.id,
        );
        if status != fix32::zero() {
            return status;
        }
        let mut changed_object = 65535u16;
        if entities::handle_kind(&state.lifetime.identities, event.id) == 1 {
            let object = entities::handle(&state.lifetime.identities, event.id);
            if object.hi_bits() == 0 {
                changed_object = object.lo_bits();
            }
        }
        frame_output::scene_changed(changed_object);
        if event.destroy {
            let mut selected = 65535u16;
            if changed_object != 65535 {
                spatial::select(&world.grid);
                if pickup_index(pickups, changed_object) != 65535 {
                    let status = destroy_pickup(scene, state, world, components, pickups, event.id);
                    if status != fix32::zero() {
                        return status;
                    }
                    continue;
                }
                selected = driving_parent_index(changed_object);
            }
            let mut status = fix32::zero();
            if selected == 65535 {
                status = scene_lifecycle::destroy(
                    scene,
                    &mut state.lifetime,
                    &mut state.runtime,
                    &mut world.grid,
                    event.id,
                );
            } else {
                let mut parents = state.actors;
                status = scene_parent::destroy(
                    scene,
                    state,
                    &mut world.grid,
                    &mut parents[selected],
                    event.id,
                );
            }
            if status != fix32::zero() {
                return status;
            }
        }
    }
    fix32::zero()
}
