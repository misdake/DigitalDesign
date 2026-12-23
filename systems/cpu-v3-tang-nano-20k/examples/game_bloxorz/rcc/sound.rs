//! The music never restarts on a level change. Voice 1 plays one contiguous
//! effect at a time; a new impact can replace a tail but never blocks input.
use crate::dsl_rt::*;
mod bloxorz_core;
use bloxorz_core::{RuleStatus, TileKind};
mod boot_resources;
use boot_resources::*;
mod pcm;
use pcm::{pcm_start, pcm_stream, Score};
mod session;
use session::{AnimationPhase, BloxorzSession, RollOutcome, CONTACT_MS};

pub struct Sound {
    music: Score,
    next: u16,
    end: u16,
}

impl Sound {
    pub fn start() -> Self {
        Self {
            music: pcm_start(MUSIC_PAGE, SILENT_PAGE),
            next: 0,
            end: 0,
        }
    }

    fn play(&mut self, page: u16, pages: u16) {
        self.next = page;
        self.end = page + pages;
    }

    fn pump(&mut self) {
        pcm_stream(
            &mut self.music,
            MUSIC_PAGE,
            MUSIC_PAGES,
            MUSIC_PAGE,
            MUSIC_PAGES,
        );
        // Bit 3 is voice 1's pending slot. An empty slot repeats its current
        // page, so always queue silence immediately after the last page.
        if self.next != 0 && dev_recv(3, 7) & 8 == 0 {
            if self.next == self.end {
                dev_send(3, 6, (1 << 10) | SILENT_PAGE);
                self.next = 0;
            } else {
                dev_send(3, 6, (1 << 10) | self.next);
                self.next += 1;
            }
        }
    }

    pub fn update(&mut self, game: &BloxorzSession, before: AnimationPhase, age: u16) {
        let after = game.animation.phase;
        if !game.fading() {
            if before != after {
                if after == AnimationPhase::EntryRise {
                    self.play(CUE_ENTRY, CUE_ENTRY_PAGES);
                } else if after == AnimationPhase::GoalOpen {
                    self.play(CUE_CLEAR, CUE_CLEAR_PAGES);
                } else if after == AnimationPhase::SplitPop {
                    self.play(CUE_SPLIT, CUE_SPLIT_PAGES);
                } else if after == AnimationPhase::Fall {
                    self.play(CUE_FALL, CUE_FALL_PAGES);
                }
            }
            // Queue at the visible switch edge, 66 ms before rest. A page
            // boundary can take 85 ms. The tick is capped at 50 ms, so a
            // continuous roll crosses this edge once before the next move.
            if before == AnimationPhase::Roll
                && after == AnimationPhase::Roll
                && age < CONTACT_MS
                && game.motion.elapsed >= CONTACT_MS
            {
                if game.motion.roll_outcome == RollOutcome::Crack {
                    self.play(CUE_UPRIGHT, CUE_UPRIGHT_PAGES);
                } else if game.rules.status == RuleStatus::Ongoing as u16
                    && game.motion.roll_outcome == RollOutcome::Normal
                {
                    if pressed_plate(game) {
                        self.play(CUE_SWITCH, CUE_SWITCH_PAGES);
                    } else if game.rules.orientation == 0 && game.rules.split == 0 {
                        self.play(CUE_UPRIGHT, CUE_UPRIGHT_PAGES);
                    } else {
                        self.play(CUE_FLAT, CUE_FLAT_PAGES);
                    }
                }
            }
        }
        self.pump();
    }
}

// Test the arriving footprint, not just the bridge mask. A latched plate
// can be pressed again without changing any bridge.
fn pressed_plate(game: &BloxorzSession) -> bool {
    let rules = &game.rules;
    let width = game.level.width;
    if rules.split != 0 && rules.active_cube != 0 {
        return game.level_field(rules.other_z * width + rules.other_x, 0)
            == TileKind::SoftSwitch as u16;
    }
    let cell = rules.z * width + rules.x;
    let kind = game.level_field(cell, 0);
    if kind == TileKind::SoftSwitch as u16 {
        return true;
    }
    if rules.split != 0 {
        return false;
    }
    if rules.orientation == 0 {
        return kind == TileKind::HeavySwitch as u16;
    }
    let offset = if rules.orientation == 1 { 1u16 } else { width };
    game.level_field(cell + offset, 0) == TileKind::SoftSwitch as u16
}
