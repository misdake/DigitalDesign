//! Publish camera-facing sprites directly from the live weapon and smoke owners.
use crate::dsl_rt::*;
use crate::{
    attitude, collision, deform_contact, effect_pool, explosion, explosion_blasts, integer, ordered,
    particle_sprite,
    player_world, prefix, projectile, projectile_trail, quad_pool, random, scene_creation, scene_parent,
    smoker, trig_lookup, vehicle_pose,
};
mod boot_resources;
mod dynamic;
mod gpu_window;
mod live_flame;
mod live_pose;
mod live_shield;
mod map_stage;
mod pickup_mesh;
mod render_settings;
use boot_resources::*;
use dynamic::{Models, TrailRows, BOOST_GLOW_FIRST_TILE_PAIR, LIGHT_DEPTH_SHIFT, LIGHT_TEXTURE_TILE, NO_SPRITE_TILE, SPRITE_CLIP, SPRITE_LOCAL_CARD, SPRITE_NATIVE_BLAST, SPRITE_ORDINARY_ALPHA, SPRITE_VIEW_EDGE, SPRITE_WIDE_POSE, TRIANGLE_ALPHA};
use gpu_window::{gpu_memory_faulted, gpu_window_asset_read};
use pickup_mesh::quad_edge;
use render_settings::EFFECT_NEAR_DEPTH;

// Both effect states follow the object header, as in the scene update.
const WEAPON_EFFECT_WORD: u16 = 30;
const QUAD_SECOND_TRIANGLE: u16 = 1;
const QUAD_RESERVE_PAIR: u16 = 2;
const QUAD_BAND_POINTS: u16 = 4;
const SPRITE_VERTEX_TINT: u16 = 4;
const FIREBALL: u16 = 16;
const SMKE2: u16 = 19;
const SMOKE2: u16 = 20;
const GLOW: u16 = 6;
const FILTH: u16 = 26;
const CRAP: u16 = 27;
const SPLASH2: u16 = 28;
const FILTH_LIGHT: u16 = 29;

pub struct Particles {
    definitions: Ptr,
    quads: Ptr,
    trail_rows: TrailRows,
}

impl Particles {
    pub fn new() -> Self {
        let definitions = malloc(128);
        if !gpu_window_asset_read(
            unsafe { definitions.as_u16_array() },
            LIVE_SPRITE_MODELS.first_sector,
            0,
            128,
        ) {
            halt(0x7e31);
        }
        let quads = malloc(LIVE_QUAD_COUNT * 6);
        if !gpu_window_asset_read(
            unsafe { quads.as_u16_array() },
            LIVE_QUAD_MODELS.first_sector,
            0,
            LIVE_QUAD_COUNT * 6,
        ) {
            halt(0x7e32);
        }
        live_shield::load_tables();
        let defs = unsafe { definitions.as_u16_array() };
        let glow = GLOW * 4;
        let trail_rows = TrailRows::new(defs[glow], defs[glow + 1] == 1 && defs[glow + 2] != 0);
        Self { definitions, quads, trail_rows }
    }
}

pub struct Frame {
    pub deform: Array<deform_contact::Component>,
    pub state: Array<scene_parent::State>,
    pub player: Array<player_world::Player>,
    pub pickups: Array<crate::pickup_runtime::Pickups>,
    pub camera_pose: Array<u16>,
    pub object_count: u16,
    pub fixed_objects: u16,
    pub dynamic_page: u16,
    pub prefixes: Array<prefix::State>,
    pub boost_delta: u16,
    pub world_page: u16,
    pub effects_page: u16,
    pub hud_mode: u16,
    pub car_decisions: Array<u16>,
}

struct Sprites {
    defs: Array<u16>,
    row: Array<u16>,
    view: Mat3x4,
    card_basis: Array<u16>,
    eye_x: fix32,
    eye_y: fix32,
    eye_z: fix32,
    eye_fraction_x: fix32,
    eye_fraction_y: fix32,
    eye_fraction_z: fix32,
    sine: Array<i16>,
    rotation_page: u16,
    rotation_table: Array<u16>,
}

const ROTATION_GENERIC: u16 = 256;
const ROTATION_INVALID: u16 = 257;

fn words_at(words: Array<u16>, at: u16) -> Array<u16> {
    unsafe { words.as_ptr().add(at as i16).as_u16_array() }
}

#[inline]
fn tiled_smoke_source(source: Array<u16>, material: u16, gray: u16) -> bool {
    (material == SMKE2 || material == SMOKE2)
        && (source[8u16] == 1 || source[8u16] == 3) && source[9u16] == 0
        && source[16u16] == 0 && source[17u16] == 16191
        && source[18u16] >> 8 == gray && source[19u16] & 255 == gray
}

fn sprite_model(defs: Array<u16>, source: Array<u16>) -> u16 {
    let material = source[0u16];
    if source[1u16] != 0 || material >= 32 {
        return 65535;
    }
    if material == LIVE_BLAST_MATERIAL {
        let uv = source[16u16];
        if uv & 0x9f9f != 0 {
            return 65535;
        }
        let frame = ((uv >> 5) & 3) | ((uv >> 11) & 12);
        return LIVE_BLAST + frame;
    }
    let gray = source[18u16] & 255;
    if material == FIREBALL && source[8u16] == 1 && source[9u16] == 0
        && source[16u16] == 0 && source[17u16] == 16191
        && source[18u16] == 0x8080 && source[19u16] & 255 == 128
    {
        return LIVE_TILED_SPRITE;
    }
    if tiled_smoke_source(source, material, gray) {
        return if gray == 0 { 65535 } else { LIVE_TILED_SPRITE };
    }
    let at = material * 4;
    let first = defs[at];
    if first == 0 {
        return 65535;
    }
    let tiles = defs[at + 1];
    let size = defs[at + 2];
    let uv = source[16u16];
    let mut tile = 0u16;
    if tiles == 1 {
        if (uv & 255) >= size || (uv >> 8) >= size { return 65535; }
    } else {
        let x = (uv & 255) / size;
        let y = (uv >> 8) / size;
        if x >= tiles || y >= tiles { return 65535; }
        tile = y * tiles + x;
    }
    let mut light = source[18u16] & 255;
    let green = source[18u16] >> 8;
    let blue = source[19u16] & 255;
    if green > light {
        light = green;
    }
    if blue > light {
        light = blue;
    }
    if light == 0 {
        return 65535;
    }
    let mut shade = (light - 1) >> 5;
    if shade > 3 {
        shade = 3;
    }
    if source[8u16] == 0 && source[9u16] == 0 {
        shade >>= 1;
    }
    first + tile * 4 + shade
}

fn sprite(models: &mut Models, sprites: &Sprites, source: Array<u16>, position: Array<u16>) {
    let model = sprite_model(sprites.defs, source);
    if model == 65535 {
        return;
    }
    if model != LIVE_TILED_SPRITE && source[0u16] != LIVE_BLAST_MATERIAL
        && fix32::load_words(source, 10) == fix32::zero() {
        flat_sprite(models, sprites, source, position, model);
        return;
    }
    sprite_mesh(models, sprites, source, position, model, 0);
}

fn flat_sprite(models: &mut Models, sprites: &Sprites, source: Array<u16>, position: Array<u16>, model: u16) {
    let size = vec2::load_words(source, 12) * fix!(8);
    let width = size.x();
    let height = size.y();
    if width <= fix32::zero() || height <= fix32::zero() { return; }
    let pose = models.flat_sprite_pose(
        model, live_pose::sprite_position(position), &sprites.view, source[0u16] != LIVE_UFO_MATERIAL,
    );
    if pose.addr() == 0 { return; }

    flat_card_axes(sprites, source[20u16], pose, width, height);
}

#[inline]
fn sprite_negative_sine(word: u16) -> u16 {
    0u16 - (word & 8191) + ((word >> 13) & 1) - ((word >> 14) & 1)
}

fn sprite_rotation(sprites: &Sprites, angle: u16) -> fix32 {
    let page = sprites.rotation_page;
    if page == ROTATION_GENERIC {
        return trig_lookup::pair(sprites.sine, angle, angle + 4096);
    }
    if page == ROTATION_INVALID || gpu_memory_faulted() {
        halt(0x7d02);
    }
    let saved = read_dseg_page(3);
    unsafe { write_dseg_page(3, page) };
    let words = sprites.rotation_table;
    let index = angle & 8191;
    // A quarter turn toggles the upper bit of the resident half-turn index.
    let sine = words[index];
    let cosine = words[index ^ 4096];
    unsafe { write_dseg_page(3, saved) };

    let s = if angle < 8192 {
        sine & 8191
    } else {
        sprite_negative_sine(sine)
    };
    let c = if angle < 4096 {
        cosine & 8191
    } else if angle < 12288 {
        sprite_negative_sine(cosine)
    } else {
        (cosine & 8191) + (cosine >> 15)
    };
    fix32::from_words(s, c)
}

#[inline]
fn flat_card_axes(sprites: &Sprites, rotation: u16, pose: Ptr, width: fix32, height: fix32) {
    card_axes(sprites, rotation, pose, width, height, false);
}

fn card_axes(sprites: &Sprites, rotation: u16, pose: Ptr, width: fix32, height: fix32, packed: bool) {
    let angle = rotation >> 2;
    let trig = sprite_rotation(sprites, angle);
    let sn = trig.lo_bits() as i16;
    let cs = trig.hi_bits() as i16;
    let s = fix32::from_words((sn as u16) << 4, (sn >> 12) as u16);
    let c = fix32::from_words((cs as u16) << 4, (cs >> 12) as u16);
    let right = vec3::load_words(sprites.card_basis, 12);
    let up = vec3::load_words(sprites.card_basis, 18);
    let mut x = (right * c - up * s) * width;
    let mut y = (right * s + up * c) * height;
    if !packed {
        x = x * fix!(0.0625);
        y = y * fix!(0.0625);
    }
    write_card_axes(unsafe { pose.as_u16_array() }, 0, x, y);
}

fn store_card_axes(row: Array<u16>, base: u16, x: vec3, y: vec3) {
    write_card_axes(row, base, x * fix!(0.0625), y * fix!(0.0625));
}

fn write_card_axes(mut row: Array<u16>, base: u16, u: vec3, v: vec3) {
    row[base] = u.x().lo_bits();
    row[base + 1] = u.y().lo_bits();
    row[base + 2] = u.z().lo_bits();
    row[base + 3] = v.x().lo_bits();
    row[base + 4] = v.y().lo_bits();
    row[base + 5] = v.z().lo_bits();
    fix32::store_words(row, base + 6, fix32::zero());
    row[base + 8] = 0;
}

fn sprite_mesh(
    models: &mut Models, sprites: &Sprites, source: Array<u16>, position: Array<u16>, model: u16,
    style: u16,
) {
    if model == LIVE_TILED_SPRITE && (LIVE_RESIDENT || style & 3 == 0)
        && (source[0u16] == SMKE2 || source[0u16] == SMOKE2)
    {
        smoke_sprite(models, sprites, source, position, false);
    } else if (style == SPRITE_VERTEX_TINT || style == (SPRITE_VERTEX_TINT | SPRITE_ORDINARY_ALPHA))
        && model != LIVE_TILED_SPRITE && source[0u16] != LIVE_BLAST_MATERIAL
        && source[10u16] == 0 && source[11u16] == 0
    {
        flat_tinted_card(models, sprites, source, position, model, style);
    } else {
        sprite_geometry(models, sprites, source, position, model, style);
    }
}

