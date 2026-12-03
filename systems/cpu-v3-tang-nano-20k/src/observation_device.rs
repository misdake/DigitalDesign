//! Host-only Device7 observations and fixture input.
use crate::{Device, Word};
use std::cell::RefCell;
use std::collections::VecDeque;

pub const FIXTURE_INPUT_CHANNEL: u8 = 15;

/// Writes are diagnostics, not memory traffic or a source of CPU delay.
#[derive(Clone, Default)]
pub struct ObservationDevice {
    last: [u16; 16],
    writes: [u64; 16],
    input: RefCell<VecDeque<Word>>,
}
impl ObservationDevice {
    pub fn last(&self, channel: u8) -> Option<u16> {
        let i = usize::from(channel);
        (self.writes[i] != 0).then_some(self.last[i])
    }
    pub fn writes(&self, channel: u8) -> u64 {
        self.writes[usize::from(channel)]
    }
    pub fn supply_input(&self, words: &[Word]) {
        let mut input = self.input.borrow_mut();
        assert!(input.is_empty(), "previous fixture input is still pending");
        input.extend(words.iter().copied());
    }
    pub fn pending_input(&self) -> usize {
        self.input.borrow().len()
    }
}
impl Device for ObservationDevice {
    fn accesses_physical_memory(&self, _channel: u8, _write: bool) -> bool {
        false
    }

    fn read(&mut self, _: &mut [Word], channel: u8) -> Word {
        if channel == FIXTURE_INPUT_CHANNEL {
            return self.input.get_mut().pop_front().unwrap_or(0);
        }
        0
    }
    fn write(&mut self, _: &mut [Word], channel: u8, value: Word) {
        let i = usize::from(channel);
        self.last[i] = value;
        self.writes[i] += 1;
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
