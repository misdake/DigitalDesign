//! Sixteen chimney particles driven by the scene-wide ten-value sequence.
use crate::dsl_rt::*;
use crate::{attitude, integer};

pub struct State {
    // white, billow, timer, visible, material: five i32 columns.
    pub header: Array<u16>,
    // Sixteen rows: spin, velocity3, size2, rotation, position3,
    // active, clockwise, life. Narrow values are stored zero-extended.
    pub particles: Array<u16>,
    pub sequence: Array<u16>,
}
static VALUES: Buf<u16, 10> = Buf::new([6, 8, 3, 5, 9, 1, 4, 2, 0, 7]);
#[inline]
fn n(value: i16) -> fix32 {
    integer::from_i16(value)
}
#[inline]
fn g(values: Array<u16>, index: u16) -> fix32 {
    attitude::get(values, index)
}
#[inline]
fn p(values: Array<u16>, index: u16, value: fix32) {
    attitude::put(values, index, value);
}
#[inline]
fn at(values: Array<u16>, word: u16) -> Array<u16> {
    unsafe { values.as_ptr().add(word as i16).as_u16_array() }
}
fn next(mut sequence: Array<u16>) -> fix32 {
    let cursor = sequence[0u16];
    let value = VALUES[cursor];
    let mut following = cursor + 1;
    if cursor == 9 {
        following = 0;
    }
    sequence[0u16] = following;
    fix32::from_words(value, 0)
}
pub fn near(position: Array<u16>, camera: Array<u16>, threshold: fix32) -> bool {
    let mut axis = 0u16;
    while axis < 3 {
        let mut delta = integer::sar(g(position, axis), 3) - g(camera, axis);
        if delta < n(0) {
            delta = -delta;
        }
        if delta >= threshold {
            return false;
        }
        axis += 2;
    }
    true
}
#[inline]
fn write_deltas(table: Array<u16>, offset: u16, values: Array<u16>, cursor: u16) {
    let size = vec2::new(
        fix32::from_words(values[cursor] + 12, 0),
        fix32::from_words(values[cursor + 1] + 12, 0),
    );
    let position = vec3::new(
        -fix32::from_words(values[cursor + 2], 0),
        fix32::from_words(values[cursor + 3], 0),
        -fix32::from_words(values[cursor + 4], 0),
    );
    vec2::store_words(table, offset, size);
    vec3::store_words(table, offset + 4, position);
}

