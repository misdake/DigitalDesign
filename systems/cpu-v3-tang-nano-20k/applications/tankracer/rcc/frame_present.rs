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

    pub fn can_queue(&self) -> bool {
        self.display.frame_index() != self.last_flip
    }

    /// Hold every swap stage until the Display reaches the planned edge. Both
    /// the queued and the pending path stage pixels, so both must respect it.
    fn wait_target(&self) {
        if self.planned {
            // A passed or wrapped edge leaves the unsigned distance below half
            // the 16-bit range and waits no time.
            while dev_recv(DISPLAY_DEVICE, DISPLAY_FRAME_INDEX) - self.deadline >= 32768 {}
        }
    }

    pub fn queue(&mut self, color: ColorBufferPtr) -> u16 {
        self.wait_target();
        // The recording tail can outlast the swap and another frame edge.
        self.display.queue_swap_vblank(color)
    }

    pub fn finish(&mut self, target: u16) {
        self.display.wait_vblank();
        // Publish the interval after recording the tail so both HUD rows
        // still refer to the same completed interval during early queuing.
        crate::vblank_stats::record(target - self.last_flip, crate::race_timing::VBLANKS);
        self.last_flip = target;
    }

    pub fn present(&mut self, color: ColorBufferPtr) {
        self.wait_target();
        if !self.can_queue() {
            self.display.wait_vblank_after(self.last_flip);
        }
        self.display.set_next_swap(color);
        self.display.wait_vblank();
        let now = self.display.frame_index();
        crate::vblank_stats::record(now - self.last_flip, crate::race_timing::VBLANKS);
        self.last_flip = now;
    }
}
