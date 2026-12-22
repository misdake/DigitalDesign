//! Authored emitter state over the live projectile factory and shared RNG.
#![link_cseg = "parents"]
use super::*;
pub const STATE_WORD: u16 = 11828;
const OBJECT_WORD: u16 = 12078;
pub const GUARD_WORD: u16 = 12084;
fn ptr(word: u16) -> Array<u16> {
    unsafe { Ptr::from_addr(word).as_u16_array() }
}
#[inline]
#[link_cseg = "frame"]
pub fn contains(object: u16) -> bool {
    object == 81 || object == 112 || object == 113 || object == 114 || object == 115
}
pub fn load(player: &player_world::Player, h: Array<u16>) {
    if h[55u16] != 5 || h[7u16] != h[54u16] + 255 {
        halt(0x7f77);
    }
    let previous = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, player.weapons.effect_page);
    }
    let mut i = 0u16;
    let mut objects = ptr(0xc000 + OBJECT_WORD);
    while i < 5 {
        read_mapped(
            at(objects, i as i16),
            player.context,
            h[38u16] + h[54u16] + i * 51,
            1,
        );
        if !contains(objects[i]) || (i > 0 && objects[i] <= objects[i - 1]) {
            halt(0x7f77);
        }
        read_mapped(
            ptr(0xc000 + STATE_WORD + i * 50),
            player.context,
            h[38u16] + h[54u16] + i * 51 + 1,
            50,
        );
        i += 1;
    }
    let mut words = ptr(0xc000);
    words[GUARD_WORD] = 0x5e19;
    unsafe {
        write_dseg_page(3, previous);
    }
}
pub fn tick(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    tick: &game_update::ObjectTick,
) -> fix32 {
    let frame = tick.frame;
    let entity = tick.entity;
    let object = tick.object;
    let previous = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, player.weapons.effect_page);
    }
    let index = if object == 81 { 0u16 } else { object - 111 };
    if index >= 5 || ptr(0xc000 + OBJECT_WORD)[index] != object {
        unsafe {
            write_dseg_page(3, previous);
        }
        return integer::from_i16(-1);
    }
    let data = ptr(0xc000 + STATE_WORD + index * 50);
    let dt = attitude::get(frame, 0);
    let car = at(state.cars[state.slots[0u16]].motion, 18);
    let eye = ptr(0xc000 + 10174);
    // A due timer is unchanged. Only a launch needs dispatch, copied
    // camera data across bank changes, and the projectile factory.
    if object < world.fixed_count {
        let raw = at(world.colliders, (object * 60) as i16);
        if !crate::emitter::poll(data, dt, at(raw, 2), eye, car, true) {
            unsafe { write_dseg_page(3, previous); }
            return fix32::zero();
        }
    }
    let camera: Buf<u16, 6> = Buf::new([0; 6]);
    copy(camera.as_array(), eye, 6);
    let h = player.context_header.as_array();
    let resources = at(player.projectile_params.as_array(), 38);
    let record: Buf<scene_emitter::Record, 1> = Buf::new([scene_emitter::Record {
        object,
        present: true,
        data,
    }]);
    let status = scene_emitter::dispatch(
        scene,
        &mut state.lifetime,
        &mut state.runtime,
        world,
        &mut player.weapons,
        &scene_emitter::Tick {
            call: scene_creation::Call { entity, slot: 12 },
            dt,
            simulation: true,
            camera: camera.as_array(),
            player: car,
            player_present: true,
            records: record.as_array(),
            count: 1,
            resources_present: true,
            material: attitude::get(resources, 0),
            class: fix32::from_words(h[5u16], 0),
            sine: player.sine,
        },
    );
    unsafe {
        write_dseg_page(3, previous);
    }
    status
}
