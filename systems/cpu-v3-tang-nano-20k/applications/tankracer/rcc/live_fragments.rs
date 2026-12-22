//! Draw the resident private mesh owned by each active breakable object.
use crate::dsl_rt::*;
use crate::{pickup_runtime, scene_meshes, scene_parent};
mod boot_resources;
mod dynamic;
mod gpu_window;
mod live_fx;
mod live_mesh;
mod map_stage;
use boot_resources::*;
use dynamic::Models;
use gpu_window::gpu_window_asset_read;

// Authored :shatter3d has separate rigid pieces. The private face-motion path
// below owns :shatter meshes and must not replace or draw these pieces.
pub fn publish_shatter(
    models: &mut Models,
    state: &scene_parent::State,
    object: u16,
    view: &Mat3x4,
) -> bool {
    let mut row = 0u16;
    while row < LIVE_SHATTER_OBJECTS && LIVE_SHATTER_TABLE[row * 3] != object {
        row += 1;
    }
    let mut owner = 0u16;
    while owner < state.actor_count && state.actors[owner].fragments.id != object {
        owner += 1;
    }
    if row == LIVE_SHATTER_OBJECTS || owner == state.actor_count {
        halt(0x7e3b);
    }
    let actor = &state.actors[owner];
    let debris = &actor.debris[0u16];
    if debris.count != LIVE_SHATTER_TABLE[row * 3 + 2] {
        halt(0x7e3b);
    }
    let saved = read_dseg_page(3);
    unsafe { write_dseg_page(3, actor.fragments.motion_page) };
    let active = debris.header[0u16] & 1024 != 0;
    if active {
        let first = LIVE_SHATTER_TABLE[row * 3 + 1];
        let mut i = 0u16;
        while i < debris.count {
            let piece = unsafe { debris.pieces.as_ptr().add((i * 42) as i16).as_u16_array() };
            if piece[38u16] & 2 == 0 {
                models.publish_live_columns(piece, 12, 0, LIVE_SHATTER_MODELS[first + i], view);
            }
            i += 1;
        }
    }
    unsafe { write_dseg_page(3, saved) };
    active
}

pub fn publish(
    models: &mut Models,
    frame: &live_fx::Frame,
    object: u16,
    mut pose: Array<u16>,
    view: &Mat3x4,
) {
    if LIVE_FRAGMENT_LAYOUT_WORDS == 0 {
        return;
    }
    let entry: Buf<u16, 2> = Buf::new([0; 2]);
    let range = entry.as_array();
    if !gpu_window_asset_read(range, LIVE_FRAGMENT_LAYOUT.first_sector, object * 2, 2) {
        halt(0x7e37);
    }
    if range[1u16] == 0 {
        return;
    }
    let state = &frame.state[0u16];
    let id = private_mesh(state, &frame.pickups[0u16], object, frame.world_page);
    let resources = &state.resources;
    if id >= resources.count || resources.data[id] == 0 {
        return;
    }
    // Prepared selection and link resolution have finished. The group
    // scratch is a transient read buffer, including on the next fallback.
    let scratch = map_stage::groups_scratch();
    let layout = unsafe { scratch.as_u16_array() };
    if range[1u16] > LIVE_FRAGMENT_LAYOUT_WORDS
        || !gpu_window_asset_read(
            layout,
            LIVE_FRAGMENT_LAYOUT.first_sector,
            range[0u16],
            range[1u16],
        )
    {
        halt(0x7e37);
    }
    let source = scene_meshes::source(resources, id);
    let vertex_words = layout[1u16];
    let faces = layout[2u16];
    if vertex_words != source[0u16] * 3
        || faces != source[1u16]
        || vertex_words + faces > LIVE_FRAGMENT_PAYLOAD_WORDS
    {
        halt(0x7e38);
    }
    // Publish the pose first. A rejected model has no command referencing
    // this recording slot, so its private vertices need no update either.
    let previous = models.part_count();
    let intact = pose[0u16];
    pose[0u16] = layout[0u16];
    models.publish_live(pose, view);
    pose[0u16] = intact;
    if models.part_count() == previous {
        return;
    }
    let mut data = unsafe {
        scratch
            .add(LIVE_FRAGMENT_LAYOUT_WORDS as i16)
            .as_u16_array()
    };
    let saved = scene_meshes::select(resources, id);
    let geometry = scene_meshes::payload(resources, id);
    let mut i = 0u16;
    // The private source and render scratch do not alias. Move whole vectors
    // while the source page is mapped, then handle the last partial vector.
    let words = vertex_words + faces;
    while words - i >= 8 {
        vec4::store_words(data, i, vec4::load_words(geometry, i));
        i += 8;
    }
    while i < words {
        data[i] = geometry[i];
        i += 1;
    }
    unsafe { write_dseg_page(3, saved) };
    // The mesh owns one flag per triangle. Check the short flag column
    // once instead of expanding one owner lookup per emitted vertex.
    let mut face = 0u16;
    while face < faces && data[vertex_words + face] & 64 == 0 {
        face += 1;
    }
    let mut at = 4u16;
    let mut meshlet = 0u16;
    while meshlet < layout[3u16] {
        let sector = layout[at];
        let count = layout[at + 1];
        at += 2;
        let mut ids = unsafe { layout.as_ptr().add(at as i16).as_u16_array() };
        if face < faces {
            // Retired faces collapse onto a live point. No draw ranges change.
            i = 0;
            while i < count && data[vertex_words + ids[count + i]] & 64 != 0 {
                i += 1;
            }
            let anchor = if i < count { ids[i] } else { 0 };
            i = 0;
            while i < count {
                if data[vertex_words + ids[count + i]] & 64 != 0 {
                    ids[i] = anchor;
                }
                i += 1;
            }
        }
        live_mesh::update_meshlet(data, ids, live_mesh::meshlet_sector(sector, models.second_recording_slot()), count);
        at += count * 2;
        meshlet += 1;
    }
    unsafe { write_dseg_page(3, saved) };
}

fn private_mesh(
    state: &scene_parent::State,
    pickups: &pickup_runtime::Pickups,
    object: u16,
    world_page: u16,
) -> u16 {
    // Pickup bindings use the physics world's DSEG2 address. The render
    // stage borrows that window, so copy the ID before touching its heap.
    let saved = read_dseg_page(2);
    unsafe { write_dseg_page(2, world_page) };
    let index = pickup_runtime::pickup_index(pickups, object);
    if index != 65535 {
        let offset = index * 26;
        let id = if pickups.bindings[offset + 9] == 0 && pickups.bindings[offset + 10] != 0 {
            pickups.bindings[offset + 8]
        } else {
            65535
        };
        unsafe { write_dseg_page(2, saved) };
        return id;
    }
    unsafe { write_dseg_page(2, saved) };
    let mut i = 0u16;
    while i < state.actor_count {
        let part = &state.actors[i].fragments;
        if part.id == object && part.private_mesh.hi_bits() == 0 {
            return part.private_mesh.lo_bits();
        }
        i += 1;
    }
    65535
}
