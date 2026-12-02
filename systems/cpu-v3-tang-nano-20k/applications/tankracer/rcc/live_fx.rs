//! Publish camera-facing sprites directly from the live weapon and smoke owners.
use crate::dsl_rt::*;
use crate::{
    attitude, deform_contact, effect_pool, explosion, explosion_blasts, integer, ordered, pickup_light,
    player_world, prefix, projectile, quad_pool, random, scene_creation, scene_parent,
    smoker, trig_lookup, vehicle_pose,
};
mod boot_resources;
mod dynamic;
mod gpu_window;
mod live_flame;
mod live_pose;
mod live_shield;
mod map_stage;
mod render_settings;
use boot_resources::*;
use dynamic::{Models, BOOST_GLOW_FIRST_TILE_PAIR, LIGHT_DEPTH_SHIFT, LIGHT_TEXTURE_TILE, NO_SPRITE_TILE, SPRITE_CLIP, SPRITE_LOCAL_CARD, SPRITE_NATIVE_BLAST, SPRITE_VIEW_EDGE, SPRITE_WIDE_POSE, TRIANGLE_ALPHA};
use gpu_window::gpu_window_asset_read;
use render_settings::EFFECT_NEAR_DEPTH;

// Both effect states follow the object header, as in the scene update.
const WEAPON_EFFECT_WORD: u16 = 30;
const QUAD_SECOND_TRIANGLE: u16 = 1;
const QUAD_RESERVE_PAIR: u16 = 2;
const FIREBALL: u16 = 16;
const SMKE2: u16 = 19;
const SMOKE2: u16 = 20;

pub struct Particles {
    definitions: Ptr,
    quads: Ptr,
    pickup_keys: Array<u16>,
    shield: live_shield::Shield,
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
        let pickup_keys = unsafe { malloc(LIVE_PICKUP_STYLE_COUNT).as_u16_array() };
        if !gpu_window_asset_read(
            pickup_keys, LIVE_PICKUP_LIGHT_KEYS.first_sector, 0, LIVE_PICKUP_STYLE_COUNT,
        ) {
            halt(0x7e33);
        }
        Self { definitions, quads, pickup_keys, shield: live_shield::Shield::new() }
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
}

struct Sprites {
    defs: Array<u16>,
    row: Array<u16>,
    view: Mat3x4,
    wide_basis: Array<u16>,
    eye_x: fix32,
    eye_y: fix32,
    eye_z: fix32,
    eye_fraction_x: fix32,
    eye_fraction_y: fix32,
    eye_fraction_z: fix32,
    sine: Array<i16>,
}

