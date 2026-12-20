//! Tank Racer timing shared by the swap stage and the optional HUD.
use crate::dsl_rt::*;

// Interval, missed edges, visible, primed, work in tenths of a millisecond.
static VBLANKS: Buf<u16, 5> = Buf::new([0, 0, 1, 0, 65535]);

/// A frame at three VBlanks is exactly the 50 ms budget.
const TARGET_VBLANKS: u16 = 3;
/// The missed-frame readout saturates here.
const MISSED_LIMIT: u16 = 100;

pub fn record(vblanks: u16) {
    let mut state = VBLANKS.as_array();
    // The first present follows boot, not a previous frame; it is not a miss.
    let first = state[3u16] == 0;
    state[3u16] = 1;
    state[0u16] = if first { 0 } else { vblanks };
    if !first && vblanks > TARGET_VBLANKS {
        let missed = state[1u16] + (vblanks - TARGET_VBLANKS);
        state[1u16] = if missed > MISSED_LIMIT { MISSED_LIMIT } else { missed };
    }
}

pub fn toggle() {
    let mut state = VBLANKS.as_array();
    state[2u16] = 1 - state[2u16];
}

pub fn enabled() -> bool {
    VBLANKS.as_array()[2u16] != 0
}

// The 800x480 mode takes 1056 * 525 clocks at 33.3 MHz per scan.
// In tenths of a millisecond this is 6160/37 per edge. Round the
// whole interval once. Six edges fit the two integer digits of the HUD.
pub fn present_tenths() -> u16 {
    let edges = VBLANKS.as_array()[0u16];
    if edges == 0 || edges > 6 {
        return 65535;
    }
    (edges * 6160 + 18) / 37
}

// The bounded microsecond timer is split around an early swap request.
// Saturation of either sample must not wrap into a plausible short frame.
pub fn record_work(first_us: u16, tail_us: u16) {
    let mut state = VBLANKS.as_array();
    state[4u16] = 65535;
    if first_us != 65535 && tail_us != 65535 {
        let tenths = first_us / 100 + tail_us / 100 + (first_us % 100 + tail_us % 100) / 100;
        if tenths < 1000 {
            state[4u16] = tenths;
        }
    }
}

pub fn work_tenths() -> u16 {
    VBLANKS.as_array()[4u16]
}

pub fn missed() -> u16 {
    VBLANKS.as_array()[1u16]
}
