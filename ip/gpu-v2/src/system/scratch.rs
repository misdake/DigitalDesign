//! Scratch addresses are 64-bit rows. DMA and state descriptors name 32-byte slots.
//! Block bindings use 128-byte units. Only the mesh window follows the draw.
use std::ops::Range;

pub const PAGE_BLOCKS: usize = 8;
pub const BLOCK_WORDS: usize = 64; // 16-bit words
pub const WORLD_RESULT: usize = 22;
pub const VIEW: usize = 23;
pub const DATA_FIRST: u16 = 264;
pub const DATA_END: u16 = 464;
pub const FIRST_SLOT: u16 = DATA_FIRST / 4;
pub const SEGMENTS: u16 = DATA_END;
pub const COMMANDS: u16 = 480;

pub fn data_slots(first: u32, count: u32) -> bool {
    count != 0
        && first >= u32::from(FIRST_SLOT)
        && first
            .checked_add(count)
            .is_some_and(|end| end <= u32::from(DATA_END / 4))
}

pub fn block_slots(block: usize) -> Range<usize> {
    block * 4..(block + 1) * 4
}

/// An embedded selector names one 128-byte sector in the active mesh page.
pub fn embedded_sector(selector: u8) -> Option<usize> {
    match selector {
        8..=15 => Some(usize::from(selector - 8)),
        _ => None,
    }
}

pub fn valid_block(selector: u8) -> bool {
    (20..24).contains(&selector)
        || cfg!(feature = "geometry-control-upload")
            && (embedded_sector(selector).is_some() || data_slots(u32::from(selector) * 4, 4))
}

/// Both halves of the lower 2 KiB read the selected page. The upper half
/// uses physical addresses. Header selectors only allow the canonical half.
pub fn resolve_row(row: u16, page_b: bool) -> u16 {
    if row < 256 {
        (u16::from(page_b) << 7) | (row & 127)
    } else {
        row
    }
}

pub fn resolve_block(selector: u8, page_b: bool) -> u8 {
    (resolve_row(u16::from(selector) << 4, page_b) >> 4) as u8
}