fn words_at(words: Array<u16>, at: u16) -> Array<u16> {
    unsafe { words.as_ptr().add(at as i16).as_u16_array() }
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
    if (material == SMKE2 || material == SMOKE2)
        && (source[8u16] == 1 || source[8u16] == 3) && source[9u16] == 0
        && source[16u16] == 0 && source[17u16] == 16191
        && source[18u16] >> 8 == gray && source[19u16] & 255 == gray
    {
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
    let width = fmul_lo32(fix32::load_words(source, 12), fix32::from_words(8, 0));
    let height = fmul_lo32(fix32::load_words(source, 14), fix32::from_words(8, 0));
    if width <= fix32::zero() || height <= fix32::zero() { return; }
    let pose = models.flat_sprite_pose(model, live_pose::sprite_position(position), &sprites.view);
    if pose.addr() == 0 { return; }

    let angle = source[20u16] >> 2;
    let trig = trig_lookup::pair(sprites.sine, angle, 4096 + angle);
    let sn = trig.lo_bits() as i16;
    let cs = trig.hi_bits() as i16;
    let s = fix32::from_words((sn as u16) << 4, (sn >> 12) as u16);
    let c = fix32::from_words((cs as u16) << 4, (cs >> 12) as u16);
    let a = sprites.view.row0;
    let b = sprites.view.row1;
    let right = vec3::new(-a.x, -a.y, -a.z);
    let up = vec3::new(b.x, b.y, b.z);
    let x = (right * c - up * s) * width;
    let y = (right * s + up * c) * height;
    store_card_axes(unsafe { pose.as_u16_array() }, 0, x, y);
}

fn store_card_axes(mut row: Array<u16>, base: u16, x: vec3, y: vec3) {
    let u = x * fix!(0.0625);
    let v = y * fix!(0.0625);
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
    face: u16,
) {
    let width = fmul_lo32(fix32::load_words(source, 12), fix32::from_words(8, 0));
    let height = fmul_lo32(fix32::load_words(source, 14), fix32::from_words(8, 0));
    if width <= fix32::zero() || height <= fix32::zero() {
        return;
    }
    let mut center = live_pose::sprite_position(position);
    let source_center = center;
    let smoke = model == LIVE_TILED_SPRITE && (source[0u16] == SMKE2 || source[0u16] == SMOKE2);
    let wide_smoke = smoke && face == 0;
    let mut factor = fix32::one();
    let mut correction = fix32::zero();
    let world_scale = fix32::from_words(MAP_LIVE_SCALE[0u16], MAP_LIVE_SCALE[1u16]);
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
    let mut pose = 65535u16;
    let mut wide_scale = fix32::zero();
    let mut wide_center = vec3::zero();
    if wide_smoke {
        wide_scale = wide_card_scale(&r, source_center, depth, shifted, bias, factor);
        wide_center = wide_card_center(sprites, source_center, wide_scale, biased);
        pose = models.reserve_sprite(model, wide_center * fix!(0.0625), &sprites.view);
        if pose == 65535 {
            return;
        }
    }
    if biased {
        let eye = vec3::new(sprites.eye_x, sprites.eye_y, sprites.eye_z);
        center = eye + (center - eye) * factor;
    }
    let angle = source[20u16] >> 2;
    let trig = trig_lookup::pair(sprites.sine, angle, 4096 + angle);
    let sn = trig.lo_bits() as i16;
    let cs = trig.hi_bits() as i16;
    let s = fix32::from_words((sn as u16) << 4, (sn >> 12) as u16);
    let c = fix32::from_words((cs as u16) << 4, (cs >> 12) as u16);
    let a = sprites.view.row0;
    let b = sprites.view.row1;
    let right = vec3::new(-a.x, -a.y, -a.z);
    let up = vec3::new(b.x, b.y, b.z);
    let mut x = (right * c - up * s) * (width * factor);
    let mut y = (right * s + up * c) * (height * factor);
    let blast = source[0u16] == LIVE_BLAST_MATERIAL;
    let pages = if blast && face == 0 { live_blast_pages(model - LIVE_BLAST) } else { 0 };
    let has_pages = pages & 15 != 0 && pages >> 4 != 0;
    let split_blast = has_pages && pages & 15 != pages >> 4;
    let edge = blast && !split_blast
        && shifted >= EFFECT_NEAR_DEPTH
        && crosses_view(&sprites.view, center, x, y, shifted);
    let local_card = wide_smoke && shifted > EFFECT_NEAR_DEPTH * fix!(2)
        && shifted < fix32::from_words(MAP_FAR_LOW, MAP_FAR_HIGH) - fix!(1)
        // The rasterizer bounds coverage to the viewport. Keep near-plane and
        // very large cards on the clipped path so projected coordinates stay bounded.
        && !crosses_view(&sprites.view, center, x, y, shifted * fix!(2));
    let native_blast = has_pages && !edge;
    let wide = wide_smoke || native_blast;
    if edge || wide {
        // Keep the low bits through rotation and depth bias. Clipped vertices
        // can land close to a native position-grid half step.
        let scale = if wide_smoke {
            wide_scale
        } else if wide {
            wide_card_scale(&r, source_center, depth, shifted, bias, factor)
        } else if shifted < depth {
            depth_ratio_wide(shifted, depth)
        } else {
            factor * fix!(16)
        };
        let w = width * scale;
        let h = height * scale;
        let right_wide = vec3::load_words(sprites.wide_basis, 0);
        let up_wide = vec3::load_words(sprites.wide_basis, 6);
        let shift = if wide { 4 } else { 8 };
        x = round_columns(right_wide * (c * w) - up_wide * (s * w), shift);
        y = round_columns(right_wide * (s * h) + up_wide * (c * h), shift);
        if wide {
            center = if wide_smoke { wide_center } else { wide_card_center(sprites, source_center, scale, biased) };
        } else if biased {
            let eye = vec3::new(sprites.eye_x, sprites.eye_y, sprites.eye_z);
            center = eye + round_columns((source_center - eye) * scale, 4);
        }
    }
    let mut row = sprites.row;
    row[0u16] = model;
    if wide {
        let frame = if native_blast { model - LIVE_BLAST } else { 0 };
        // The unused local Z column carries eight fraction bits per X/Y
        // component. Translation fractions and the blast frame share a word.
        let x_high = x * fix!(0.00390625);
        let y_high = y * fix!(0.00390625);
        row[1u16] = x_high.x().lo_bits();
        row[2u16] = x_high.y().lo_bits();
        row[3u16] = x_high.z().lo_bits();
        row[4u16] = y_high.x().lo_bits();
        row[5u16] = y_high.y().lo_bits();
        row[6u16] = y_high.z().lo_bits();
        row[7u16] = (x.x().lo_bits() & 255) | (y.x().lo_bits() << 8);
        row[8u16] = (x.y().lo_bits() & 255) | (y.y().lo_bits() << 8);
        row[9u16] = (x.z().lo_bits() & 255) | (y.z().lo_bits() << 8);
        row[16u16] = (center.x().lo_bits() & 15) | ((center.y().lo_bits() & 15) << 4)
            | ((center.z().lo_bits() & 15) << 8) | (frame << 12);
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
            texture_pair = (source[0u16] - SMKE2) * 256 + gray - 1;
        }
    }
    let clip = if shifted < EFFECT_NEAR_DEPTH { SPRITE_CLIP } else if edge {
        SPRITE_VIEW_EDGE
    } else if native_blast { SPRITE_NATIVE_BLAST } else { 0 };
    let mut options = face | clip | if wide { SPRITE_WIDE_POSE } else { 0 };
    if local_card { options |= SPRITE_LOCAL_CARD; }
    if wide && shifted < depth && shifted == depth + bias && shifted >= EFFECT_NEAR_DEPTH {
        let units = integer::sar(bias, 11).lo_bits() as i16;
        if units >= -128 && units < 0 {
            options |= ((units as u16) & 255) << 3;
        }
    }
    // Both native halves use one physical atlas and one sort key. Recording
    // them as a single card keeps their clipped shared edge on the same grid.
    if wide_smoke {
        models.finish_sprite(pose, row, correction, texture_pair, options);
    } else {
        models.publish_sprite(row, &sprites.view, correction, texture_pair, options);
    }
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
    let world_scale = fix32::from_words(MAP_LIVE_SCALE[0u16], MAP_LIVE_SCALE[1u16]);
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
fn depth_ratio_wide(mut numerator: fix32, denominator: fix32) -> fix32 {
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

pub fn publish(particles: &mut Particles, models: &mut Models, frame: &Frame, camera: &Mat3x4) {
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
    let basis: Buf<u16, 12> = Buf::new([0; 12]);
    vec3::store_words(basis.as_array(), 0, right_wide);
    vec3::store_words(basis.as_array(), 6, up_wide);
    let sprites = Sprites {
        defs: unsafe { particles.definitions.as_u16_array() },
        row: row.as_array(),
        view: *camera,
        wide_basis: basis.as_array(),
        eye_x: eye.x(),
        eye_y: eye.y(),
        eye_z: eye.z(),
        eye_fraction_x: eye_fraction.x(),
        eye_fraction_y: eye_fraction.y(),
        eye_fraction_z: eye_fraction.z(),
        sine: player.sine,
    };
    let saved = read_dseg_page(3);
    publish_chimney(models, &sprites, frame);
    abilities(&mut particles.shield, models, &sprites, frame);
    unsafe { write_dseg_page(3, frame.effects_page) };
    if player.weapons.has_effect_pool {
        let definitions = unsafe { particles.quads.as_u16_array() };
        pickup_lights(models, &sprites, frame.camera_pose, particles.pickup_keys);
        blast_lights(models, &sprites, frame);
        quads(
            models,
            &sprites,
            &player.weapons.quads[0u16],
            &player.weapons.lines[0u16],
            definitions,
        );
    }
    weapons(models, &sprites, frame);
    unsafe { write_dseg_page(3, saved) };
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
    let trig = trig_lookup::pair(sprites.sine, angle, 4096 + angle);
    let sn = trig.lo_bits() as i16;
    let cs = trig.hi_bits() as i16;
    let sine = fix32::from_words((sn as u16) << 4, (sn >> 12) as u16);
    let cosine = fix32::from_words((cs as u16) << 4, (cs >> 12) as u16);
    let a = sprites.view.row0;
    let b = sprites.view.row1;
    let right = vec3::new(-a.x, -a.y, -a.z);
    let up = vec3::new(b.x, b.y, b.z);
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

fn abilities(shield: &mut live_shield::Shield, models: &mut Models, sprites: &Sprites, frame: &Frame) {
    let state = &frame.state[0u16];
    let owner = state.slots[0u16];
    let car = &state.cars[owner];
    let prefix = &frame.prefixes[owner];
    let pose: Buf<u16, 24> = Buf::new([0; 24]);
    let world = pose.as_array();
    let base = words_at(car.motion, 18);
    if fix32::load_words(prefix.spin, 14) > fix32::zero() {
        let local: Buf<u16, 6> = Buf::new([0, 0, 64336, 65535, 0, 0]);
        vehicle_pose::copy_basis(world, car.attitude);
        vehicle_pose::translate(words_at(world, 18), world, local.as_array(), base);
        attitude::rotate(
            world,
            0,
            1,
            fix32::load_words(prefix.spin, 12),
            sprites.sine,
        );
        shield.publish(models, world, &sprites.view, prefix.spin[8u16]);
    }
    let boost = prefix.boost_control;
    if fix32::load_words(boost, 8) != fix32::zero()
        && (fix32::load_words(boost, 6) != fix32::zero()
            || fix32::load_words(car.drive, 14) != fix32::zero())
    {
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
        let trig = trig_lookup::pair(sprites.sine, a, 4096 + a);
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

fn pickup_lights(
    models: &mut Models, sprites: &Sprites, camera: Array<u16>, keys: Array<u16>,
) {
    let buffer: Buf<u16, 38> = Buf::new([0; 38]);
    let q = buffer.as_array();
    let view = words_at(q, 32);
    let banks = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    let ctx = pickup_light::Context {
        camera, sine: sprites.sine, materials: q, tuning: q,
    };
    let mut index = 0u16;
    while index < 2 {
        let bank = words_at(banks, index * 816);
        if bank[0u16] != 0 {
            let origin = pickup_light::projection_origin(bank, &ctx, view);
            let radius = attitude::get(bank, 17);
            let depth = attitude::get(view, 2);
            // The thin half has two inner corners in the same camera plane.
            // Its width is bounded by the inner arc: 255 * R * angle / Z.
            // A limit of 28 angle units gives about 0.685 pixels.
            let can_cull = radius > fix32::zero() && radius.hi_bits() == 0
                && depth >= fix32::from_words(4096, 0) && depth.hi_bits() < 1024;
            let limit = if can_cull { fmul_lo32(depth, fix32::from_words(28, 0)) }
                else { fix32::zero() };
            let mut quad = 0u16;
            while quad < 20 {
                if pickup_light::project_quad(bank, origin, view, &ctx, quad, q) {
                    snap_quad(q);
                    let omit_inner = can_cull && quad < 10
                        && fmul_lo32(radius, fix32::from_words(pickup_light::ray_span(bank, quad), 0)) <= limit;
                    publish_pickup_quad(models, sprites, q, camera, keys, omit_inner);
                }
                quad += 1;
            }
        }
        index += 1;
    }
}

fn publish_pickup_quad(
    models: &mut Models, sprites: &Sprites, q: Array<u16>, camera: Array<u16>, keys: Array<u16>,
    omit_inner: bool,
) {
    let r = q[26u16] >> 8;
    let g = q[27u16] & 255;
    let b = q[27u16] >> 8;
    let mut key = color_level(r) | (color_level(g) << 4) | (color_level(b) << 8);
    let dim = key == 0;
    let mut first = 0u16;
    let mut second = 0u16;
    if !dim {
        if q[24u16] == 6 {
            key |= 8192;
        }
        if r == 128 && g == 128 && b == 128 {
            key |= 16384;
        }
        if pickup_outside(q, camera) {
            key |= 4096;
        }
        let mut lo = 0u16;
        let mut hi = LIVE_PICKUP_STYLE_COUNT;
        while lo < hi {
            let mid = (lo + hi) >> 1;
            if keys[mid] < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == LIVE_PICKUP_STYLE_COUNT || keys[lo] != key {
            halt(0x7e34);
        }
        let atlas = live_pickup_light_base();
        if !omit_inner {
            first = light_atlas_sector(atlas, lo * 2);
        }
        second = light_atlas_sector(atlas, lo * 2 + 1);
    }
    // A zero sector keeps the original sort and group grid with no draw.
    if quad_triangle(
        models, sprites, q, LIVE_PICKUP_LIGHT,
        QUAD_SECOND_TRIANGLE | QUAD_RESERVE_PAIR | LIGHT_TEXTURE_TILE,
        fix32::from_words(first, 4),
    ) {
        quad_triangle(
            models, sprites, q, LIVE_PICKUP_LIGHT, LIGHT_TEXTURE_TILE,
            fix32::from_words(second, 4),
        );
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

#[inline]
fn band_coordinate(origin: fix32, a: fix32, b: fix32, u: fix32, v: fix32) -> fix32 {
    let product = fmul_lo32(a, u) + fmul_lo32(b, v);
    // Positive power-of-two Q16 products retain the two signed shift stages.
    let delta = product * fix32::from_words(16, 0);
    (origin + delta) * fix!(0.125)
}

fn band_point(origin: vec3, right: vec3, up: vec3, shape: Array<u16>, at: u16) -> vec3 {
    let u = integer::from_i16(shape[at] as i16);
    let v = integer::from_i16(shape[at + 1] as i16);
    vec3::new(
        band_coordinate(origin.x(), right.x(), up.x(), u, v),
        band_coordinate(origin.y(), right.y(), up.y(), u, v),
        band_coordinate(origin.z(), right.z(), up.z(), u, v),
    )
}

fn publish_band(models: &mut Models, sprites: &Sprites, band: Array<u16>,
                shape: Array<u16>, camera: Array<u16>, material: u16) {
    let origin = vec3::load_words(band, 4);
    let right = vec3::load_words(camera, 6);
    let up = vec3::load_words(camera, 12);
    let eye = vec3::load_words(camera, 0);
    let basis = words_at(camera, 6);
    let inner = fix32::load_words(band, 0);
    let outer = fix32::load_words(band, 2);
    let flipped = fix32::load_words(band, 14) != fix32::zero();
    let extra = if flipped { 25 } else { 15 };
    let alpha = (((outer - inner).lo_bits() >> 8) + extra) & 255;
    let red = if flipped { 100 } else { alpha };
    let blue = if flipped { alpha } else { 100 };
    let tile = blast_tile(material, red, red, blue);

    let quad: Buf<u16, 24> = Buf::new([0; 24]);
    let q = quad.as_array();
    let mut previous_inner = band_point(origin, right, up, shape, 0);
    let mut previous_outer = band_point(origin, right, up, shape, 2);
    let mut previous_outside = pickup_point_outside(previous_inner - eye, basis)
        || pickup_point_outside(previous_outer - eye, basis);
    let mut at = 4u16;
    while at < 52 {
        let inner = band_point(origin, right, up, shape, at);
        let outer = band_point(origin, right, up, shape, at + 2);
        let outside = pickup_point_outside(inner - eye, basis)
            || pickup_point_outside(outer - eye, basis);
        vec3::store_words(q, 0, previous_inner);
        vec3::store_words(q, 6, previous_outer);
        vec3::store_words(q, 12, outer);
        vec3::store_words(q, 18, inner);
        let variant = if previous_outside || outside { 2 } else { 0 };
        publish_blast_faces(models, sprites, q, tile + variant);
        previous_inner = inner;
        previous_outer = outer;
        previous_outside = outside;
        at += 4;
    }
}

fn read_band_shape(radius: fix32, out: Array<u16>) -> bool {
    if radius.hi_bits() != 0 || radius.lo_bits() < LIVE_BAND_RADIUS_START {
        return false;
    }
    let mut offset = radius.lo_bits() - LIVE_BAND_RADIUS_START;
    let mut first = 0u16;
    while offset >= LIVE_BAND_RADIUS_PERIOD {
        offset -= LIVE_BAND_RADIUS_PERIOD;
        first += LIVE_BAND_PERIOD_SHAPES;
    }
    let index = first + live_band_phase(offset);
    index < LIVE_BAND_SHAPE_COUNT
        && gpu_window_asset_read(out, LIVE_BAND_SHAPES.first_sector, index * 52, 52)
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
    let radius = fix!(32) * fix32::from_words(MAP_LIVE_SCALE[0u16], MAP_LIVE_SCALE[1u16]);
    let band: Buf<u16, 52> = Buf::new([0; 52]);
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
        if -fdot(depth_axis, center) - v.w + radius < EFFECT_NEAR_DEPTH {
            slot += 1;
            continue;
        }
        if ring == 0 && read_band_shape(fix32::load_words(state.bands, index * 40), band.as_array()) {
            publish_band(models, sprites, words_at(state.bands, index * 40),
                         band.as_array(), frame.camera_pose, resources[2u16]);
            slot += 1;
            continue;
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
    let mut index = 0u16;
    while index < 160 {
        let mut q = words_at(pool.records, index * 32);
        if q[3u16] == 57344 {
            index += 1;
            continue;
        }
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
        let pickup = (q[24u16] == 5 || q[24u16] == 6) && q[28u16] == 13621
            && q[29u16] == 2613 && q[30u16] == 2570 && q[31u16] == 13578;
        let band = q[24u16] == 24 && q[28u16] == 0 && q[29u16] == 16128
            && q[30u16] == 16191 && q[31u16] == 63;
        let ring = (q[24u16] == 5 || q[24u16] == 19 || q[24u16] == 25) && q[28u16] == 16128
            && q[29u16] == 0 && q[30u16] == 31 && q[31u16] == 16159;
        if q[24u16] != 0 && q[25u16] == 0 && !pickup && !band && !ring {
            publish_quad(models, sprites, q, definitions);
        }
        index += 1;
    }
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
    let b = 6 + (flags & QUAD_SECOND_TRIANGLE) * 6;
    let c = b + 6;
    let mut row = sprites.row;
    row[0u16] = model;
    let origin = live_pose::quad_position(corners, 0);
    let p = live_pose::quad_position(corners, b);
    let q = live_pose::quad_position(corners, c);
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

// Convert a Q16.16 render-space edge divided by four to a signed Q12 basis.
fn quad_edge(edge: fix32) -> u16 {
    (edge.lo_bits() >> 6) | (edge.hi_bits() << 10)
}

fn weapons(models: &mut Models, sprites: &Sprites, frame: &Frame) {
    let weapons = &frame.player[0u16].weapons;
    let center: Buf<u16, 6> = Buf::new([0; 6]);
    let mut words = center.as_array();
    let mut id = 0u16;
    while id < frame.object_count && id < weapons.object_capacity {
        let kind = scene_creation::component_kind(weapons, id);
        if kind == 1 || kind == 3 {
            let slot = weapons.directory[id * weapons.directory_stride + 1];
            let page = scene_creation::page(weapons, kind, slot);
            if kind == 1 {
                let mut bank = frame.world_page;
                let mut at = id * 60;
                if id >= frame.fixed_objects {
                    bank = frame.dynamic_page;
                    at = (id - frame.fixed_objects) * 76;
                }
                unsafe { write_dseg_page(3, bank) };
                let collider = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
                let mut axis = 0u16;
                while axis < 6 {
                    words[axis] = collider[at + 2 + axis];
                    axis += 1;
                }
                unsafe { write_dseg_page(3, page) };
                let state = projectile::view(words_at(
                    scene_creation::record(weapons, id, 3), WEAPON_EFFECT_WORD,
                ));
                if state.core[8u16] & 1 == 0 {
                    sprite(models, sprites, state.sprite, words);
                    let kind = state.core[4u16];
                    if kind == 1 || kind == 2 {
                        let saved = read_dseg_page(3);
                        unsafe { write_dseg_page(3, frame.effects_page) };
                        let offset = if kind == 1 { 32 } else { 10 };
                        let data =
                            unsafe { Ptr::from_addr(0xc000 + 10468 + offset).as_u16_array() };
                        sprite(models, sprites, data, words);
                        unsafe { write_dseg_page(3, saved) };
                    }
                }
                let mut index = 0u16;
                while index < 15 {
                    let trail = words_at(state.trails, index * 34);
                    if trail[0u16] != 0 {
                        let data = words_at(trail, 10);
                        sprite(models, sprites, data, words_at(data, 2));
                    }
                    index += 1;
                }
            } else {
                unsafe { write_dseg_page(3, page) };
                let state = explosion::view(words_at(
                    scene_creation::record(weapons, id, 3), WEAPON_EFFECT_WORD,
                ));
                if state.core[6u16] != 0 {
                    sprite(models, sprites, state.sprite, words_at(state.sprite, 2));
                }
                let mut index = 0u16;
                while index < 10 {
                    let puff = words_at(state.smoke, index * 34);
                    if puff[32u16] != 0 {
                        sprite(models, sprites, puff, words_at(puff, 2));
                    }
                    index += 1;
                }
            }
        }
        id += 1;
    }
}
