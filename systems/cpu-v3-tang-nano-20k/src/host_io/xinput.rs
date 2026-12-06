//! Windows XInput is a source of software snapshots, not a DS2 wire peer.
use super::ControllerSource;
use crate::input_device::{ControllerSnapshot, InputMode};

#[derive(Clone, Copy, Debug, Default)]
pub struct XInputSample {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left: [i16; 2],
    pub right: [i16; 2],
}

pub fn map_xinput(sample: XInputSample) -> ControllerSnapshot {
    let mut buttons = 0_u16;
    for (source, destination) in [
        (0x0020, 0), // Back -> Select
        (0x0040, 1), // left/right stick clicks
        (0x0080, 2),
        (0x0010, 3), // Start
        (0x0001, 4), // Up, Right, Down, Left
        (0x0008, 5),
        (0x0002, 6),
        (0x0004, 7),
        (0x0100, 10), // shoulders
        (0x0200, 11),
        (0x8000, 12), // Y -> Triangle
        (0x2000, 13), // B -> Circle
        (0x1000, 14), // A -> Cross
        (0x4000, 15), // X -> Square
    ] {
        if sample.buttons & source != 0 {
            buttons |= 1 << destination;
        }
    }
    buttons |= u16::from(sample.left_trigger > 30) << 8;
    buttons |= u16::from(sample.right_trigger > 30) << 9;
    ControllerSnapshot {
        mode: InputMode::Analog,
        buttons_active_low: !buttons,
        left: ds2_axes(sample.left),
        right: ds2_axes(sample.right),
    }
}

/// The ordinary racing game consumes digital buttons with its own input ramp.
#[derive(Default)]
pub struct TankRacerXInput {
    held: u16,
}

impl TankRacerXInput {
    pub fn map(&mut self, sample: XInputSample) -> ControllerSnapshot {
        const STEERING: u16 = (1 << 5) | (1 << 7);
        const LEFT_TURRET: u16 = 1 << 10;
        const RIGHT_TURRET: u16 = 1 << 11;
        let mut held = 0;
        for (source, destination) in [
            (0x0020, 0),  // Back -> Select
            (0x0040, 1),  // Left stick click -> L3 (horn)
            (0x0010, 3),  // Start
            (0x0001, 4),  // D-pad Up
            (0x0008, 5),  // D-pad Right
            (0x0002, 6),  // D-pad Down
            (0x0004, 7),  // D-pad Left
            (0x8000, 12), // Y -> Triangle (rear view)
            (0x0100, 10), // LB -> L1 (fire)
            (0x0200, 11), // RB -> R1 (fire)
            (0x1000, 14), // A -> Cross (fire)
            (0x4000, 15), // X -> Square (handbrake)
        ] {
            if sample.buttons & source != 0 {
                held |= 1 << destination;
            }
        }
        for (value, destination) in [
            (i32::from(sample.right_trigger), 9), // R2 (throttle)
            (i32::from(sample.left_trigger), 8),  // L2 (brake and reverse)
        ] {
            held |= self.hysteresis(value, destination, 32, 24);
        }
        let left = i32::from(sample.left[0]);
        let stick_steering =
            self.hysteresis(-left, 7, 9_000, 6_000) | self.hysteresis(left, 5, 9_000, 6_000);
        if held & STEERING == 0 {
            held |= stick_steering;
        }
        let right = i32::from(sample.right[0]);
        let turret =
            self.hysteresis(-right, 10, 9_000, 6_000) | self.hysteresis(right, 11, 9_000, 6_000);
        self.held = (held & !(STEERING | LEFT_TURRET | RIGHT_TURRET)) | stick_steering | turret;
        let turret_x = match turret {
            LEFT_TURRET => 0,
            RIGHT_TURRET => 255,
            _ => 128,
        };
        ControllerSnapshot {
            mode: InputMode::Analog,
            buttons_active_low: !held,
            left: [128; 2],
            right: [turret_x, 128],
        }
    }

    fn hysteresis(&self, value: i32, bit: u16, engage: i32, release: i32) -> u16 {
        let mask = 1 << bit;
        let threshold = if self.held & mask == 0 {
            engage
        } else {
            release
        };
        if value >= threshold {
            mask
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum XInputProfile {
    #[default]
    Standard,
    TankRacer,
}

fn ds2_axes([x, y]: [i16; 2]) -> [u8; 2] {
    let (x, y) = (f64::from(x), f64::from(y));
    let travel = x.abs().max(y.abs());
    // Invert only the shared RCC square-ray geometry. Its forward mapping is
    // direction * max(abs(calibrated_axes)); inner/outer remain application policy.
    // Outside the circular source domain, saturate radius without changing angle.
    let scale = if travel == 0.0 {
        1.0
    } else {
        x.hypot(y).min(32768.0) / travel
    };
    // Retain the original offset, truncation, Y direction and endpoint clipping.
    // Quantize once, after expansion; cardinal axes are unchanged.
    let byte = |value: f64| ((32768.0 + value).clamp(0.0, 65535.0) / 256.0) as u8;
    [byte(x * scale), byte(-y * scale)]
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum XInputError {
    InvalidSlot,
    UnsupportedPlatform,
}

impl std::fmt::Display for XInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidSlot => "XInput slot must be between 0 and 3",
            Self::UnsupportedPlatform => "XInput host input is supported only on Windows",
        })
    }
}

impl std::error::Error for XInputError {}

pub struct XInputSource {
    #[cfg(windows)]
    slot: u32,
    #[cfg(windows)]
    tankracer: Option<TankRacerXInput>,
}

impl XInputSource {
    pub fn new(slot: u32) -> Result<Self, XInputError> {
        Self::with_profile(slot, XInputProfile::Standard)
    }

    pub fn with_profile(slot: u32, profile: XInputProfile) -> Result<Self, XInputError> {
        if slot > 3 {
            return Err(XInputError::InvalidSlot);
        }
        #[cfg(windows)]
        {
            Ok(Self {
                slot,
                tankracer: (profile == XInputProfile::TankRacer).then(TankRacerXInput::default),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = profile;
            Err(XInputError::UnsupportedPlatform)
        }
    }
}

impl ControllerSource for XInputSource {
    fn poll(&mut self) -> Option<ControllerSnapshot> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_STATE};
            // XINPUT_STATE contains only integer fields; zero is a valid initial value.
            let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
            // The initialized output lives through the synchronous official call.
            if unsafe { XInputGetState(self.slot, &mut state) } != 0 {
                if let Some(profile) = self.tankracer.as_mut() {
                    *profile = TankRacerXInput::default();
                }
                return None;
            }
            let g = state.Gamepad;
            let sample = XInputSample {
                buttons: g.wButtons,
                left_trigger: g.bLeftTrigger,
                right_trigger: g.bRightTrigger,
                left: [g.sThumbLX, g.sThumbLY],
                right: [g.sThumbRX, g.sThumbRY],
            };
            Some(match self.tankracer.as_mut() {
                Some(profile) => profile.map(sample),
                None => map_xinput(sample),
            })
        }
        #[cfg(not(windows))]
        {
            None
        }
    }
}
