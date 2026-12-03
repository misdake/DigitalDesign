//! CPU V3 display-device ABI.

use crate::{Device, Word, FRAMEBUFFER_A_BASE_WORD, FRAMEBUFFER_WORDS};
use std::cell::Cell;

/// Display controller selected by `dev_recv(DISPLAY_DEVICE, channel)` and
/// `dev_send(DISPLAY_DEVICE, channel, value)`.
pub const DISPLAY_DEVICE: u8 = 3;

/// Read-only frame index. It increments once when active scanout enters
/// vertical blanking, independently of whether a framebuffer swap is pending.
pub const DISPLAY_FRAME_INDEX: u8 = 0;
/// Read: active framebuffer word-address bits 15:0. Write: staged base bits 15:0.
pub const DISPLAY_FRAMEBUFFER_LOW: u8 = 1;
/// Read: active framebuffer word-address bits 31:16. Write: staged base bits 31:16.
pub const DISPLAY_FRAMEBUFFER_HIGH: u8 = 2;
/// Read: status bits described by the constants below. Write: a display
/// command such as [`DISPLAY_NEXT_SWAP`].
pub const DISPLAY_CONTROL: u8 = 3;
/// Read active format; write staged format. Bit 0 selects linear RGB565.
/// NEXT_SWAP snapshots this bit together with the framebuffer address.
pub const DISPLAY_COLOR_FORMAT: u8 = 4;
pub const DISPLAY_RGB565: u16 = 0;
pub const DISPLAY_LINEAR_RGB565: u16 = 1;

/// Atomically publish the staged framebuffer address for the next vblank.
pub const DISPLAY_NEXT_SWAP: u16 = 1;

pub const DISPLAY_STATUS_PENDING: u16 = 1 << 0;
pub const DISPLAY_STATUS_PARTIAL: u16 = 1 << 1;
pub const DISPLAY_STATUS_INVALID_ADDRESS: u16 = 1 << 2;
pub const DISPLAY_STATUS_UNDERFLOW: u16 = 1 << 3;
pub const DISPLAY_STATUS_MEMORY_ERROR: u16 = 1 << 4;

const MAX_FRAMEBUFFER_BASE: u32 = (1 << 22) - FRAMEBUFFER_WORDS;

/// Host-side model of the frame-index and framebuffer-swap registers.
#[derive(Clone)]
pub struct DisplayDevice {
    frame_index: Cell<u16>,
    active_base: Cell<u32>,
    front_valid: Cell<bool>,
    shadow_base: Cell<u32>,
    pending_base: Cell<u32>,
    active_linear: Cell<bool>,
    shadow_linear: Cell<bool>,
    pending_linear: Cell<bool>,
    low_written: Cell<bool>,
    high_written: Cell<bool>,
    pending: Cell<bool>,
    invalid_address: Cell<bool>,
    pause_on_frame_index_wait: bool,
    frame_index_observed: Cell<bool>,
    waiting_for_vblank: Cell<bool>,
}

impl Default for DisplayDevice {
    fn default() -> Self {
        Self {
            frame_index: Cell::new(0),
            active_base: Cell::new(FRAMEBUFFER_A_BASE_WORD),
            front_valid: Cell::new(false),
            shadow_base: Cell::new(FRAMEBUFFER_A_BASE_WORD),
            pending_base: Cell::new(FRAMEBUFFER_A_BASE_WORD),
            active_linear: Cell::new(false),
            shadow_linear: Cell::new(false),
            pending_linear: Cell::new(false),
            low_written: Cell::new(false),
            high_written: Cell::new(false),
            pending: Cell::new(false),
            invalid_address: Cell::new(false),
            pause_on_frame_index_wait: false,
            frame_index_observed: Cell::new(false),
            waiting_for_vblank: Cell::new(false),
        }
    }
}

impl DisplayDevice {
    pub(crate) fn with_pause_on_frame_index_wait(enabled: bool) -> Self {
        Self {
            pause_on_frame_index_wait: enabled,
            ..Self::default()
        }
    }

    pub fn frame_index(&self) -> u16 {
        self.frame_index.get()
    }

    pub fn active_base(&self) -> u32 {
        self.active_base.get()
    }

