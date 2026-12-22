//! Projectile flight at its position in the persistent entity tick pass.
#![link_cseg = "world"]
use super::*;
pub const OVERLAY_WORD: u16 = 15248;
pub const MARK_WORD: u16 = 15256;
pub const CAMERA_WORD: u16 = 15312;
fn ptr(word: u16) -> Array<u16> {
    unsafe { Ptr::from_addr(word).as_u16_array() }
}
pub fn tick(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    dispatch: &game_update::ObjectTick,
    kind: u16,
) -> fix32 {
    let frame = dispatch.frame;
    let entity = dispatch.entity;
    let object = dispatch.object;
    let zero = integer::from_i16(0);
    if object >= state.lifetime.object_count {
        return integer::from_i16(-1);
    }
    // The directory selected this live mine. Leave contacts in the grid,
    // but only build the vehicle table for an actual repeat or retirement.
    if kind == 2 {
        let weapons = &player.weapons;
        let slot = weapons.directory[object * weapons.directory_stride + 1];
        let saved = read_dseg_page(3);
        let core = at(scene_creation::select_record(weapons, 2, slot, 3), 30);
        let waiting = attitude::get(core, 0) != zero
            && crate::mine::wait(core, attitude::get(frame, 0));
        unsafe { write_dseg_page(3, saved); }
        if waiting {
            return zero;
        }
    }
    let class = entities::class(&state.lifetime.identities, entity);
    if class < zero || class >= fix32::from_words(scene.header[4u16], 0) {
        return integer::from_i16(-1);
    }
    let saved_slot = attitude::get(state.runtime.slot, 0);
    attitude::put(state.runtime.slot, 0, integer::from_i16(12));
    let method = scene.method(class.lo_bits(), 12);
    if method.status == 4 {
        return integer::from_i16(-1);
    }
    if method.status == 2 {
        return zero;
    }
    if method.status == 0 {
        attitude::put(state.runtime.slot, 0, saved_slot);
        return zero;
    }
    if method.status != 1
        || (kind == 1 && method.id != 117)
        || (kind == 2 && method.id != 120)
        || (kind == 3 && method.id != 93)
        || (kind == 4 && method.id != 125)
        || (kind != 1 && kind != 2 && kind != 3 && kind != 4)
        || state.car_count == 0
        || state.car_count > DRIVING_CAR_LIMIT
    {
        return integer::from_i16(-5);
    }
    if kind == 4 {
        let status = weapon_ufos::tick(scene, state, world, player, frame, entity);
        if status == zero {
            attitude::put(state.runtime.slot, 0, saved_slot);
        }
        return status;
    }
    if kind == 2 {
        let status = weapon_mines::tick(scene, state, world, player, frame, entity);
        if status == zero {
            attitude::put(state.runtime.slot, 0, saved_slot);
        }
        return status;
    }
    if kind == 3 {
        let r = player.explosion_params.as_array();
        // This class and its Tick method were already resolved above.
        let status = scene_explosions::update(
            scene,
            &mut state.lifetime,
            &mut state.runtime,
            world,
            &mut player.weapons,
            &scene_explosions::Tick {
                call: scene_creation::Call { entity, slot: 12 },
                dt: attitude::get(frame, 0),
                resources: at(r, 2),
                sine: player.sine,
                simulation: true,
                vehicles: unsafe { Ptr::from_addr(0).as_array::<scene_explosions::Vehicle>() },
                live: state.cars,
                vehicle_count: state.car_count,
            },
        );
        if status == zero {
            attitude::put(state.runtime.slot, 0, saved_slot);
        }
        return status;
    }
    projectile_tick(scene, state, world, player, dispatch, saved_slot)
}
#[inline(never)]
fn projectile_tick(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    dispatch: &game_update::ObjectTick,
    saved_slot: fix32,
) -> fix32 {
    let frame = dispatch.frame;
    let entity = dispatch.entity;
    let object = dispatch.object;
    let zero = integer::from_i16(0);
    let bounds = player.collision_bounds.as_array();
    let saved = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, player.weapons.effect_page);
    }
    let p = player.projectile_params.as_array();
    let mut flight = scene_projectiles::Frame {
        object,
        flight: projectile_flight::Frame {
            dt: attitude::get(frame, 0),
            number: attitude::get(frame, 26),
            entity,
            carrier_present: false,
            carrier_basis: ptr(0),
            carrier_position: ptr(0),
            carrier_released: false,
            cars: projectile_sweep::Cars {
                records: unsafe { Ptr::from_addr(0).as_array::<projectile_sweep::Car>() },
                live: state.cars,
                bounds,
                effects_page: player.weapons.effect_page,
                count: state.car_count,
                slots: state.slots,
                present: true,
            },
            overlay: ptr(0xc000 + OVERLAY_WORD),
        },
        context: projectile::Context {
            shared: projectile::shared(ptr(0xc000 + 10468)),
            resources: projectile::Resources {
                tuning: p,
                main: at(p, 30),
                trail: at(p, 42),
                homing_tail: at(p, 54),
                cup: p[60u16],
            },
            tables: projectile::Tables {
                sine: player.sine,
                angle: player.angle,
            },
            seed: state.runtime.seed,
        },
        map: view_of(&mut state.map),
        terrain_present: true,
        resources_present: true,
    };
    let mut action = projectile_flight::zero();
    let mut status = zero;
    let target = scene_ufos::carrier_target(&state.lifetime, &player.weapons, object);
    if target.vehicle != integer::from_i16(-1) {
        if target.vehicle < zero
            || target.vehicle.hi_bits() != 0
            || target.vehicle.lo_bits() >= state.car_count
        {
            status = integer::from_i16(-4);
        } else {
            let carrier = &state.cars[target.vehicle.lo_bits()];
            flight.flight.carrier_present = true;
            flight.flight.carrier_position = at(carrier.motion, 18);
            flight.flight.carrier_basis = carrier.attitude;
            flight.flight.carrier_released = target.released;
        }
    }
    if status == zero {
        status = scene_projectiles::advance(world, &player.weapons, &flight, &mut action);
    }
    if status == zero {
        if action.kind == 4 {
            status = resolve_impact(scene, state, world, player, &flight, &mut action);
        } else {
            status = scene_projectiles::finish(
                scene,
                &mut state.lifetime,
                &mut state.runtime,
                world,
                &mut player.weapons,
                &scene_projectiles::Finish {
                    call: scene_creation::Call { entity, slot: 12 },
                    object,
                    dt: attitude::get(frame, 0),
                    action: action.kind,
                },
            );
        }
    }
    unsafe {
        write_dseg_page(3, saved);
    }
    if status == zero {
        attitude::put(state.runtime.slot, 0, saved_slot);
    }
    status
}

