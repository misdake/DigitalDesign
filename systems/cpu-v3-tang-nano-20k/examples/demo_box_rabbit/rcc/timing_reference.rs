//! Fixed-camera GPU/native SDRAM simulation reference.
use crate::dsl_rt::*;

// Orbit phases 0, 64, ..., 448, with the classic scene and no UI.
// Each tuple is color (sum1, sum2), then depth (sum1, sum2).
// Keep these independently captured production GPU/SDRAM values fixed.
pub static TIMING_EXPECTED: Buf<u16, 32> = Buf::new([
    46691, 12173, 54689, 23185, 45930, 49972, 10839, 7048, 37811, 17917, 2329, 6241, 59096, 61845,
    61438, 17998, 40474, 33562, 39571, 50990, 35171, 57643, 4545, 56753, 31270, 3365, 33637, 42200,
    39478, 33852, 11961, 35098,
]);