// This card has no depth bias, split face or blast-specific grid.
// Reserve from the same alpha queue before expanding its World columns.
fn flat_tinted_card(
    models: &mut Models, sprites: &Sprites, source: Array<u16>, position: Array<u16>, model: u16,
    style: u16,
) {
    let size = vec2::load_words(source, 12) * fix!(8);
    if size.x() <= fix32::zero() || size.y() <= fix32::zero() { return; }
    let pose = models.flat_tinted_sprite_pose(
        model, live_pose::sprite_position(position), &sprites.view,
        style & SPRITE_ORDINARY_ALPHA == 0, sprite_tint(source),
    );
    if pose.addr() != 0 {
        flat_card_axes(sprites, source[20u16], pose, size.x(), size.y());
    }
}

fn sprite_tint(source: Array<u16>) -> fix32 {
    let red_green = source[18u16];
    fix32::from_words(
        light_channel(red_green & 255) | (light_channel(red_green >> 8) << 8),
        light_channel(source[19u16] & 255),
    )
}

fn sprite_geometry(
    models: &mut Models, sprites: &Sprites, source: Array<u16>, position: Array<u16>, model: u16,
    style: u16,
) {
    let face = style & 3;
    let size = vec2::load_words(source, 12) * fix!(8);
    let width = size.x();
    let height = size.y();
    if width <= fix32::zero() || height <= fix32::zero() {
        return;
    }
    let mut center = live_pose::sprite_position(position);
    let source_center = center;
    let mut factor = fix32::one();
    let mut correction = fix32::zero();
    let world_scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let bias = fmul_lo32(fix32::load_words(source, 10), fix32::from_words(16384, 0)) * world_scale;
    let r = sprites.view.row2;
    let depth = -fdot(vec3::new(r.x, r.y, r.z), center) - r.w;
    let mut shifted = depth;
    let biased = bias != fix32::zero() && depth > fix32::zero();
    if biased {
        shifted = depth + bias;
        let minimum = EFFECT_NEAR_DEPTH * world_scale;
        if shifted < minimum {
            shifted = minimum;
        }
        factor = shifted * frcp(depth);
        correction = depth - shifted;
    }
    if biased {
        let eye = vec3::new(sprites.eye_x, sprites.eye_y, sprites.eye_z);
        center = eye + (center - eye) * factor;
    }
    let angle = source[20u16] >> 2;
    let trig = sprite_rotation(sprites, angle);
    let sn = trig.lo_bits() as i16;
    let cs = trig.hi_bits() as i16;
    let s = fix32::from_words((sn as u16) << 4, (sn >> 12) as u16);
    let c = fix32::from_words((cs as u16) << 4, (cs >> 12) as u16);
    let right = vec3::load_words(sprites.card_basis, 12);
    let up = vec3::load_words(sprites.card_basis, 18);
    let mut x = (right * c - up * s) * (width * factor);
    let mut y = (right * s + up * c) * (height * factor);
    let blast = source[0u16] == LIVE_BLAST_MATERIAL;
    let pages = if blast && face == 0 { live_blast_pages(model - LIVE_BLAST) } else { 0 };
    let has_pages = pages & 15 != 0 && pages >> 4 != 0;
    let split_blast = has_pages && pages & 15 != pages >> 4;
    let edge = blast && !split_blast
        && shifted >= EFFECT_NEAR_DEPTH
        && crosses_view(&sprites.view, center, x, y, shifted);
    // The rasterizer bounds coverage to the viewport without clipping geometry.
    // Keep near-plane and very large cards on the clipped path.
    let local_card = blast && shifted > EFFECT_NEAR_DEPTH * fix!(2)
        && shifted < fix32::from_words(MAP_FAR_LOW, MAP_FAR_HIGH) - fix!(1)
        && ((blast && !split_blast && !edge)
            || !crosses_view(&sprites.view, center, x, y, shifted * fix!(2)));
    let native_blast = has_pages && !edge;
    let wide = native_blast;
    if edge || wide {
        // Keep the low bits through rotation and depth bias. Clipped vertices
        // can land close to a native position-grid half step.
        let scale = if wide {
            wide_card_scale(&r, source_center, depth, shifted, bias, factor)
        } else if shifted < depth {
            depth_ratio_wide(shifted, depth)
        } else {
            factor * fix!(16)
        };
        let w = width * scale;
        let h = height * scale;
        let right_wide = vec3::load_words(sprites.card_basis, 0);
        let up_wide = vec3::load_words(sprites.card_basis, 6);
        let shift = if wide { 4 } else { 8 };
        x = round_columns(right_wide * (c * w) - up_wide * (s * w), shift);
        y = round_columns(right_wide * (s * h) + up_wide * (c * h), shift);
        if wide {
            center = wide_card_center(sprites, source_center, scale, biased);
        } else if biased {
            let eye = vec3::new(sprites.eye_x, sprites.eye_y, sprites.eye_z);
            center = eye + round_columns((source_center - eye) * scale, 4);
        }
    }
    let mut row = sprites.row;
    row[0u16] = model;
    if wide {
        let frame = model - LIVE_BLAST;
        store_wide_card(row, x, y, center, frame);
        center = center * fix!(0.0625);
    } else {
        store_card_axes(row, 1, x, y);
        if face != 0 || edge {
            // The card has no local Z. Keep the low bits of each in-plane column there.
            row[7u16] = (x.x().lo_bits() & 15) | ((x.y().lo_bits() & 15) << 4) | ((x.z().lo_bits() & 15) << 8);
            row[8u16] = (y.x().lo_bits() & 15) | ((y.y().lo_bits() & 15) << 4) | ((y.z().lo_bits() & 15) << 8);
        }
        if edge {
            row[9u16] = model - LIVE_BLAST;
        }
    }
    fix32::store_words(row, 10, center.x());
    fix32::store_words(row, 12, center.y());
    fix32::store_words(row, 14, center.z());
    let mut texture_pair = NO_SPRITE_TILE;
    if model == LIVE_TILED_SPRITE {
        let red = source[18u16] & 255;
        if source[0u16] == FIREBALL {
            texture_pair = LIVE_FIREBALL_TILE_PAIR;
        } else if source[0u16] == 6 {
            let blue = source[19u16] & 255;
            texture_pair = BOOST_GLOW_FIRST_TILE_PAIR + red - 42 + ((blue - 74) >> 3);
        } else {
            let gray = if red > 128 { 128 } else { red };
            texture_pair = (source[0u16] - SMKE2) * 128 + gray - 1;
        }
    }
    let clip = if shifted < EFFECT_NEAR_DEPTH { SPRITE_CLIP } else if edge {
        SPRITE_VIEW_EDGE
    } else if native_blast { SPRITE_NATIVE_BLAST } else { 0 };
    let mut options = face | clip | (style & SPRITE_ORDINARY_ALPHA)
        | if wide { SPRITE_WIDE_POSE } else { 0 };
    if local_card { options |= SPRITE_LOCAL_CARD; }
    if wide && shifted < depth && shifted == depth + bias && shifted >= EFFECT_NEAR_DEPTH {
        let units = integer::sar(bias, 11).lo_bits() as i16;
        if units >= -128 && units < 0 {
            options |= ((units as u16) & 255) << 3;
        }
    }
    if style & SPRITE_VERTEX_TINT != 0 {
        models.publish_tinted_sprite(row, &sprites.view, correction, options, sprite_tint(source));
    } else {
        if source[0u16] == LIVE_UFO_MATERIAL { options |= SPRITE_ORDINARY_ALPHA; }
        models.publish_sprite(row, &sprites.view, correction, texture_pair, options);
    }
}

// X/Y are retained from the visibility test. Keep the Q12 trig pair
// packed until the sorted gather, so a particle fits the existing pose.
fn particle_pose(sprites: &Sprites, source: Array<u16>, pose: Ptr, k: fix32, size: vec2) {
    let data = unsafe { pose.as_u16_array() };
    fix32::store_words(data, 0, k);
    fix32::store_words(data, 2, size.x());
    fix32::store_words(data, 6, size.y());
    fix32::store_words(data, 10, sprite_rotation(sprites, source[20u16] >> 2));
}

fn smoke_sprite(
    models: &mut Models,
    sprites: &Sprites,
    source: Array<u16>,
    position: Array<u16>,
    deferred: bool,
) {
    let size = vec2::load_words(source, 12) * fix!(8);
    let width = size.x();
    let height = size.y();
    if width <= fix32::zero() || height <= fix32::zero() {
        return;
    }
    let center = live_pose::sprite_position(position);
    let r = &sprites.view.row2;
    let scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let bias = fmul_lo32(fix32::load_words(source, 10), fix32::from_words(16384, 0)) * scale;
    let depth = -fdot(vec3::new(r.x, r.y, r.z), center) - r.w;
    let biased = bias != fix32::zero() && depth > fix32::zero();
    let mut shifted = depth;
    let mut wide_scale = fix!(16);
    let mut draw_center = center;
    let mut draw_depth = depth;
    let mut tail = 0u16;
    if biased {
        // Before the wide divide, reject only unambiguous misses. A half-unit
        // pull at z >= 2 retains >= 3/4 of the distance to each side plane.
        // 2.5 covers the 1.75 draw radius / 0.75 plus fixed-point rounding.
        if depth >= fix!(2) && bias >= fix!(-0.5) && bias < fix32::zero()
            && (depth > fix!(67) || outside_sides(&sprites.view, center, depth, fix!(2.5)))
        {
            return;
        }
        shifted = (depth + bias).max(EFFECT_NEAR_DEPTH * scale);
        let factor = if shifted >= depth { shifted * frcp(depth) } else { fix32::one() };
        wide_scale = wide_card_scale(r, center, depth, shifted, bias, factor);
        let wide_center = wide_card_center(sprites, center, wide_scale, true);
        draw_center = wide_center * fix!(0.0625);
        draw_depth = -fdot(vec3::new(r.x, r.y, r.z), draw_center) - r.w;
        tail = wide_card_tail(wide_center, 0);
    }
    // Unbiased smoke is already Q16. Only moving along the view ray needs
    // a second depth projection and the four fractional bits per axis.
    let pose = models.reserve_smoke_sprite(draw_center, draw_depth, &sprites.view, deferred);
    if pose == 65535 {
        return;
    }
    let output = models.sprite_pose_ptr(pose);
    if LIVE_RESIDENT {
        let red = source[18u16] & 255;
        let gray = if red > 128 { 128 } else { red };
        let tile = (source[0u16] - SMKE2) * 128 + gray - 1;
        if biased {
            // Culling used the pulled center, while GP applies the depth
            // compensation to the original camera-space coordinates.
            let axes = unsafe { addr_of(&sprites.view.row0.x).as_u16_array() };
            let data = unsafe { output.as_u16_array() };
            fix32::store_words(data, 4, fdot(vec3::load_words(axes, 0), center) + sprites.view.row0.w);
            fix32::store_words(data, 8, fdot(vec3::load_words(axes, 8), center) + sprites.view.row1.w);
        }
        // Limit fill when the camera crosses a square puff. At this FOV
        // a half-size of 0.35 * depth leaves room for two overlapping puffs.
        // GP scales both center and axes for depth bias, so use the original
        // depth here and undo the 8x particle size conversion above.
        let max_half = depth * fix!(0.35);
        let quad_size = if width == height && width > max_half && max_half > fix32::zero() {
            let radius = max_half * fix!(0.125);
            vec2::new(radius, radius)
        } else {
            vec2::load_words(source, 12)
        };
        particle_pose(sprites, source, output, wide_scale, quad_size);
        models.finish_smoke_quad(pose, tile, shifted, depth - shifted);
        return;
    }
    let row = unsafe { output.as_u16_array() };
    vec3::store_words(row, 9, draw_center);

    let angle = source[20u16] >> 2;
    let trig = sprite_rotation(sprites, angle);
    let sn = trig.lo_bits() as i16;
    let cs = trig.hi_bits() as i16;
    let s = fix32::from_words((sn as u16) << 4, (sn >> 12) as u16);
    let c = fix32::from_words((cs as u16) << 4, (cs >> 12) as u16);
    let mut options = SPRITE_WIDE_POSE;
    if shifted < EFFECT_NEAR_DEPTH {
        options |= SPRITE_CLIP;
    }
    // In the depth-safe span the native quad can leave viewport bounding
    // to the rasterizer. Preserve the clipped path at either depth boundary.
    if shifted > EFFECT_NEAR_DEPTH * fix!(2)
        && shifted < fix32::from_words(MAP_FAR_LOW, MAP_FAR_HIGH) - fix!(1)
    {
        options |= SPRITE_LOCAL_CARD;
    }
    if shifted < depth && shifted == depth + bias && shifted >= EFFECT_NEAR_DEPTH {
        let units = integer::sar(bias, 11).lo_bits() as i16;
        if units >= -128 && units < 0 {
            options |= ((units as u16) & 255) << 3;
        }
    }

    let w = width * wide_scale;
    let h = height * wide_scale;
    let right = vec3::load_words(sprites.card_basis, 0);
    let up = vec3::load_words(sprites.card_basis, 6);
    let x = round_columns(right * (c * w) - up * (s * w), 4);
    let y = round_columns(right * (s * h) + up * (c * h), 4);
    store_wide_axes(row, x, y);
    let red = source[18u16] & 255;
    let gray = if red > 128 { 128 } else { red };
    let texture_pair = (source[0u16] - SMKE2) * 128 + gray - 1;
    // Both native halves share one atlas, sort key, and clipped-edge grid.
    models.finish_sprite_pose(pose, depth - shifted, texture_pair, options, tail);
}

