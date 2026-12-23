//! Functional Tang Nano 20K system simulator.
//!
//! This composes the architecture-only [`CpuV3Sim`] with board-level device
//! models. It deliberately does not model RTL timing, caches, or arbitration.

use crate::boot::{SystemControlDevice, SYSTEM_CONTROL_DEVICE};
use crate::display::render_framebuffer_at;
use crate::input_device::{ControllerSnapshot, InputSnapshotDevice, INPUT_DEVICE};
use crate::{
    CpuV3Sim, DisplayDevice, Fault, GpuDevice, RunOutcome, StepOutcome, DISPLAY_DEVICE,
    FRAMEBUFFER_HEIGHT, FRAMEBUFFER_WIDTH, GPU_DEVICE,
};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VBlankMode {
    /// Frame-index reads never pause the CPU; the host advances vblank explicitly.
    #[default]
    Manual,
    /// A repeated frame-index read or pending swap yields to a host vblank event.
    PauseOnFrameIndexWait,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisplayState {
    pub active_base: u32,
    pub frame_index: u16,
    pub swap_pending: bool,
    /// A display wait or pending swap needs an explicit host vblank event.
    pub waiting_for_vblank: bool,
}

pub struct CpuV3SystemSim {
    cpu: CpuV3Sim,
    vblank_mode: VBlankMode,
    host_submicro_nanos: u16,
}

impl Default for CpuV3SystemSim {
    fn default() -> Self {
        Self::new(VBlankMode::Manual)
    }
}

impl CpuV3SystemSim {
    /// Copy a settled board checkpoint with independent memory and devices.
    pub fn fork_quiescent(&self) -> Result<Self, &'static str> {
        if self.gpu().busy()
            || self.waiting_for_vblank()
            || self.blocked_on_vblank()
            || self.display().swap_pending()
        {
            return Err("checkpoint has pending GPU or display work");
        }
        let control = self
            .cpu
            .device::<SystemControlDevice>(SYSTEM_CONTROL_DEVICE)
            .ok_or("checkpoint has no system control")?;
        if control.active_watch().is_some() {
            return Err("checkpoint has an active system watch");
        }
        let input = self
            .cpu
            .device::<InputSnapshotDevice>(INPUT_DEVICE)
            .ok_or("checkpoint has no input device")?;
        let observation = self
            .cpu
            .device::<crate::ObservationDevice>(7)
            .ok_or("checkpoint has no observation device")?;
        let mut cpu = self.cpu.fork_without_devices();
        cpu.attach_device(SYSTEM_CONTROL_DEVICE, Box::new(control.clone()));
        cpu.attach_device(DISPLAY_DEVICE, Box::new(self.display().clone()));
        Self::attach_gpu(&mut cpu, self.gpu().clone());
        cpu.attach_device(INPUT_DEVICE, Box::new(input.clone()));
        cpu.attach_device(7, Box::new(observation.clone()));
        Ok(Self {
            cpu,
            vblank_mode: self.vblank_mode,
            host_submicro_nanos: self.host_submicro_nanos,
        })
    }

    pub fn new(vblank_mode: VBlankMode) -> Self {
        Self::with_cpu(CpuV3Sim::default(), vblank_mode)
    }

    /// Functional cold boot of the same fixed CSEG7 image as the FPGA loader.
    /// `memory_seed` makes the static-zero responsibility explicit in tests.
    pub fn from_single_flash(
        package: &[u8],
        memory_seed: u16,
        vblank_mode: VBlankMode,
    ) -> Result<Self, crate::boot::SingleBootError> {
        let mut cpu = CpuV3Sim::with_initial_code_segment(1 << 22, 7);
        cpu.physical_memory_mut().fill(memory_seed);
        crate::boot::install_single_application(package, cpu.physical_memory_mut())?;
        Ok(Self::with_cpu(cpu, vblank_mode))
    }

    fn with_cpu(mut cpu: CpuV3Sim, vblank_mode: VBlankMode) -> Self {
        cpu.attach_device(SYSTEM_CONTROL_DEVICE, Box::<SystemControlDevice>::default());
        cpu.attach_device(
            DISPLAY_DEVICE,
            Box::new(DisplayDevice::with_pause_on_frame_index_wait(
                vblank_mode == VBlankMode::PauseOnFrameIndexWait,
            )),
        );
        cpu.attach_device(GPU_DEVICE, Box::<GpuDevice>::default());
        cpu.attach_device(INPUT_DEVICE, Box::<InputSnapshotDevice>::default());
        cpu.attach_device(7, Box::<crate::ObservationDevice>::default());
        Self {
            cpu,
            vblank_mode,
            host_submicro_nanos: 0,
        }
    }

    pub fn cpu(&self) -> &CpuV3Sim {
        &self.cpu
    }

    /// Select synchronous GPU execution before starting an application.
    /// The default remains control-only for Prepared captures and protocol peers.
    pub fn with_functional_gpu(mut self) -> Self {
        assert!(!self.gpu().busy(), "cannot replace an active GPU executor");
        Self::attach_gpu(&mut self.cpu, GpuDevice::functional());
        self
    }

    /// Select a host worker and capture the device input at each accepted START.
    pub fn with_parallel_functional_gpu(mut self) -> Self {
        assert!(!self.gpu().busy(), "cannot replace an active GPU executor");
        Self::attach_gpu(&mut self.cpu, GpuDevice::functional_worker());
        self
    }

    fn attach_gpu(cpu: &mut CpuV3Sim, gpu: GpuDevice) {
        let envelope = gpu.worker_write_envelope();
        cpu.attach_device(GPU_DEVICE, Box::new(gpu));
        if let Some(envelope) = envelope {
            cpu.set_memory_guard_device(GPU_DEVICE, Some(envelope));
        }
    }

    pub fn gpu_parallel_stats(&self) -> Option<&crate::GpuWorkerStats> {
        self.gpu().worker_stats()
    }

    /// Retire all device writes before a host checkpoint or unrestricted access.
    pub fn sync_gpu(&mut self) {
        self.cpu.fence_memory_guard();
    }

    pub fn cpu_mut(&mut self) -> &mut CpuV3Sim {
        self.sync_gpu();
        &mut self.cpu
    }

    pub fn vblank_mode(&self) -> VBlankMode {
        self.vblank_mode
    }

    /// Explicit, microsecond-quantized host time, independent of CPU execution.
    pub fn advance_host_time(&mut self, elapsed: Duration) {
        let nanos = elapsed.as_nanos() + u128::from(self.host_submicro_nanos);
        self.host_submicro_nanos = (nanos % 1000) as u16;
        let mut micros = nanos / 1000;
        let clock = self
            .cpu
            .device::<SystemControlDevice>(SYSTEM_CONTROL_DEVICE)
            .expect("system control device must remain attached");
        // One whole millisecond-counter period also saturates the interval.
        // Reduce arbitrarily long host pauses without truncation or a large loop.
        const PERIOD_US: u128 = 65_536_000;
        if micros >= PERIOD_US {
            clock.advance_microseconds(PERIOD_US as u32);
            micros %= PERIOD_US;
        }
        clock.advance_microseconds(micros as u32);
    }

    pub fn publish_input(&mut self, snapshot: Option<ControllerSnapshot>) {
        self.cpu
            .device::<InputSnapshotDevice>(INPUT_DEVICE)
            .expect("input snapshot device must remain attached")
            .publish(snapshot);
    }

    pub fn step(&mut self) -> Result<StepOutcome, Fault> {
        self.cpu.step()
    }
    /// Observe an actual CPU write before the same functional device consumes it.
    pub fn step_observing(
        &mut self,
        before_write: impl FnMut(cpu_v3::DeviceWrite, &[u16]) -> bool,
    ) -> Result<Option<StepOutcome>, Fault> {
        self.cpu.step_observing(before_write)
    }

    pub fn run(&mut self, maximum_steps: usize) -> Result<RunOutcome, Fault> {
        for steps in 0..maximum_steps {
            if self.waiting_for_vblank() {
                return Ok(RunOutcome::StepLimit { steps });
            }
            if let StepOutcome::Halted { signal } = self.step()? {
                return Ok(RunOutcome::Halted {
                    steps: steps + 1,
                    signal,
                });
            }
        }
        Ok(RunOutcome::StepLimit {
            steps: maximum_steps,
        })
    }

    /// Advances one display vblank and reports whether it published a swap.
    pub fn advance_vblank(&mut self) -> bool {
        if let Some(base) = self.display().pending_framebuffer() {
            self.cpu
                .synchronize_memory_range(base as usize, crate::FRAMEBUFFER_SLOT_WORDS as usize);
        }
        self.display().advance_frame()
    }

    /// PCM16 stereo for this refresh. Sample before advancing VBlank.
    pub fn audio_refresh(&self) -> [[i16; 2]; 800] {
        self.display().mix_refresh(self.cpu.physical_memory_slice())
    }

    pub fn display_state(&self) -> DisplayState {
        let display = self.display();
        DisplayState {
            active_base: display.active_base(),
            frame_index: display.frame_index(),
            swap_pending: display.swap_pending(),
            waiting_for_vblank: self.waiting_for_vblank(),
        }
    }

    pub fn waiting_for_vblank(&self) -> bool {
        self.display().waiting_for_vblank()
            || (self.vblank_mode == VBlankMode::PauseOnFrameIndexWait
                && (self.display().swap_pending() || self.blocked_on_vblank()))
    }

    /// CPU execution is held on an unchanged Display frame/Pending watch.
    /// A host may yield its remaining instruction work budget to its next
    /// explicit event. This does not advance time, clocks or the frame itself.
    pub fn blocked_on_vblank(&self) -> bool {
        self.cpu
            .device::<SystemControlDevice>(SYSTEM_CONTROL_DEVICE)
            .and_then(SystemControlDevice::active_watch)
            .is_some_and(|(device, channel, expected)| {
                device == DISPLAY_DEVICE && self.display().watch_needs_vblank(channel, expected)
            })
    }

    /// Read the front buffer after synchronizing any outstanding writes to its slot.
    pub fn synchronize_active_framebuffer(&mut self) {
        if self.display().front_valid() {
            let base = self.display().active_base();
            self.cpu
                .synchronize_memory_range(base as usize, crate::FRAMEBUFFER_SLOT_WORDS as usize);
        }
    }

    pub fn render_active_framebuffer_synced(&mut self) -> Vec<u32> {
        self.synchronize_active_framebuffer();
        self.render_active_framebuffer()
    }

    /// Snapshot of published display memory. Live scanout uses the synced entry.
    pub fn render_active_framebuffer(&self) -> Vec<u32> {
        if self.display().front_valid() {
            render_framebuffer_at(&self.cpu, self.display().active_base())
        } else {
            vec![0; FRAMEBUFFER_WIDTH as usize * FRAMEBUFFER_HEIGHT as usize]
        }
    }

    pub const fn framebuffer_dimensions() -> (usize, usize) {
        (FRAMEBUFFER_WIDTH as usize, FRAMEBUFFER_HEIGHT as usize)
    }

    fn display(&self) -> &DisplayDevice {
        self.cpu
            .device::<DisplayDevice>(DISPLAY_DEVICE)
            .expect("CpuV3SystemSim display device must remain attached")
    }

    /// Read-only access to the GPU device model, e.g. for test assertions.
    pub fn gpu(&self) -> &GpuDevice {
        self.cpu
            .device::<GpuDevice>(GPU_DEVICE)
            .expect("CpuV3SystemSim GPU device must remain attached")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::{CACHE_MAINTENANCE_STATUS, CACHE_MAINTENANCE_STATUS_SUCCESS};
    use crate::{
        device_receive, device_send, halt, PhysicalWordAddress, DISPLAY_CONTROL,
        DISPLAY_FRAMEBUFFER_HIGH, DISPLAY_FRAMEBUFFER_LOW, DISPLAY_FRAME_INDEX, DISPLAY_NEXT_SWAP,
        FRAMEBUFFER_A_BASE_WORD, FRAMEBUFFER_B_BASE_WORD,
    };

    #[test]
    fn system_devices_are_attached() {
        let sim = CpuV3SystemSim::default();
        assert!(sim
            .cpu()
            .device::<SystemControlDevice>(SYSTEM_CONTROL_DEVICE)
            .is_some());
        assert!(sim.cpu().device::<DisplayDevice>(DISPLAY_DEVICE).is_some());
        assert!(sim.cpu().device::<GpuDevice>(GPU_DEVICE).is_some());
    }

    #[test]
    fn manual_vblank_applies_a_pending_swap() {
        let mut sim = CpuV3SystemSim::default();
        let program = [
            device_send(1, DISPLAY_DEVICE, DISPLAY_FRAMEBUFFER_LOW),
            device_send(2, DISPLAY_DEVICE, DISPLAY_FRAMEBUFFER_HIGH),
            device_send(3, DISPLAY_DEVICE, DISPLAY_CONTROL),
            halt(),
        ];
        let mut words = Vec::new();
        words.extend(crate::load_immediate16(1, FRAMEBUFFER_B_BASE_WORD as u16));
        words.extend(crate::load_immediate16(
            2,
            (FRAMEBUFFER_B_BASE_WORD >> 16) as u16,
        ));
        words.extend(crate::load_immediate16(3, DISPLAY_NEXT_SWAP));
        words.extend(program);
        sim.cpu_mut().load_program(0, &words).unwrap();
        assert!(matches!(sim.run(16), Ok(RunOutcome::Halted { .. })));
        assert_eq!(
            sim.display_state(),
            DisplayState {
                active_base: FRAMEBUFFER_A_BASE_WORD,
                frame_index: 0,
                swap_pending: true,
                waiting_for_vblank: false,
            }
        );
        assert!(sim.advance_vblank());
        assert_eq!(sim.display_state().active_base, FRAMEBUFFER_B_BASE_WORD);
        assert_eq!(sim.display_state().frame_index, 1);
        assert!(!sim.display_state().swap_pending);
    }

    #[test]
    fn vblank_retires_only_writes_to_the_requested_color_slot() {
        use gpu_v2::system::vliw_command::{self as abi, Command, DeviceSubmission};
        let mut sim = CpuV3SystemSim::default().with_parallel_functional_gpu();
        let destination = FRAMEBUFFER_B_BASE_WORD;
        let cb = 0x4000;
        let args = 0x5000;
        let source = 0x6000;
        let commands = [
            Command::wait(false, true),
            Command::FLUSH,
            Command::dma_local(args, 264, 32).unwrap(),
            Command::wait(true, false),
            Command::memcpy(264).unwrap(),
            Command::END,
        ];
        let submission = DeviceSubmission::new(cb, commands.len() as u32 * 4).unwrap();
        let memory = sim.cpu_mut().physical_memory_mut();
        for (index, bytes) in abi::memcpy_params(source, destination * 2, 512)
            .unwrap()
            .chunks_exact(2)
            .enumerate()
        {
            memory[args as usize / 2 + index] = u16::from_le_bytes([bytes[0], bytes[1]]);
        }
        for (index, command) in commands.iter().enumerate() {
            memory[cb as usize / 2 + index * 2] = command.0 as u16;
            memory[cb as usize / 2 + index * 2 + 1] = (command.0 >> 16) as u16;
        }
        memory[source as usize / 2] = 0xf800;
        let mut program = Vec::new();
        for (device, channel, value) in [
            (
                GPU_DEVICE,
                crate::GPU_COMMAND_COUNT,
                submission.count_minus_one,
            ),
            (GPU_DEVICE, crate::GPU_COMMAND_START, submission.base_sector),
            (DISPLAY_DEVICE, DISPLAY_FRAMEBUFFER_LOW, destination as u16),
            (
                DISPLAY_DEVICE,
                DISPLAY_FRAMEBUFFER_HIGH,
                (destination >> 16) as u16,
            ),
            (DISPLAY_DEVICE, DISPLAY_CONTROL, DISPLAY_NEXT_SWAP),
        ] {
            program.extend(crate::load_immediate16(1, value));
            program.push(device_send(1, device, channel));
        }
        program.push(halt());
        sim.cpu_mut().load_program(0, &program).unwrap();
        assert!(matches!(sim.run(32), Ok(RunOutcome::Halted { .. })));
        assert!(sim.gpu().busy());
        assert!(sim
            .render_active_framebuffer_synced()
            .iter()
            .all(|p| *p == 0));
        assert!(sim.gpu().busy());
        assert!(sim.advance_vblank());
        assert!(!sim.gpu().busy());
        assert_eq!(sim.render_active_framebuffer_synced()[0], 0xff0000);
        assert_eq!(sim.gpu_parallel_stats().unwrap().merged_words, 256);
    }

    #[test]
    fn pause_mode_stops_at_a_frame_index_wait() {
        let mut sim = CpuV3SystemSim::new(VBlankMode::PauseOnFrameIndexWait);
        let mut program = Vec::new();
        program.extend(crate::load_immediate16(
            1,
            crate::boot::sysctl_watch_target(DISPLAY_DEVICE, DISPLAY_FRAME_INDEX),
        ));
        program.extend([
            device_send(1, SYSTEM_CONTROL_DEVICE, crate::boot::SYSCTL_WATCH_TARGET),
            device_send(2, SYSTEM_CONTROL_DEVICE, crate::boot::SYSCTL_WATCH_EXPECTED),
            halt(),
        ]);
        sim.cpu_mut().load_program(0, &program).unwrap();
        assert_eq!(sim.run(16), Ok(RunOutcome::StepLimit { steps: 4 }));
        assert_eq!(sim.cpu().register(1), Some(3));
        assert_eq!(sim.cpu().register(2), Some(0));
        assert!(sim.waiting_for_vblank());
        assert!(!sim.advance_vblank());
        assert!(matches!(sim.run(16), Ok(RunOutcome::Halted { .. })));
        assert_eq!(sim.display_state().frame_index, 1);
    }

    #[test]
    fn system_control_and_framebuffer_render_are_functional() {
        let mut sim = CpuV3SystemSim::default();
        let mut program = vec![device_receive(
            1,
            SYSTEM_CONTROL_DEVICE,
            CACHE_MAINTENANCE_STATUS,
        )];
        program.extend(crate::load_immediate16(2, 0));
        program.extend(crate::load_immediate16(3, 0x20));
        program.extend(crate::load_immediate16(4, 1));
        program.extend([
            device_send(2, DISPLAY_DEVICE, DISPLAY_FRAMEBUFFER_LOW),
            device_send(3, DISPLAY_DEVICE, DISPLAY_FRAMEBUFFER_HIGH),
            device_send(4, DISPLAY_DEVICE, DISPLAY_CONTROL),
            halt(),
        ]);
        sim.cpu_mut().load_program(0, &program).unwrap();
        assert!(matches!(sim.run(16), Ok(RunOutcome::Halted { .. })));
        assert_eq!(
            sim.cpu().register(1),
            Some(CACHE_MAINTENANCE_STATUS_SUCCESS)
        );

        let base = PhysicalWordAddress::new(FRAMEBUFFER_A_BASE_WORD);
        sim.cpu_mut().physical_memory_mut()[base.get() as usize] = 0xf800;
        sim.cpu_mut().physical_memory_mut()[base.get() as usize + 1] = 0x07e0;
        assert!(sim.render_active_framebuffer().iter().all(|p| *p == 0));
        assert!(sim.advance_vblank());
        let pixels = sim.render_active_framebuffer();
        assert_eq!(
            pixels.len(),
            crate::FRAMEBUFFER_WIDTH as usize * crate::FRAMEBUFFER_HEIGHT as usize
        );
        assert_eq!(pixels[0], 0xff0000);
        assert_eq!(pixels[1], 0x00ff00);
    }
}
