//! Sample the board controller into the existing digital player-input row.
#![link_cseg = "frame"]
use crate::attitude;
use crate::dsl_rt::*;
mod device_abi;
mod dualshock2;
mod gamepad;
mod time;
use device_abi::*;
use dualshock2::*;
use gamepad::*;
use time::time_milliseconds;

fn horizontal(axis: u16, buttons: u16, left: u16, right: u16) -> u16 {
    let held = buttons & (left | right);
    if held != 0 {
        return (held == left) as u16 | ((held == right) as u16) << 1;
    }
    let x = ds2_axis(axis, 32);
    (x < 0) as u16 | ((x > 0) as u16) << 1
}

pub struct Controls {
    buttons: Buf<u16, 10>,
    packet: Buf<u16, 9>,
    tick_started_ms: u16,
    tick_phase: u16,
}

impl Controls {
    pub fn new() -> Self {
        Self {
            buttons: Buf::new([0, 0, 0, 128, 128, 128, 128, 0, 0, 0]),
            packet: Buf::new([0; 9]),
            tick_started_ms: 0,
            tick_phase: 0,
        }
    }

    pub fn begin(&mut self) {
        self.tick_started_ms = time_milliseconds();
        self.tick_phase = 0;
    }

    pub fn sample(&mut self, frame: Array<u16>, serial: u16) -> u16 {
        // The race uses integer milliseconds. Three ticks advance exactly 100 ms.
        let mut dt = 33;
        if self.tick_phase == 2 {
            dt = 34;
        }
        let mut now = time_milliseconds();
        while now - self.tick_started_ms < dt {
            now = time_milliseconds();
        }
        // Anchor to the actual start so missed display time does not catch up.
        self.tick_started_ms = now;
        let state = self.buttons.as_array();
        ds2_capture(state, self.packet.as_array());
        let held = state[2u16];
        let mut keys = horizontal(state[5u16], held, DS2_LEFT, DS2_RIGHT);
        if held & (DS2_R2 | DS2_UP) != 0 {
            keys |= 4;
        }
        if held & (DS2_L2 | DS2_DOWN) != 0 {
            keys |= 8;
        }
        if held & DS2_SQUARE != 0 {
            keys |= 16;
        }
        let turret = ds2_axis(state[3u16], 32);
        keys |= ((turret < 0) as u16) << 5 | ((turret > 0) as u16) << 6;
        if held & (DS2_L1 | DS2_R1 | DS2_CROSS) != 0 {
            keys |= 128;
        }
        if held & DS2_L3 != 0 {
            keys |= 256;
        }
        attitude::put(frame, 0, fix32::from_words(dt, 0));
        attitude::put(frame, 26, fix32::from_words(serial + 1, 0));
        attitude::put(frame, 29, fix32::from_words(keys, 2));
        held
    }

    pub fn take_pressed(&mut self) -> u16 {
        let state = self.buttons.as_array();
        let pressed = state[8u16];
        ds2_consume_edges(state);
        pressed
    }

    pub fn advance(&mut self) {
        if self.tick_phase == 2 {
            self.tick_phase = 0;
        } else {
            self.tick_phase += 1;
        }
    }
}

pub fn pause(pressed: u16) -> bool {
    pressed & DS2_START != 0
}

pub fn restart(pressed: u16) -> bool {
    pressed & DS2_SELECT != 0
}

pub fn rear(buttons: u16) -> bool {
    buttons & DS2_TRIANGLE != 0
}
