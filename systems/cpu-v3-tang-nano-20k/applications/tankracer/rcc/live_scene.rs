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
const NO_VISUAL: u16 = 65535;
const BROKEN_VISUAL_ONLY: u16 = 65534;
const SHATTER_MODEL: u16 = 0x4000;
const PLACED_BOX_MODEL: u16 = 0x2000;

pub struct SceneModels {
    definitions: Ptr,
    surfaces: live_mesh::SurfaceMeshes,
    previous_wings: Buf<u16, 24>,
}

impl SceneModels {
    pub fn reset(&mut self) {
        self.surfaces.reset();
        self.previous_wings = Buf::new([32768; 24]);
    }

    pub fn new() -> Self {
        let count = PLACED_LIMIT + LIVE_FLOCK_WORDS;
        let definitions = malloc(count);
        let mut rows = unsafe { definitions.as_u16_array() };
        if !gpu_window_asset_read(rows, LIVE_PLACED_MODELS.first_sector, 0, count) {
            halt(0x7e30);
        }
        // Plain placements can take the coarse cull path without checking
        // special model classes. Large model IDs keep the general path.
        if DYN_MODEL_COUNT <= PLACED_BOX_MODEL {
            let mut object = 0u16;
            while object < PLACED_LIMIT {
                let model = rows[object];
                if model < DYN_MODEL_COUNT
                    && object != 125
                    && object != 239
                    && LIVE_PLACED_BOX[object >> 4] & (1u16 << (object & 15)) != 0
                {
                    rows[object] = model | PLACED_BOX_MODEL;
                }
                object += 1;
            }
        }
        Self {
            definitions,
            surfaces: live_mesh::SurfaceMeshes::new(),
            previous_wings: Buf::new([32768; 24]),
        }
    }
}

struct Publication {
    groups: u16,
    special: bool,
    box_bounds: PlacedBounds,
}

impl Publication {
    fn new(view: &Mat3x4) -> Self {
        Self { groups: 0, special: false, box_bounds: placed_bounds(view) }
    }
}

struct PlacedBounds {
    x_min: fix32,
    x_max: fix32,
    z_min: fix32,
    z_max: fix32,
    valid: bool,
    source_units: bool,
}

#[inline]
fn inside_box(point: vec3, limit: u16) -> bool {
    let span = limit * 2;
    point.x().hi_bits() + limit < span && point.y().hi_bits() + limit < span
        && point.z().hi_bits() + limit < span
}

#[inline]
fn source_in_placed_box(pose: Array<u16>, bounds: &PlacedBounds) -> bool {
    // In [-8,8) high words, the two fixed multiplies cannot wrap.
    if pose[3u16] + 8 < 16 && pose[5u16] + 8 < 16 && pose[7u16] + 8 < 16 {
        let x = fix32::load_words(pose, 2);
        let z = fix32::load_words(pose, 6);
        return x >= bounds.x_min && x <= bounds.x_max && z >= bounds.z_min && z <= bounds.z_max;
    }
    true
}

fn placed_bounds(view: &Mat3x4) -> PlacedBounds {
    let a = view.row0;
    let b = view.row1;
    let c = view.row2;
    let x = vec3::new(a.x, b.x, c.x);
    let y = vec3::new(a.y, b.y, c.y);
    let z = vec3::new(a.z, b.z, c.z);
    let shift = vec3::new(a.w, b.w, c.w);
    let mut bounds = PlacedBounds {
        x_min: fix32::zero(), x_max: fix32::zero(),
        z_min: fix32::zero(), z_max: fix32::zero(), valid: false, source_units: false,
    };
    if !inside_box(x, 2) || !inside_box(y, 2) || !inside_box(z, 2) || !inside_box(shift, 256) {
        return bounds;
    }
    let xy = fdot(x, y).abs();
    let xz = fdot(x, z).abs();
    let yz = fdot(y, z).abs();
    let limit = fix!(0.001953125);
    let one = fix32::one();
    if (fdot(x, x) - one).abs() + xy + xz > limit
        || (fdot(y, y) - one).abs() + xy + yz > limit
        || (fdot(z, z) - one).abs() + xz + yz > limit {
        return bounds;
    }
    let eye = vec2::new(-fdot(x, shift), -fdot(z, shift));
    let right = vec2::new(a.x.abs(), a.z.abs());
    let up = vec2::new(b.x.abs(), b.z.abs());
    let back = vec2::new(c.x, c.z);
    let near = fix!(-2);
    let far = fix!(20.75);
    let near_center = eye - back * near;
    let far_center = eye - back * far;
    let near_span = right * (near * fix!(0.8) + fix!(2))
        + up * (near * fix!(0.5) + fix!(2));
    let far_span = right * (far * fix!(0.8) + fix!(2))
        + up * (far * fix!(0.5) + fix!(2));
    let nlow = near_center - near_span;
    let flow = far_center - far_span;
    let nhigh = near_center + near_span;
    let fhigh = far_center + far_span;
    // Transpose error is at most (1/512 + 3 Q16 counts) times a
    // 64-unit position. Both projection and the box endpoints are Q16.
    let guard = fix!(0.25);
    bounds.x_min = (if nlow.x() < flow.x() { nlow.x() } else { flow.x() }) - guard;
    bounds.x_max = (if nhigh.x() > fhigh.x() { nhigh.x() } else { fhigh.x() }) + guard;
    bounds.z_min = (if nlow.y() < flow.y() { nlow.y() } else { flow.y() }) - guard;
    bounds.z_max = (if nhigh.y() > fhigh.y() { nhigh.y() } else { fhigh.y() }) + guard;
    // For this asset transform a bounded Q10 coordinate maps to exactly
    // eight output counts. Move the interval conversion out of the object loop.
    if MAP_CENTERED && MAP_SCALE_LO == 8192 && MAP_SCALE_HI == 0 {
        bounds.source_units = true;
        let to_source = fix!(0.125);
        bounds.x_min = bounds.x_min * to_source;
        bounds.x_max = bounds.x_max * to_source;
        bounds.z_min = bounds.z_min * to_source;
        bounds.z_max = bounds.z_max * to_source;
    }
    bounds.valid = true;
    bounds
}

