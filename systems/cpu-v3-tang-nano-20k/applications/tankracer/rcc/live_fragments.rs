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
    let mut data = unsafe {
        scratch
            .add(LIVE_FRAGMENT_LAYOUT_WORDS as i16)
            .as_u16_array()
    };
    let saved = scene_meshes::select(resources, id);
    let geometry = scene_meshes::payload(resources, id);
    let mut i = 0u16;
    while i < vertex_words + faces {
        data[i] = geometry[i];
        i += 1;
    }
    unsafe { write_dseg_page(3, saved) };
    let remap: Buf<u16, 64> = Buf::new([0; 64]);
    let mut ids = remap.as_array();
    let mut at = 4u16;
    let mut meshlet = 0u16;
    while meshlet < layout[3u16] {
        let sector = layout[at];
        let count = layout[at + 1];
        at += 2;
        i = 0;
        while i < count && data[vertex_words + layout[at + i * 2 + 1]] & 64 != 0 {
            i += 1;
        }
        let anchor = if i < count { layout[at + i * 2] } else { 0 };
        i = 0;
        while i < count {
            let vertex = layout[at + i * 2];
            let face = layout[at + i * 2 + 1];
            // Keep material draw ranges stable. Retired faces collapse to
            // a live point and contribute neither pixels nor meshlet extent.
            ids[i] = if data[vertex_words + face] & 64 == 0 {
                vertex
            } else {
                anchor
            };
            i += 1;
        }
        live_mesh::update_meshlet(data, ids, DYN_MESH_BYTES.first_sector + sector, count);
        at += count * 2;
        meshlet += 1;
    }
    unsafe { write_dseg_page(3, saved) };
    let intact = pose[0u16];
    pose[0u16] = layout[0u16];
    models.publish_live(pose, view);
    pose[0u16] = intact;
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