fn store_wide_card(mut row: Array<u16>, x: vec3, y: vec3, center: vec3, frame: u16) {
    store_wide_axes(words_at(row, 1), x, y);
    row[16u16] = wide_card_tail(center, frame);
}

fn store_wide_axes(mut row: Array<u16>, x: vec3, y: vec3) {
    // The unused local Z column carries eight fraction bits per X/Y component.
    let x_high = x * fix!(0.00390625);
    let y_high = y * fix!(0.00390625);
    row[0u16] = x_high.x().lo_bits();
    row[1u16] = x_high.y().lo_bits();
    row[2u16] = x_high.z().lo_bits();
    row[3u16] = y_high.x().lo_bits();
    row[4u16] = y_high.y().lo_bits();
    row[5u16] = y_high.z().lo_bits();
    row[6u16] = (x.x().lo_bits() & 255) | (y.x().lo_bits() << 8);
    row[7u16] = (x.y().lo_bits() & 255) | (y.y().lo_bits() << 8);
    row[8u16] = (x.z().lo_bits() & 255) | (y.z().lo_bits() << 8);
}

#[inline]
fn wide_card_tail(center: vec3, frame: u16) -> u16 {
    (center.x().lo_bits() & 15) | ((center.y().lo_bits() & 15) << 4)
        | ((center.z().lo_bits() & 15) << 8) | (frame << 12)
}

fn wide_card_scale(r: &Vec4, source_center: vec3, depth: fix32,
                   shifted: fix32, bias: fix32, factor: fix32) -> fix32 {
    if shifted >= depth {
        return factor * fix!(16);
    }
    let forward = vec3::new(-r.x, -r.y, -r.z);
    let depth_q20 = fdot(forward, source_center * fix!(16)) - r.w * fix!(16);
    if depth_q20 <= fix32::zero() {
        return depth_ratio_wide(shifted, depth);
    }
    let mut to = depth_q20 + bias * fix!(16);
    let world_scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let minimum = EFFECT_NEAR_DEPTH * world_scale * fix!(16);
    if to < minimum {
        to = minimum;
    }
    depth_ratio_wide(to, depth_q20)
}

fn wide_card_center(sprites: &Sprites, source_center: vec3, scale: fix32, biased: bool) -> vec3 {
    if !biased {
        return source_center * fix!(16);
    }
    // Carry the discarded eye fraction through the same ray bias.
    let eye = vec3::new(sprites.eye_x, sprites.eye_y, sprites.eye_z);
    let offset = (source_center - eye) * scale;
    let eye_fraction = vec3::new(sprites.eye_fraction_x, sprites.eye_fraction_y, sprites.eye_fraction_z);
    let residual = eye_fraction * (fix!(16) - scale);
    eye * fix!(16) + offset + round_columns(residual, 4)
}

fn crosses_view(view: &Mat3x4, center: vec3, x: vec3, y: vec3, depth: fix32) -> bool {
    let a = view.row0;
    let b = view.row1;
    let horizontal = vec3::new(a.x, a.y, a.z);
    let vertical = vec3::new(b.x, b.y, b.z);
    let width = (fdot(horizontal, center) + a.w).abs()
        + fdot(horizontal, x).abs() + fdot(horizontal, y).abs();
    let height = (fdot(vertical, center) + b.w).abs()
        + fdot(vertical, x).abs() + fdot(vertical, y).abs();
    width >= depth * fix!(0.78515625) || height >= depth * fix!(0.47265625)
}

fn round_columns(value: vec3, shift: u16) -> vec3 {
    // Camera columns use Q20 or Q24. Multiplication by a binary fraction
    // performs the signed shift in the F pipeline, including negative values.
    let scale = if shift == 4 { fix!(0.0625) } else { fix!(0.00390625) };
    let bias = fix32::from_words(if shift == 4 { 8 } else { 128 }, 0);
    vec3::new(value.x() + bias, value.y() + bias, value.z() + bias) * scale
}

// The value is a ratio scaled by sixteen, with twenty fractional bits.
fn depth_ratio_wide(numerator: fix32, denominator: fix32) -> fix32 {
    let zero = fix32::zero();
    // The remainder stays below the denominator. Every group of four bits
    // fits in a signed lane before subtracting the denominator multiples.
    if numerator >= zero && numerator < denominator && denominator <= fix32::from_words(65535, 2047)
    {
        return depth_ratio_hex(numerator, denominator);
    }
    depth_ratio_binary(numerator, denominator)
}

fn depth_ratio_hex(mut numerator: fix32, denominator: fix32) -> fix32 {
    let twice = denominator + denominator;
    let four = twice + twice;
    let eight = four + four;
    let mut low = 0u16;
    let mut preceding = 0u16;
    let mut i = 0u16;
    while i < 5 {
        let mut digit = 0u16;
        numerator = numerator * fix!(16);
        if numerator >= eight {
            numerator = numerator - eight;
            digit |= 8;
        }
        if numerator >= four {
            numerator = numerator - four;
            digit |= 4;
        }
        if numerator >= twice {
            numerator = numerator - twice;
            digit |= 2;
        }
        if numerator >= denominator {
            numerator = numerator - denominator;
            digit |= 1;
        }
        preceding = low;
        low = (low << 4) | digit;
        i += 1;
    }
    // The last shift moved the first digit out of the low word.
    let mut high = preceding >> 12;
    if numerator + numerator >= denominator {
        low += 1;
        if low == 0 {
            high += 1;
        }
    }
    fix32::from_words(low, high)
}

fn depth_ratio_binary(mut numerator: fix32, denominator: fix32) -> fix32 {
    let unit = fix32::from_words(1, 0);
    let mut value = fix32::zero();
    let mut bit = 0u16;
    while bit < 20 {
        value = value + value;
        numerator = numerator + numerator;
        if numerator >= denominator {
            numerator = numerator - denominator;
            value = value + unit;
        }
        bit += 1;
    }
    if numerator + numerator >= denominator {
        value = value + unit;
    }
    value
}

fn q12(value: fix32) -> u16 {
    (value.lo_bits() >> 4) | (value.hi_bits() << 12)
}

pub fn publish(
    particles: &mut Particles, models: &mut Models, frame: &Frame, camera: &Mat3x4, drawable_cars: u16,
) {
    let player = &frame.player[0u16];
    let row: Buf<u16, 17> = Buf::new([0; 17]);
    let a = camera.row0;
    let b = camera.row1;
    let c = camera.row2;
    let t = vec3::new(a.w, b.w, c.w);
    let tx = vec3::new(a.x, b.x, c.x);
    let ty = vec3::new(a.y, b.y, c.y);
    let tz = vec3::new(a.z, b.z, c.z);
    let eye = vec3::new(-fdot(tx, t), -fdot(ty, t), -fdot(tz, t));
    let t_wide = t * fix!(16);
    let eye_fraction = vec3::new(-fdot(tx, t_wide), -fdot(ty, t_wide), -fdot(tz, t_wide))
        - eye * fix!(16);
    let right = vec3::new(-a.x, -a.y, -a.z);
    let up = vec3::new(b.x, b.y, b.z);
    let mut right_wide = right * fix!(16);
    let mut up_wide = up * fix!(16);
    let raw_right = vec3::load_words(frame.camera_pose, 6);
    let raw_forward = vec3::load_words(frame.camera_pose, 18);
    let camera_right = raw_right * fix!(16);
    let camera_forward = raw_forward * fix!(16);
    let view_forward = vec3::new(-c.x, -c.y, -c.z);
    // Recorded View overrides may intentionally supply a different camera.
    if fdot(camera_right, right) > fix!(0.99) && fdot(camera_forward, view_forward) > fix!(0.99) {
        right_wide = camera_right * (frsqrt(fdot(camera_right, camera_right)) * fix!(16));
        let raw_up = raw_cross(raw_forward, raw_right);
        let camera_up = round_columns(raw_up, 8);
        up_wide = round_columns(raw_up, 4) * frsqrt(fdot(camera_up, camera_up));
    }
    let basis: Buf<u16, 24> = Buf::new([0; 24]);
    vec3::store_words(basis.as_array(), 0, right_wide);
    vec3::store_words(basis.as_array(), 6, up_wide);
    vec3::store_words(basis.as_array(), 12, right);
    vec3::store_words(basis.as_array(), 18, up);
    // All lookups in this publication share the immutable table descriptor.
    let root = unsafe { player.sine.as_ptr().as_u16_array() };
    let mut rotation_page = ROTATION_GENERIC;
    let mut rotation_table = root;
    if root[2u16] == 16384 && root[3u16] == 0 {
        let sector = root[0u16];
        if sector & 127 == 0 {
            rotation_page = sector >> 8;
            rotation_table = unsafe { Ptr::from_addr(0xc000 + ((sector & 255) << 6)).as_u16_array() };
        } else {
            rotation_page = ROTATION_INVALID;
        }
    }
    let sprites = Sprites {
        defs: unsafe { particles.definitions.as_u16_array() },
        row: row.as_array(),
        view: *camera,
        card_basis: basis.as_array(),
        eye_x: eye.x(),
        eye_y: eye.y(),
        eye_z: eye.z(),
        eye_fraction_x: eye_fraction.x(),
        eye_fraction_y: eye_fraction.y(),
        eye_fraction_z: eye_fraction.z(),
        sine: player.sine,
        rotation_page,
        rotation_table,
    };
    let saved = read_dseg_page(3);
    publish_chimney(models, &sprites, frame);
    abilities(models, &sprites, frame, drawable_cars);
    unsafe { write_dseg_page(3, frame.effects_page) };
    publish_attached_glows(models, &sprites, frame, drawable_cars);
    publish_vehicle_particles(models, &sprites, frame, drawable_cars);
    if player.weapons.has_effect_pool {
        let definitions = unsafe { particles.quads.as_u16_array() };
        pickup_lights(models, &sprites);
        blast_lights(models, &sprites, frame);
        quads(
            models,
            &sprites,
            &player.weapons.quads[0u16],
            &player.weapons.lines[0u16],
            definitions,
        );
    }
    publish_ufos(models, &sprites, frame);
    weapons(models, &sprites, frame, &particles.trail_rows);
    unsafe { write_dseg_page(3, saved) };
}

