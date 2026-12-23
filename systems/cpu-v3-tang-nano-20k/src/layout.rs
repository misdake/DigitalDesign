pub use crate::gpu_layout::*;
use digital_design_ip_common::{
    DeviceAllocation, MemoryRegion, MemoryRegionKind, PhysicalWordAddress, SystemDeviceLayout,
    SystemMemoryLayout,
};

pub const FRAMEBUFFER_WIDTH: u32 = 400;
pub const FRAMEBUFFER_HEIGHT: u32 = 240;
/// Column RGB565 macros: 25 columns with a 16-macro vertical pitch.
pub const FRAMEBUFFER_TILE: u32 = 16;
/// One 16x16 tile is 256 16-bit words.
pub const FRAMEBUFFER_TILE_WORDS: u32 = FRAMEBUFFER_TILE * FRAMEBUFFER_TILE;
pub const FRAMEBUFFER_TILE_COLUMNS: u32 = FRAMEBUFFER_WIDTH / FRAMEBUFFER_TILE;
pub const FRAMEBUFFER_TILE_ROWS: u32 = FRAMEBUFFER_HEIGHT / FRAMEBUFFER_TILE;
/// Words between vertically adjacent macro rows.
pub const FRAMEBUFFER_TILE_ROW_STRIDE_WORDS: u32 = FRAMEBUFFER_TILE_WORDS;
/// Live pixel payload of one framebuffer, in 16-bit words.
pub const FRAMEBUFFER_WORDS: u32 = FRAMEBUFFER_WIDTH * FRAMEBUFFER_HEIGHT;
/// Per-framebuffer slot, including the padding that 16x16 tiles leave after
/// the last tile row.
pub const FRAMEBUFFER_SLOT_WORDS: u32 = GPU_PLANE_SECTORS as u32 * 64;
pub const FRAMEBUFFER_A_BASE_WORD: u32 = GPU_COLOR_A_SECTOR as u32 * 64;
pub const FRAMEBUFFER_B_BASE_WORD: u32 = FRAMEBUFFER_A_BASE_WORD + FRAMEBUFFER_SLOT_WORDS;
pub const FRAMEBUFFER_BASE_WORD: u32 = FRAMEBUFFER_A_BASE_WORD;
pub const FRAMEBUFFER_END_WORD: u32 = FRAMEBUFFER_B_BASE_WORD + FRAMEBUFFER_SLOT_WORDS;

/// Physical word address of pixel `(x, y)` relative to an explicit framebuffer base.
pub const fn framebuffer_word_at(base: u32, x: u32, y: u32) -> u32 {
    let tile_x = x / FRAMEBUFFER_TILE;
    let tile_y = y / FRAMEBUFFER_TILE;
    let local_x = x % FRAMEBUFFER_TILE;
    let local_y = y % FRAMEBUFFER_TILE;
    let tile = tile_x * 16 + tile_y;
    base + tile * FRAMEBUFFER_TILE_WORDS + local_y * FRAMEBUFFER_TILE + local_x
}

/// Physical word address of the 16-pixel segment `tile_x` of source row `y`,
/// i.e. the first pixel of the 32-byte line the display fetches for that
/// position. The display walks `tile_x` 0..24 with a +4096 word step, then the
/// next source row with +16 words, and the next macro row with +256 words.
pub const fn framebuffer_segment_word(base: u32, y: u32, tile_x: u32) -> u32 {
    let tile_y = y / FRAMEBUFFER_TILE;
    let local_y = y % FRAMEBUFFER_TILE;
    base + tile_y * FRAMEBUFFER_TILE_ROW_STRIDE_WORDS
        + tile_x * 16 * FRAMEBUFFER_TILE_WORDS
        + local_y * FRAMEBUFFER_TILE
}

/// Physical word address of pixel `(x, y)` in the default framebuffer A.
pub const fn framebuffer_word(x: u32, y: u32) -> u32 {
    framebuffer_word_at(FRAMEBUFFER_A_BASE_WORD, x, y)
}

pub struct TangNano20kMemoryLayout;

impl SystemMemoryLayout for TangNano20kMemoryLayout {
    const PHYSICAL_ADDRESS_BITS: u8 = 22;
    const REGIONS: &'static [MemoryRegion] = &[
        MemoryRegion {
            name: "main-before-assets",
            base: PhysicalWordAddress::new(0),
            words: GPU_ASSET_LOW_FIRST_SECTOR as u32 * 64,
            kind: MemoryRegionKind::Main,
        },
        MemoryRegion {
            name: "gpu-low-assets",
            base: PhysicalWordAddress::new(GPU_ASSET_LOW_FIRST_SECTOR as u32 * 64),
            words: (GPU_ASSET_LOW_END_SECTOR - GPU_ASSET_LOW_FIRST_SECTOR) as u32 * 64,
            kind: MemoryRegionKind::Shared,
        },
        MemoryRegion {
            name: "framebuffer",
            base: PhysicalWordAddress::new(FRAMEBUFFER_BASE_WORD),
            words: FRAMEBUFFER_SLOT_WORDS * 2,
            kind: MemoryRegionKind::Shared,
        },
        MemoryRegion {
            name: "gpu-depth-arenas-assets",
            base: PhysicalWordAddress::new(FRAMEBUFFER_END_WORD),
            words: (1 << 22) - FRAMEBUFFER_END_WORD,
            kind: MemoryRegionKind::Shared,
        },
    ];
}

