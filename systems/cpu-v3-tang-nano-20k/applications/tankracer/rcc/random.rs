//! One shared game LCG; callers own the seed and exact consumption order.
use crate::dsl_rt::*;
pub const MULTIPLIER: fix32 = fix32::from_words(26125, 25);
pub const INCREMENT: fix32 = fix32::from_words(62303, 15470);

pub fn next(seed: fix32) -> fix32 {
    fmul_lo32(seed, MULTIPLIER) + INCREMENT
}
