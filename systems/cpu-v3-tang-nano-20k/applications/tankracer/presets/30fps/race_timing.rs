#![link_cseg = "vehicle"]
use super::*;

// The level tick restarts at zero and does not advance while paused.
pub fn step_ms(tick: u16) -> u16 {
    if tick % 3 == 2 {
        34
    } else {
        33
    }
}

// A pickup can spawn on any of three phases. Use the ordinary physics path.
pub fn advance(
    _store: &Pickups,
    _selected: u16,
    _flight: &powerup::State,
    _pose: &powerup::Pose,
    _flags: Array<u16>,
    _motion: &powerup::Frame,
) -> bool {
    false
}

pub fn activate(
    _store: &Pickups,
    _selected: u16,
    _object: u16,
    _flight: &powerup::State,
    _pose: &powerup::Pose,
    _motion: &powerup::Frame,
) {
}
