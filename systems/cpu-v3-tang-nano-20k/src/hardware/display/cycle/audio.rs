//! Display-owned PCM reader and the pixel-domain HDMI data island.
//! The mixer evaluates a whole dot product instead of six serial bit planes.
//! Its inputs, packet issue times, fetches and ownership edges follow RTL.
use super::{FillInput, FillOutput, PixelPipeOutput, RamWord, TimingOutput, Tmds};
use crate::{
    display_device::PcmPages, DISPLAY_DEVICE, DISPLAY_PCM_CONTROL, DISPLAY_PCM_GAIN,
    DISPLAY_PCM_PAGE,
};

#[derive(Default, Debug, Clone, Copy)]
pub(super) struct AudioDma {
    pages: PcmPages,
    // The last beat advances the page queue before this block is played.
    // Keep its format and starting window stable until the pixel side releases it.
    packed: [bool; 2],
    window: [u16; 2],
    pub voice: u8,
    pub frozen: Option<bool>,
    pub burst: bool,
    loaded: bool,
    command: u16,
    push: bool,
    released: [bool; 2],
    ack: [bool; 2],
    missed: [bool; 2],
}

impl AudioDma {
    pub fn refill(self) -> bool {
        self.pages.enabled && self.released[1] == self.loaded
    }
    pub fn address(self) -> u32 {
        let page = self.pages.active[self.voice as usize];
        if page & 1024 != 0 {
            let window = self.window[usize::from(self.voice == 3)];
            (u32::from(page & 1016) << 12) | (u32::from(window) << 4)
        } else {
            (u32::from(page) << 12) | (u32::from(self.pages.block) << 4)
        }
    }
    pub fn status(self) -> u16 {
        self.pages.status() | (u16::from(self.missed[1]) << 1) | u16::from(self.push != self.ack[1])
    }
    pub fn sample_feedback(&mut self, pixel: AudioPixel) {
        if pixel.released != self.released[0] {
            self.window = pixel.position.map(|p| (p >> 16) as u16);
        }
        self.released = [pixel.released, self.released[0]];
        self.ack = [pixel.ack, self.ack[0]];
        self.missed = [pixel.missed, self.missed[0]];
    }
    pub fn clock(&mut self, i: &FillInput, o: &FillOutput, final_beat: bool) {
        let pcm = self
            .frozen
            .unwrap_or(self.refill() && i.boot_enable && !i.boot_failed);
        self.frozen = (o.memory_request_valid && !i.memory_request_ready).then_some(pcm);
        let done =
            self.burst && final_beat && i.memory_data_valid && i.memory_last && !i.memory_error;
        let channel = if i.device_write_enable && i.device_index & 7 == DISPLAY_DEVICE {
            i.device_channel & 15
        } else {
            0
        };
        self.pages.rate_capable = cfg!(feature = "packed-loop-audio");
        if done && matches!(self.voice, 0 | 3) {
            self.packed[usize::from(self.voice == 3)] =
                self.pages.active[usize::from(self.voice)] & 1024 != 0;
        }
        self.pages.step(
            done && self.voice == 3,
            (channel == DISPLAY_PCM_PAGE).then_some(i.device_write_data),
        );
        match channel {
            DISPLAY_PCM_GAIN if self.push == self.ack[1] => {
                self.command = i.device_write_data;
                self.push = !self.push;
            }
            DISPLAY_PCM_CONTROL => self.pages.enabled = true,
            _ => {}
        }
        if o.memory_request_valid && i.memory_request_ready {
            self.burst = pcm;
        }
        if done {
            self.burst = false;
            self.voice = (self.voice + 1) & 3;
            if self.voice == 0 {
                self.loaded = !self.loaded;
            }
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub(super) struct AudioPixel {
    loaded: [bool; 2],
    request: [bool; 2],
    released: bool,
    ack: bool,
    missed: bool,
    primed: bool,
    due: bool,
    mixing: bool,
    phase: u16,
    pair: u8,
    group: u8,
    gains: [u16; 4],
    steps: [u16; 2],
    position: [u32; 2],
    window_parity: [u32; 2],
    interpolated: [[i16; 2]; 2],
    sum: i32,
    samples: [i16; 4],
    packet: u64,
}

impl AudioPixel {
    // One sample pair per Audio Sample Packet, after clipping. During an
    // underrun the packet actually carries zero, even if old samples remain.
    pub fn sample(&self, h: u16) -> Option<[i16; 2]> {
        (self.due && matches!(h, 97 | 129))
            .then_some([(self.packet >> 8) as i16, (self.packet >> 32) as i16])
    }

    // The overlapping 16-pair window starts on an eight-point boundary.
    // At most one such boundary can be crossed within sixteen outputs.
    fn offset(&self, index: usize) -> u32 {
        ((self.position[index] >> 13) & 15) ^ self.window_parity[index]
    }

    pub fn address(self, h: u16) -> Option<u16> {
        if h < 144 && self.loaded[1] != self.released {
            match h {
                4 | 44 => Some(400 + (self.offset(0) >> 2) as u16),
                12 | 76 => Some(412 + (self.offset(1) >> 2) as u16),
                _ => Some(400 + (h & 3) * 4 + u16::from(self.pair / 2)),
            }
        } else if (159..191).contains(&h) {
            Some(480 + (h & 31))
        } else {
            None
        }
    }

    pub fn clock(
        &mut self,
        dma: AudioDma,
        timing: TimingOutput,
        video: PixelPipeOutput,
        q: [RamWord; 2],
        tmds: &mut Tmds,
    ) {
        if timing.pixel_reset {
            *self = Self {
                gains: self.gains,
                steps: self.steps,
                ..Self::default()
            };
            return;
        }
        let h = timing.h_count;
        let ready = self.loaded[1] != self.released;
        if self.request[1] != self.ack && h >= 160 {
            if let Some(gain) = self.gains.get_mut(usize::from(dma.command >> 12)) {
                *gain = dma.command & 4095;
            }
            if cfg!(feature = "packed-loop-audio") && matches!(dma.command >> 12, 4 | 5) {
                self.steps[usize::from((dma.command >> 12) - 4)] = dma.command & 4095;
            }
            self.ack = self.request[1];
        }
        self.loaded = [dma.loaded, self.loaded[0]];
        self.request = [dma.push, self.request[0]];
        if h == 0 {
            self.due = self.phase >= 221;
            self.phase = if self.due {
                self.phase - 221
            } else {
                self.phase + 704
            };
            self.mixing = self.due && ready;
            self.missed |= self.primed && self.due && !ready;
            self.primed |= ready;
        }
        // Synchronous endpoint Q is available one pixel edge after prep.
        if self.mixing && matches!(h, 5 | 13 | 45 | 77) {
            let index = usize::from(matches!(h, 13 | 77));
            if dma.packed[index] {
                let offset = self.offset(index);
                let word = q[((offset >> 1) & 1) as usize].value >> (16 * (offset & 1));
                self.interpolated[usize::from(h >= 45)][index] =
                    crate::display_device::interpolate_pair(word as u16, self.position[index])
                        as i16;
                self.position[index] =
                    (self.position[index] + u32::from(self.steps[index])) & ((1 << 27) - 1);
            } else {
                self.position[index] = 0;
            }
        }
        // Q at h=21..24 is the previous cycle's sample for lanes 0..3.
        if self.mixing && (21..=120).contains(&h) && (21..=24).contains(&(h & 31)) {
            let part = usize::from(h / 32);
            let lane = usize::from((h & 31) - 21);
            if lane == 0 {
                self.sum = 0;
            }
            let pair = q[usize::from(self.pair & 1)].value;
            let sample = match lane {
                0 if dma.packed[0] => self.interpolated[part / 2][0],
                3 if dma.packed[1] => self.interpolated[part / 2][1],
                _ => (pair >> (16 * (part / 2))) as i16,
            };
            let gain = (self.gains[lane] >> (6 * (part & 1))) & 63;
            self.sum += i32::from(sample) * i32::from(gain);
            if lane == 3 {
                self.samples[part] = (self.sum >> 6).clamp(-32768, 32767) as i16;
            }
        }
        if h == 96 || h == 128 {
            let second = h == 128;
            let i = 2 * usize::from(second);
            let common = matches!(self.group, 12 | 16);
            let left = if second { self.group == 10 } else { common };
            let right = !second && (common || self.group == 10);
            let samples = if self.mixing { self.samples } else { [0; 4] };
            self.packet = audio_packet(samples[i], samples[i + 1], left, right);
        }
        if (86..=216).contains(&h) {
            self.island(timing, video, q, tmds);
        }
        if h == 150 && self.mixing {
            self.mixing = false;
            self.pair = (self.pair + 1) & 7;
            if self.pair == 0 {
                self.window_parity = self.position.map(|p| (p >> 13) & 8);
                self.released = !self.released;
            }
        }
        if h == 159 && self.due {
            self.group = (self.group + 1) % 96;
        }
    }

    fn island(self, t: TimingOutput, video: PixelPipeOutput, q: [RamWord; 2], tmds: &mut Tmds) {
        let (h, v) = (t.h_count, t.v_count);
        let active = (32..512).contains(&v);
        let symbols = if (86..94).contains(&h) {
            [0x0ab, 0x0ab, tmds.outputs().lanes[2].symbol]
        } else if active && (207..215).contains(&h) {
            [0x354, 0x0ab, tmds.outputs().lanes[2].symbol]
        } else if active && (215..217).contains(&h) {
            [0x2cc, 0x133, 0x2cc]
        } else if (94..194).contains(&h) {
            let guard = !(96..192).contains(&h);
            let p = h & 31;
            let acr = h >= 160 && v & 15 == 2;
            let (head, bits) = if guard {
                (1, 0)
            } else if h < 160 && self.due {
                let header = if self.group == 0 && h < 128 {
                    0xd6100102u32
                } else {
                    0x65000102
                };
                ((header >> p) & 1, (self.packet >> (2 * p)) as u32 & 3)
            } else if h >= 160 && (v <= 1 || acr) {
                let i = v.min(2);
                let template = (q[0].value >> 26) | ((q[1].value >> 26) << 6);
                ((template >> (2 + i)) & 1, (template >> (5 + 2 * i)) & 3)
            } else {
                (0, 0)
            };
            let sync = u32::from(video.hsync) | (u32::from(video.vsync) << 1);
            let blue = (u32::from(h != 96) << 3) | (head << 2) | sync;
            let aux = |bit| {
                if guard {
                    0x133
                } else if bits & bit == 0u32 {
                    0x29c
                } else if acr {
                    0x2c3
                } else {
                    0x263
                }
            };
            [aux(2u32), aux(1u32), TERC4[blue as usize]]
        } else {
            return;
        };
        tmds.blank_symbols(symbols);
    }
}

const TERC4: [u16; 16] = [
    0x29c, 0x263, 0x2e4, 0x2e2, 0x171, 0x11e, 0x18e, 0x13c, 0x2cc, 0x139, 0x19c, 0x2c6, 0x28e,
    0x271, 0x163, 0x2c3,
];

fn audio_packet(left: i16, right: i16, l: bool, r: bool) -> u64 {
    let word = |s: i16| u64::from(s as u16);
    let flags =
        |s: i16, c: bool| u64::from(c) | (((word(s).count_ones() as u64 ^ u64::from(c)) & 1) << 1);
    let data =
        (word(left) << 8) | (word(right) << 32) | (flags(left, l) << 50) | (flags(right, r) << 54);
    super::super::line_buffer::precode::packet(data, 56)
}

#[cfg(test)]
mod tests {
    use super::super::{ControlInput, DisplayControl, Edges};
    use super::*;

    // Drive Device3 and the shared display memory port, then decode the first
    // two stereo sample packets directly from their outgoing TERC4 symbols.
    #[test]
    fn four_pages_mix_to_stereo_and_clip_before_hdmi() {
        let mut display = DisplayControl::default();
        let mut input = ControlInput {
            video_locked: true,
            boot_enable: true,
            memory_request_ready: true,
            device_index: DISPLAY_DEVICE,
            ..Default::default()
        };
        let edges = Edges {
            logic_rise: true,
            pixel_rise: true,
        };
        let mut beats = 0;
        let mut pages = 0;
        let mut captured = Vec::new();
        let mut packets = [0u64; 2];
        for clock in 0..10000 {
            input.reset = clock < 4;
            let command = match clock {
                10..=13 => Some((DISPLAY_PCM_PAGE, ((clock - 10) << 10) | (clock + 6))),
                300 => Some((DISPLAY_PCM_GAIN, 63)),
                320 => Some((DISPLAY_PCM_GAIN, 0x1000 | (63 << 6))),
                340 => Some((DISPLAY_PCM_GAIN, 0x2000 | 63)),
                360 => Some((DISPLAY_PCM_GAIN, 0x3000 | (63 << 6))),
                380 => Some((DISPLAY_PCM_CONTROL, 1)),
                _ => None,
            };
            input.device_write_enable = command.is_some();
            (input.device_channel, input.device_write_data) = command.unwrap_or_default();
            input.memory_data_valid = beats != 0;
            input.memory_last = beats == 1;
            let out = display.outputs(&input);
            let h = out.pixel.h_count;
            if let Some(pair) = display.audio_sample() {
                captured.push(pair);
            }
            display.clock(edges, &input);
            if beats > 0 {
                beats -= 1;
            }
            if out.logic.memory_request_valid {
                assert_eq!(beats, 0);
                beats = 4;
                input.memory_read_data = 0;
                let page = out.logic.memory_address >> 12;
                if (16..20).contains(&page) {
                    let lane = (page - 16) as usize;
                    pages |= 1 << lane;
                    let first = [1000i16, -2000, 500, -100][lane] as u16;
                    let second = [30000i16, -30000, 30000, -30000][lane] as u16;
                    input.memory_read_data =
                        (u64::from(first) | (u64::from(second) << 16)) * 0x100000001;
                }
            }
            if pages == 15 && (96..160).contains(&h) {
                let lanes = display.outputs(&input).tmds.lanes;
                let bit = |s| match s {
                    0x29c => 0u64,
                    0x263 => 1,
                    _ => panic!("unexpected TERC4 {s:x}"),
                };
                packets[usize::from(h >= 128)] |=
                    (bit(lanes[1].symbol) | (bit(lanes[0].symbol) << 1)) << (2 * (h & 31));
                if h == 159 && packets[0] != 0 {
                    let samples = packets.map(|pkt| ((pkt >> 8) as i16, (pkt >> 32) as i16));
                    assert_eq!(samples, [(1476, -2068), (32767, -32768)]);
                    assert!(captured.ends_with(&samples.map(|(l, r)| [l, r])));
                    return;
                }
            }
        }
        panic!("audio packets did not arrive");
    }
    #[cfg(feature = "packed-loop-audio")]
    #[test]
    fn rate_voices_follow_independent_windows_across_refills() {
        let mut display = DisplayControl::default();
        let mut input = ControlInput {
            video_locked: true,
            boot_enable: true,
            memory_request_ready: true,
            device_index: DISPLAY_DEVICE,
            ..Default::default()
        };
        let edges = Edges {
            logic_rise: true,
            pixel_rise: true,
        };
        let mut beats = 0;
        let mut address = 0;
        let mut n = 0;
        let mut ready = false;
        // Each eight-point window overlaps its successor by eight points.
        let point = |i: u32| ((i * 23 + 19) as u8) as i8;
        for clock in 0..100_000 {
            input.reset = clock < 4;
            let command = match clock {
                10 => Some((DISPLAY_PCM_PAGE, 0x1010)),
                13 => Some((DISPLAY_PCM_PAGE, 0x1c18)),
                300 => Some((DISPLAY_PCM_GAIN, 32)),
                320 => Some((DISPLAY_PCM_GAIN, 0x3000 | (32 << 6))),
                340 => Some((DISPLAY_PCM_GAIN, 0x4000 | 4095)),
                360 => Some((DISPLAY_PCM_GAIN, 0x5000 | 2731)),
                380 => Some((DISPLAY_PCM_CONTROL, 1)),
                _ => None,
            };
            input.device_write_enable = command.is_some();
            (input.device_channel, input.device_write_data) = command.unwrap_or_default();
            input.memory_data_valid = beats != 0;
            input.memory_last = beats == 1;
            input.memory_read_data = 0;
            if beats != 0 && (16..32).contains(&(address >> 12)) {
                for i in 0..4 {
                    let p = ((address & 32767) >> 4) * 8 + (address & 15) + i;
                    let word = u16::from_le_bytes([point(p) as u8, point(p + 1) as u8]);
                    input.memory_read_data |= u64::from(word) << (16 * i);
                }
            }
            let out = display.outputs(&input);
            if let Some(sample) = display.audio_sample() {
                ready |= sample != [0, 0];
                if ready {
                    let expected = [4095, 2731].map(|step| {
                        let phase = n * step;
                        let p = phase >> 13;
                        let a = i32::from(point(p));
                        let b = i32::from(point(p + 1));
                        (128 * a + (b - a) * ((phase >> 6) & 127) as i32) as i16
                    });
                    assert_eq!(sample, expected, "sample {n}");
                    n += 1;
                    if n == 64 {
                        return;
                    }
                }
            }
            display.clock(edges, &input);
            if beats > 0 {
                beats -= 1;
                address += 4;
            }
            if out.logic.memory_request_valid {
                assert_eq!(beats, 0);
                beats = 4;
                address = out.logic.memory_address;
            }
        }
        panic!("rate samples did not arrive");
    }
}
