//! Convert the world's Q12 rotation and Q10 position to render coordinates.
use crate::dsl_rt::*;
mod boot_resources;
use boot_resources::*;

pub fn position(words: Array<u16>, at: u16, axis: u16) -> fix32 {
    map_position(fmul_lo32(fix32::load_words(words, at), fix32::from_words(64, 0)), axis)
}

#[inline]
fn relative_to_map(scaled: vec3) -> vec3 {
    if MAP_CENTERED {
        scaled
    } else {
        scaled - vec3::load_words(MAP_LIVE_ORIGIN.as_array(), 0)
    }
}

pub fn sprite_position(words: Array<u16>) -> vec3 {
    // Source sprites share the pool's 1/8-unit grid on all three axes.
    let grid = vec3::load_words(words, 0) * fix!(0.125);
    let scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let scaled = (grid * fix!(512)) * scale;
    relative_to_map(scaled)
}

// The effect pool stores world positions after an arithmetic shift by three.
#[inline]
pub fn quad_position(words: Array<u16>, at: u16) -> vec3 {
    let raw = vec3::load_words(words, at);
    let scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let scaled = (raw * fix!(512)) * scale;
    relative_to_map(scaled)
}

fn map_position(value: fix32, axis: u16) -> fix32 {
    let scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let scaled = value * scale;
    if MAP_CENTERED { scaled } else { scaled - fix32::from_words(MAP_LIVE_ORIGIN[axis], MAP_LIVE_ORIGIN[axis + 1]) }
}

pub fn part_words(output: Array<u16>, source: Array<u16>, model: u16) {
    part_columns(output, source, 0, 18, model);
}

pub fn spark_words(mut output: Array<u16>, source: Array<u16>, model: u16) {
    output[0u16] = model;
    let mut axis = 0u16;
    while axis < 3 {
        let mut column = 0u16;
        while column < 3 {
            output[1 + column * 3 + axis] = source[1 + axis * 3 + column];
            column += 1;
        }
        fix32::store_words(output, 10 + axis * 2, position(source, 10 + axis * 2, axis * 2));
        axis += 1;
    }
}

pub fn part_columns(
    mut output: Array<u16>,
    source: Array<u16>,
    basis: u16,
    translation: u16,
    model: u16,
) {
    output[0u16] = model;
    let mut i = 0u16;
    while i < 9 {
        output[i + 1] = source[basis + i * 2];
        i += 1;
    }
    vec3::store_words(output, 10, part_position(source, translation));
}

#[inline]
pub fn part_position(source: Array<u16>, translation: u16) -> vec3 {
    let position_q10 = vec3::load_words(source, translation);
    let scale = fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    let scaled = (position_q10 * fix!(64)) * scale;
    relative_to_map(scaled)
}

pub fn world_words(
    mut output: Array<u16>,
    source: Array<u16>,
    basis: u16,
    translation: u16,
    visible: bool,
) {
    let point = part_position(source, translation);
    // Collapse hidden props to their origin without moving the command ring.
    let mut axis = 0u16;
    while axis < 6 {
        let row = axis * 4;
        let first = basis + axis;
        let mut column = 0u16;
        while column < 6 {
            let value = if visible { source[first + column * 3] } else { 0 };
            output[row + column] = value << 4;
            output[row + column + 1] = ((value as i16) >> 12) as u16;
            column += 2;
        }
        axis += 2;
    }
    fix32::store_words(output, 6, point.x());
    fix32::store_words(output, 14, point.y());
    fix32::store_words(output, 22, point.z());
}
