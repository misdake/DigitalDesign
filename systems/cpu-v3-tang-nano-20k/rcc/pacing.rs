//! Call start at the previous swap, then wait once before requesting the next.
//! Rendering across the first refresh already satisfies the wait.
use crate::dsl_rt::*;

pub fn pacing_start() -> u16 {
    dev_recv(3, 0)
}

pub fn wait_30(start: u16) {
    while dev_recv(3, 0) == start {}
}

// Fixed 400x240 board slots. SDK swap chains can use wait_30 separately.
pub fn pacing_present(slot: u16, start: u16) {
    wait_30(start);
    present_next(slot);
}

pub fn present_next(slot: u16) {
    dev_send(3, 1, 0);
    dev_send(3, 2, 32 + (slot << 1));
    dev_send(3, 4, 0);
    dev_send(3, 3, 1);
    while dev_recv(3, 3) & 3 != 0 {}
    if dev_recv(3, 3) & 28 != 0 {
        halt(0xbad2);
    }
}
