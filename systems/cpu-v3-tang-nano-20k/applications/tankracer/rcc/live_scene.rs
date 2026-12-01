//! Resolve live render membership and pose rows from their game owners.
use crate::dsl_rt::*;
use crate::{ordered, pickup_runtime, scene_creation, scene_trains, DRIVING_ACTORS};
mod boot_resources;
mod dynamic;
mod gpu_window;
mod live_fragments;
mod live_fx;
mod live_mesh;
mod map_stage;
mod live_pose;
use boot_resources::*;
use dynamic::Models;
use gpu_window::gpu_window_asset_read;

const PLACED_LIMIT: u16 = 240;
const COLLIDER_WORDS: u16 = 60;
const DYNAMIC_COLLIDER_WORDS: u16 = 76;
const FLOCKS_FIRST: u16 = 183;
const WEAPON_PAYLOAD: u16 = 30;

pub struct SceneModels {
    definitions: Ptr,
    surfaces: live_mesh::SurfaceMeshes,
    previous_wings: Buf<u16, 12>,
}

impl SceneModels {
    pub fn reset(&mut self) {
        self.surfaces.reset();
        self.previous_wings = Buf::new([32768; 12]);
    }

    pub fn new() -> Self {
        let count = PLACED_LIMIT + LIVE_FLOCK_WORDS;
        let definitions = malloc(count);
        let rows = unsafe { definitions.as_u16_array() };
        if !gpu_window_asset_read(rows, LIVE_PLACED_MODELS.first_sector, 0, count) {
            halt(0x7e30);
        }
        Self {
            definitions,
            surfaces: live_mesh::SurfaceMeshes::new(),
            previous_wings: Buf::new([32768; 12]),
        }
    }
}

pub fn publish(
    scene: &mut SceneModels,
    models: &mut Models,
    frame: &live_fx::Frame,
    view: &Mat3x4,
) -> u16 {
    let incoming = read_dseg_page(3);
    let state = &frame.state[0u16];
    let ordinary = publish_list(
        scene,
        models,
        &state.runtime.ordinary,
        frame,
        view,
    );
    let special = publish_list(
        scene,
        models,
        &state.runtime.special,
        frame,
        view,
    );
    unsafe { write_dseg_page(3, incoming) };
    ordinary | special
}

pub fn publish_flocks(scene: &mut SceneModels, models: &mut Models, groups: u16, view: &Mat3x4) {
    if groups == 0 {
        return;
    }
    let saved = read_dseg_page(3);
    let record: Buf<u16, 16> = Buf::new([0; 16]);
    let row = record.as_array();
    let vertices: Buf<u16, 24> = Buf::new([0; 24]);
    let mut source = vertices.as_array();
    let mut previous = scene.previous_wings.as_array();
    let bank = Ptr::from_addr(0xc000);
    let actors = DRIVING_ACTORS.first_sector() >> 8;
    unsafe { write_dseg_page(3, actors) };
    let mut group = 0u16;
    while group < 3 {
        if groups & (1u16 << group) != 0 {
            let first = 16 + group * 348;
            let mut slot = 0u16;
            while LIVE_FLOCK_WORDS != 0 && slot < 2 {
                let definition = first + 292 + slot * 28;
                let wing = unsafe { bank.add(definition as i16).as_u16_array() };
                let left = wing[4 + wing[1u16] * 3 + 1];
                let right = wing[4 + wing[2u16] * 3 + 1];
                let model = group * 2 + slot;
                if previous[model * 2] != left || previous[model * 2 + 1] != right {
                    previous[model * 2] = left;
                    previous[model * 2 + 1] = right;
                    let mut i = 0u16;
                    while i < 24 {
                        source[i] = wing[4 + i];
                        i += 1;
                    }
                    let remap = unsafe {
                        scene.definitions.add((PLACED_LIMIT + model * 14) as i16).as_u16_array()
                    };
                    let ids = unsafe { remap.as_ptr().add(2).as_u16_array() };
                    live_mesh::update_meshlet(source, ids, DYN_MESH_BYTES.first_sector + remap[0u16], remap[1u16]);
                    unsafe { write_dseg_page(3, actors) };
                }
                slot += 1;
            }
            let mut bird = 0u16;
            while bird < 8 {
                let pose = unsafe { bank.add((first + 68 + bird * 28) as i16).as_u16_array() };
                let shape = if LIVE_FLOCK_WORDS == 0 { 0 } else { group * 2 + (bird < 4) as u16 };
                live_pose::part_columns(row, pose, 6, 0, LIVE_FLOCK + shape);
                models.publish_live(row, view);
                bird += 1;
            }
        }
        group += 1;
    }
    unsafe { write_dseg_page(3, saved) };
}

