//! Game frame pacing over the Display swap and retirement protocol.
mod device_abi;
mod gpu_api;
use device_abi::*;
use gpu_api::{ColorBufferPtr, Display};

pub struct FramePresent {
    display: Display,
    last_flip: u16,
    deadline: u16,
    planned: bool,
}

impl FramePresent {
    pub fn open() -> Self {
        let display = Display::open();
        let last_flip = display.frame_index();
        Self {
            display,
            last_flip,
            deadline: 0,
            planned: false,
        }
    }

    /// The frame start named the Display frame edge this frame may present on.
    pub fn plan(&mut self, deadline: u16) {
        self.deadline = deadline;
        self.planned = true;
    }

    // Queue one edge before the desired refresh. A late frame waits for
    // the next edge and the next tick samples a fresh display index.
    fn wait_target(&self) {
        if self.planned {
            // A passed or wrapped edge leaves the unsigned distance below half
            // the 16-bit range and waits no time.
            while dev_recv(DISPLAY_DEVICE, DISPLAY_FRAME_INDEX) - self.deadline >= 32768 {}
        }
    }

    pub fn present(&mut self, color: ColorBufferPtr) {
        self.wait_target();
        if self.display.frame_index() == self.last_flip {
            self.display.wait_vblank_after(self.last_flip);
        }
        self.display.set_next_swap(color);
        self.display.wait_vblank();
        let now = self.display.frame_index();
        crate::vblank_stats::record(now - self.last_flip, crate::race_timing::VBLANKS);
        self.last_flip = now;
        // One byte per completed present. At 30 FPS successive display indices
        // normally differ by two modulo 256. Never wait for a busy transmitter.
        if dev_recv(SYSTEM_CONTROL_DEVICE, SYSCTL_UART_STATUS) & 1 == 0 {
            dev_send(SYSTEM_CONTROL_DEVICE, SYSCTL_UART_TX_DATA, now & 255);
        }
    }
}