fn particle_size(mut source: Array<u16>, size: fix32, rotation: u16) {
    fix32::store_words(source, 12, size);
    fix32::store_words(source, 14, size);
    source[20u16] = rotation;
}

fn near_vehicle_draw(car: &crate::driving::Car, view: &Mat3x4) -> bool {
    if !car.visible { return false; }
    let point = live_pose::sprite_position(words_at(car.motion, 6));
    let r = view.row2;
    let depth = -fdot(vec3::new(r.x, r.y, r.z), point) - r.w;
    let scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    // 433EB0's Q10 bounds are -0x1400 and 0x10400.
    depth >= -fix!(5) * scale && depth < fix!(65) * scale
}

fn publish_vehicle_particles(models: &mut Models, sprites: &Sprites, frame: &Frame, drawable: u16) {
    let state = &frame.state[0u16];
    let descriptor: Buf<u16, 22> = Buf::new([0; 22]);
    let mut sprite_row = descriptor.as_array();
    sprite_row[8u16] = 1;
    particle_sprite::rectangle(sprite_row, 0, 0, 63, 63);
    let banks = unsafe { Ptr::from_addr(0xc000 + 8722).as_u16_array() };
    let mut owner = 0u16;
    while owner < state.car_count {
        let car = &state.cars[owner];
        if drawable & (1u16 << owner) != 0 && near_vehicle_draw(car, &sprites.view) {
            rear_lamps(models, sprites, frame, owner);
            tire_smoke(models, sprites, words_at(car.effects, 480), sprite_row);
            track_spray(models, sprites, words_at(car.effects, 106), sprite_row);
            let bank = words_at(banks, (car.player as u16) * 182);
            if fix32::load_words(car.effects, 842) != fix32::zero()
                && bank[178u16] != 0 && fix32::load_words(bank, 180) == car.entity
            {
                landing_dirt(models, sprites, bank);
            }
        }
        owner += 1;
    }
}

// 4392F0/439430: the two socket sprites are independent of the light on the road.
fn rear_lamps(models: &mut Models, sprites: &Sprites, frame: &Frame, owner: u16) {
    let car = &frame.state[0u16].cars[owner];
    let throttle = fix32::load_words(car.metadata, 2);
    let brake = fix32::load_words(car.metadata, 4);
    let speed = fix32::load_words(car.drive, 4);
    let reversing = throttle < fix32::zero() && brake == fix32::zero();
    if !reversing && (brake == fix32::zero() || throttle != fix32::zero()
        || (speed < integer::from_i16(1000) && (car.effects[948u16] == 0
            || speed >= integer::from_i16(-1000)))) {
        return;
    }
    let mut basis = car.attitude;
    if car.effects[918u16] == 2 { basis = words_at(car.effects, 920); }
    let descriptor: Buf<u16, 22> = Buf::new([0; 22]);
    let mut source = descriptor.as_array();
    source[0u16] = GLOW;
    source[8u16] = 1;
    particle_sprite::rectangle(source, 0, 0, 63, 63);
    let size = if reversing { 200 } else { 300 };
    particle_size(source, integer::from_i16(size), 0);
    let bias = fix32::load_words(frame.player[0u16].auxiliary, owner * 36 + 26);
    fix32::store_words(source, 10, bias);
    particle_sprite::rgb(source, 128, 128, 128);
    let model = sprite_model(sprites.defs, source);
    if model == 65535 { return; }
    if !reversing { particle_sprite::rgb(source, 64, 0, 0); }
    let local: Buf<u16, 6> = Buf::new([0; 6]);
    let socket = vec3::load_words(car.effects, 938);
    vec3::store_words(local.as_array(), 0, socket);
    let mut side = 0u16;
    while side < 2 {
        fix32::store_words(local.as_array(), 0, if side == 0 { -socket.x() } else { socket.x() });
        let position = words_at(source, 2);
        vehicle_pose::translate(position, basis, local.as_array(), words_at(car.motion, 6));
        sprite_mesh(models, sprites, source, position, model, SPRITE_VERTEX_TINT);
        side += 1;
    }
}

fn tire_smoke(models: &mut Models, sprites: &Sprites, smoke: Array<u16>, mut source: Array<u16>) {
    if smoke[6u16] == 0 { return; }
    source[0u16] = SMOKE2;
    let mut i = 0u16;
    while i < 15 {
        let particle = words_at(smoke, 20 + i * 22);
        let life = particle[12u16] as i16;
        // Only expanding puffs come from tyre slip. Fixed-size rows are damage smoke.
        if life > 0 && (crate::DRAW_DAMAGE_SMOKE || particle[20u16] != 0) {
            let gray = (life as u16) >> 4;
            particle_sprite::rgb(source, gray, gray, gray);
            particle_size(source, integer::from_i16((particle[14u16] as i16) >> 4), particle[16u16]);
            sprite(models, sprites, source, particle);
        }
        i += 1;
    }
}

fn track_spray(models: &mut Models, sprites: &Sprites, spray: Array<u16>, mut source: Array<u16>) {
    if spray[4u16] == 0 { return; }
    // The hardware blend modes and RGB bytes come from the six 0x5321b0 style rows.
    let material: Buf<u16, 6> = Buf::new([FILTH, CRAP, FILTH, SPLASH2, FILTH_LIGHT, FILTH_LIGHT]);
    // SPLASH2's fixed (30,30,30) tint is baked into its opacity.
    // Tint the road's FILTH particles warm gray so their soft highlights read as dust.
    let red_green: Buf<u16, 6> = Buf::new([0x501e, 0x3c55, 0x736e, 0x8080, 0x8080, 0x5258]);
    let blue: Buf<u16, 6> = Buf::new([6, 32, 75, 128, 128, 72]);
    let mut i = 0u16;
    while i < 8 {
        let particle = words_at(spray, 6 + i * 24);
        let kind = particle[20u16];
        if (particle[12u16] as i16) > 0 && kind < 6 {
            let id = material[kind];
            let model = sprites.defs[id * 4];
            if model != 0 {
                source[0u16] = id;
                source[18u16] = red_green[kind];
                source[19u16] = blue[kind];
                particle_size(source, integer::from_i16((particle[14u16] as i16) / 2), particle[18u16]);
                let style = SPRITE_VERTEX_TINT | if kind < 3 { SPRITE_ORDINARY_ALPHA } else { 0 };
                let mirror = (particle[22u16] != 0) as u16;
                sprite_mesh(models, sprites, source, particle, model + mirror, style);
            }
        }
        i += 1;
    }
}

fn landing_dirt(models: &mut Models, sprites: &Sprites, bank: Array<u16>) {
    let model = sprites.defs[GLOW * 4];
    if model == 0 { return; }
    let right = vec3::load_words(sprites.card_basis, 12);
    let up = vec3::load_words(sprites.card_basis, 18);
    let mut i = 0u16;
    while i < 8 {
        let particle = words_at(bank, i * 22);
        if particle[18u16] != 0 {
            let size = fix32::load_words(particle, 20) * fix!(8);
            if size > fix32::zero() {
                let tint = fix32::from_words(
                    light_channel(particle[12u16] & 255)
                        | (light_channel(particle[14u16] & 255) << 8),
                    light_channel(particle[16u16] & 255),
                );
                let center = live_pose::sprite_position(words_at(particle, 6));
                // Every dust particle reuses the unrotated, full-alpha GLOW mesh.
                let pose = models.flat_tinted_sprite_pose(model + 3, center, &sprites.view, true, tint);
                if pose.addr() != 0 {
                    store_card_axes(unsafe { pose.as_u16_array() }, 0, right * size, up * size);
                }
            }
        }
        i += 1;
    }
}

const TEMPORARY_ENDPOINTS: u16 = 9978;
const ELECTRIC_ORBITS: u16 = 9086;
const FLARE3_MATERIAL: u16 = 5;

// The temporary effect's three endpoint rows and the four attached surface
// lights remain in their shared simulation banks.
fn publish_attached_glows(
    models: &mut Models, sprites: &Sprites, frame: &Frame, drawable_cars: u16,
) {
    let state = &frame.state[0u16];
    let bank = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    let descriptor: Buf<u16, 22> = Buf::new([0; 22]);
    let mut source = descriptor.as_array();
    source[8u16] = 1;
    particle_sprite::rectangle(source, 0, 0, 63, 63);
    let glow = sprites.defs[GLOW * 4];
    let flare = sprites.defs[FLARE3_MATERIAL * 4];
    let mut owner = 0u16;
    while owner < state.car_count {
        if drawable_cars & (1u16 << owner) != 0 {
            let prefix = frame.prefixes[owner].core;
            let slot = prefix[10u16];
            if glow != 0 && prefix[8u16] != 0 && slot < 4 {
                source[0u16] = GLOW;
                fix32::store_words(source, 10, fix32::zero());
                source[20u16] = 0;
                let mut endpoint = 0u16;
                while endpoint < 6 {
                    let pair = words_at(bank, TEMPORARY_ENDPOINTS + slot * 48 + (endpoint >> 1) * 16);
                    let side = endpoint & 1;
                    let dim = if side == 0 { 10 } else { 0 };
                    let rgb = pair[12 + side];
                    let red = (rgb & 255) - dim;
                    let blue = (rgb >> 8) - dim;
                    particle_sprite::rgb(source, red, red, blue);
                    let size = fix32::from_words(pair[14 + side], 0) + integer::from_i16(100);
                    fix32::store_words(source, 12, size);
                    fix32::store_words(source, 14, size);
                    sprite_mesh(models, sprites, source, words_at(pair, side * 6), glow + 3, SPRITE_VERTEX_TINT);
                    endpoint += 1;
                }
            }
            let car = &state.cars[owner];
            if flare != 0 && fix32::load_words(car.ground.effect.as_array(), 4) != fix32::zero() {
                source[0u16] = FLARE3_MATERIAL;
                let bias = fix32::load_words(frame.player[0u16].auxiliary, owner * 36 + 26);
                fix32::store_words(source, 10, bias);
                // The game updates bank one for the player and bank zero for the peer.
                let mut orbit = 0u16;
                while orbit < 4 {
                    let particle = words_at(bank, ELECTRIC_ORBITS + (car.player as u16) * 90 + orbit * 22);
                    let size = fix32::load_words(particle, 10);
                    let tint = integer::sar(size, 2).lo_bits();
                    particle_sprite::rgb(source, tint, 127, tint);
                    fix32::store_words(source, 12, size);
                    fix32::store_words(source, 14, size);
                    source[20u16] = particle[14u16];
                    sprite_mesh(models, sprites, source, words_at(particle, 16), flare + 3, SPRITE_VERTEX_TINT);
                    orbit += 1;
                }
            }
        }
        owner += 1;
    }
}