pub struct TangNano20kDeviceLayout;

impl SystemDeviceLayout for TangNano20kDeviceLayout {
    const DEVICE_ADDRESS_BITS: u8 = 3;
    const CHANNEL_ADDRESS_BITS: u8 = 4;
    const ALLOCATIONS: &'static [DeviceAllocation] = &[
        DeviceAllocation {
            name: "system-control",
            device: crate::boot::SYSTEM_CONTROL_DEVICE,
            channels: &[
                crate::boot::ICACHE_INVALIDATE_ALL_DELAYED,
                crate::boot::D_INVALIDATE_ALL,
                crate::boot::SYSCTL_LED,
                crate::boot::SYSCTL_UART,
                crate::boot::D_CLEAN_ALL,
                crate::boot::CACHE_MAINTENANCE_STATUS,
            ],
        },
        DeviceAllocation {
            name: "display",
            device: crate::DISPLAY_DEVICE,
            channels: &[
                crate::DISPLAY_FRAME_INDEX,
                crate::DISPLAY_FRAMEBUFFER_LOW,
                crate::DISPLAY_FRAMEBUFFER_HIGH,
                crate::DISPLAY_CONTROL,
                crate::DISPLAY_COLOR_FORMAT,
                crate::DISPLAY_PCM_GAIN,
                crate::DISPLAY_PCM_PAGE,
                crate::DISPLAY_PCM_CONTROL,
            ],
        },
        DeviceAllocation {
            name: "gpu",
            device: crate::GPU_DEVICE,
            channels: &[
                crate::GPU_COMMAND_COUNT,
                crate::GPU_COMMAND_START,
                crate::GPU_STATUS,
            ],
        },
        DeviceAllocation {
            name: "dualshock2",
            device: 5,
            channels: &[0, 1, 2, 3, 4, 5, 6, 7, 8],
        },
    ];
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SdramWordAddress(u32);

impl TryFrom<PhysicalWordAddress> for SdramWordAddress {
    type Error = PhysicalWordAddress;

    fn try_from(address: PhysicalWordAddress) -> Result<Self, Self::Error> {
        (address.get() < crate::TANG_NANO_20K_SDRAM_WORDS)
            .then_some(Self(address.get()))
            .ok_or(address)
    }
}

impl SdramWordAddress {
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// Software-managed ownership state for a buffer shared with an accelerator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedBufferOwner {
    Cpu,
    AcceleratorRunning,
    AcceleratorCompleteNeedsInvalidate,
}

