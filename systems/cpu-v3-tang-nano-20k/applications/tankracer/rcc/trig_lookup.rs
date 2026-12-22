//! Low-memory oracle backend. The production build selects trig_asset_lookup.rs
//! for this same module name; no runtime callbacks or table reconstruction.
use crate::dsl_rt::*;
use crate::integer;
pub fn index(table: Array<i16>, index: u16) -> fix32 {
    integer::from_i16(table[index])
}

// Low word is the first table element, high word the second.
pub fn pair(table: Array<i16>, first: u16, second: u16) -> fix32 {
    fix32::from_words(table[first] as u16, table[second] as u16)
}

// Read the sine/cosine pairs for two masked quarter-turn angles.
pub fn quarter_pairs(table: Array<i16>, a: u16, b: u16) -> vec2 {
    vec2::new(pair(table, a, a + 4096), pair(table, b, b + 4096))
}

pub fn quarter_triple(table: Array<i16>, a: u16, b: u16, c: u16) -> vec3 {
    vec3::new(pair(table, a, a + 4096), pair(table, b, b + 4096), pair(table, c, c + 4096))
}

pub fn steep_angle_limit(_table: Array<i16>) -> u16 {
    0
}
