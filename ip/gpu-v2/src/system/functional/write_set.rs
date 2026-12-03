use super::{
    decode_local_dma, decode_memcpy, decode_target, submission_spans, Command, DeviceSubmission,
    Range, MEMORY_WORDS, PLANE_WORDS,
};

/// Exact halfword writes in a functional submission, independent of whether a
/// store changed the preimage. A caller can reuse the bitmap across submissions.
#[derive(Default)]
pub struct WriteSet {
    masks: Vec<u64>,
}

impl WriteSet {
    pub(super) fn reset(&mut self, words: usize) {
        self.masks.resize(words.div_ceil(64), 0);
        self.masks.fill(0);
    }

    pub(super) fn record(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let first = range.start / 64;
        let last = (range.end - 1) / 64;
        let first_mask = u64::MAX << (range.start & 63);
        let last_mask = u64::MAX >> ((64 - (range.end & 63)) & 63);
        if first == last {
            self.masks[first] |= first_mask & last_mask;
        } else {
            self.masks[first] |= first_mask;
            self.masks[first + 1..last].fill(u64::MAX);
            self.masks[last] |= last_mask;
        }
    }

    #[cfg(feature = "functional-batch")]
    pub(super) fn record_tile(&mut self, start: usize, masks: &[u64]) {
        debug_assert!(start.is_multiple_of(64));
        let first = start / 64;
        for (dest, &mask) in self.masks[first..first + masks.len()].iter_mut().zip(masks) {
            *dest |= mask;
        }
    }

    /// Merge the exact committed writes, leaving all other destination words
    /// alone. Both slices use physical word addresses. Returns words copied.
    pub fn merge(&self, source: &[u16], destination: &mut [u16]) -> usize {
        let mut words = 0;
        let mut run = None;
        for (index, &mask) in self.masks.iter().enumerate() {
            let base = index * 64;
            let mut bit = 0;
            while bit < 64 {
                let remaining = mask >> bit;
                if remaining & 1 == 0 {
                    if let Some(start) = run.take() {
                        let end = base + bit;
                        destination[start..end].copy_from_slice(&source[start..end]);
                        words += end - start;
                    }
                    bit += remaining.trailing_zeros() as usize;
                } else {
                    run.get_or_insert(base + bit);
                    bit += remaining.trailing_ones() as usize;
                }
            }
        }
        if let Some(start) = run {
            let end = self.masks.len() * 64;
            destination[start..end].copy_from_slice(&source[start..end]);
            words += end - start;
        }
        words
    }
}

/// Conservative output ranges for a submission's START image, in physical
/// halfwords. If the GPU can overwrite future commands or their parameters,
/// their output is not statically known and the full physical extent is used.
#[derive(Default)]
pub struct PotentialWrites {
    ranges: Vec<Range<usize>>,
}

