//! Banked projectile flight and ordered retirement on the live scene owners.
use crate::dsl_rt::*;
use crate::{
    attitude, ground, integer, ordered, projectile, projectile_flight, projectile_ricochet,
    projectile_sweep, projectile_trail, scene_creation, scene_lifecycle, scene_query, scene_world,
};
pub struct Frame {
    pub object: u16,
    // The caller resolves an attached UFO's live target before this flight phase.
    pub flight: projectile_flight::Frame,
    pub context: projectile::Context,
    pub map: Array<ground::World>,
    pub terrain_present: bool,
    pub resources_present: bool,
}
pub struct Finish {
    pub call: scene_creation::Call,
    pub object: u16,
    pub dt: fix32,
    pub action: u16,
}
pub struct Reflection {
    pub object: u16,
    pub vehicle: u16,
    pub cars: projectile_sweep::Cars,
    // Live spin speed of the selected vehicle.
    pub spin: Array<u16>,
    pub context: projectile::Context,
    pub simulation: bool,
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
fn at(data: Array<u16>, word: u16) -> Array<u16> {
    unsafe { data.as_ptr().add(word as i16).as_u16_array() }
}
// The caller restores DSEG3 after accessing the selected collision row.
fn collider(world: &scene_world::World, index: u16) -> Array<u16> {
    if index < world.fixed_count {
        return at(world.colliders, index * 60);
    }
    unsafe {
        write_dseg_page(3, world.dynamic_page);
    }
    at(
        unsafe { Ptr::from_addr(0xc000).as_u16_array() },
        (index - world.fixed_count) * 76,
    )
}
pub fn advance(
    world: &mut scene_world::World,
    weapons: &scene_creation::Weapons,
    frame: &Frame,
    action: &mut projectile_flight::Action,
) -> fix32 {
    if !frame.terrain_present {
        return n(-1);
    }
    if !frame.resources_present {
        return n(-5);
    }
    let id = frame.object;
    if id >= weapons.object_capacity || scene_creation::component_kind(weapons, id) != 1 {
        return n(-4);
    }
    if id >= world.count {
        return n(-1);
    }
    if id >= world.fixed_count
        && (id - world.fixed_count >= world.dynamic_capacity
            || id - world.fixed_count >= scene_world::DYNAMIC_ROWS)
    {
        return n(-1);
    }
    let saved2 = read_dseg_page(2);
    let saved3 = read_dseg_page(3);
    let pose: Buf<u16, 24> = Buf::new([0; 24]);
    let words = pose.as_array();
    let raw = collider(world, id);
    vec4::store_words(words, 0, vec4::load_words(raw, 2));
    vec4::store_words(words, 8, vec4::load_words(raw, 10));
    vec4::store_words(words, 16, vec4::load_words(raw, 18));
    unsafe {
        write_dseg_page(3, saved3);
        write_dseg_page(
            2,
            scene_creation::page(
                weapons,
                1,
                weapons.directory[id * weapons.directory_stride + 1],
            ),
        );
    }
    let state = projectile::view(at(scene_creation::record(weapons, id, 2), 30));
    let view = projectile::Pose {
        position: pose.as_array(),
        basis: at(pose.as_array(), 6),
    };
    let mut maps = frame.map;
    let status = projectile_flight::advance(
        &state,
        &view,
        &frame.flight,
        &frame.context,
        &mut maps[0u16],
        action,
    );
    unsafe {
        write_dseg_page(2, saved2);
    }
    // Pose writes precede an advance failure; external basis commits only on success.
    let raw = collider(world, id);
    let position = vec3::load_words(words, 0);
    let basis_x = vec3::load_words(words, 6);
    let basis_y = vec3::load_words(words, 12);
    let basis_z = vec3::load_words(words, 18);
    vec3::store_words(raw, 2, position);
    vec3::store_words(raw, 8, basis_x);
    vec3::store_words(raw, 14, basis_y);
    vec3::store_words(raw, 20, basis_z);
    if status == n(0) {
        vec3::store_words(raw, 26, basis_x);
        vec3::store_words(raw, 32, basis_y);
        vec3::store_words(raw, 38, basis_z);
        fix32::store_words(raw, 58, fix32::from_words(1, 0));
    }
    unsafe {
        write_dseg_page(3, saved3);
    }
    status
}
pub fn finish(
    scene: &scene_query::Scene,
    store: &mut scene_lifecycle::Store,
    runtime: &mut scene_world::Runtime,
    world: &mut scene_world::World,
    weapons: &mut scene_creation::Weapons,
    frame: &Finish,
) -> fix32 {
    if frame.action != 1 && frame.action != 2 {
        return n(0);
    }
    if frame.action == 2 {
        let status = scene_creation::dispatch(
            scene,
            store,
            runtime,
            world,
            weapons,
            &scene_creation::Call {
                entity: frame.call.entity,
                slot: 8,
            },
        );
        if status != n(0) {
            return status;
        }
        let id = fix32::from_words(frame.object, 0);
        let removed = ordered::remove_first(&mut runtime.special, id, store.limit);
        if removed != 0 {
            if removed == 3 {
                return n(-3);
            }
            if removed == 4 {
                return n(-4);
            }
            return n(-1);
        }
    }
    let id = frame.object;
    if id >= weapons.object_capacity || scene_creation::component_kind(weapons, id) != 1 {
        return n(-4);
    }
    let saved = read_dseg_page(3);
    unsafe {
        write_dseg_page(
            3,
            scene_creation::page(
                weapons,
                1,
                weapons.directory[id * weapons.directory_stride + 1],
            ),
        );
    }
    let state = projectile::view(at(scene_creation::record(weapons, id, 3), 30));
    let status = projectile_trail::fade(&state, frame.dt);
    unsafe {
        write_dseg_page(3, saved);
    }
    status
}
// 0 keeps the impact, 1 reflects it; negative values retain source error prefixes.
pub fn reflect(
    world: &mut scene_world::World,
    weapons: &scene_creation::Weapons,
    frame: &Reflection,
) -> fix32 {
    if !frame.cars.present || !frame.cars.has(frame.vehicle) {
        return n(-4);
    }
    let id = frame.object;
    if id >= weapons.object_capacity || scene_creation::component_kind(weapons, id) != 1 {
        return n(-4);
    }
    let saved3 = read_dseg_page(3);
    unsafe {
        write_dseg_page(
            3,
            scene_creation::page(
                weapons,
                1,
                weapons.directory[id * weapons.directory_stride + 1],
            ),
        );
    }
    let probe = projectile::view(at(scene_creation::record(weapons, id, 3), 30));
    let kind = attitude::get(probe.core, 2);
    unsafe {
        write_dseg_page(3, saved3);
    }
    if attitude::get(frame.spin, 0) <= n(0) || kind == n(2) || kind == n(3) {
        return n(0);
    }
    if !frame.simulation {
        return n(-5);
    }
    if id >= world.count {
        return n(-1);
    }
    if id >= world.fixed_count
        && (id - world.fixed_count >= world.dynamic_capacity
            || id - world.fixed_count >= scene_world::DYNAMIC_ROWS)
    {
        return n(-1);
    }
    let saved2 = read_dseg_page(2);
    let pose: Buf<u16, 24> = Buf::new([0; 24]);
    let words = pose.as_array();
    let raw = collider(world, id);
    vec4::store_words(words, 0, vec4::load_words(raw, 2));
    vec4::store_words(words, 8, vec4::load_words(raw, 10));
    vec4::store_words(words, 16, vec4::load_words(raw, 18));
    unsafe {
        write_dseg_page(3, saved3);
        write_dseg_page(
            2,
            scene_creation::page(
                weapons,
                1,
                weapons.directory[id * weapons.directory_stride + 1],
            ),
        );
    }
    let state = projectile::view(at(scene_creation::record(weapons, id, 2), 30));
    let view = projectile::Pose {
        position: pose.as_array(),
        basis: at(pose.as_array(), 6),
    };
    let mut status =
        projectile_ricochet::reflect(&state, &view, frame.vehicle, &frame.cars, &frame.context);
    if status == n(0) {
        status = n(1);
    }
    unsafe {
        write_dseg_page(2, saved2);
    }
    // Reflection changes the pose directly; the prior external basis remains live.
    let raw = collider(world, id);
    vec4::store_words(raw, 2, vec4::load_words(words, 0));
    vec4::store_words(raw, 10, vec4::load_words(words, 8));
    vec4::store_words(raw, 18, vec4::load_words(words, 16));
    unsafe {
        write_dseg_page(3, saved3);
    }
    status
}
