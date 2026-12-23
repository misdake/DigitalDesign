//! Display control and pixel cone: Fill + Timing + one line RAM/read calendar.
//! Registered pixels feed three digital TMDS lanes from the same old snapshot.

use super::{
    Edges, Fill, FillInput, FillOutput, LineBuffer, LineBufferInput, PixelPipe, PixelPipeOutput,
    PixelRead, PixelReadInput, PixelReadOutput, RamWord, Timing, TimingInput, TimingOutput, Tmds,
    TmdsInput, TmdsOutput,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct ControlInput {
    pub reset: bool,
    pub video_locked: bool,
    pub boot_enable: bool,
    pub boot_failed: bool,
    pub memory_request_ready: bool,
    pub memory_data_valid: bool,
    pub memory_read_data: u64,
    pub memory_last: bool,
    pub memory_error: bool,
    pub device_index: u8,
    pub device_channel: u8,
    pub device_read_enable: bool,
    pub device_write_enable: bool,
    pub device_write_data: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlOutput {
    pub logic: FillOutput,
    pub pixel: TimingOutput,
    pub video: PixelPipeOutput,
    pub tmds: TmdsOutput,
}
#[derive(Clone, Debug, Default)]
pub struct DisplayControl {
    fill: Fill,
    pcm: super::audio::AudioPixel,
    timing: Timing,
    ram: LineBuffer,
    read: PixelRead,
    pipe: PixelPipe,
    tmds: Tmds,
}
impl DisplayControl {
    fn fill_input(&self, input: &ControlInput) -> FillInput {
        let pixel = self.timing.outputs();
        FillInput {
            reset: input.reset,
            boot_enable: input.boot_enable,
            boot_failed: input.boot_failed,
            memory_request_ready: input.memory_request_ready,
            memory_data_valid: input.memory_data_valid,
            memory_read_data: input.memory_read_data,
            memory_last: input.memory_last,
            memory_error: input.memory_error,
            device_index: input.device_index,
            device_channel: input.device_channel,
            device_read_enable: input.device_read_enable,
            device_write_enable: input.device_write_enable,
            device_write_data: input.device_write_data,
            released: pixel.released,
            frame_toggle: pixel.frame_toggle,
            pixel_underflow: pixel.underflow,
            pixel_started: pixel.started,
        }
    }
    pub fn outputs(&self, input: &ControlInput) -> ControlOutput {
        ControlOutput {
            logic: self.fill.outputs(&self.fill_input(input)),
            pixel: self.timing.outputs(),
            video: self.pipe.outputs(),
            tmds: self.tmds.outputs(),
        }
    }
    pub fn line_word(&self, bank: usize, address: u16) -> RamWord {
        self.ram.peek(bank, address)
    }
    /// Sample on pixel rises only, before advancing this component.
    pub(crate) fn audio_sample(&self) -> Option<[i16; 2]> {
        let timing = self.timing.outputs();
        if timing.pixel_reset {
            None
        } else {
            self.pcm.sample(timing.h_count)
        }
    }

    /// Passive current read ports. These never advance the RAM or pixel calendar.
    pub fn read_ports(&self) -> PixelReadOutput {
        let timing = self.timing.outputs();
        let mut ports = self
            .read
            .outputs(&PixelReadInput::from(timing), self.ram.outputs());
        if ports.phase == 0 {
            if let Some(address) = self.pcm.address(timing.h_count) {
                ports.read_address = [address; 2];
                ports.read_address_known = [true; 2];
                ports.read_address_tainted = [false; 2];
            }
        }
        ports
    }
    pub fn line_read_q(&self) -> [RamWord; 2] {
        self.ram.outputs()
    }
    /// A pure old-state view of the actual failure input to the pixel domain.
    pub fn memory_error_sticky(&self) -> bool {
        self.fill.memory_error_sticky()
    }
    /// No clock calendar, MC or backing is owned here. At coincident rises,
    /// pre-sample both domains before committing either state.
    pub fn clock(&mut self, edges: Edges, input: &ControlInput) {
        let fill_input = self.fill_input(input);
        let old = self.fill.outputs(&fill_input);
        let old_pixel = self.timing.outputs();
        let old_q = self.ram.outputs();
        let old_video = self.pipe.outputs();
        let read_input = PixelReadInput::from(old_pixel);
        let read_ports = self.read_ports();
        let dma = self.fill.pcm;
        let pixel = self.pcm;
        let timing_input = TimingInput {
            reset: input.reset,
            video_locked: input.video_locked,
            boot_enable: input.boot_enable,
            boot_failed: input.boot_failed,
            memory_error: self.fill.memory_error_sticky(),
            published: old.published,
            group_valid: old.group_valid,
            group_linear: old.group_linear,
        };
        if edges.logic_rise {
            self.fill.clock(&fill_input);
            if !input.reset {
                self.fill.pcm.sample_feedback(pixel);
            }
        }
        if edges.pixel_rise {
            self.tmds
                .clock(&TmdsInput::from_video(old_pixel.pixel_reset, old_video));
            self.pcm
                .clock(dma, old_pixel, old_video, old_q, &mut self.tmds);
            self.pipe.clock(&old_pixel, read_ports.selected);
            self.read.clock(&read_input, old_q);
            self.timing.clock(&timing_input);
        }
        // Both read and write ports commit from the same pre-edge snapshot.
        self.ram.clock(
            edges,
            &LineBufferInput {
                write_enable: old.line_write,
                write_address: old.line_write_address,
                write_data: old.line_write_data,
                read_address_a: read_ports.read_address[0],
                read_address_b: read_ports.read_address[1],
                read_address_known: read_ports.read_address_known,
                read_address_tainted: read_ports.read_address_tainted,
            },
        );
    }
}
