//! Last presented interval in Display vblanks and the running missed-frame
//! count, shared by the present stage and the HUD. Four module-level words:
//! last interval, missed frames, the HUD enable flag, and the first-sample
//! flag that keeps the boot gap out of the count.
use crate::dsl_rt::*;

static VBLANKS: Buf<u16, 4> = Buf::new([0, 0, 0, 0]);

/// A frame at three VBlanks is exactly the 50 ms budget.
const TARGET_VBLANKS: u16 = 3;
/// The missed-frame readout saturates here.
const MISSED_LIMIT: u16 = 100;

pub fn record(vblanks: u16) {
    let mut state = VBLANKS.as_array();
    // The first present follows boot, not a previous frame; it is not a miss.
    let first = state[3u16] == 0;
    state[3u16] = 1;
    state[0u16] = vblanks;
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

pub fn last() -> u16 {
    VBLANKS.as_array()[0u16]
}

pub fn missed() -> u16 {
    VBLANKS.as_array()[1u16]
}
