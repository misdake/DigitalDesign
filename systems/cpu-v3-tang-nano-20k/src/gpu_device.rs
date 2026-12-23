//! Single-CB Device4 ABI with optional functional execution.
//!
//! The default control-only adapter leaves BUSY set until an external executor
//! takes and completes its submission. The functional adapter finishes actual
//! shared-memory work inside START. The opt-in worker executes the START
//! snapshot and retires only after its writes merge into shared memory.
use crate::{CpuMemoryAccess, CpuMemoryWriteEnvelope, Device, Word};
use gpu_v2::system::functional::{Effects, ExecutionError, Executor, Report};
#[path = "gpu_worker.rs"]
mod worker;
pub use gpu_v2::system::vliw_command::DeviceSubmission;
pub use worker::GpuWorkerStats;
use worker::Worker;

pub const GPU_DEVICE: u8 = 4;
pub const GPU_COMMAND_COUNT: u8 = 0;
pub const GPU_COMMAND_START: u8 = 1;
pub const GPU_STATUS: u8 = 2;
pub const GPU_STATUS_BUSY: u16 = 1;
pub const GPU_STATUS_TRANSPORT_ERROR: u16 = 2;

#[derive(Default)]
pub struct GpuDevice {
    count_minus_one: u16,
    staged: bool,
    busy: bool,
    transport_error: bool,
    pending: Option<DeviceSubmission>,
    executor: Option<Executor>,
    worker: Option<Worker>,
    last_error: Option<ExecutionError>,
    last_effects: Effects,
}
impl Clone for GpuDevice {
    fn clone(&self) -> Self {
        let worker = self.worker.as_ref().map(|worker| {
            assert!(!self.busy, "cannot clone an active GPU worker");
            worker.fork()
        });
        Self {
            worker,
            count_minus_one: self.count_minus_one,
            staged: self.staged,
            busy: self.busy,
            transport_error: self.transport_error,
            pending: self.pending,
            executor: self.executor.clone(),
            last_error: self.last_error.clone(),
            last_effects: self.last_effects,
        }
    }
}

impl GpuDevice {
    pub fn functional() -> Self {
        Self {
            executor: Some(Executor::default()),
            ..Self::default()
        }
    }
    /// Select opt-in execution on a single persistent worker thread.
    pub fn functional_worker() -> Self {
        Self {
            worker: Some(Worker::new()),
            ..Self::default()
        }
    }

    pub fn worker_stats(&self) -> Option<&GpuWorkerStats> {
        self.worker.as_ref().map(|worker| &worker.stats)
    }

    /// Shared prefilter in physical halfwords, narrowed by worker_may_write.
    pub fn worker_write_envelope(&self) -> Option<CpuMemoryWriteEnvelope> {
        self.worker.as_ref().map(|worker| worker.envelope.clone())
    }

    /// Could the current submission write any word in this physical range?
    pub fn worker_may_write(&self, start_word: usize, words: usize) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| worker.potential.intersects(start_word, words))
    }

    /// Try to retire a finished worker job. Never waits for the job.
    pub fn poll_worker(&mut self, memory: &mut [Word]) -> bool {
        self.retire_worker(memory, false)
    }

    /// Wait for the worker and retire its writes. Returns true if a job retired.
    pub fn finish_worker(&mut self, memory: &mut [Word]) -> bool {
        self.retire_worker(memory, true)
    }

    fn retire_worker(&mut self, memory: &mut [Word], wait: bool) -> bool {
        if !self.busy {
            return false;
        }
        let Some(worker) = &mut self.worker else {
            return false;
        };
        let result = if wait {
            worker.wait()
        } else {
            let Some(result) = worker.poll() else {
                return false;
            };
            result
        };
        let result = worker.merge(memory, result);
        self.complete_execution(result);
        true
    }

    fn complete_execution(&mut self, result: Result<Report, ExecutionError>) {
        let failed = result.is_err();
        self.last_effects = match result {
            Ok(report) => report.effects,
            Err(error) => {
                let effects = error.effects;
                self.last_error = Some(error);
                effects
            }
        };
        self.retire(failed);
    }

    /// Metadata only; framebuffer contents remain in shared physical memory.
    pub fn last_effects(&self) -> Effects {
        self.last_effects
    }

    pub fn last_error(&self) -> Option<&ExecutionError> {
        self.last_error.as_ref()
    }
    pub fn busy(&self) -> bool {
        self.busy
    }
    /// Transfer the accepted descriptor to a host GPU executor, without retiring it.
    pub fn take_submission(&mut self) -> Option<DeviceSubmission> {
        self.pending.take()
    }
    /// Retire an externally executed submission after its memory writes drain.
    pub fn complete(&mut self, transport_error: bool) {
        assert!(
            self.worker.is_none() && self.executor.is_none(),
            "GPU is internally driven"
        );
        self.retire(transport_error);
    }

    fn retire(&mut self, transport_error: bool) {
        assert!(
            self.busy && self.pending.is_none(),
            "GPU executor completion ownership"
        );
        self.transport_error |= transport_error;
        self.busy = false;
    }
}
impl Device for GpuDevice {
    fn read(&mut self, memory: &mut [Word], channel: u8) -> Word {
        if channel == GPU_STATUS {
            self.poll_worker(memory);
            u16::from(self.busy) | (u16::from(self.transport_error) << 1)
        } else {
            0
        }
    }
    fn read_for_watch(&mut self, memory: &mut [Word], channel: u8, expected: Word) -> Word {
        let current = u16::from(self.busy) | (u16::from(self.transport_error) << 1);
        if channel == GPU_STATUS && self.busy && current == expected {
            self.finish_worker(memory);
        }
        self.read(memory, channel)
    }

