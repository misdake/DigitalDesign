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

pub struct Hud {
    grid: UiGrid,
    last: Buf<u16, 12>,
    item: u16,
    signal: u16,
}

fn tile_pair(grid: &mut UiGrid, x: u16, first: u16) {
    grid.write_glyph(x, 0, first as u8);
    grid.write_glyph(x + 1, 0, (first + 1) as u8);
}

impl Hud {
    pub fn new() -> Self {
        let atlas = UiAtlas::from_desc(RACE_FONT);
        let mut grid = UiGrid::from_memory(board_ui_memory(false), &atlas);
        grid.clear();
        tile_pair(&mut grid, 1, HUD_HEADING);       // lap flag
        grid.write_glyph(4, 0, (HUD_HEADING + 7) as u8); // lap separator
        grid.write_glyph(5, 0, (HUD_DIGITS + 3) as u8);
        grid.write_glyph(6, 0, (HUD_HEADING + 6) as u8);
        tile_pair(&mut grid, 33, HUD_HEADING + 2);  // position trophy
        tile_pair(&mut grid, 39, HUD_HEADING + 4);  // race clock
        grid.write_glyph(43, 0, (HUD_HEADING + 8) as u8);
        grid.write_glyph(46, 0, (HUD_HEADING + 9) as u8);
        grid.write_glyph(48, 0, (HUD_HEADING + 6) as u8);
        let mut tile = 0u16;
        while tile < 8 {
            grid.write_glyph(41 + tile, 14, (HUD_INSTRUMENT + tile) as u8);
            tile += 1;
        }
        Self { grid, last: Buf::new([65535; 12]), item: 65535, signal: 65535 }
    }

    fn digit(&mut self, slot: u16, x: u16, y: u16, value: u16) {
        if self.last[slot] != value {
            self.last[slot] = value;
            self.grid.write_glyph(x, y, (HUD_DIGITS + value) as u8);
        }
    }

    pub fn record(&mut self, commands: &mut CommandBuffer, scene: &live_fx::Frame) {
        let state = &scene.state[0u16];
        let player = &scene.player[0u16];
        let owner = state.slots[0u16];
        let offset = owner * 30;
        let laps = fix32::load_words(player.fields, offset + 6);
        let lap = if laps < fix32::zero() { 1 } else if laps.lo_bits() >= 2 { 3 } else { laps.lo_bits() + 1 };
        let rank = finish_driver::primary_rank(state, player, owner);
        self.digit(0, 3, 0, lap);
        if self.last[1u16] != rank {
            self.last[1u16] = rank;
            self.grid.write_glyph(35, 0, (HUD_DIGITS + rank) as u8);
            let suffix = if rank >= 1 && rank <= 3 { rank - 1 } else { 3 };
            tile_pair(&mut self.grid, 36, HUD_HEADING + 10 + suffix * 2);
        }
        let mut elapsed = fix32::load_words(player.fields, offset + 22);
        if laps.lo_bits() == 3 { elapsed = fix32::load_words(player.fields, offset + 12); }
        let minute = integer::div(elapsed, fix32::from_words(60000, 0));
        let within = (elapsed - fmul_lo32(minute, fix32::from_words(60000, 0))).lo_bits();
        let seconds = within / 1000;
        let tenths = (within % 1000) / 100;
        self.digit(3, 41, 0, (minute.lo_bits() / 10) % 10);
        self.digit(4, 42, 0, minute.lo_bits() % 10);
        self.digit(5, 44, 0, seconds / 10);
        self.digit(6, 45, 0, seconds % 10);
        self.digit(7, 47, 0, tenths);
        let speed = fix32::load_words(state.cars[owner].drive, 4).abs();
        let scaled = integer::sar(fmul_lo32(integer::sar(speed, 6), fix32::from_words(1000, 0)), 10);
        let speed_digits = integer::div(fmul_lo32(scaled, fix32::from_words(9, 0)), fix32::from_words(640, 0)).lo_bits();
        let mph = if speed_digits > 999 { 999 } else { speed_digits };
        self.digit(8, 43, 14, if mph >= 100 { mph / 100 } else { 10 });
        self.digit(9, 44, 14, if mph >= 10 { mph / 10 % 10 } else { 10 });
        self.digit(10, 45, 14, mph % 10);
        let weapon = player.inventory[owner * 4];
        if self.item != weapon {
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
        if laps == fix32::from_words(3, 0) { signal = 5; }
        if self.signal != signal {
            self.signal = signal;
            if signal == 5 { self.grid.write_text(21, 6, b"FINISH"); }
            else if signal == 4 { self.grid.write_text(21, 6, b"  GO  "); }
            else if signal >= 1 && signal <= 3 {
                self.grid.write_text(21, 6, b"      ");
                self.grid.write_glyph(23, 6, (HUD_DIGITS + 4 - signal) as u8);
            } else { self.grid.write_text(21, 6, b"      "); }
        }
        let mut pass = commands.continue_list_pass();
        pass.draw_ui(self.grid.ptr(), CellRect::new(1, 0, 48, 1));
        pass.draw_ui(self.grid.ptr(), CellRect::new(1, 13, 3, 2));
        pass.draw_ui(self.grid.ptr(), CellRect::new(41, 14, 8, 1));
        if signal != 0 { pass.draw_ui(self.grid.ptr(), CellRect::new(21, 6, 6, 1)); }
    }
}
