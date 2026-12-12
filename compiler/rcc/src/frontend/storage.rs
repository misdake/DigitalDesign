//! Placement shared by immutable assets and zero-initialized working storage.
use std::{cmp::Reverse, ops::Range};

/// An available, non-overlapping byte range approved by the system/packer.
#[derive(Clone, Debug)]
pub struct StorageBank {
    pub bytes: Range<usize>,
}

pub(super) const SECTOR_BYTES: usize = 128;
const ADDRESS_BYTES: usize = 65536 * SECTOR_BYTES;

pub(super) const MEASUREMENT_BANK: StorageBank = StorageBank {
    bytes: 0..ADDRESS_BYTES,
};

#[derive(Clone, Default)]
pub(super) struct Placement {
    bytes: Range<usize>,
    alignment: usize,
}

impl Placement {
    pub(super) fn checked_range(
        &self,
        size: usize,
        alignment: usize,
    ) -> Result<Range<usize>, &'static str> {
        if size.div_ceil(SECTOR_BYTES) != self.bytes.len() / SECTOR_BYTES
            || self.alignment != alignment
        {
            return Err("storage size or alignment depends on its provisional address");
        }
        Ok(self.bytes.clone())
    }
}

pub(super) struct Plan {
    pub assets: Vec<Placement>,
    pub buffers: Vec<Placement>,
}

pub(super) fn pack(
    banks: &[StorageBank],
    assets: &[super::static_assets::StaticAsset],
    buffers: &[super::static_buffers::StaticBuffer],
) -> Result<Plan, String> {
    let mut allocator = Allocator::new(banks)?;
    let mut requests = Vec::with_capacity(assets.len() + buffers.len());
    requests.extend(
        assets
            .iter()
            .enumerate()
            .map(|(index, asset)| (false, index, &asset.name, asset.data.len(), asset.alignment)),
    );
    requests.extend(
        buffers
            .iter()
            .enumerate()
            .map(|(index, buffer)| (true, index, &buffer.name, buffer.bytes, buffer.alignment)),
    );
    // Reserve the entries with stronger placement constraints first. The
    // remaining sectors and texture pairs can fill earlier alignment gaps.
    requests.sort_by_key(|&(_, _, _, bytes, alignment)| {
        if alignment > 2 * SECTOR_BYTES {
            (
                false,
                Reverse(alignment),
                Reverse(bytes.div_ceil(SECTOR_BYTES)),
            )
        } else {
            (
                true,
                Reverse(bytes.div_ceil(SECTOR_BYTES)),
                Reverse(alignment),
            )
        }
    });
    let mut plan = Plan {
        assets: vec![Placement::default(); assets.len()],
        buffers: vec![Placement::default(); buffers.len()],
    };
    for (buffer, index, name, size, alignment) in requests {
        let bytes = allocator
            .allocate(size, alignment)
            .map_err(|error| format!("{name} ({size} bytes, alignment {alignment}): {error}"))?;
        let locations = if buffer {
            &mut plan.buffers
        } else {
            &mut plan.assets
        };
        locations[index] = Placement { bytes, alignment };
    }
    Ok(plan)
}

pub(super) struct Allocator {
    banks: Vec<Range<usize>>,
    occupied: Vec<Range<usize>>,
}
impl Allocator {
    pub(super) fn new(banks: &[StorageBank]) -> Result<Self, &'static str> {
        for (index, bank) in banks.iter().enumerate() {
            if bank.bytes.start > bank.bytes.end || bank.bytes.end > ADDRESS_BYTES {
                return Err("storage bank is outside the sector-address space");
            }
            if banks[..index].iter().any(|other| {
                bank.bytes.start < other.bytes.end && other.bytes.start < bank.bytes.end
            }) {
                return Err("approved storage banks overlap");
            }
        }
        Ok(Self {
            banks: banks.iter().map(|b| b.bytes.clone()).collect(),
            occupied: vec![],
        })
    }
    pub(super) fn reserve(&mut self, range: Range<usize>) {
        self.occupied.push(range);
        self.occupied.sort_by_key(|r| r.start);
    }
    pub(super) fn allocate(
        &mut self,
        bytes: usize,
        alignment: usize,
    ) -> Result<Range<usize>, &'static str> {
        if bytes == 0 {
            return Err("storage must not be empty");
        }
        if alignment < SECTOR_BYTES || !alignment.is_power_of_two() {
            return Err("storage alignment must be a power of two and at least 128 bytes");
        }
        let length = bytes.checked_add(127).ok_or("storage size overflow")? & !127;
        if length / SECTOR_BYTES > u16::MAX as usize {
            return Err("storage sector count overflow");
        }
        let align = |value: usize| {
            value
                .checked_add(alignment - 1)
                .map(|v| v & !(alignment - 1))
        };
        for bank in &self.banks {
            let Some(mut next) = align(bank.start) else {
                continue;
            };
            for used in &self.occupied {
                if used.end <= next || used.start >= bank.end {
                    continue;
                }
                if next
                    .checked_add(length)
                    .is_some_and(|end| end <= used.start)
                {
                    break;
                }
                next = align(used.end).ok_or("storage address overflow")?;
            }
            if next.checked_add(length).is_some_and(|end| end <= bank.end) {
                let range = next..next + length;
                self.reserve(range.clone());
                return Ok(range);
            }
        }
        Err("no approved storage bank can satisfy size and alignment")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::{static_assets::StaticAsset, static_buffers::StaticBuffer};

    #[test]
    fn leaves_aligned_working_space_before_placing_sector_assets() {
        let banks = [StorageBank { bytes: 1024..2048 }];
        let asset = StaticAsset {
            name: "asset".into(),
            address: 0,
            alignment: 128,
            data: vec![0; 448],
        };
        let buffer = StaticBuffer {
            name: "buffer".into(),
            address: 0,
            bytes: 512,
            alignment: 1024,
        };
        let mut old = Allocator::new(&banks).unwrap();
        old.allocate(asset.data.len(), asset.alignment).unwrap();
        assert!(old.allocate(buffer.bytes, buffer.alignment).is_err());

        let plan = pack(&banks, &[asset], &[buffer]).unwrap();
        assert_eq!(plan.assets[0].bytes, 1536..2048);
        assert_eq!(plan.buffers[0].bytes, 1024..1536);
        assert!(plan.assets[0].checked_range(640, 128).is_err());
    }
}
