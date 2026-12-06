//! Game frame pacing over the Display swap and retirement protocol.
mod gpu_api;
use gpu_api::{ColorBufferPtr, Display};

pub struct FramePresent {
    display: Display,
    last_flip: u16,
}

impl FramePresent {
    pub fn open() -> Self {
        let display = Display::open();
        let last_flip = display.frame_index();
        Self { display, last_flip }
    }

    pub fn can_queue(&self) -> bool {
        self.display.frame_index() != self.last_flip
    }

    pub fn queue(&mut self, color: ColorBufferPtr) {
        // The recording tail can outlast the swap and another frame edge.
        self.last_flip = self.display.queue_swap_vblank(color);
    }

    pub fn finish(&mut self) {
        self.display.wait_vblank();
    }

    pub fn present(&mut self, color: ColorBufferPtr) {
        if !self.can_queue() {
            self.display.wait_vblank_after(self.last_flip);
        }
        self.display.set_next_swap(color);
        self.display.wait_vblank();
        self.last_flip = self.display.frame_index();
    }
}