fn publish_chimney(models: &mut Models, sprites: &Sprites, frame: &Frame) {
    let state = &frame.state[0u16];
    let player = &frame.player[0u16];
    let membership = ordered::find(&state.runtime.special, fix32::from_words(1, 0), fix32::from_words(65535, 0));
    if !membership.found {
        return;
    }
    let saved = read_dseg_page(3);
    // Ambient actor state belongs to the property page immediately after the colliders.
    unsafe { write_dseg_page(3, frame.world_page + 1) };
    let bank = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    let chimney = 6 + player.ambient_word + player.ambient_sounds * 10;
    let source = smoker::State {
        header: words_at(bank, chimney),
        particles: words_at(bank, chimney + 10),
        sequence: words_at(bank, player.ambient_word + 3),
    };
    // The group scratch now belongs to the draw publishers, after map selection.
    let output = unsafe { map_stage::groups_scratch().as_u16_array() };
    let count = smoker::sprites(&source, output);
    unsafe { write_dseg_page(3, saved) };
    let mut i = 0u16;
    while i < count {
        let puff = words_at(output, i * 22);
        let position = words_at(puff, 2);
        if puff[0u16] == SMOKE2 && puff[8u16] == 0 {
            chimney_card(models, sprites, puff, position);
        } else {
            sprite(models, sprites, puff, position);
        }
        i += 1;
    }
}

fn chimney_card(models: &mut Models, sprites: &Sprites, puff: Array<u16>, position: Array<u16>) {
    let angle = puff[20u16] >> 2;
    let trig = sprite_rotation(sprites, angle);
    let sn = trig.lo_bits() as i16;
    let cs = trig.hi_bits() as i16;
    let sine = fix32::from_words((sn as u16) << 4, (sn >> 12) as u16);
    let cosine = fix32::from_words((cs as u16) << 4, (cs >> 12) as u16);
    let right = vec3::load_words(sprites.card_basis, 12);
    let up = vec3::load_words(sprites.card_basis, 18);
    // The reference chimney mesh already includes the map's 1/8 scale.
    let size_scale = fix32::from_words(64, 0);
    let width = fmul_lo32(fix32::load_words(puff, 12), size_scale);
    let height = fmul_lo32(fix32::load_words(puff, 14), size_scale);
    if width <= fix32::zero() || height <= fix32::zero() {
        return;
    }
    let x = (right * cosine - up * sine) * width;
    let y = (right * sine + up * cosine) * height;
    let gray = puff[18u16] & 255;
    let mut row = sprites.row;
    row[0u16] = LIVE_SMOKER + if gray > 128 { 128 } else { gray };
    row[1u16] = round_q12(x.x());
    row[2u16] = round_q12(x.y());
    row[3u16] = round_q12(x.z());
    row[4u16] = round_q12(y.x());
    row[5u16] = round_q12(y.y());
    row[6u16] = round_q12(y.z());
    row[7u16] = 0;
    row[8u16] = 0;
    row[9u16] = 0;
    vec3::store_words(row, 10, live_pose::sprite_position(position));
    models.publish_live(row, &sprites.view);
}

fn round_q12(value: fix32) -> u16 {
    let low = q12(value);
    let fraction = value.lo_bits() & 15;
    low + (fraction > 8 || (fraction == 8 && low & 1 != 0)) as u16
}

fn abilities(
    models: &mut Models, sprites: &Sprites, frame: &Frame, drawable_cars: u16,
) {
    let state = &frame.state[0u16];
    let pose: Buf<u16, 24> = Buf::new([0; 24]);
    let world = pose.as_array();
    let mut owner = 0u16;
    while owner < state.car_count {
        if drawable_cars & (1u16 << owner) != 0 {
            let car = &state.cars[owner];
            let spin = frame.prefixes[owner].spin;
            if fix32::load_words(spin, 14) > fix32::zero() {
                let local: Buf<u16, 6> = Buf::new([0, 0, 64336, 65535, 0, 0]);
                vehicle_pose::copy_basis(world, car.attitude);
                vehicle_pose::translate(words_at(world, 18), world, local.as_array(), words_at(car.motion, 18));
                attitude::rotate(world, 0, 1, fix32::load_words(spin, 12), sprites.sine);
                live_shield::publish(models, world, &sprites.view, owner, spin[8u16]);
            }
            let boost = frame.prefixes[owner].boost_control;
            if fix32::load_words(boost, 8) != fix32::zero()
                && (fix32::load_words(boost, 6) != fix32::zero()
                    || fix32::load_words(car.drive, 14) != fix32::zero())
            {
                publish_boost(models, sprites, frame, owner, world);
            }
        }
        owner += 1;
    }
}

fn publish_boost(models: &mut Models, sprites: &Sprites, frame: &Frame, owner: u16, world: Array<u16>) {
    let state = &frame.state[0u16];
    let car = &state.cars[owner];
    let base = words_at(car.motion, 18);
    // All four ENGLAND racers share the authored turbo socket (0, 0, -2000).
    let local: Buf<u16, 6> = Buf::new([0, 0, 0, 0, 63536, 65535]);
    vehicle_pose::copy_basis(world, car.attitude);
    vehicle_pose::translate(words_at(world, 18), world, local.as_array(), base);
    let random = random::next(state.map.seed);
    let roll = fix32::from_words((random.lo_bits() >> 4) | (random.hi_bits() << 12), 0);
    attitude::rotate(world, 0, 2, roll, sprites.sine);
    let color_random = random::next(random);
    let variant = (color_random.lo_bits() & 48) >> 4;
    live_flame::publish(models, world, sprites.row, &sprites.view, frame.boost_delta & 63, variant);
    let source: Buf<u16, 22> = Buf::new([0; 22]);
    let mut glow = source.as_array();
    glow[0u16] = 6;
    glow[8u16] = 1;
    glow[17u16] = 16191;
    let player = &frame.player[0u16];
    let material = fix32::load_words(player.auxiliary, owner * 36 + 26);
    fix32::store_words(glow, 10, material - integer::from_i16(16));
    let light = ((frame.boost_delta >> 4) * 2 + 16) & 62;
    let red = light * 2 + 10;
    glow[18u16] = red | (red << 8);
    glow[19u16] = 74 + variant * 8;
    let angle = -attitude::angle(
        player.angle, attitude::get(car.attitude, 6), attitude::get(car.attitude, 8),
    );
    glow[20u16] = angle.lo_bits();
    boost_cards(models, sprites, frame, glow, words_at(world, 18), variant);
}

fn raw_dot(a: vec3, b: vec3) -> fix32 {
    fmul_lo32(a.x(), b.x()) + fmul_lo32(a.y(), b.y()) + fmul_lo32(a.z(), b.z())
}

fn raw_cross(a: vec3, b: vec3) -> vec3 {
    vec3::new(
        fmul_lo32(a.y(), b.z()) - fmul_lo32(a.z(), b.y()),
        fmul_lo32(a.z(), b.x()) - fmul_lo32(a.x(), b.z()),
        fmul_lo32(a.x(), b.y()) - fmul_lo32(a.y(), b.x()),
    )
}

fn boost_plane_depth(camera: Array<u16>, view: &Mat3x4) -> vec3 {
    let right = vec3::new(fix32::load_words(camera, 6), fix32::load_words(camera, 8), fix32::load_words(camera, 10));
    let forward = vec3::new(fix32::load_words(camera, 18), fix32::load_words(camera, 20), fix32::load_words(camera, 22));
    let v = vec3::new(-view.row2.x, -view.row2.y, -view.row2.z);
    let lateral = raw_dot(v, right);
    let cross = raw_cross(v, forward);
    // A separately supplied View can describe a different camera. In that
    // case retain the stable face order instead of using an unrelated basis.
    if lateral.abs() >= fix32::from_words(0, 128)
        || cross.x().abs() >= fix32::one() || cross.y().abs() >= fix32::one()
        || cross.z().abs() >= fix32::one() {
        return vec3::new(fix32::zero(), fix32::zero(), fix32::zero());
    }
    let up = raw_cross(forward, right);
    let up_q16 = vec3::new(integer::sar(up.x(), 8), integer::sar(up.y(), 8), integer::sar(up.z(), 8));
    let right_q16 = right * fix!(16);
    // The shared center cancels in a comparison of these six depth keys.
    // Keep the signed projection residuals in Q36 through the centroid dot.
    vec3::new(
        fmul_lo32(lateral, fix32::from_words(256, 0)) * frsqrt(fdot(right_q16, right_q16)),
        integer::sar(raw_dot(cross, right), 4) * frsqrt(fdot(up_q16, up_q16)),
        fix32::zero(),
    )
}

fn boost_cards(
    models: &mut Models, sprites: &Sprites, frame: &Frame, mut glow: Array<u16>, center: Array<u16>,
    variant: u16,
) {
    let angle = glow[20u16];
    let twice = frame.boost_delta * 2;
    let four = twice * 2;
    let widths: Buf<u16, 3> = Buf::new([four + 1300, four + 1100, four + 700]);
    let heights: Buf<u16, 3> = Buf::new([twice + 110, twice + 100, four + 700]);
    let angles: Buf<u16, 3> = Buf::new([angle, angle + 16380, angle + 16380]);
    let keys: Buf<u16, 12> = Buf::new([0; 12]);
    let order: Buf<u16, 6> = Buf::new([0, 1, 2, 3, 4, 5]);
    let mut sorted = order.as_array();
    let depth = keys.as_array();
    let plane = boost_plane_depth(frame.camera_pose, &sprites.view);
    let mut card = 0u16;
    while card < 3 {
        let a = angles[card] >> 2;
        let trig = sprite_rotation(sprites, a);
        let sn = trig.lo_bits() as i16;
        let cs = trig.hi_bits() as i16;
        let s = fix32::from_words((sn as u16) << 4, (sn >> 12) as u16);
        let c = fix32::from_words((cs as u16) << 4, (cs >> 12) as u16);
        let x = plane.x() * c - plane.y() * s;
        let y = plane.x() * s + plane.y() * c;
        let first = -(x * fix32::from_words(widths[card] << 3, 0)
                      + y * fix32::from_words(heights[card] << 3, 0));
        fix32::store_words(depth, card * 4, first);
        fix32::store_words(depth, card * 4 + 2, -first);
        card += 1;
    }
    let mut face = 1u16;
    while face < 6 {
        let mut slot = face;
        let key = fix32::load_words(depth, face * 2);
        while slot > 0 && fix32::load_words(depth, sorted[slot - 1] * 2) < key {
            sorted[slot] = sorted[slot - 1];
            slot -= 1;
        }
        sorted[slot] = face;
        face += 1;
    }
    face = 0;
    while face < 6 {
        let id = sorted[face];
        card = id >> 1;
        glow[20u16] = angles[card];
        fix32::store_words(glow, 12, fix32::from_words(widths[card], 0));
        fix32::store_words(glow, 14, fix32::from_words(heights[card], 0));
        let model = if card < 2 { LIVE_BOOST_CROSS + variant } else { LIVE_TILED_SPRITE };
        sprite_mesh(models, sprites, glow, center, model, 1 + (id & 1));
        face += 1;
    }
}