fn resolve_impact(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    flight: &scene_projectiles::Frame,
    action: &mut projectile_flight::Action,
) -> fix32 {
    let object = flight.object;
    let zero = fix32::zero();
    let mut status = zero;
    let p = player.projectile_params.as_array();
    let h = player.context_header.as_array();
    let r = player.explosion_params.as_array();
    let empty_hit = scene_explosions::HitVehicle {
        present: false,
        entity: zero,
        velocity: ptr(0),
        spin: ptr(0),
        has_body: false,
        radius: 0,
    };
    let mut hit = empty_hit;
    let mut hit_index = 65535u16;
    if action.has_contact {
        let target = action.contact.vehicle;
        if target.hi_bits() == 0 && target.lo_bits() < state.car_count {
            hit_index = target.lo_bits();
            let car = &state.cars[hit_index];
            let model = player.hit_model.as_array();
            hit = scene_explosions::HitVehicle {
                present: true,
                entity: car.entity,
                velocity: car.motion,
                spin: at(player.prefixes, (hit_index * 50 + 34) as i16),
                has_body: model[hit_index * 7] != 0,
                radius: model[hit_index * 7 + 6] as i16,
            };
        }
    }
    let impact = scene_projectile_impact::Impact {
        object,
        action: view_of(&mut *action),
        resources_present: true,
        terrain_present: true,
        simulation: true,
        crater: attitude::get(at(r, 40), 0),
        map: view_of(&mut state.map),
        marks: projectile_marks::State {
            core: ptr(0x8000 + MARK_WORD),
        },
        class: attitude::get(r, 0),
        resources: at(r, 2),
        camera: at(r, 12),
        materials: at(r, 30),
        frame: flight.flight.number,
        stamp: attitude::get(at(r, 42), 0),
        sine: player.sine,
        hits: view_of(&mut hit),
        hit_first: hit_index,
        hit_count: 1,
        cars: unsafe { Ptr::from_addr(0).as_array::<scene_projectile_impact::Car>() },
        live_cars: state.cars,
        vehicle_count: state.car_count,
        has_vehicles: true,
        slots: state.slots,
        camera_impulse: ptr(0xc000 + CAMERA_WORD),
    };
    let page = read_dseg_page(3);
    unsafe {
        write_dseg_page(
            3,
            scene_creation::page(
                &player.weapons,
                1,
                player.weapons.directory[object * player.weapons.directory_stride + 1],
            ),
        );
    }
    let shot = at(scene_creation::record(&player.weapons, object, 3), 30);
    let weapon = attitude::get(shot, 2);
    let mut owner = integer::from_i16(-1);
    if DRIVING_LIVE_OPPONENTS && attitude::get(shot, 0) != zero {
        owner = attitude::get(shot, 1);
    }
    unsafe {
        write_dseg_page(3, page);
    }
    let mut reflected = zero;
    let mut handled = false;
    if action.has_contact {
        let target = action.contact.vehicle;
        if target.hi_bits() != 0 || target.lo_bits() >= state.car_count {
            status = integer::from_i16(-4);
        } else {
            if weapon == integer::from_i16(3) {
                let result = weapon_ufos::attach(scene, state, world, player, &impact, h);
                if result < zero {
                    status = result;
                } else {
                    handled = result == integer::from_i16(1);
                }
            }
            if status == zero && !handled {
                reflected = scene_projectiles::reflect(
                    world,
                    &player.weapons,
                    &scene_projectiles::Reflection {
                        object,
                        vehicle: target.lo_bits(),
                        cars: flight.flight.cars,
                        spin: hit.spin,
                        context: flight.context,
                        simulation: true,
                    },
                );
                if reflected < zero {
                    status = reflected;
                }
            }
        }
    }
    if status == zero && !handled && reflected == zero {
        status = scene_projectile_impact::begin(
            scene,
            &mut state.lifetime,
            &mut state.runtime,
            world,
            &mut player.weapons,
            &impact,
        );
        if status >= zero {
            status = zero;
            if DRIVING_LIVE_OPPONENTS {
                opponent_combat::blast(state, player, action.origin.as_array(), owner);
            }
            if weapon == integer::from_i16(1) || weapon == integer::from_i16(4) {
                status = scene_projectile_impact::area(&state.runtime, &player.weapons, &impact);
            } else {
                status = weapon_hits::apply(state, player, &impact, p[60u16], h[38u16] + 44);
            }
        }
    }
    status
}
