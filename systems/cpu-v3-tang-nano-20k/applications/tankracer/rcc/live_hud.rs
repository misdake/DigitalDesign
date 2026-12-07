//! Race overlay sampled from the same completed update as the chase view.
use crate::dsl_rt::*;
use crate::{finish_driver, integer};
mod boot_resources;
mod gpu_api;
mod gpu_board;
mod live_fx;
use boot_resources::*;
use gpu_api::*;
use gpu_board::board_ui_memory;

const START_X: u16 = 22;
const START_Y: u16 = 4;
const START_WIDTH: u16 = 6;
const START_HEIGHT: u16 = 2;
const BANNER_X: u16 = 19;
const BANNER_WIDTH: u16 = 12;
const RESULT_X: u16 = 20;
const RESULT_Y: u16 = START_Y + START_HEIGHT;
const FINISH_SIGNAL: u16 = 5;

pub struct Hud {
    grid: UiGrid,
    last: Buf<u16, 12>,
    item: u16,
    signal: u16,
}

fn tile_pair(grid: &mut UiGrid, x: u16, first: u16) {
    tile_pair_at(grid, x, 0, first);
}

fn tile_pair_at(grid: &mut UiGrid, x: u16, y: u16, first: u16) {
    grid.write_glyph(x, y, first as u8);
    grid.write_glyph(x + 1, y, (first + 1) as u8);
}

fn clock_bezel(grid: &mut UiGrid, x: u16, y: u16) {
    tile_pair_at(grid, x, y, HUD_HEADING + 4);
    grid.write_glyph(x + 4, y, (HUD_HEADING + 8) as u8);
    grid.write_glyph(x + 7, y, (HUD_HEADING + 9) as u8);
    grid.write_glyph(x + 9, y, (HUD_HEADING + 6) as u8);
}

fn ordinal(rank: u16) -> u16 {
    let suffix = if rank >= 1 && rank <= 3 { rank - 1 } else { 3 };
    HUD_HEADING + 10 + suffix * 2
}

fn clock_digits(elapsed: fix32) -> Buf<u16, 5> {
    let minute = integer::div(elapsed, fix32::from_words(60000, 0));
    let within = (elapsed - fmul_lo32(minute, fix32::from_words(60000, 0))).lo_bits();
    let seconds = within / 1000;
    Buf::new([
        (minute.lo_bits() / 10) % 10, minute.lo_bits() % 10, seconds / 10,
        seconds % 10, (within % 1000) / 100,
    ])
}

fn write_banner(grid: &mut UiGrid, x: u16, width: u16, first: u16) {
    let mut row = 0u16;
    while row < START_HEIGHT {
        let mut col = 0u16;
        while col < width {
            grid.write_glyph(x + col, START_Y + row, (first + row * width + col) as u8);
            col += 1;
        }
        row += 1;
    }
}

impl Hud {
    pub fn new(second: bool) -> Self {
        let atlas = UiAtlas::from_desc(RACE_FONT);
        let mut grid = UiGrid::from_memory(board_ui_memory(second), &atlas);
        grid.clear();
        tile_pair(&mut grid, 1, HUD_HEADING);       // lap flag
        grid.write_glyph(4, 0, (HUD_HEADING + 7) as u8); // lap separator
        grid.write_glyph(5, 0, (HUD_DIGITS + 3) as u8);
        grid.write_glyph(6, 0, (HUD_HEADING + 6) as u8);
        tile_pair(&mut grid, 33, HUD_HEADING + 2);  // position trophy
        clock_bezel(&mut grid, 39, 0);
        let mut tile = 0u16;
        while tile < 8 {
            grid.write_glyph(41 + tile, 14, (HUD_INSTRUMENT + tile) as u8);
            tile += 1;
        }
        Self { grid, last: Buf::new([65535; 12]), item: 65535, signal: 65535 }
    }

    pub fn reset(&mut self) {
        self.last = Buf::new([65535; 12]);
        self.item = 65535;
        self.signal = 65535;
    }

    fn digit(&mut self, slot: u16, x: u16, y: u16, value: u16) {
        if self.last[slot] != value {
            self.last[slot] = value;
            self.grid.write_glyph(x, y, (HUD_DIGITS + value) as u8);
        }
    }

    fn finish(&mut self, commands: &mut CommandBuffer, rank: u16, elapsed: fix32) {
        if self.signal != FINISH_SIGNAL {
            self.signal = FINISH_SIGNAL;
            write_banner(&mut self.grid, BANNER_X, BANNER_WIDTH, HUD_FINISH);
            let clock = clock_digits(elapsed);
            tile_pair_at(&mut self.grid, RESULT_X, RESULT_Y, HUD_HEADING + 2);
            self.grid.write_glyph(RESULT_X + 2, RESULT_Y, (HUD_DIGITS + rank) as u8);
            tile_pair_at(&mut self.grid, RESULT_X + 3, RESULT_Y, ordinal(rank));
            let y = RESULT_Y + 1;
            clock_bezel(&mut self.grid, RESULT_X, y);
            self.grid.write_glyph(RESULT_X + 2, y, (HUD_DIGITS + clock[0u16]) as u8);
            self.grid.write_glyph(RESULT_X + 3, y, (HUD_DIGITS + clock[1u16]) as u8);
            self.grid.write_glyph(RESULT_X + 5, y, (HUD_DIGITS + clock[2u16]) as u8);
            self.grid.write_glyph(RESULT_X + 6, y, (HUD_DIGITS + clock[3u16]) as u8);
            self.grid.write_glyph(RESULT_X + 8, y, (HUD_DIGITS + clock[4u16]) as u8);
        }
        let mut pass = commands.continue_list_pass();
        pass.draw_ui(self.grid.ptr(), CellRect::new(BANNER_X, START_Y, BANNER_WIDTH, START_HEIGHT + 2));
    }