fn publish_list(
    scene: &mut SceneModels,
    models: &mut Models,
    list: &ordered::List,
    frame: &live_fx::Frame,
    view: &Mat3x4,
) -> u16 {
    let world_page = frame.world_page;
    let effects_page = frame.effects_page;
    let state = &frame.state[0u16];
    let lifetimes = state.lifetime.records;
    let defs = unsafe { scene.definitions.as_u16_array() };
    let record: Buf<u16, 16> = Buf::new([0; 16]);
    let output = record.as_array();
    let bank = Ptr::from_addr(0xc000);
    let words = unsafe { bank.as_u16_array() };
    let mut groups = 0u16;
    let mut item = 0u16;
    while item < list.count {
        let id = ordered::get(list, item);
        if id.hi_bits() == 0 && id.lo_bits() >= PLACED_LIMIT && id.lo_bits() < frame.object_count {
            publish_weapon(models, output, frame, view, id.lo_bits());
        } else if id.hi_bits() == 0 && id.lo_bits() < PLACED_LIMIT {
            let object = id.lo_bits();
            let mut model = defs[object];
            let flags = lifetimes[object * 8 + 7];
            if object >= FLOCKS_FIRST && object < FLOCKS_FIRST + 3 {
                groups |= 1u16 << (object - FLOCKS_FIRST);
            } else if (model != 65535 || flags & 128 != 0) && flags & 1 != 0 {
                let mut visible = true;
                if object == 125 || object == 239 {
                    let train = if object == 125 { 0 } else { 60 };
                    unsafe { write_dseg_page(3, effects_page) };
                    visible = words[scene_trains::STATE_WORD + train] != 0;
                }
                if visible {
                    if model != 65535 && model & 0x8000 != 0 && flags & 128 == 0 {
                        let scratch = unsafe { map_stage::groups_scratch().as_u16_array() };
                        model = scene.surfaces.model(model & 0x7fff, object, frame.deform, scratch);
                    }
                    unsafe { write_dseg_page(3, world_page) };
                    let pose = unsafe { bank.add((object * COLLIDER_WORDS) as i16).as_u16_array() };
                    let basis = if pose[58u16] != 0 { 26 } else { 8 };
                    live_pose::part_columns(output, pose, basis, 2, model);
                    // Active fragment geometry replaces this intact model.
                    if flags & 128 != 0 {
                        live_fragments::publish(models, frame, object, output, view);
                    } else {
                        models.publish_live(output, view);
                    }

                    if object >= 186 && object < 216 {
                        unsafe { write_dseg_page(3, world_page + 1) };
                        let flags = words[object * 16 + 8];
                        let landed = flags & 4 != 0;
                        if flags & 8 == 0 && (!landed || flags & 2 != 0) {
                            if landed {
                                let flight = pickup_runtime::FLIGHT_WORD + (object - 186) * 54;
                                if words[flight + 20] != 0 {
                                    let chute =
                                        unsafe { bank.add((flight + 28) as i16).as_u16_array() };
                                    live_pose::part_words(output, chute, LIVE_LANDED_PARACHUTE);
                                    models.publish_live(output, view);
                                }
                            } else {
                                let mut row = output;
                                row[0u16] = LIVE_PARACHUTE;
                                models.publish_live(output, view);
                            }
                        }
                    }
                }
            }
        }
        item += 1;
    }
    groups
}

fn publish_weapon(models: &mut Models, output: Array<u16>, frame: &live_fx::Frame,
                  view: &Mat3x4, object: u16) {
    let weapons = &frame.player[0u16].weapons;
    if object >= weapons.object_capacity || object < frame.fixed_objects {
        return;
    }
    let kind = scene_creation::component_kind(weapons, object);
    if kind != 1 && kind != 2 {
        return;
    }
    let slot = weapons.directory[object * weapons.directory_stride + 1];
    unsafe { write_dseg_page(3, scene_creation::page(weapons, kind, slot)) };
    let mesh = scene_creation::record(weapons, object, 3);
    if mesh[2u16] == 0 {
        return;
    }
    let mut model = LIVE_HOMING;
    if kind == 2 {
        // The ordinary mine and the enhanced mine have distinct source shapes.
        if fix32::load_words(mesh, WEAPON_PAYLOAD + 4) != fix32::zero() {
            return;
        }
        model = LIVE_MINE;
    }
    unsafe { write_dseg_page(3, frame.dynamic_page) };
    let at = (object - frame.fixed_objects) * DYNAMIC_COLLIDER_WORDS;
    let pose = unsafe { Ptr::from_addr(0xc000).add(at as i16).as_u16_array() };
    let basis = if pose[58u16] != 0 { 26 } else { 8 };
    live_pose::part_columns(output, pose, basis, 2, model);
    models.publish_live(output, view);
}