    /// The initial A ownership is black until a pending swap is applied.
    pub fn front_valid(&self) -> bool {
        self.front_valid.get()
    }

    pub fn swap_pending(&self) -> bool {
        self.pending.get()
    }

    pub(crate) fn pending_framebuffer(&self) -> Option<u32> {
        self.pending.get().then(|| self.pending_base.get())
    }

    pub fn linear_rgb565(&self) -> bool {
        self.active_linear.get()
    }

    pub fn waiting_for_vblank(&self) -> bool {
        self.waiting_for_vblank.get()
    }

    /// Pure test of a real SystemControl watch, not ordinary polling reads.
    pub(crate) fn watch_needs_vblank(&self, channel: u8, expected: u16) -> bool {
        match channel {
            DISPLAY_FRAME_INDEX => self.frame_index.get() == expected,
            DISPLAY_CONTROL => expected == DISPLAY_STATUS_PENDING && self.status() == expected,
            _ => false,
        }
    }

    /// Advances through one vblank event and atomically applies a pending base.
    pub fn advance_frame(&self) -> bool {
        self.frame_index.set(self.frame_index.get().wrapping_add(1));
        self.frame_index_observed.set(false);
        self.waiting_for_vblank.set(false);
        let swap_applied = self.pending.replace(false);
        if swap_applied {
            self.active_base.set(self.pending_base.get());
            self.active_linear.set(self.pending_linear.get());
            self.front_valid.set(true);
        }
        swap_applied
    }

    fn submit_swap(&self) {
        if !self.low_written.get() || !self.high_written.get() {
            return;
        }
        let base = self.shadow_base.get();
        self.low_written.set(false);
        self.high_written.set(false);
        if base & 0xf == 0 && base <= MAX_FRAMEBUFFER_BASE {
            self.pending_base.set(base);
            self.pending_linear.set(self.shadow_linear.get());
            self.pending.set(true);
        } else {
            self.invalid_address.set(true);
        }
    }

    fn status(&self) -> u16 {
        (if self.pending.get() {
            DISPLAY_STATUS_PENDING
        } else {
            0
        }) | (if self.low_written.get() ^ self.high_written.get() {
            DISPLAY_STATUS_PARTIAL
        } else {
            0
        }) | (if self.invalid_address.get() {
            DISPLAY_STATUS_INVALID_ADDRESS
        } else {
            0
        })
    }
}

impl Device for DisplayDevice {
    fn accesses_physical_memory(&self, _channel: u8, _write: bool) -> bool {
        false
    }

    fn read(&mut self, _memory: &mut [Word], channel: u8) -> Word {
        match channel {
            DISPLAY_FRAME_INDEX => {
                let frame_index = self.frame_index.get();
                if self.pause_on_frame_index_wait && self.frame_index_observed.replace(true) {
                    self.waiting_for_vblank.set(true);
                }
                frame_index
            }
            DISPLAY_FRAMEBUFFER_LOW => self.active_base.get() as u16,
            DISPLAY_FRAMEBUFFER_HIGH => (self.active_base.get() >> 16) as u16,
            DISPLAY_CONTROL => self.status(),
            DISPLAY_COLOR_FORMAT => u16::from(self.active_linear.get()),
            _ => 0,
        }
    }