    pub fn pause(&mut self, pass: &mut Pass) {
        write_banner(&mut self.grid, BANNER_X, BANNER_WIDTH, HUD_PAUSE);
        self.signal = 65535;
        pass.draw_ui(self.grid.ptr(), CellRect::new(BANNER_X, START_Y, BANNER_WIDTH, START_HEIGHT));
    }

    pub fn record(&mut self, commands: &mut CommandBuffer, scene: &live_fx::Frame) {
        let player = &scene.player[0u16];
        if scene.hud_mode == 2 {
            self.finish(commands, player.finish_rank, player.finish_time);
            return;
        }
        let state = &scene.state[0u16];
        let owner = state.slots[0u16];
        let offset = owner * 30;
        let laps = fix32::load_words(player.fields, offset + 6);
        let lap = if laps < fix32::zero() { 1 } else if laps.lo_bits() >= 2 { 3 } else { laps.lo_bits() + 1 };
        let rank = finish_driver::primary_rank(state, player, owner);
        self.digit(0, 3, 0, lap);
        if self.last[1u16] != rank {
            self.last[1u16] = rank;
            self.grid.write_glyph(35, 0, (HUD_DIGITS + rank) as u8);
            tile_pair(&mut self.grid, 36, ordinal(rank));
        }
        let clock = clock_digits(fix32::load_words(player.fields, offset + 22));
        self.digit(3, 41, 0, clock[0u16]);
        self.digit(4, 42, 0, clock[1u16]);
        self.digit(5, 44, 0, clock[2u16]);
        self.digit(6, 45, 0, clock[3u16]);
        self.digit(7, 47, 0, clock[4u16]);
        let speed = fix32::load_words(state.cars[owner].drive, 4).abs();
        let scaled = integer::sar(fmul_lo32(integer::sar(speed, 6), fix32::from_words(1000, 0)), 10);
        let speed_digits = integer::div(fmul_lo32(scaled, fix32::from_words(9, 0)), fix32::from_words(640, 0)).lo_bits();
        let mph = if speed_digits > 999 { 999 } else { speed_digits };
        self.digit(8, 43, 14, if mph >= 100 { mph / 100 } else { 10 });
        self.digit(9, 44, 14, if mph >= 10 { mph / 10 % 10 } else { 10 });
        self.digit(10, 45, 14, mph % 10);
        let weapon = player.inventory[owner * 4];
        let special_weapon = weapon >= 1 && weapon <= 10;
        if special_weapon && self.item != weapon {
            self.item = weapon;
            // The original HUD uses P-CONC for both 5 and 6, and P-SHELL for 9.
            let icon = if weapon <= 5 { weapon } else if weapon <= 8 { weapon - 1 }
                else if weapon == 10 { 8 } else { 0 };
            let first = HUD_ICONS + icon * 6;
            let mut row = 0u16;
            while row < 2 {
                let mut col = 0u16;
                while col < 3 {
                    self.grid.write_glyph(1 + col, 13 + row, (first + row * 3 + col) as u8);
                    col += 1;
                }
                row += 1;
            }
        }
        let mut signal = player.clock[4u16];
        if signal == 4 && player.clock[2u16] == 0 { signal = 0; }
        let show_start = signal >= 1 && signal <= 4;
        if self.signal != signal {
            self.signal = signal;
            if show_start {
                let first = HUD_START + (signal - 1) * START_WIDTH * START_HEIGHT;
                write_banner(&mut self.grid, START_X, START_WIDTH, first);
            }
        }
        // Optional frame-timing readout (D-pad Up): the last present interval
        // in VBlanks on the first line, the running missed-frame count on the
        // second. Both are off by default and toggle together.
        let mut pass = commands.continue_list_pass();
        if crate::vblank_stats::enabled() {
            let count = crate::vblank_stats::last();
            let shown = if count > 99 { 99 } else { count };
            self.grid.write_glyph(22, 2, (HUD_DIGITS + shown / 10) as u8);
            self.grid.write_glyph(23, 2, (HUD_DIGITS + shown % 10) as u8);
            let missed = crate::vblank_stats::missed();
            self.grid.write_glyph(22, 3, (HUD_DIGITS + missed / 100) as u8);
            self.grid.write_glyph(23, 3, (HUD_DIGITS + missed / 10 % 10) as u8);
            self.grid.write_glyph(24, 3, (HUD_DIGITS + missed % 10) as u8);
            pass.draw_ui(self.grid.ptr(), CellRect::new(22, 2, 2, 1));
            pass.draw_ui(self.grid.ptr(), CellRect::new(22, 3, 3, 1));
        } else {
            // 255 hides a cell, so turning the readout off leaves no black tile.
            let mut row = 0u16;
            while row < 2 {
                let mut col = 0u16;
                while col < 3 {
                    self.grid.write_glyph(22 + col, 2 + row, 255);
                    col += 1;
                }
                row += 1;
            }
        }
        pass.draw_ui(self.grid.ptr(), CellRect::new(1, 0, 48, 1));
        if special_weapon {
            pass.draw_ui(self.grid.ptr(), CellRect::new(1, 13, 3, 2));
        }
        pass.draw_ui(self.grid.ptr(), CellRect::new(41, 14, 8, 1));
        if show_start {
            pass.draw_ui(self.grid.ptr(), CellRect::new(START_X, START_Y, START_WIDTH, START_HEIGHT));
        }
    }
}
