#![link_cseg = "vehicle"]
use super::*;

pub fn step_ms(_tick: u16) -> u16 {
    50
}

pub fn advance(
    store: &Pickups,
    selected: u16,
    flight: &powerup::State,
    pose: &powerup::Pose,
    flags: Array<u16>,
    motion: &powerup::Frame,
) -> bool {
    let mut airborne = store.airborne.as_array();
    let cursor = airborne[selected];
    if cursor == 0 {
        return false;
    }
    let next =
        powerup::advance_airborne(DRIVING_PICKUP_AIRBORNE, cursor, flight, pose, flags, motion);
    airborne[selected] = next;
    next != 0
}

pub fn activate(
    store: &Pickups,
    selected: u16,
    object: u16,
    flight: &powerup::State,
    pose: &powerup::Pose,
    motion: &powerup::Frame,
) {
    if motion.dt == fix32::from_words(50, 0) {
        let mut airborne = store.airborne.as_array();
        airborne[selected] = powerup::start_airborne(
            DRIVING_PICKUP_AIRBORNE,
            selected,
            object,
            flight,
            pose,
            motion.separation,
        );
    }
}
