//! Provisional packed-loop ABI: coalesced control mailbox, no per-frame waits.
#![link_cseg = "frame"]
use super::*;

// Desired and accepted values for gains 0..3 and steps for lanes 0,3;
// followed by dirty mask and rotating service cursor. 28 bytes total.
static MAIL: Buf<u16, 14> = Buf::new([0; 14]);

pub fn reset() {
    let mut mail = MAIL.as_array();
    let mut slot = 0u16;
    while slot < 6 {
        mail[slot] = 0;
        mail[slot + 6] = 65535;
        slot += 1;
    }
    mail[12u16] = 0;
    mail[13u16] = 0;
}

#[inline]
pub fn request(slot: u16, value: u16) {
    let mut mail = MAIL.as_array();
    mail[slot] = value;
    let bit = 1u16 << slot;
    if value == mail[slot + 6] {
        mail[12u16] &= !bit;
    } else {
        mail[12u16] |= bit;
    }
}

#[inline]
pub fn pending() -> bool {
    MAIL.as_array()[12u16] != 0
}

pub fn flush() {
    let mut mail = MAIL.as_array();
    let mask = mail[12u16];
    if mask == 0 || dev_recv(3, 7) & 1 != 0 {
        return;
    }
    let mut slot = mail[13u16];
    let mut checked = 0u16;
    // At most six slots and ONE SEND. Round-robin prevents changing engine
    // pitch from starving a lane-3 step or a critical cue's gain.
    while checked < 6 {
        if mask & (1 << slot) != 0 {
            let value = mail[slot];
            dev_send(3, 5, (slot << 12) | value);
            mail[slot + 6] = value;
            mail[12u16] = mask & !(1 << slot);
            slot += 1;
            if slot == 6 {
                slot = 0;
            }
            mail[13u16] = slot;
            return;
        }
        slot += 1;
        if slot == 6 {
            slot = 0;
        }
        checked += 1;
    }
}

#[inline]
pub fn engine_frequency(rpm: fix32) -> u16 {
    // Exact original wrapping signed multiply/shift and final unsigned mask.
    12000u16 + integer::sar(integer::mul(rpm.abs(), fix32::from_words(1700, 0)), 14).lo_bits()
}

#[inline]
pub fn engine_step(hz: u16) -> u16 {
    // Generated reciprocal: one low-32 multiply, add, and unsigned shift.
    // No runtime division, sample processing, table walk or segment switch.
    step_hz(
        hz,
        ENGINE_RATE_COEFFICIENT,
        ENGINE_RATE_SHIFT,
        ENGINE_RATE_ROUND,
    )
}

#[inline]
pub fn shield_step(hz: u16) -> u16 {
    step_hz(
        hz,
        SHIELD_RATE_COEFFICIENT,
        SHIELD_RATE_SHIFT,
        SHIELD_RATE_ROUND,
    )
}

#[inline]
fn step_hz(hz: u16, coefficient: u16, shift: u16, round: u16) -> u16 {
    let product = integer::mul(fix32::from_words(hz, 0), fix32::from_words(coefficient, 0))
        + fix32::from_words(0, round);
    let step = product.hi_bits() >> shift;
    if step > 4095 {
        return 4095;
    }
    step
}

#[inline]
pub fn gain_value(voice: u16) -> u16 {
    MAIL.as_array()[voice + 6] & 63
}

#[inline]
pub fn accepted(slot: u16) -> u16 {
    MAIL.as_array()[slot + 6]
}