impl SharedBufferOwner {
    pub fn start_accelerator(
        &mut self,
        cpu_writes_visible_in_dram: bool,
    ) -> Result<(), &'static str> {
        if *self != Self::Cpu {
            return Err("buffer is not owned by the CPU");
        }
        if !cpu_writes_visible_in_dram {
            return Err("CPU writes must be visible in DRAM before accelerator handoff");
        }
        *self = Self::AcceleratorRunning;
        Ok(())
    }

    pub fn accelerator_complete(
        &mut self,
        accelerator_writes_visible_in_dram: bool,
    ) -> Result<(), &'static str> {
        if *self != Self::AcceleratorRunning {
            return Err("accelerator is not running");
        }
        if !accelerator_writes_visible_in_dram {
            return Err("accelerator completion must make every write visible in DRAM");
        }
        *self = Self::AcceleratorCompleteNeedsInvalidate;
        Ok(())
    }

    pub fn cpu_invalidate_complete(&mut self) -> Result<(), &'static str> {
        if *self != Self::AcceleratorCompleteNeedsInvalidate {
            return Err("accelerator completion is not pending");
        }
        *self = Self::Cpu;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use digital_design_ip_common::{validate_device_layout, validate_memory_layout};

    #[test]
    fn fitted_layout_and_target_adapter_reject_out_of_range_addresses() {
        validate_memory_layout::<TangNano20kMemoryLayout>().unwrap();
        validate_device_layout::<TangNano20kDeviceLayout>().unwrap();
        assert!(SdramWordAddress::try_from(PhysicalWordAddress::new((1 << 22) - 1)).is_ok());
        assert!(SdramWordAddress::try_from(PhysicalWordAddress::new(1 << 22)).is_err());
    }

    #[test]
    fn fixed_gpu_domain_is_excluded_from_general_memory() {
        let first = u32::from(GPU_ASSET_LOW_FIRST_SECTOR) * 64;
        for region in TangNano20kMemoryLayout::REGIONS {
            if region.kind == MemoryRegionKind::Main {
                assert!(region.base.get() + region.words <= first);
            }
        }
        assert_eq!(u32::from(GPU_COMMAND_FIRST_SECTOR) * 128, 0x4c0000);
        assert_eq!(first * 2, 0x100000);
        assert_eq!(GPU_ASSET_LOW_END_SECTOR, GPU_COLOR_A_SECTOR);
        assert_eq!(
            u32::from(
                (GPU_ASSET_LOW_END_SECTOR - GPU_ASSET_LOW_FIRST_SECTOR)
                    + (GPU_ASSET_END_SECTOR - GPU_ASSET_FIRST_SECTOR)
            ) * 128,
            6 * 1024 * 1024 - 2048
        );
        assert_eq!(u32::from(GPU_COMMAND_CAPACITY_SECTORS) * 128, 65536);
        assert_eq!(u32::from(GPU_OBJECT_FIRST_SECTOR) * 128, 0x4d0000);
        assert_eq!(u32::from(GPU_OBJECT_CAPACITY_SECTORS) * 128, 65536);
        assert_eq!(u32::from(GPU_ASSET_FIRST_SECTOR) * 128, 0x4e0000);
        assert_eq!(u32::from(GPU_ASSET_END_SECTOR) * 128, 0x7df800);
        assert_eq!(GPU_UI_PAGE0_SECTOR, GPU_ASSET_END_SECTOR);
        assert_eq!(
            GPU_UI_PAGE1_SECTOR,
            GPU_UI_PAGE0_SECTOR + GPU_UI_PAGE_SECTORS
        );
        assert_eq!(u32::from(GPU_SLOT1_COMMAND_FIRST_SECTOR) * 128, 0x7e0000);
        assert_eq!(u32::from(GPU_SLOT1_OBJECT_FIRST_SECTOR) * 128, 0x7f0000);
        assert_eq!(
            u32::from(GPU_SLOT1_OBJECT_FIRST_SECTOR) + u32::from(GPU_OBJECT_CAPACITY_SECTORS),
            65536
        );
    }

    #[test]
    fn framebuffer_is_one_contiguous_physical_region() {
        let framebuffer = TangNano20kMemoryLayout::REGIONS
            .iter()
            .find(|region| region.name == "framebuffer")
            .unwrap();
        assert_eq!(framebuffer.base.get(), FRAMEBUFFER_BASE_WORD);
        assert_eq!(framebuffer.words, FRAMEBUFFER_SLOT_WORDS * 2);
        assert_eq!(framebuffer.kind, MemoryRegionKind::Shared);
        assert_eq!(framebuffer_word(0, 203), 0x0020_0cb0);
        assert_eq!(framebuffer_word(399, 203), 0x0021_8cbf);
        assert_eq!(framebuffer_word(0, 204), 0x0020_0cc0);
        assert_eq!(framebuffer_word(399, 239), 0x0021_8eff);
        assert_eq!(FRAMEBUFFER_B_BASE_WORD, 0x0022_0000);
        assert_eq!(FRAMEBUFFER_END_WORD, 0x0024_0000);
        assert_eq!(
            framebuffer_word_at(FRAMEBUFFER_B_BASE_WORD, 399, 239),
            FRAMEBUFFER_B_BASE_WORD + 0x0001_8eff
        );
    }

    #[test]
    fn column_segments_cover_pixels_once_and_leave_macro_padding() {
        let physical_words = u32::from(GPU_FRAMEBUFFER_PHYSICAL_SECTORS) * 64;
        let mut seen = vec![false; physical_words as usize];
        for y in 0..FRAMEBUFFER_HEIGHT {
            for tile_x in 0..FRAMEBUFFER_TILE_COLUMNS {
                let segment = framebuffer_segment_word(0, y, tile_x);
                for offset in 0..16 {
                    let address = segment + offset;
                    assert!(address < physical_words, "segment left the physical span");
                    assert!(!seen[address as usize], "word {address:#x} covered twice");
                    seen[address as usize] = true;
                }
            }
        }
        assert_eq!(
            seen.iter().filter(|covered| **covered).count(),
            FRAMEBUFFER_WORDS as usize
        );
        for (address, covered) in seen.into_iter().enumerate() {
            assert_eq!(
                covered,
                (address / 256) % 16 < 15,
                "padding at {address:#x}"
            );
        }
        // A single segment spans 16 consecutive pixels of one source row.
        for x in 0..16 {
            assert_eq!(
                framebuffer_word_at(0, 16 + x, 7),
                framebuffer_segment_word(0, 7, 1) + x
            );
        }
    }

    #[test]
    fn accelerator_handoff_requires_dram_visibility_and_cpu_cache_invalidation() {
        let mut owner = SharedBufferOwner::Cpu;
        assert!(owner.start_accelerator(false).is_err());
        owner.start_accelerator(true).unwrap();
        assert!(owner.accelerator_complete(false).is_err());
        owner.accelerator_complete(true).unwrap();
        owner.cpu_invalidate_complete().unwrap();
        assert_eq!(owner, SharedBufferOwner::Cpu);
    }
}