fn pickup_lights(models: &mut Models, sprites: &Sprites) {
    if LIVE_PICKUP_PRESET_COUNT == 0 {
        return;
    }
    let banks = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    if banks[0u16] == 0 && banks[816u16] == 0 {
        return;
    }
    // The baked faces lie in local XY. Use the same billboard axes for
    // every meshlet in this bank, including for an overridden render View.
    let a = sprites.view.row0;
    let b = sprites.view.row1;
    let c = sprites.view.row2;
    let mut row = sprites.row;
    row[1u16] = q12(-a.x);
    row[2u16] = q12(-a.y);
    row[3u16] = q12(-a.z);
    row[4u16] = q12(b.x);
    row[5u16] = q12(b.y);
    row[6u16] = q12(b.z);
    row[7u16] = q12(-c.x);
    row[8u16] = q12(-c.y);
    row[9u16] = q12(-c.z);

    let mut index = 0u16;
    while index < 2 {
        let bank = words_at(banks, index * 816);
        if bank[0u16] != 0 {
            // Nearest baked age, using the same 128-unit buckets as the producer.
            let life = attitude::get(bank, 6);
            let step = crate::race_timing::PICKUP_BUCKETS;
            let age = if life.hi_bits() != 0 { 0 }
                      else { (((0u16 - life.lo_bits()) >> 7) + (step >> 1)) / step };
            // Recorded input can reach ages outside the live clock's last bucket.
            let last = LIVE_PICKUP_PRESET_COUNT - 1;
            row[0u16] = LIVE_PICKUP_PRESET + if age > last { last } else { age };
            let origin = if bank[4u16] != 0 { 22 } else { 16 };
            vec3::store_words(row, 10, live_pose::part_position(bank, origin));
            models.publish_light_model(row, &sprites.view);
        }
        index += 1;
    }
}

fn light_atlas_sector(atlas: u16, tile: u16) -> u16 {
    atlas + (((tile & 15) << 4) | (tile >> 4)) * 4
}

fn color_level(value: u16) -> u16 {
    if value >= 128 {
        return 15;
    }
    value >> 3
}

#[inline]
fn camera_component(delta: vec3, basis: Array<u16>, at: u16) -> fix32 {
    let dot = fmul_lo32(delta.x(), fix32::load_words(basis, at))
        + fmul_lo32(delta.y(), fix32::load_words(basis, at + 2))
        + fmul_lo32(delta.z(), fix32::load_words(basis, at + 4));
    dot * fix32::from_words(16, 0)
}

// The source picks a different tile if any corner crosses a screen edge.
fn pickup_outside(q: Array<u16>, camera: Array<u16>) -> bool {
    let basis = words_at(camera, 6);
    let eye = vec3::load_words(camera, 0);
    let mut first = 0u16;
    while first < 24 {
        let delta = vec3::load_words(q, first) - eye;
        if pickup_point_outside(delta, basis) {
            return true;
        }
        first += 6;
    }
    false
}

#[inline]
fn pickup_point_outside(delta: vec3, basis: Array<u16>) -> bool {
    let z = camera_component(delta, basis, 12);
    // The 400x240 reference uses a 512/480 vertical focal scale.
    z < integer::from_i16(4)
        || camera_component(delta, basis, 0).abs() > fmul_lo32(z, integer::from_i16(25)) * fix!(0.03125)
        || camera_component(delta, basis, 6).abs() > fmul_lo32(z, integer::from_i16(15)) * fix!(0.03125)
}

fn band_tile(band: Array<u16>) -> u16 {
    let radius = fix32::load_words(band, 0);
    let outer = fix32::load_words(band, 2);
    let flipped = fix32::load_words(band, 14) != fix32::zero();
    let extra = if flipped { 25 } else { 15 };
    let alpha = (((outer - radius).lo_bits() >> 8) + extra) & 255;
    if flipped { blast_tile(24, 100, 100, alpha) } else { blast_tile(24, alpha, alpha, 100) }
}

fn publish_band(models: &mut Models, sprites: &Sprites, band: Array<u16>, center: vec3) {
    let tile = band_tile(band);
    let radius = fix32::load_words(band, 0);
    let scale = (radius * fix!(16)) * fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let a = sprites.view.row0;
    let b = sprites.view.row1;
    let mut row = sprites.row;
    row[0u16] = LIVE_BAND_PRESET + (tile >> 2);
    store_card_axes(row, 1, vec3::new(-a.x, -a.y, -a.z) * scale, vec3::new(b.x, b.y, b.z) * scale);
    vec3::store_words(row, 10, center);
    models.publish_light_model(row, &sprites.view);
}

fn project_prepared_band(points: Array<u16>, band: Array<u16>, ctx: &explosion_blasts::Context) {
    let radius = fix32::load_words(band, 0);
    let inner = radius.lo_bits();
    if radius.hi_bits() == 0 && inner < 20480 {
        let entry = DRIVING_PROJECTED_BAND_BUCKETS[inner >> 10];
        let key = inner & 1023;
        let expected = entry & 1023;
        let tolerance = crate::race_timing::BAND_TOLERANCE;
        if entry != 65535 && key + tolerance >= expected && expected + tolerance >= key {
            // A forward projection expands the local pairs in-place. It
            // consumes the next pair before its destination can overlap it.
            let local = words_at(points, 104);
            if !gpu_window_asset_read(
                local, DRIVING_PROJECTED_BAND_POINTS.first_sector + (entry >> 10), 0, 52,
            ) {
                halt(0x7e35);
            }
            explosion_blasts::project_local_band_points(points, band, local, ctx);
            return;
        }
    }
    explosion_blasts::project_band_points(points, band, ctx);
}

// Reject the whole disk only when it is clear of one side plane. The source
// radius uses the same grid as the center (64 * map scale). The side-plane
// normals have length <= sqrt(1 + 0.8^2); 1.5 leaves room for the Q12 basis.
// Another 1/32 covers point rounding and the baked radius lookup tolerance.
fn band_outside_view(view: &Mat3x4, center: vec3, depth: fix32, band: Array<u16>) -> bool {
    if depth < EFFECT_NEAR_DEPTH {
        return false;
    }
    let scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let radius = (fix32::load_words(band, 0) * fix!(64)) * scale;
    outside_sides(view, center, depth, radius * fix!(1.5) + fix!(0.03125))
}

fn outside_sides(view: &Mat3x4, center: vec3, depth: fix32, margin: fix32) -> bool {
    let axes = unsafe { addr_of(&view.row0.x).as_u16_array() };
    let position = vec4::new(center.x(), center.y(), center.z(), fix32::one());
    fdot(vec4::load_words(axes, 0), position).abs() > depth * fix!(0.8) + margin
        || fdot(vec4::load_words(axes, 8), position).abs() > depth * fix!(0.5) + margin
}

fn publish_projected_band(
    models: &mut Models, sprites: &Sprites, band: Array<u16>,
    ctx: &explosion_blasts::Context, camera: Array<u16>, points: Array<u16>,
) {
    let mut points = points;
    project_prepared_band(points, band, ctx);
    let basis = words_at(camera, 6);
    let eye = vec3::load_words(camera, 0);
    let mut i = 0u16;
    while i < 26 {
        let at = i * 6;
        let point = vec3::load_words(points, at) * fix!(0.125);
        vec3::store_words(points, at, point);
        points[156 + i] = pickup_point_outside(point - eye, basis) as u16;
        vec3::store_words(points, at, live_pose::quad_position(points, at));
        i += 1;
    }
    let tile = band_tile(band);
    if tile >= 180 { halt(0x7e35); }
    let atlas = live_blast_quad_base();
    if LIVE_PICKUP_STYLE_COUNT != 0 && projected_band_behind(points, &sprites.view) {
        let metadata = words_at(points, 182);
        clipped_band_metadata(metadata, points, &sprites.view, atlas, tile);
        models.publish_clipped_band(points, metadata);
        return;
    }
    i = 0;
    while i < 24 {
        let at = i * 6;
        let edge = points[156 + i] | points[157 + i] | points[158 + i] | points[159 + i];
        let tile = tile + edge * 2;
        let corners = words_at(points, at);
        let flags = QUAD_BAND_POINTS | LIGHT_TEXTURE_TILE;
        if quad_triangle(
            models, sprites, corners, LIVE_PICKUP_LIGHT,
            flags | QUAD_SECOND_TRIANGLE | QUAD_RESERVE_PAIR,
            fix32::from_words(light_atlas_sector(atlas, tile), 4),
        ) {
            quad_triangle(
                models, sprites, corners, LIVE_PICKUP_LIGHT, flags,
                fix32::from_words(light_atlas_sector(atlas, tile + 1), 4),
            );
        }
        i += 2;
    }
}

fn projected_band_behind(points: Array<u16>, view: &Mat3x4) -> bool {
    let v = view.row2;
    let axis = vec3::new(v.x, v.y, v.z);
    if !within_band_box(axis, 2) || v.w.hi_bits() + 256 >= 512 {
        return false;
    }
    let first = vec3::load_words(points, 0);
    let mut at = 0u16;
    while at < 156 {
        let point = vec3::load_words(points, at);
        let depth = -fdot(axis, point) - v.w;
        // The Q20 projection must fit. Bounding the diameter also keeps the
        // stored Q12 edges in range. Their rounding adds fewer than 6/1024
        // to the depth, which is below the strictly positive effects near plane.
        if depth >= fix32::zero() || depth < fix!(-8)
            || !within_band_box(point, 256) || !within_band_box(point - first, 8) {
            return false;
        }
        at += 6;
    }
    true
}

#[inline]
fn within_band_box(point: vec3, limit: u16) -> bool {
    let span = limit * 2;
    point.x().hi_bits() + limit < span && point.y().hi_bits() + limit < span
        && point.z().hi_bits() + limit < span
}

fn clipped_band_metadata(
    metadata: Array<u16>, points: Array<u16>, view: &Mat3x4, atlas: u16, tile: u16,
) {
    let mut i = 0u16;
    while i < 24 {
        let at = i * 6;
        let edge = points[156 + i] | points[157 + i] | points[158 + i] | points[159 + i];
        let tile = tile + edge * 2;
        let shared = vec3::load_words(points, at) + vec3::load_words(points, at + 18);
        band_face_key(words_at(metadata, i * 4), view, shared + vec3::load_words(points, at + 12),
                      light_atlas_sector(atlas, tile));
        band_face_key(words_at(metadata, i * 4 + 4), view, shared + vec3::load_words(points, at + 6),
                      light_atlas_sector(atlas, tile + 1));
        i += 2;
    }
}

fn band_face_key(mut out: Array<u16>, view: &Mat3x4, sum: vec3, sector: u16) {
    let v = view.row2;
    let scale = fix32::from_words(768, 0);
    let numerator = -(fmul_shr8(v.x, sum.x()) + fmul_shr8(v.y, sum.y())
                      + fmul_shr8(v.z, sum.z()) + fmul_lo32(v.w, scale));
    // The guarded depths fit directly in the signed Q24 numerator. This is
    // the same quotient and fractional remainder as quad_triangle with a
    // zero coarse estimate.
    let mut depth = fmul_shr24(numerator * fix32::from_words(256, 0),
                              fix32::from_words(0x5556, 0x55));
    let mut fraction = (numerator - fmul_lo32(depth, scale)).lo_bits();
    if fraction >= 768 {
        depth = depth + fix32::from_words(1, 0);
        fraction -= 768;
    }
    fix32::store_words(out, 0, depth);
    out[2u16] = fraction;
    out[3u16] = sector;
}

