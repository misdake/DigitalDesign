//! One shared game LCG; callers own the seed and exact consumption order.
use crate::dsl_rt::*;
pub const MULTIPLIER: fix32 = fix32::from_words(26125, 25);
pub const INCREMENT: fix32 = fix32::from_words(62303, 15470);

pub fn next(seed: fix32) -> fix32 {
    fmul_lo32(seed, MULTIPLIER) + INCREMENT
}

// Composition of 19 consecutive steps modulo 2^32. Paired triangle tails
// share their head's motion, but still consume their original random stream.
pub fn advance_face(seed: fix32) -> fix32 {
    fmul_lo32(seed, fix32::from_words(0x03d5, 0x4c70)) + fix32::from_words(0x0979, 0x624f)
}
