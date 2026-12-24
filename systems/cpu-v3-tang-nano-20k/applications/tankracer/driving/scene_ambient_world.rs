//! Ambient owners update in the resident property-page context.
#![link_cseg = "parents"]
use super::*;
fn ptr(word: u16) -> Array<u16> {
    unsafe { Ptr::from_addr(word).as_u16_array() }
}
#[inline]
#[link_cseg = "frame"]
pub fn contains(object: u16) -> bool {
    object == 0 || object == 1
}
pub fn load(player: &mut player_world::Player, h: Array<u16>) {
    if h[58u16] != 1
        || h[59u16] != 0
        || h[56u16] != h[7u16] + 124
        || h[39u16] != h[56u16] + h[57u16]
        || h[57u16] < 432
    {
        halt(0x7f7d);
    }
    player.ambient_word = 10000 + h[38u16] + h[56u16];
    player.context_end = 10000 + h[42u16];
    let header = ptr(0xc000 + player.ambient_word);
    if header[0u16] != 0x414d
        || header[1u16] != 1
        || header[2u16] > 8
        || header[3u16] >= 10
        || h[57u16] != 432 + header[2u16] * 10
    {
        halt(0x7f7d);
    }
    player.ambient_sounds = header[2u16];
    let mut words = ptr(0xc000);
    words[player.context_end] = 0x4b17;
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
    let saved = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, player.weapons.effect_page);
    }
    let camera: Buf<u16, 6> = Buf::new([0; 6]);
    copy(camera.as_array(), ptr(0xc000 + 10174), 6);
    spatial::select(&world.grid);
    let base = 0xc000 + player.ambient_word;
    let smoke = base + 6 + player.ambient_sounds * 10;
    let object = tick.object;
    // A sound selection can only change on its polling phase.
    if object == 0 && tick.phase() & 4 != 0 {
        let selected = attitude::get(ptr(base + 4), 0);
        if selected < fix32::zero()
            || (selected.hi_bits() == 0 && selected.lo_bits() < player.ambient_sounds)
        {
            if RACE_RATE_STREAM {
                race_audio::ambient_selected(
                    ptr(base + 6),
                    selected,
                    player.ambient_sounds,
                    camera.as_array(),
                );
            }
            unsafe {
                write_dseg_page(3, saved);
            }
            return fix32::zero();
        }
    }
    // Off-camera smoke still publishes the visibility flag and collider.
    if object == 1
        && object < world.fixed_count
        && !smoker::near(
            at(world.colliders, (object * 60 + 2) as i16),
            camera.as_array(),
            fix32::from_words(19200, 0),
        )
    {
        attitude::put(ptr(smoke), 3, fix32::zero());
        unsafe {
            write_dseg_page(3, saved);
        }
        if !scene_world::update_collider_basis(world, object) {
            return integer::from_i16(-1);
        }
        return fix32::zero();
    }
    let records: Buf<scene_ambient::Smoke, 1> = Buf::new([scene_ambient::Smoke {
        object: 1,
        present: true,
        state: smoker::State {
            header: ptr(smoke),
            particles: ptr(smoke + 10),
            sequence: ptr(base + 3),
        },
    }]);
    let noisy: Buf<scene_ambient::Noisy, 1> = Buf::new([scene_ambient::Noisy {
        object: 0,
        present: true,
        selected: ptr(base + 4),
        sounds: ptr(base + 6),
        count: player.ambient_sounds,
    }]);
    let status = scene_ambient::dispatch(
        scene,
        &mut state.lifetime,
        &mut state.runtime,
        world,
        &mut player.weapons,
        &scene_ambient::Tick {
            call: scene_creation::Call { entity, slot: 12 },
            dt: attitude::get(frame, 0),
            number: attitude::get(frame, 26),
            camera: camera.as_array(),
            vehicles: true,
            player_present: true,
            simulation: true,
            smoke: records.as_array(),
            smoke_count: 1,
            noisy: noisy.as_array(),
            noisy_count: 1,
        },
    );
    if RACE_RATE_STREAM && object == 0 {
        race_audio::ambient_selected(
            ptr(base + 6),
            attitude::get(ptr(base + 4), 0),
            player.ambient_sounds,
            camera.as_array(),
        );
    }
    unsafe {
        write_dseg_page(3, saved);
    }
    status
}
#[link_cseg = "frame"]
pub fn check(
    player: &player_world::Player,
    world: &scene_world::World,
    expected: &mut Reference,
    cursor: u16,
) {
    let saved = spatial::select(&world.grid);
    let base = 0xc000 + player.ambient_word;
    expect_block(ptr(base + 4), expected, cursor, 2);
    expect_word(ptr(base)[3u16], expected, cursor + 2);
    expect_word(0, expected, cursor + 3);
    expect_block(
        ptr(base + 6 + player.ambient_sounds * 10),
        expected,
        cursor + 4,
        426,
    );
    if ptr(0xc000)[player.context_end] != 0x4b17 {
        halt(0x7f7e);
    }
    unsafe {
        write_dseg_page(3, saved);
    }
}