// A dispersing blast retains twelve independent lengths, widths and headings.
// The simulation owns the RNG. Render each live ray as one local card.
fn publish_blast_rays(models: &mut Models, sprites: &Sprites, bank: Array<u16>,
                      center: vec3, depth: fix32, material: u16) {
    let kind = bank[12u16];
    let life = bank[0u16];
    let faded = life >> 2;
    let level = if kind == 1 { (faded + 60) & 255 }
                else if kind == 2 || faded <= 100 { faded } else { 100 };
    let tile = if kind == 1 { blast_tile(material, 127, level, level) }
               else if kind == 2 { blast_tile(material, level, level, 127) }
               else { blast_tile(material, level, 127, level) };
    let scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    if LIVE_RESIDENT && tile >= 80 && tile < 180 {
        let axes = unsafe { addr_of(&sprites.view.row0.x).as_u16_array() };
        let x = fdot(vec3::load_words(axes, 0), center) + sprites.view.row0.w;
        let y = fdot(vec3::load_words(axes, 8), center) + sprites.view.row1.w;
        let radius = fix!(32) * scale;
        if x.abs() >= depth * fix!(0.8) + radius || y.abs() >= depth * fix!(0.5) + radius
            || depth >= fix!(72) + radius { return; }
        let group = models.reserve_rays(180 + ((tile - 80) >> 2), x, y, depth);
        if group.addr() != 0 {
            let out = unsafe { group.as_u16_array() };
            let mut i = 0u16;
            while i < 12 {
                let ray = words_at(bank, 18 + i * 10);
                let dst = i * 6;
                fix32::store_words(out, dst, (fix32::load_words(ray, 4) * fix!(64)) * scale);
                fix32::store_words(out, dst + 2, (fix32::load_words(ray, 2) * fix!(32)) * scale);
                fix32::store_words(out, dst + 4, sprite_rotation(sprites, ray[8u16] >> 2));
                i += 1;
            }
            return;
        }
    }
    let right = vec3::load_words(sprites.card_basis, 12);
    let up = vec3::load_words(sprites.card_basis, 18);
    let mut row = sprites.row;
    let mut i = 0u16;
    while i < 12 {
        let ray = words_at(bank, 18 + i * 10);
        let angle = ray[8u16] >> 2;
        let trig = sprite_rotation(sprites, angle);
        let sn = integer::from_i16(trig.lo_bits() as i16) * fix!(16);
        let cs = integer::from_i16(trig.hi_bits() as i16) * fix!(16);
        let half_span = (fix32::load_words(ray, 2) * fix!(32)) * scale;
        let half_width = (fix32::load_words(ray, 4) * fix!(64)) * scale;
        let along = (right * cs + up * sn) * half_span;
        let across = (up * cs - right * sn) * half_width;
        row[0u16] = LIVE_BAND_PRESET + (tile >> 2);
        store_card_axes(row, 1, along * fix!(0.25), across * fix!(0.25));
        vec3::store_words(row, 10, center + along);
        models.publish_light_model(row, &sprites.view);
        i += 1;
    }
}

fn blast_lights(models: &mut Models, sprites: &Sprites, frame: &Frame) {
    let resources = words_at(frame.player[0u16].explosion_params.as_array(), 30);
    if fix32::load_words(resources, 0) == fix32::zero() {
        return;
    }
    // DSEG3 is mapped to the live effect bank while DSEG2 holds the render heap.
    let data = unsafe { Ptr::from_addr(0xc000 + player_world::BLAST_WORD).as_u16_array() };
    let state = explosion_blasts::view(data);
    let ctx = explosion_blasts::Context {
        resources,
        // The blast projector takes the Q12 basis. The render pose starts with XYZ.
        camera: words_at(frame.camera_pose, 6),
        sine: sprites.sine,
        seed: frame.state[0u16].runtime.seed,
    };
    // Selection is complete. One slot needs 384 of the 512 group scratch words.
    let scratch = unsafe { map_stage::groups_scratch().as_u16_array() };
    let v = sprites.view.row2;
    let depth_axis = vec3::new(v.x, v.y, v.z);
    // The largest band radius is 20 source units. Allow for basis and
    // position rounding before applying the inexpensive whole-slot reject.
    let radius = fix!(32) * fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let mut slot = 0u16;
    while slot < 4 {
        let index = slot >> 1;
        let ring = slot & 1;
        if fix32::load_words(state.core, (index + ring * 2) * 2) == fix32::zero() {
            slot += 1;
            continue;
        }
        let origin = if ring == 0 { words_at(state.bands, index * 40 + 4) }
                     else { words_at(state.rings, index * 138 + 2) };
        let center = vec3::new(
            live_pose::position(origin, 0, 0),
            live_pose::position(origin, 2, 2),
            live_pose::position(origin, 4, 4),
        );
        let depth = -fdot(depth_axis, center) - v.w;
        if depth + radius < EFFECT_NEAR_DEPTH {
            slot += 1;
            continue;
        }
        // Keep very close, screen-filling effects on the projected geometry path.
        // The local card grid assumes a bounded projection at the camera plane.
        let preset = LIVE_BAND_PRESET != 65535 && depth > EFFECT_NEAR_DEPTH + radius * fix!(0.25);
        if ring == 0 && resources[2u16] == 24 {
            let band = words_at(state.bands, index * 40);
            if preset {
                publish_band(models, sprites, band, center);
            } else if !band_outside_view(&sprites.view, center, depth, band) {
                publish_projected_band(models, sprites, band, &ctx, frame.camera_pose, scratch);
            }
            slot += 1;
            continue;
        }
        if ring != 0 && preset {
            let bank = words_at(state.rings, index * 138);
            let kind = bank[12u16];
            let material = resources[(1 + kind) * 2];
            if (kind == 1 && material == 5)
                || ((kind == 2 || kind == 3) && (material == 19 || material == 25)) {
                publish_blast_rays(models, sprites, bank, center, depth, material);
                slot += 1;
                continue;
            }
        }
        let local = unsafe { Ptr::from_addr(0).as_u16_array() };
        let count = explosion_blasts::project_slot(&state, &ctx, scratch, slot, local);
        let mut quad = 0u16;
        while quad < count {
            let q = words_at(scratch, quad * 32);
            snap_quad(q);
            publish_blast_quad(models, sprites, q, frame.camera_pose);
            quad += 1;
        }
        slot += 1;
    }
}

fn blast_tile(material: u16, r: u16, g: u16, b: u16) -> u16 {
    // Each color level has two source triangle tiles in each clip variant.
    let mut tile: u16 = 180;
    if material == 24 {
        tile = if r == 100 { 36 + (color_level(b) - 3) * 4 }
               else { (color_level(r) - 1) * 4 };
    } else if material == 5 {
        tile = 80 + (color_level(g) - 7) * 4;
    } else if material == 25 {
        tile = 116 + color_level(r) * 4;
    } else if material == 19 {
        tile = 148 + color_level(r) * 4;
    }
    tile
}

fn publish_blast_quad(models: &mut Models, sprites: &Sprites, q: Array<u16>, camera: Array<u16>) {
    let r = q[26u16] >> 8;
    let g = q[27u16] & 255;
    let b = q[27u16] >> 8;
    let mut tile = blast_tile(q[24u16], r, g, b);
    if pickup_outside(q, camera) {
        tile += 2;
    }
    publish_blast_faces(models, sprites, q, tile);
}

fn publish_blast_faces(models: &mut Models, sprites: &Sprites, q: Array<u16>, tile: u16) {
    if tile >= 180 {
        halt(0x7e35);
    }
    let atlas = live_blast_quad_base();
    let first = light_atlas_sector(atlas, tile);
    let second = light_atlas_sector(atlas, tile + 1);
    if quad_triangle(
        models, sprites, q, LIVE_PICKUP_LIGHT,
        QUAD_SECOND_TRIANGLE | QUAD_RESERVE_PAIR | LIGHT_TEXTURE_TILE, fix32::from_words(first, 4),
    ) {
        quad_triangle(
            models, sprites, q, LIVE_PICKUP_LIGHT, LIGHT_TEXTURE_TILE, fix32::from_words(second, 4),
        );
    }
}

fn snap_quad(q: Array<u16>) {
    // Q10 to the pool's Q7 grid. Each lane uses the signed arithmetic shift.
    let mut word = 0u16;
    while word < 24 {
        vec4::store_words(q, word, vec4::load_words(q, word) * fix!(0.125));
        word += 8;
    }
}

fn quads(
    models: &mut Models,
    sprites: &Sprites,
    pool: &quad_pool::Pool,
    lines: &effect_pool::Pool,
    definitions: Array<u16>,
) {
    let tail: Buf<u16, 32> = Buf::new([0; 32]);
    let limit = pool.active_end();
    let mut end = 0u16;
    let mut index = 0u16;
    while index < limit {
        let mut q = words_at(pool.records, index * 32);
        if q[3u16] == 57344 {
            index += 1;
            continue;
        }
        end = index + 1;
        if index == 159 {
            q = tail.as_array();
            let handle = fix32::from_words(index, 0);
            let mut field = 0u16;
            while field < 16 {
                fix32::store_words(q, field * 2, quad_pool::get(pool, lines, handle, field));
                field += 1;
            }
        }
        // Pickup and blast pool entries retain their original geometry.
        // Their live owners project them directly for the render camera.
        index += 1;
        let material = q[24u16];
        if material == 0 || q[25u16] != 0 { continue; }
        // Their first packed UVs are distinct, so check just one signature.
        let uv = q[28u16];
        if uv == 13621 {
            if (material == 5 || material == 6)
                && q[29u16] == 2613 && q[30u16] == 2570 && q[31u16] == 13578 { continue; }
        } else if uv == 0 {
            if material == 24 && q[29u16] == 16128 && q[30u16] == 16191 && q[31u16] == 63 { continue; }
        } else if uv == 16128 {
            if (material == 5 || material == 19 || material == 25)
                && q[29u16] == 0 && q[30u16] == 31 && q[31u16] == 16159 { continue; }
        }
        publish_quad(models, sprites, q, definitions);
    }
    pool.set_active_end(end);
}

fn publish_quad(models: &mut Models, sprites: &Sprites, q: Array<u16>, definitions: Array<u16>) {
    let mut entry = 0u16;
    while entry < LIVE_QUAD_COUNT * 6 {
        if definitions[entry] == q[24u16]
            && definitions[entry + 1] == q[28u16]
            && definitions[entry + 2] == q[29u16]
            && definitions[entry + 3] == q[30u16]
            && definitions[entry + 4] == q[31u16]
        {
            let red = q[26u16] >> 8;
            let green = q[27u16] & 255;
            let blue = q[27u16] >> 8;
            let mut light = red;
            if green > light {
                light = green;
            }
            if blue > light {
                light = blue;
            }
            if light != 0 {
                let mut shade = (light - 1) >> 5;
                if shade > 3 {
                    shade = 3;
                }
                let model = definitions[entry + 5] + shade;
                let color = fix32::from_words(
                    light_channel(red) | (light_channel(green) << 8),
                    light_channel(blue),
                );
                // Ground marks use the material blend. They split the source
                // additive runs even when the terrain hides their pixels.
                let alpha = if q[26u16] & 255 == 1 { 0 } else { TRIANGLE_ALPHA };
                if quad_triangle(models, sprites, q, model, QUAD_RESERVE_PAIR | alpha, color) {
                    quad_triangle(models, sprites, q, model + 4, QUAD_SECOND_TRIANGLE | alpha, color);
                }
            }
            return;
        }
        entry += 6;
    }
}