pub fn tick(state: &State, position: Array<u16>, camera: Array<u16>, dt: fix32) {
    let visible = near(position, camera, n(19200));
    let mut flag = n(0);
    if visible {
        flag = n(1);
    }
    p(state.header, 3, flag);
    if !visible {
        return;
    }
    let delta = dt * fix32::from_words(4096, 0);
    let growth = dt * fix32::from_words(16384, 0);
    let growth = vec2::new(growth, growth);
    // Repeat the first four entries so a live particle can consume five
    // consecutive values across the sequence seam without remapping a cursor.
    let padded: Buf<u16, 14> = Buf::new([6, 8, 3, 5, 9, 1, 4, 2, 0, 7, 6, 8, 3, 5]);
    let values = padded.as_array();
    let mut sequence = state.sequence;
    let mut cursor = sequence[0u16];
    let fixed = dt == fix32::from_words(50, 0);
    let first_cursor = cursor;
    let deltas: Buf<u16, 20> = Buf::new([0; 20]);
    let table = deltas.as_array();
    if fixed {
        let second = if cursor < 5 { cursor + 5 } else { cursor - 5 };
        write_deltas(table, 0, values, cursor);
        write_deltas(table, 10, values, second);
    }
    let mut available = 65535u16;
    let mut index = 0u16;
    while index < 16 {
        let row = at(state.particles, index * 26);
        if g(row, 10) != n(0) {
            if g(row, 12) < delta {
                p(row, 10, n(0));
            } else {
                p(
                    row,
                    12,
                    fix32::from_words((g(row, 12) - delta).lo_bits() & 255, 0),
                );
                let mut spin = integer::mul(g(row, 0), dt);
                if g(row, 11) == n(0) {
                    spin = -spin;
                }
                p(row, 6, fix32::from_words((g(row, 6) + spin).lo_bits(), 0));
                let velocity = vec3::load_words(row, 2);
                let size = vec2::load_words(row, 8);
                let position = vec3::load_words(row, 14);
                if fixed {
                    let offset = if cursor == first_cursor { 0 } else { 10 };
                    let motion = velocity * fix32::from_words(0, 50);
                    vec2::store_words(row, 8, size + vec2::load_words(table, offset));
                    vec3::store_words(row, 14, position + motion + vec3::load_words(table, offset + 4));
                } else {
                    let size_noise = vec2::new(
                        fix32::from_words(values[cursor], 0),
                        fix32::from_words(values[cursor + 1], 0),
                    );
                    let position_noise = vec3::new(
                        -fix32::from_words(values[cursor + 2], 0),
                        fix32::from_words(values[cursor + 3], 0),
                        -fix32::from_words(values[cursor + 4], 0),
                    );
                    let motion = vec3::new(
                        fmul_lo32(velocity.x(), dt),
                        fmul_lo32(velocity.y(), dt),
                        fmul_lo32(velocity.z(), dt),
                    );
                    vec2::store_words(row, 8, size + size_noise + growth);
                    vec3::store_words(row, 14, position + motion + position_noise);
                }
                if cursor < 5 { cursor += 5; } else { cursor -= 5; }
                index += 1;
                continue;
            }
        }
        available = index;
        index += 1;
    }
    // The spawn path continues from the same cursor as the original next calls.
    sequence[0u16] = cursor;
    if g(state.header, 2) < dt {
        if available != 65535 {
            let row = at(state.particles, available * 26);
            let mut axis = 0u16;
            while axis < 3 {
                p(
                    row,
                    7 + axis,
                    g(position, axis) + integer::mul(next(state.sequence), n(128)) - n(576),
                );
                axis += 1;
            }
            p(row, 1, n(-1));
            let mut lift = n(2);
            if g(state.header, 1) != n(0) {
                lift = integer::sar(next(state.sequence), 2);
            }
            p(row, 2, lift);
            p(row, 3, n(-1));
            p(row, 10, n(1));
            p(
                row,
                11,
                fix32::from_words(next(state.sequence).lo_bits() & 1, 0),
            );
            p(row, 0, integer::shl(next(state.sequence), 1));
            p(
                row,
                6,
                fix32::from_words(integer::shl(next(state.sequence), 11).lo_bits(), 0),
            );
            p(row, 12, integer::mul(next(state.sequence) + n(55), n(2)));
            p(row, 4, integer::mul(next(state.sequence) + n(25), n(16)));
            p(row, 5, integer::mul(next(state.sequence) + n(25), n(16)));
            p(state.header, 2, next(state.sequence) + n(150));
        }
    } else {
        p(state.header, 2, g(state.header, 2) - dt);
    }
}
// Rendering derives sprites without advancing particles or either random stream.
pub fn sprites(state: &State, output: Array<u16>) -> u16 {
    let mut count = 0u16;
    if g(state.header, 3) == n(0) {
        return count;
    }
    let material = g(state.header, 4);
    let flags = g(state.header, 0);
    let mut index = 0u16;
    while index < 16 {
        let particle = at(state.particles, index * 26);
        if g(particle, 10) != n(0) {
            let mut row = at(output, count * 22);
            fix32::store_words(row, 0, material);
            vec3::store_words(row, 2, vec3::load_words(particle, 14));
            fix32::store_words(row, 8, flags);
            fix32::store_words(row, 10, fix32::zero());
            fix32::store_words(row, 12, fix32::load_words(particle, 8));
            fix32::store_words(row, 14, fix32::load_words(particle, 10));
            row[16u16] = 0x0101;
            row[17u16] = 0x3f3f;
            let life = particle[24u16] & 255;
            row[18u16] = life | (life << 8);
            row[19u16] = life;
            row[20u16] = particle[12u16];
            row[21u16] = 0;
            count += 1;
        }
        index += 1;
    }
    count
}