impl PotentialWrites {
    pub fn for_submission(memory: &[u16], submission: DeviceSubmission) -> Self {
        // A short board image is also accepted by the functional Executor.
        let memory = &memory[..memory.len().min(MEMORY_WORDS)];
        let mut output = Self::default();
        let Ok((spans, count)) = submission_spans(submission, |range| {
            memory
                .get(range)
                .ok_or_else(|| "physical memory extent".into())
        }) else {
            return output;
        };

        #[derive(Clone, Copy)]
        enum Slot {
            Missing,
            Known(usize),
            Modified,
        }

        let mut slots = [Slot::Missing; 128];
        let mut target: Option<[usize; 2]> = None;
        for &(base, commands) in &spans[..count] {
            let padded_words = (base % 64 + commands * 2).next_multiple_of(64);
            if (base & !63) + padded_words > memory.len() {
                break;
            }
            for at in (base..base + commands * 2).step_by(2) {
                if output.intersects(at, 2) {
                    return Self::all(memory.len());
                }
                let word = u32::from(memory[at]) | (u32::from(memory[at + 1]) << 16);
                match word >> 28 {
                    1 => {
                        let Ok((source, slot, size)) = decode_local_dma(word) else {
                            return output;
                        };
                        let source = source as usize / 2;
                        if source + size as usize / 2 > memory.len() {
                            return output;
                        }
                        for index in 0..size as usize / 32 {
                            let start = source + index * 16;
                            slots[slot + index] = if output.intersects(start, 16) {
                                Slot::Modified
                            } else {
                                Slot::Known(start)
                            };
                        }
                    }
                    3 | 8 | 11 => {
                        let Some([color, depth]) = target else {
                            return output;
                        };
                        match word >> 28 {
                            3 => {
                                output.insert(color..color + PLANE_WORDS);
                                output.insert(depth..depth + PLANE_WORDS);
                            }
                            8 if word & (1 << 16) != 0 => {
                                output.insert(depth..depth + PLANE_WORDS);
                            }
                            _ => output.insert(color..color + PLANE_WORDS),
                        }
                    }
                    10 | 12 => {
                        // SET_TARGET and MEMCPY read a single previously loaded
                        // DMA_LOCAL slot. A copied slot keeps its preimage even
                        // if the CPU-visible source is overwritten later.
                        let start = match slots[(word & 127) as usize] {
                            Slot::Missing => return output,
                            Slot::Modified => return Self::all(memory.len()),
                            Slot::Known(start) => start,
                        };
                        let object = std::array::from_fn(|index| {
                            (memory[start + index / 2] >> ((index & 1) * 8)) as u8
                        });
                        if word >> 28 == 10 {
                            let Ok(planes) = decode_target(object) else {
                                return output;
                            };
                            let planes = planes.map(|bytes| bytes as usize / 2);
                            if planes
                                .into_iter()
                                .any(|base| base + PLANE_WORDS > memory.len())
                            {
                                return output;
                            }
                            target = Some(planes);
                        } else {
                            let Ok((source, destination, bytes)) = decode_memcpy(object) else {
                                return output;
                            };
                            let start = destination as usize / 2;
                            let words = bytes as usize / 2;
                            if start + words > memory.len()
                                || source as usize / 2 + words > memory.len()
                            {
                                return output;
                            }
                            output.insert(start..start + words);
                        }
                    }
                    15 if word == Command::END.0 => break,
                    _ => {}
                }
            }
        }
        output
    }

    fn all(words: usize) -> Self {
        let mut output = Self::default();
        output.insert(0..words);
        output
    }

    fn insert(&mut self, mut range: Range<usize>) {
        let first = self.ranges.partition_point(|other| other.end < range.start);
        let end = first + self.ranges[first..].partition_point(|other| other.start <= range.end);
        if first == end {
            self.ranges.insert(first, range);
        } else {
            range.start = range.start.min(self.ranges[first].start);
            range.end = range.end.max(self.ranges[end - 1].end);
            self.ranges[first] = range;
            if end > first + 1 {
                self.ranges.drain(first + 1..end);
            }
        }
    }

    pub fn intersects(&self, start: usize, words: usize) -> bool {
        words != 0
            && self
                .ranges
                .iter()
                .any(|range| range.start < start.saturating_add(words) && start < range.end)
    }

    pub fn envelope(&self) -> Option<(usize, usize)> {
        Some((self.ranges.first()?.start, self.ranges.last()?.end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::command as abi;

    #[test]
    fn memcpy_overwriting_future_command_or_dma_object_has_unknown_outputs() {
        for (destination, expected) in [(0, true), (0x400, true), (0x600, false)] {
            let mut memory = vec![0; 2048];
            let first = abi::memcpy_params(0x200, destination, 512).unwrap();
            let second = abi::memcpy_params(0x200, 0x800, 512).unwrap();
            for (byte, descriptor) in [(0x400, second), (0x800, first)] {
                for (index, pair) in descriptor.as_chunks::<2>().0.iter().enumerate() {
                    memory[byte / 2 + index] = u16::from_le_bytes(*pair);
                }
            }
            let commands = [
                Command::wait(false, true),
                Command::FLUSH,
                Command::dma_local(0x800, 264, 32).unwrap(),
                Command::wait(true, false),
                Command::memcpy(264).unwrap(),
                Command::dma_local(0x400, 264, 32).unwrap(),
                Command::wait(true, false),
                Command::memcpy(264).unwrap(),
                Command::END,
            ];
            for (index, command) in commands.iter().enumerate() {
                memory[index * 2] = command.0 as u16;
                memory[index * 2 + 1] = (command.0 >> 16) as u16;
            }
            let potential = PotentialWrites::for_submission(
                &memory,
                DeviceSubmission::new(0, commands.len() as u32 * 4).unwrap(),
            );
            assert_eq!(potential.intersects(0x500, 1), expected);
            if !expected {
                assert_eq!(potential.envelope(), Some((0x300, 0x500)));
            }
        }
    }
}