pub fn publish(
    scene: &mut SceneModels,
    models: &mut Models,
    frame: &live_fx::Frame,
    view: &Mat3x4,
) -> u16 {
    let incoming = read_dseg_page(3);
    let state = &frame.state[0u16];
    let mut progress = Publication::new(view);
    publish_list(scene, models, &state.runtime.ordinary, frame, view, &mut progress);
    progress.special = true;
    publish_list(scene, models, &state.runtime.special, frame, view, &mut progress);
    unsafe { write_dseg_page(3, incoming) };
    progress.groups
}

pub fn publish_flocks(scene: &mut SceneModels, models: &mut Models, groups: u16, view: &Mat3x4) {
    if groups == 0 {
        return;
    }
    let saved = read_dseg_page(3);
    let vertices: Buf<u16, 24> = Buf::new([0; 24]);
    let mut source = vertices.as_array();
    let wing_models: Buf<u16, 2> = Buf::new([LIVE_FLOCK_NEUTRAL; 2]);
    let mut shapes = wing_models.as_array();
    let mut previous = scene.previous_wings.as_array();
    let second = models.second_recording_slot();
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
                if left == right {
                    if left == 11 {
                        shapes[slot] = LIVE_FLOCK_NEUTRAL;
                        slot += 1;
                        continue;
                    }
                    if left == (-50i16) as u16 || left == 50 {
                        shapes[slot] = LIVE_FLOCK_FLAP + (left == 50) as u16;
                        slot += 1;
                        continue;
                    }
                }
                shapes[slot] = LIVE_FLOCK + model;
                let cache = model * 2 + second as u16 * 12;
                if previous[cache] != left || previous[cache + 1] != right {
                    previous[cache] = left;
                    previous[cache + 1] = right;
                    let mut i = 0u16;
                    while i < 24 {
                        source[i] = wing[4 + i];
                        i += 1;
                    }
                    let remap = unsafe {
                        scene.definitions.add((PLACED_LIMIT + model * 14) as i16).as_u16_array()
                    };
                    let ids = unsafe { remap.as_ptr().add(2).as_u16_array() };
                    live_mesh::update_meshlet(source, ids, live_mesh::meshlet_sector(remap[0u16], second), remap[1u16]);
                    unsafe { write_dseg_page(3, actors) };
                }
                slot += 1;
            }
            let mut bird = 0u16;
            while bird < 8 {
                let pose = unsafe { bank.add((first + 68 + bird * 28) as i16).as_u16_array() };
                models.publish_live_columns(pose, 6, 0, shapes[(bird < 4) as u16], view);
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
    progress: &mut Publication,
) {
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
    let ids = list.items;
    let stride = if ordered::is_packed(list) { 1 } else { 2 };
    let limit = list.count * stride;
    let mut at = 0u16;
    while at < limit {
        let object = ids[at];
        at += stride;
        if stride == 2 && ids[at - 1] != 0 {
            continue;
        }
        if object >= PLACED_LIMIT {
            if object < frame.object_count {
                publish_weapon(models, frame, view, object);
            }
            continue;
        }
        if object >= FLOCKS_FIRST && object < FLOCKS_FIRST + 3 {
            groups |= 1u16 << (object - FLOCKS_FIRST);
            continue;
        }
        let mut model = defs[object];
        if model == NO_VISUAL {
            continue;
        }
        let flags = lifetimes[object * 8 + 7];
        if DYN_MODEL_COUNT <= PLACED_BOX_MODEL && model & 0xe000 == PLACED_BOX_MODEL {
            model &= !PLACED_BOX_MODEL;
            let bounds = &progress.box_bounds;
            if flags & 129 == 1 && bounds.valid && bounds.source_units {
                unsafe { write_dseg_page(3, world_page) };
                let pose = unsafe { bank.add((object * COLLIDER_WORDS) as i16).as_u16_array() };
                if source_in_placed_box(pose, bounds) {
                    let basis = if pose[58u16] != 0 { 26 } else { 8 };
                    models.publish_live_columns(pose, basis, 2, model, view);
                }
                continue;
            }
        }
        let broken = flags & 128 != 0;
        if flags & 1 == 0 || (model == BROKEN_VISUAL_ONLY && !broken) {
            continue;
        }
        if model != BROKEN_VISUAL_ONLY && model & SHATTER_MODEL != 0 {
            model &= !SHATTER_MODEL;
            if progress.special && live_fragments::publish_shatter(models, state, object, view) {
                continue;
            }
        }
        if object == 125 || object == 239 {
            let train = if object == 125 { 0 } else { 60 };
            unsafe { write_dseg_page(3, effects_page) };
            if words[scene_trains::STATE_WORD + train] == 0 {
                continue;
            }
        }
        let surface = model & 0x8000 != 0 && !broken;
        if surface {
            let scratch = unsafe { map_stage::groups_scratch().as_u16_array() };
            model = scene.surfaces.model(model & 0x7fff, object, frame.deform, scratch, models.second_recording_slot());
        }
        unsafe { write_dseg_page(3, world_page) };
        let pose = unsafe { bank.add((object * COLLIDER_WORDS) as i16).as_u16_array() };
        let basis = if pose[58u16] != 0 { 26 } else { 8 };
        let pickup = object >= 186 && object < 216;
        if progress.box_bounds.valid && !surface && !broken && !pickup
            && LIVE_PLACED_BOX[object >> 4] & (1u16 << (object & 15)) != 0 {
            let bounds = &progress.box_bounds;
            if bounds.source_units {
                if source_in_placed_box(pose, bounds) {
                    models.publish_live_columns(pose, basis, 2, model, view);
                }
            } else {
                let point = live_pose::part_position(pose, 2);
                if !inside_box(point, 64)
                    || (point.x() >= bounds.x_min && point.x() <= bounds.x_max
                        && point.z() >= bounds.z_min && point.z() <= bounds.z_max) {
                    models.publish_live_columns_at(pose, basis, point, model, view);
                }
            }
            continue;
        }
        // The airborne parachute shares the pickup's pose. Fragments can remap the source page.
        if broken || pickup {
            live_pose::part_columns(output, pose, basis, 2, model);
            if broken {
                live_fragments::publish(models, frame, object, output, view);
            } else {
                models.publish_live(output, view);
            }
        } else {
            models.publish_live_columns(pose, basis, 2, model, view);
        }

        if pickup {
            unsafe { write_dseg_page(3, world_page + 1) };
            let flags = words[object * 16 + 8];
            let landed = flags & 4 != 0;
            if flags & 8 == 0 && (!landed || flags & 2 != 0) {
                if landed {
                    let flight = pickup_runtime::FLIGHT_WORD + (object - 186) * 54;
                    if words[flight + 20] != 0 {
                        let chute = unsafe { bank.add((flight + 28) as i16).as_u16_array() };
                        models.publish_live_columns(chute, 0, 18, LIVE_LANDED_PARACHUTE, view);
                    }
                } else {
                    let mut row = output;
                    row[0u16] = LIVE_PARACHUTE;
                    models.publish_live(output, view);
                }
            }
        }
    }
    progress.groups |= groups;
}