fn light_channel(value: u16) -> u16 {
    if value >= 128 {
        return 255;
    }
    value << 1
}

fn quad_triangle(
    models: &mut Models,
    sprites: &Sprites,
    corners: Array<u16>,
    model: u16,
    flags: u16,
    paint: fix32,
) -> bool {
    let second = flags & QUAD_SECOND_TRIANGLE != 0;
    let band = flags & QUAD_BAND_POINTS != 0;
    // The band stores inner/outer pairs as A,B,D,C in render-space Q16.
    let b = if second { if band { 18 } else { 12 } } else { 6 };
    let c = if (second as u16) == (band as u16) { 12 } else { 18 };
    let origin = if band { vec3::load_words(corners, 0) } else { live_pose::quad_position(corners, 0) };
    let p = if band { vec3::load_words(corners, b) } else { live_pose::quad_position(corners, b) };
    let q = if band { vec3::load_words(corners, c) } else { live_pose::quad_position(corners, c) };
    let mut row = sprites.row;
    row[0u16] = model;
    let edge_x = p - origin;
    let edge_y = q - origin;
    row[1u16] = quad_edge(edge_x.x());
    row[2u16] = quad_edge(edge_x.y());
    row[3u16] = quad_edge(edge_x.z());
    row[4u16] = quad_edge(edge_y.x());
    row[5u16] = quad_edge(edge_y.y());
    row[6u16] = quad_edge(edge_y.z());
    fix32::store_words(row, 7, fix32::zero());
    row[9u16] = 0;
    vec3::store_words(row, 10, origin);
    // The reference orders light triangles by their average view depth.
    let sum = origin + p + q;
    let x = sum.x();
    let y = sum.y();
    let z = sum.z();
    let v = sprites.view.row2;
    let third = fix!(0.3333333333);
    let point = vec4::new(x * third, y * third, z * third, fix32::one());
    let depth = -fdot(vec4::new(v.x, v.y, v.z, v.w), point);
    // Project the vertex sum in Q24, preserving sub-Q16 depth differences.
    // The scaled coarse depth cancels the common terms in wrapping arithmetic.
    let scale = fix32::from_words(768, 0);
    let numerator = -(fmul_shr8(v.x, x) + fmul_shr8(v.y, y) + fmul_shr8(v.z, z)
                      + fmul_lo32(v.w, scale));
    let offset = numerator - fmul_lo32(depth, scale);
    // floor(offset / 256) fits signed 24 bits. A Q24 reciprocal rounded up
    // divides it by three, with at most one downward step for negative inputs.
    let mut correction = fmul_shr24(offset * fix32::from_words(256, 0),
                                    fix32::from_words(0x5556, 0x55));
    let mut fraction = (offset - fmul_lo32(correction, scale)).lo_bits();
    if fraction >= 768 {
        correction = correction + fix32::from_words(1, 0);
        fraction -= 768;
    }
    let style = (flags & (LIGHT_TEXTURE_TILE | TRIANGLE_ALPHA)) | ((flags & QUAD_RESERVE_PAIR) >> 1)
        | (fraction << LIGHT_DEPTH_SHIFT);
    models.publish_effect_triangle(row, &sprites.view, paint, style, depth + correction)
}

fn ufo_sprite(models: &mut Models, sprites: &Sprites, source: Array<u16>, position: Array<u16>) {
    if fix32::load_words(source, 0) == fix32::zero() {
        return;
    }
    // Registry material IDs depend on when the scene loads its other assets.
    // The UFO owner identifies the linked texture independently of that ID.
    let card: Buf<u16, 22> = Buf::new([0; 22]);
    let mut row = card.as_array();
    row[0u16] = LIVE_UFO_MATERIAL;
    let mut i = 2u16;
    while i < 22 {
        row[i] = source[i];
        i += 1;
    }
    sprite(models, sprites, row, position);
}

fn publish_ufos(models: &mut Models, sprites: &Sprites, frame: &Frame) {
    let weapons = &frame.player[0u16].weapons;
    let special = &frame.state[0u16].runtime.special;
    let mut index = 0u16;
    while index < special.count {
        let member = crate::ordered::get(special, index);
        let id = member.lo_bits();
        if member.hi_bits() == 0 && id < weapons.object_capacity
            && scene_creation::component_kind(weapons, id) == 4
        {
            let slot = weapons.directory[id * weapons.directory_stride + 1];
            let mesh = scene_creation::select_record(weapons, 4, slot, 3);
            let source = words_at(mesh, WEAPON_EFFECT_WORD + 34);
            ufo_sprite(models, sprites, source, words_at(source, 2));
        }
        index += 1;
    }
}

fn offset_projectile_sprite(center: Array<u16>, local: Array<u16>, pose: Array<u16>, pose_page: u16) {
    let offset: Buf<u16, 6> = Buf::new([0; 6]);
    let delta = offset.as_array();
    vec3::store_words(delta, 0, vec3::load_words(local, 0));
    let saved = read_dseg_page(3);
    unsafe { write_dseg_page(3, pose_page) };
    collision::transform(delta, words_at(pose, 8), delta, false);
    unsafe { write_dseg_page(3, saved) };
    vec3::store_words(center, 0, vec3::load_words(center, 0) + vec3::load_words(delta, 0));
}

fn projectile_trails(models: &mut Models, sprites: &Sprites, state: &projectile::State, table: &TrailRows) {
    let linked = table.ready();
    let square = crate::LIVE_RACE_EFFECTS && projectile_trail::monochrome(state.core[4u16]);
    let mut first = models.trail_start();
    let mut index = 0u16;
    while index < 15 {
        let trail = words_at(state.trails, index * 34);
        if trail[0u16] != 0 {
            let source = words_at(trail, 10);
            let color = source[18u16];
            let gray = color & 255;
            if linked && source[0u16] == GLOW && source[1u16] == 0 && gray != 0 && gray <= 64
                && (square || (color >> 8 == gray && source[19u16] & 255 == gray))
            {
                // emit fixes the full UVs, flags and zero bias. All trails are
                // square, with even initial sizes and growth of 2 * dt.
                // Fold the Q16 -> Q12 packing shift into one shared scale.
                let center = live_pose::sprite_position(words_at(source, 2));
                let pose = models.trail_pose(table, (gray - 1) >> 5, center, &sprites.view);
                if pose.addr() != 0 {
                    if LIVE_RESIDENT {
                        if square { fix32::store_words(source, 14, fix32::load_words(source, 12)); }
                        particle_pose(sprites, source, pose, fix32::one(), vec2::load_words(source, 12));
                    } else {
                        let scale = fix32::load_words(source, 12) * fix!(0.5);
                        card_axes(sprites, source[20u16], pose, scale, scale, true);
                    }
                }
            } else {
                if square {
                    fix32::store_words(source, 14, fix32::load_words(source, 12));
                    particle_sprite::rgb(source, gray, gray, gray);
                }
                models.append_alpha_range(first);
                sprite(models, sprites, source, words_at(source, 2));
                first = models.trail_start();
            }
        }
        index += 1;
    }
    models.append_alpha_range(first);
}

fn weapons(models: &mut Models, sprites: &Sprites, frame: &Frame, trail_rows: &TrailRows) {
    let player = &frame.player[0u16];
    let weapons = &player.weapons;
    let center: Buf<u16, 6> = Buf::new([0; 6]);
    let mut words = center.as_array();
    // Live input starts from the authored grid. Only appended rows can become
    // weapons there. Restored snapshots may contain weapon rows below this limit.
    let mut id = if crate::DRIVING_LIVE_INPUT && crate::DRIVING_LIVE_OPPONENTS {
        frame.fixed_objects
    } else {
        0u16
    };
    while id < frame.object_count && id < weapons.object_capacity {
        let kind = scene_creation::component_kind(weapons, id);
        if kind == 1 || kind == 3 {
            let slot = weapons.directory[id * weapons.directory_stride + 1];
            if kind == 1 {
                let mut bank = frame.world_page;
                let mut at = id * 60;
                if id >= frame.fixed_objects {
                    bank = frame.dynamic_page;
                    at = (id - frame.fixed_objects) * 76;
                }
                unsafe { write_dseg_page(3, bank) };
                let pose = unsafe { Ptr::from_addr(0xc000).add(at as i16).as_u16_array() };
                let mut axis = 0u16;
                while axis < 6 {
                    words[axis] = pose[2 + axis];
                    axis += 1;
                }
                let mesh = scene_creation::select_record(weapons, kind, slot, 3);
                let state = projectile::view(words_at(mesh, WEAPON_EFFECT_WORD));
                if state.core[8u16] & 1 == 0 {
                    let kind = state.core[4u16];
                    if kind == 2 {
                        let tail = words_at(player.projectile_params.as_array(), 54);
                        offset_projectile_sprite(words, tail, pose, bank);
                    } else if kind == 3 {
                        ufo_sprite(models, sprites, state.sprite, words);
                    } else {
                        if kind == 4 && mesh[2u16] != 0 {
                            offset_projectile_sprite(words, words_at(state.core, 54), pose, bank);
                        }
                        sprite(models, sprites, state.sprite, words);
                    }
                    if kind == 1 || kind == 2 {
                        let saved = read_dseg_page(3);
                        unsafe { write_dseg_page(3, frame.effects_page) };
                        let shared = projectile::shared(unsafe {
                            Ptr::from_addr(0xc000 + 10468).as_u16_array()
                        });
                        if kind == 1 {
                            sprite(models, sprites, shared.concussion, words);
                        } else {
                            let model = sprite_model(sprites.defs, shared.homing);
                            if model != 65535 {
                                sprite_mesh(models, sprites, shared.homing, words, model, SPRITE_VERTEX_TINT);
                            }
                        }
                        unsafe { write_dseg_page(3, saved) };
                    }
                }
                projectile_trails(models, sprites, &state, trail_rows);
            } else {
                let mesh = scene_creation::select_record(weapons, kind, slot, 3);
                let state = explosion::view(words_at(mesh, WEAPON_EFFECT_WORD));
                if state.core[6u16] != 0 {
                    sprite(models, sprites, state.sprite, words_at(state.sprite, 2));
                }
                explosion_smoke(models, sprites, state.smoke);
            }
        }
        id += 1;
    }
}


fn explosion_smoke(models: &mut Models, sprites: &Sprites, smoke: Array<u16>) {
    let mut first = models.trail_start();
    let mut offset = 0u16;
    let end = explosion::smoke_end(smoke);
    while offset < end {
        let puff = words_at(smoke, offset);
        offset += 34;
        if puff[32u16] == 0 { continue; }
        let gray = puff[18u16] & 255;
        if puff[1u16] == 0 && tiled_smoke_source(puff, puff[0u16], gray) {
            if gray != 0 {
                smoke_sprite(models, sprites, puff, words_at(puff, 2), true);
            }
        } else {
            models.append_alpha_range(first);
            sprite(models, sprites, puff, words_at(puff, 2));
            first = models.trail_start();
        }
    }
    models.append_alpha_range(first);
}