    fn write(&mut self, memory: &mut [Word], channel: u8, value: Word) {
        match channel {
            GPU_COMMAND_COUNT => {
                assert!(
                    !self.busy && DeviceSubmission::valid_count_word(value),
                    "GPU count SEND contract"
                );
                self.count_minus_one = value;
                self.staged = true;
            }
            GPU_COMMAND_START => {
                assert!(!self.busy && self.staged, "GPU start SEND contract");
                let descriptor = DeviceSubmission::from_device_words(self.count_minus_one, value)
                    .expect("GPU submission range");
                self.pending = Some(descriptor);
                self.last_effects = Effects::default();
                self.busy = true;
                self.staged = false;
            }
            _ => {}
        }
        if self.pending.is_some() {
            if let Some(executor) = &mut self.executor {
                let submission = self.pending.take().expect("accepted GPU submission");
                let result = executor.execute(memory, submission);
                self.complete_execution(result);
            } else if let Some(worker) = &mut self.worker {
                let submission = self.pending.take().expect("accepted GPU submission");
                worker.submit(memory, submission);
            }
        }
    }

    fn before_cpu_memory_access(&mut self, memory: &mut [Word], access: CpuMemoryAccess) {
        let conflicts = match access {
            CpuMemoryAccess::Words { start, words } => {
                self.worker_may_write(start.get() as usize, words)
            }
            CpuMemoryAccess::Fence => {
                self.finish_worker(memory);
                return;
            }
            CpuMemoryAccess::Device(_) => self
                .worker
                .as_ref()
                .is_some_and(|worker| worker.envelope.get().is_some()),
        };
        if conflicts {
            self.worker.as_mut().unwrap().stats.guard_waits += 1;
            self.finish_worker(memory);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    use gpu_v2::system::vliw_command as abi;

    fn put_bytes(memory: &mut [Word], byte: usize, data: &[u8]) {
        for (word, bytes) in memory[byte / 2..].iter_mut().zip(data.as_chunks::<2>().0) {
            *word = u16::from_le_bytes(*bytes);
        }
    }

    fn submit(device: &mut GpuDevice, memory: &mut [Word], byte: u32, commands: &[abi::Command]) {
        for (offset, command) in commands.iter().enumerate() {
            put_bytes(memory, byte as usize + offset * 4, &command.encode());
        }
        let submission = DeviceSubmission::new(byte, commands.len() as u32 * 4).unwrap();
        device.write(memory, GPU_COMMAND_COUNT, submission.count_minus_one);
        device.write(memory, GPU_COMMAND_START, submission.base_sector);
    }

    #[cfg(feature = "geometry-control-upload")]
    #[test]
    fn worker_checkpoint_preserves_a_partial_program_upload() {
        use abi::Command;
        let mut memory = vec![0; 0x400000];
        let mut device = GpuDevice::functional_worker();
        submit(
            &mut device,
            &mut memory,
            0x400,
            &[
                Command::wait(true, true),
                Command(0x1001_0006), // Replace page 0 from sector 16.
                Command::wait(true, false),
                Command::wait(true, true),
                Command::FLUSH,
                Command::END,
            ],
        );
        assert!(device.finish_worker(&mut memory));
        assert!(device.last_error().is_none());
        let mut fork = device.clone();
        submit(
            &mut fork,
            &mut memory,
            0x400,
            &[Command(0x3000_0000), Command::END],
        );
        assert!(fork.finish_worker(&mut memory));
        assert_eq!(
            fork.last_error().unwrap().reason,
            "custom GP program requires an explicit non-World vertex entry"
        );
    }

    #[test]
    fn worker_preserves_start_inputs_and_partial_copy_writes_across_disjoint_ranges() {
        let mut memory = vec![0xa55a; 0x400000];
        let source = 0x7ffc00;
        let first = 0x1000;
        let second = 0x24000;
        let object = 0x800;
        let cb = 0x400;
        put_bytes(
            &mut memory,
            object,
            &abi::memcpy_params(source, first, 512).unwrap(),
        );
        put_bytes(
            &mut memory,
            object + 32,
            &abi::memcpy_params(source + 512, second, 512).unwrap(),
        );
        memory[source as usize / 2..source as usize / 2 + 512].fill(0x1234);
        memory[first as usize / 2] = 0x1234; // Same-value GPU write at START.
        let mut device = GpuDevice::functional_worker();
        let envelope = device.worker_write_envelope().unwrap();
        submit(
            &mut device,
            &mut memory,
            cb,
            &[
                abi::Command::wait(false, true),
                abi::Command::FLUSH,
                abi::Command::dma_local(object as u32, 264, 64).unwrap(),
                abi::Command::wait(true, false),
                abi::Command::memcpy(264).unwrap(),
                abi::Command::memcpy(268).unwrap(),
                abi::Command(0xd0000000),
                abi::Command::END,
            ],
        );
        assert!(device.busy());
        assert_eq!(
            envelope.get(),
            Some((first as usize / 2, second as usize / 2 + 256))
        );
        assert!(device.worker_may_write(second as usize / 2 - 1, 2));
        assert!(!device.worker_may_write(0x2000, 1));
        device.before_cpu_memory_access(
            &mut memory,
            CpuMemoryAccess::Words {
                start: crate::PhysicalWordAddress::new(0x2000),
                words: 1,
            },
        );
        assert!(device.busy());

        // Before retirement overwrite the shared input, a dirty word and an
        // unwritten gap. Only the GPU's actual writes should be merged.
        memory[source as usize / 2..].fill(0xdead);
        memory[object / 2..object / 2 + 32].fill(0xdead);
        memory[cb as usize / 2..cb as usize / 2 + 16].fill(0xdead);
        memory[first as usize / 2] = 0xdead;
        memory[0x2000] = 0xbeef;
        assert!(device.finish_worker(&mut memory));
        assert!(!device.finish_worker(&mut memory));
        assert_eq!(envelope.get(), None);
        assert_eq!(device.last_error().unwrap().byte_pc, 24);
        assert_eq!(
            device.read(&mut memory, GPU_STATUS),
            GPU_STATUS_TRANSPORT_ERROR
        );
        assert_eq!(
            device.last_effects().written_bytes,
            Some((first, second + 512))
        );
        for base in [first, second] {
            let words = base as usize / 2;
            assert!(memory[words..words + 256]
                .iter()
                .all(|&value| value == 0x1234));
        }
        assert_eq!(memory[0x2000], 0xbeef);
        assert_eq!(memory[source as usize / 2], 0xdead);
        assert_eq!(memory[cb as usize / 2], 0xdead);
        assert_eq!(memory[object / 2], 0xdead);

        let fork = device.clone();
        assert!(!std::rc::Rc::ptr_eq(
            &envelope,
            &fork.worker_write_envelope().unwrap()
        ));
        memory[first as usize / 2] = 0xdead;
        submit(
            &mut device,
            &mut memory,
            cb,
            &[
                abi::Command::wait(false, true),
                abi::Command::FLUSH,
                abi::Command::END,
            ],
        );
        assert_eq!(
            device.read_for_watch(
                &mut memory,
                GPU_STATUS,
                GPU_STATUS_BUSY | GPU_STATUS_TRANSPORT_ERROR
            ),
            GPU_STATUS_TRANSPORT_ERROR
        );
        assert_eq!(memory[first as usize / 2], 0xdead);
        let stats = device.worker_stats().unwrap();
        assert_eq!(
            (stats.submissions, stats.completed, stats.merged_words),
            (2, 2, 512)
        );
        assert_eq!(fork.worker_stats().unwrap().submissions, 1);
    }

    #[test]
    fn worker_guard_retires_possible_cpu_conflict_before_access() {
        let mut memory = vec![0x1234; 4096];
        let cb = 0x80;
        let object = 0x100;
        let destination = 0x200;
        put_bytes(
            &mut memory,
            object,
            &abi::memcpy_params(0x400, destination, 512).unwrap(),
        );
        memory[destination as usize / 2] = 0;
        let mut device = GpuDevice::functional_worker();
        submit(
            &mut device,
            &mut memory,
            cb,
            &[
                abi::Command::wait(false, true),
                abi::Command::FLUSH,
                abi::Command::dma_local(object as u32, 264, 32).unwrap(),
                abi::Command::wait(true, false),
                abi::Command::memcpy(264).unwrap(),
                abi::Command::END,
            ],
        );
        assert_eq!(memory[destination as usize / 2], 0);
        device.before_cpu_memory_access(
            &mut memory,
            CpuMemoryAccess::Words {
                start: crate::PhysicalWordAddress::new(destination / 2),
                words: 1,
            },
        );
        assert!(!device.busy());
        assert_eq!(memory[destination as usize / 2], 0x1234);
        assert_eq!(device.worker_stats().unwrap().guard_waits, 1);
    }

    #[test]
    fn segmented_submission_keeps_fence_state_and_uses_all_table_rows() {
        use gpu_v2::system::vliw_command::{Command, CommandSlice};
        let mut memory = vec![u16::MAX; 192];
        let wait_pc = 128 + 31 * 4;
        let flush_pc = 128 + 3 * 4;
        let wait_word = wait_pc as usize / 2;
        memory[wait_word] = Command::wait(true, true).0 as u16;
        memory[wait_word + 1] = (Command::wait(true, true).0 >> 16) as u16;
        for (index, command) in [Command::FLUSH, Command::END].iter().enumerate() {
            let word = flush_pc as usize / 2 + index * 2;
            memory[word] = command.0 as u16;
            memory[word + 1] = (command.0 >> 16) as u16;
        }
        let wait = CommandSlice::new(wait_pc, 4).unwrap();
        let flush = CommandSlice::new(flush_pc, 8).unwrap();
        for segment_count in [2, 32] {
            let mut spans = vec![wait; segment_count];
            spans[segment_count - 1] = flush;
            let (submission, table) = DeviceSubmission::segment_table(256, &spans).unwrap();
            for (word, pair) in memory[128..192].iter_mut().zip(table.as_chunks::<2>().0) {
                *word = u16::from_le_bytes(*pair);
            }
            let mut device = GpuDevice::functional();
            device.write(&mut memory, GPU_COMMAND_COUNT, submission.count_minus_one);
            device.write(&mut memory, GPU_COMMAND_START, submission.base_sector);
            assert_eq!(device.read(&mut memory, GPU_STATUS), 0);
            assert!(device.last_error().is_none());
        }
    }

    #[test]
    fn successful_later_submission_preserves_sticky_error_diagnostic() {
        let mut memory = vec![0u16; 4096];
        memory[1] = 0x3000; // DRAW without a loaded page.
        let mut device = GpuDevice::functional();
        device.write(&mut memory, GPU_COMMAND_COUNT, 0);
        device.write(&mut memory, GPU_COMMAND_START, 0);
        let diagnostic = device.last_error().cloned().unwrap();
        memory[..6].copy_from_slice(&[3, 0x4000, 0, 0x7000, 0, 0xf000]);
        device.write(&mut memory, GPU_COMMAND_COUNT, 2);
        device.write(&mut memory, GPU_COMMAND_START, 0);
        assert!(!device.busy());
        assert_eq!(
            device.read(&mut memory, GPU_STATUS),
            GPU_STATUS_TRANSPORT_ERROR
        );
        assert_eq!(device.last_error(), Some(&diagnostic));
        assert_eq!(device.last_effects(), Effects::default());
    }

    #[test]
    fn partial_failure_notifies_written_memory_and_target_before_error_completion() {
        assert_partial_failure(GpuDevice::functional());
        assert_partial_failure(GpuDevice::functional_worker());
    }

    fn assert_partial_failure(mut device: GpuDevice) {
        use gpu_v2::{framebuffer::ports::MaterializedSurface, system::vliw_command as abi};
        let mut memory = vec![0xa55a; 0x400000];
        let target = abi::target_params(MaterializedSurface {
            color_base_bytes: 0x400000,
            depth_base_bytes: 0x480000,
            width: 400,
            height: 240,
        })
        .unwrap();
        for (out, bytes) in memory[0x48000 / 2..]
            .iter_mut()
            .zip(target.as_chunks::<2>().0)
        {
            *out = u16::from_le_bytes(*bytes);
        }
        let commands = [
            abi::Command::wait(false, true),
            abi::Command::FLUSH,
            abi::Command::dma_local(0x48000, 264, 32).unwrap(),
            abi::Command::wait(true, false),
            abi::Command::set_target(264).unwrap(),
            abi::Command::clear(false, 0x1357),
            abi::Command(0xd0000000),
            abi::Command::END,
        ];
        for (out, word) in memory[0x40000 / 2..]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(commands)
        {
            out[0] = word.0 as u16;
            out[1] = (word.0 >> 16) as u16;
        }
        device.write(&mut memory, GPU_COMMAND_COUNT, (commands.len() - 1) as u16);
        device.write(&mut memory, GPU_COMMAND_START, (0x40000u32 / 128) as u16);
        device.finish_worker(&mut memory);
        assert!(!device.busy());
        assert_eq!(
            device.read(&mut memory, GPU_STATUS),
            GPU_STATUS_TRANSPORT_ERROR
        );
        assert_eq!(device.last_effects().target, Some([0x400000, 0x480000]));
        assert_eq!(
            device.last_effects().written_bytes,
            Some((0x400000, 0x432000))
        );
        assert_eq!(device.last_error().unwrap().effects, device.last_effects());
        assert_eq!(device.last_error().unwrap().byte_pc, 24);
        assert!(memory[0x400000 / 2..0x432000 / 2]
            .iter()
            .all(|&value| value == 0x1357));
        assert_eq!(memory[0x480000 / 2], 0xa55a);
    }
    #[test]
    fn functional_failure_retires_with_sticky_error_and_exact_diagnostic() {
        let mut device = GpuDevice::functional();
        let mut memory = vec![0; 64];
        memory[1] = 0x3000; // Unbound native DRAW must fail, never become a no-op.
        device.write(&mut memory, GPU_COMMAND_COUNT, 0);
        device.write(&mut memory, GPU_COMMAND_START, 0);
        assert!(!device.busy());
        assert!(device.take_submission().is_none());
        let error = device.last_error().unwrap();
        assert_eq!(error.byte_pc, 0);
        assert_eq!(error.word, 0x30000000);
        for _ in 0..4 {
            assert_eq!(
                device.read(&mut memory, GPU_STATUS),
                GPU_STATUS_TRANSPORT_ERROR
            );
        }
    }
    #[test]
    fn single_cb_lifetime_and_read_without_ack() {
        let mut device = GpuDevice::default();
        let mut memory = [];
        for error in [false, true] {
            device.write(&mut memory, GPU_COMMAND_COUNT, 92);
            assert_eq!(device.read(&mut memory, GPU_STATUS), 0);
            device.write(&mut memory, GPU_COMMAND_START, 0x800);
            for _ in 0..4 {
                assert_eq!(device.read(&mut memory, GPU_STATUS), 1);
            }
            let submission = device.take_submission().unwrap();
            assert_eq!(submission, DeviceSubmission::new(0x40000, 372).unwrap());
            assert!(device.busy());
            device.complete(error);
            for _ in 0..4 {
                assert_eq!(
                    device.read(&mut memory, GPU_STATUS),
                    if error { 2 } else { 0 }
                );
            }
        }
        assert_eq!(device.read(&mut memory, 0), 0);
    }
}