fn publish_weapon(models: &mut Models, frame: &live_fx::Frame,
                  view: &Mat3x4, object: u16) {
    let weapons = &frame.player[0u16].weapons;
    if object >= weapons.object_capacity || object < frame.fixed_objects {
        return;
    }
    let kind = scene_creation::component_kind(weapons, object);
    if kind != 1 && kind != 2 && kind != 4 {
        return;
    }
    let slot = weapons.directory[object * weapons.directory_stride + 1];
    unsafe { write_dseg_page(3, scene_creation::page(weapons, kind, slot)) };
    let mesh = scene_creation::record(weapons, object, 3);
    if mesh[2u16] == 0 {
        return;
    }
    // Exploded projectiles keep their component for the fading trails.
    if kind == 1 && mesh[WEAPON_PAYLOAD + 8] & 1 != 0 {
        return;
    }
    let mut model = LIVE_HOMING;
    if kind == 2 {
        // The ordinary mine and the enhanced mine have distinct source shapes.
        if fix32::load_words(mesh, WEAPON_PAYLOAD + 4) != fix32::zero() {
            return;
        }
        model = LIVE_MINE;
    } else if kind == 4 {
        // The UFO disc always uses its sprite; the beam has its own active phase.
        if mesh[WEAPON_PAYLOAD + 2] & 4 == 0 {
            return;
        }
    }
    unsafe { write_dseg_page(3, frame.dynamic_page) };
    let at = (object - frame.fixed_objects) * DYNAMIC_COLLIDER_WORDS;
    let pose = unsafe { Ptr::from_addr(0xc000).add(at as i16).as_u16_array() };
    let basis = if pose[58u16] != 0 { 26 } else { 8 };
    if kind == 4 {
        models.publish_ufo_beam(pose, basis, view);
    } else {
        models.publish_live_columns(pose, basis, 2, model, view);
    }
}
