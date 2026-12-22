//! Scratch addresses are 64-bit rows. DMA and state descriptors name 32-byte slots.
//! Block bindings use 128-byte units. Only the mesh window follows the draw.
pub const DATA_FIRST: u16 = 264;
pub const DATA_END: u16 = 464;
pub const FIRST_SLOT: u16 = DATA_FIRST / 4;
pub const SEGMENTS: u16 = DATA_END;
pub const COMMANDS: u16 = 480;

pub fn data_slots(first: u32, count: u32) -> bool {
    first >= u32::from(FIRST_SLOT)
        && first
            .checked_add(count)
            .is_some_and(|end| end <= u32::from(DATA_END / 4))
}

pub fn valid_block(block: u8) -> bool {
    (20..24).contains(&block)
        || cfg!(feature = "geometry-control-upload")
            && ((8..16).contains(&block) || data_slots(u32::from(block) * 4, 4))
}

pub fn resolve_block(block: u8, slot: bool) -> u8 {
    if block < 16 {
        (u8::from(slot) << 3) | (block & 7)
    } else {
        block
    }
}
