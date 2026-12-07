//! Sample the board controller into the existing digital player-input row.
#![link_cseg = "frame"]
use crate::attitude;
use crate::dsl_rt::*;
mod device_abi;
mod dualshock2;
mod gamepad;
use device_abi::*;
use dualshock2::*;
use gamepad::*;

/// Fixed 20 Hz frame step. Every frame advances exactly this much game time,
/// even when the display misses a vblank.
const FRAME_STEP_MS: u16 = 50;
/// The present may not stage before this many Display frame edges after the
/// frame start, so its swap collects the third edge instead of racing the
/// second one. Work that runs longer is allowed to stage late; the display
/// then slows the race. Counting edges, not milliseconds, keeps the frame at
/// three VBlanks even though the millisecond counter and the pixel clock drift.
const PRESENT_LEAD_VBLANKS: u16 = 2;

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
    deadline: u16,
}

impl Controls {
    pub fn new() -> Self {
        Self {
            buttons: Buf::new([0, 0, 0, 128, 128, 128, 128, 0, 0, 0]),
            packet: Buf::new([0; 9]),
            deadline: 0,
        }
    }

    pub fn sample(&mut self, frame: Array<u16>, serial: u16) -> u16 {
        let edge = dev_recv(DISPLAY_DEVICE, DISPLAY_FRAME_INDEX);
        self.deadline = edge + PRESENT_LEAD_VBLANKS;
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
        attitude::put(frame, 0, fix32::from_words(FRAME_STEP_MS, 0));
        attitude::put(frame, 26, fix32::from_words(serial + 1, 0));
        attitude::put(frame, 29, fix32::from_words(keys, 2));
        held
    }

    pub fn take_pressed(&mut self) -> u16 {
        let state = self.buttons.as_array();
        let pressed = state[8u16];
        ds2_consume_edges(state);
        // D-pad Up toggles the frame-timing readout; it also still throttles.
        if pressed & DS2_UP != 0 {
            crate::vblank_stats::toggle();
        }
        pressed
    }

    /// Display frame edge computed at the frame start for `present`.
    pub fn deadline(&self) -> u16 {
        self.deadline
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