    fn write(&mut self, _memory: &mut [Word], channel: u8, value: Word) {
        match channel {
            DISPLAY_FRAMEBUFFER_LOW => {
                self.shadow_base
                    .set((self.shadow_base.get() & 0xffff_0000) | u32::from(value));
                self.low_written.set(true);
                self.invalid_address.set(false);
            }
            DISPLAY_FRAMEBUFFER_HIGH => {
                self.shadow_base
                    .set((self.shadow_base.get() & 0x0000_ffff) | (u32::from(value) << 16));
                self.high_written.set(true);
                self.invalid_address.set(false);
            }
            DISPLAY_CONTROL if value == DISPLAY_NEXT_SWAP => self.submit_swap(),
            DISPLAY_COLOR_FORMAT => self.shadow_linear.set(value & 1 != 0),
            _ => (),
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(device: &mut DisplayDevice, channel: u8, value: u16) {
        device.write(&mut [], channel, value);
    }

    #[test]
    fn color_format_is_snapshotted_and_applied_with_the_base() {
        let mut device = DisplayDevice::default();
        write(&mut device, DISPLAY_COLOR_FORMAT, DISPLAY_LINEAR_RGB565);
        write(&mut device, DISPLAY_FRAMEBUFFER_LOW, 0x8000);
        write(&mut device, DISPLAY_FRAMEBUFFER_HIGH, 0x0021);
        write(&mut device, DISPLAY_CONTROL, DISPLAY_NEXT_SWAP);
        write(&mut device, DISPLAY_COLOR_FORMAT, DISPLAY_RGB565);
        assert!(!device.linear_rgb565());
        device.advance_frame();
        assert!(device.linear_rgb565());
        assert_eq!(device.active_base(), 0x0021_8000);
        assert_eq!(
            device.read(&mut [], DISPLAY_COLOR_FORMAT),
            DISPLAY_LINEAR_RGB565
        );
    }

    #[test]
    fn address_requires_an_explicit_swap_command() {
        let mut device = DisplayDevice::default();
        write(&mut device, DISPLAY_FRAMEBUFFER_LOW, 0x7800);
        assert_eq!(device.status(), DISPLAY_STATUS_PARTIAL);
        device.advance_frame();
        assert_eq!(device.active_base(), FRAMEBUFFER_A_BASE_WORD);
        write(&mut device, DISPLAY_FRAMEBUFFER_HIGH, 0x0021);
        assert_eq!(device.status(), 0);
        device.advance_frame();
        assert_eq!(device.active_base(), FRAMEBUFFER_A_BASE_WORD);
        write(&mut device, DISPLAY_CONTROL, DISPLAY_NEXT_SWAP);
        assert_eq!(device.status(), DISPLAY_STATUS_PENDING);
        device.advance_frame();
        assert_eq!(device.active_base(), 0x0021_7800);
        assert_eq!(device.frame_index(), 3);
    }

    #[test]
    fn repeated_writes_and_submissions_use_the_last_complete_address() {
        let mut device = DisplayDevice::default();
        write(&mut device, DISPLAY_FRAMEBUFFER_LOW, 0x0100);
        write(&mut device, DISPLAY_FRAMEBUFFER_LOW, 0x7800);
        write(&mut device, DISPLAY_FRAMEBUFFER_HIGH, 0x0020);
        write(&mut device, DISPLAY_FRAMEBUFFER_HIGH, 0x0021);
        write(&mut device, DISPLAY_CONTROL, DISPLAY_NEXT_SWAP);

        // Staging another address cannot mutate the already submitted one.
        write(&mut device, DISPLAY_FRAMEBUFFER_LOW, 0x0100);
        device.advance_frame();
        assert_eq!(device.active_base(), 0x0021_7800);

        // Completing and submitting it replaces any pending address normally.
        write(&mut device, DISPLAY_FRAMEBUFFER_HIGH, 0x0020);
        write(&mut device, DISPLAY_CONTROL, DISPLAY_NEXT_SWAP);
        write(&mut device, DISPLAY_FRAMEBUFFER_LOW, 0x7800);
        write(&mut device, DISPLAY_FRAMEBUFFER_HIGH, 0x0021);
        write(&mut device, DISPLAY_CONTROL, DISPLAY_NEXT_SWAP);
        device.advance_frame();
        assert_eq!(device.active_base(), 0x0021_7800);
    }

    #[test]
    fn frame_index_wraps_and_invalid_addresses_do_not_apply() {
        let mut device = DisplayDevice::default();
        device.frame_index.set(u16::MAX);
        write(&mut device, DISPLAY_FRAMEBUFFER_LOW, 0x0101);
        write(&mut device, DISPLAY_FRAMEBUFFER_HIGH, 0x0020);
        write(&mut device, DISPLAY_CONTROL, DISPLAY_NEXT_SWAP);
        assert_eq!(device.status(), DISPLAY_STATUS_INVALID_ADDRESS);
        device.advance_frame();
        assert_eq!(device.frame_index(), 0);
        assert_eq!(device.active_base(), FRAMEBUFFER_A_BASE_WORD);
    }
}
