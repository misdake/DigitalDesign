//! System-owned column RGB565 layout, in 128-byte sectors; shared by every producer and consumer.
// Application data in the on-chip scratchpad, in 32-byte slots.
pub const GPU_LOCAL_FIRST: u16 = 66;
pub const GPU_LOCAL_END: u16 = 116;
pub const GPU_ASSET_LOW_FIRST_SECTOR: u16 = 0x2000;
pub const GPU_ASSET_LOW_END_SECTOR: u16 = 0x8000;
pub const GPU_DOMAIN_FIRST_SECTOR: u16 = 0x8000;
pub const GPU_COLOR_A_SECTOR: u16 = GPU_DOMAIN_FIRST_SECTOR;
pub const GPU_PLANE_SECTORS: u16 = 2048;
pub const GPU_COLOR_B_SECTOR: u16 = GPU_COLOR_A_SECTOR + GPU_PLANE_SECTORS;
pub const GPU_DEPTH_SECTOR: u16 = GPU_COLOR_B_SECTOR + GPU_PLANE_SECTORS;
pub const GPU_COMMAND_FIRST_SECTOR: u16 = GPU_DEPTH_SECTOR + GPU_PLANE_SECTORS;
pub const GPU_COMMAND_CAPACITY_SECTORS: u16 = 512;
pub const GPU_OBJECT_FIRST_SECTOR: u16 = GPU_COMMAND_FIRST_SECTOR + GPU_COMMAND_CAPACITY_SECTORS;
pub const GPU_OBJECT_CAPACITY_SECTORS: u16 = 512;
pub const GPU_ASSET_FIRST_SECTOR: u16 = GPU_OBJECT_FIRST_SECTOR + GPU_OBJECT_CAPACITY_SECTORS;
// Exclusive asset end stays representable; the physical 8-MiB end does not.
pub const GPU_ASSET_END_SECTOR: u16 = 0xfbf0;
pub const GPU_UI_PAGE0_SECTOR: u16 = GPU_ASSET_END_SECTOR;
pub const GPU_UI_PAGE_SECTORS: u16 = 8;
pub const GPU_UI_DESCRIPTOR_WORD: u16 = 384;
pub const GPU_UI_PAGE1_SECTOR: u16 = GPU_UI_PAGE0_SECTOR + GPU_UI_PAGE_SECTORS;
pub const GPU_SLOT1_COMMAND_FIRST_SECTOR: u16 = GPU_UI_PAGE1_SECTOR + GPU_UI_PAGE_SECTORS;
pub const GPU_SLOT1_OBJECT_FIRST_SECTOR: u16 =
    GPU_SLOT1_COMMAND_FIRST_SECTOR + GPU_COMMAND_CAPACITY_SECTORS;
pub const GPU_INPUT_SLOTS: u16 = 2;

// Ordinary POT asset footprint and alignment for production column storage.
pub const GPU_TEXTURE_MACRO_LOG2: u16 = 4;
pub const GPU_TEXTURE_MIN_LEVEL_SECTORS: u16 = 4;
pub const GPU_TEXTURE_ALIGNMENT_SECTORS: u16 = 2;
pub const GPU_FRAMEBUFFER_PHYSICAL_SECTORS: u16 = 1600;

/// Exclusive end of the immutable bank containing `first`, or zero outside assets.
// RCC's target language has no host Range::contains implementation.
#[allow(clippy::manual_range_contains)]
pub fn gpu_asset_bank_end(first: u16) -> u16 {
    if first >= GPU_ASSET_FIRST_SECTOR && first < GPU_ASSET_END_SECTOR {
        return GPU_ASSET_END_SECTOR;
    }
    if first >= GPU_ASSET_LOW_FIRST_SECTOR && first < GPU_ASSET_LOW_END_SECTOR {
        return GPU_ASSET_LOW_END_SECTOR;
    }
    0
}
