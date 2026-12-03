use super::*;

#[test]
fn nonzero_signal_types_retire_as_events() {
    let mut program = vec![];
    program.extend(load_immediate16(1, 0x77));
    program.extend([signal(1, 1), signal(1, 15), move_register(0, 1), halt()]);
    let mut machine = CpuV3Sim::default();
    machine.load_program(0, &program).unwrap();
    // Each nonzero SIGNAL surfaces exactly once at its retirement edge and
    // execution continues; step() observes the events, run() ignores them.
    assert_eq!(machine.step(), Ok(StepOutcome::Running));
    assert_eq!(machine.step(), Ok(StepOutcome::Running));
    assert_eq!(
        machine.step(),
        Ok(StepOutcome::Signaled(SignalEvent {
            signal_type: 1,
            value: 0x77
        }))
    );
    assert_eq!(machine.retired_words(), 3);
    assert_eq!(
        machine.step(),
        Ok(StepOutcome::Signaled(SignalEvent {
            signal_type: 15,
            value: 0x77
        }))
    );

    let mut machine = CpuV3Sim::default();
    machine.load_program(0, &program).unwrap();
    assert_eq!(
        machine.run(16).unwrap(),
        RunOutcome::Halted {
            steps: 6,
            signal: 0x77
        }
    );
    assert_eq!(machine.retired_words(), 6);
}

#[test]
fn signal_type_zero_latches_the_selected_register() {
    // HALT is SIGNAL r0, 0; a nonzero source register halts with its value.
    let mut program = vec![];
    program.extend(load_immediate16(1, 0x1234));
    program.extend([signal(1, 0)]);
    let mut machine = CpuV3Sim::default();
    machine.load_program(0, &program).unwrap();
    assert_eq!(
        machine.run(8).unwrap(),
        RunOutcome::Halted {
            steps: 3,
            signal: 0x1234
        }
    );
    // After the halt the same latched signal is re-reported.
    assert_eq!(machine.step(), Ok(StepOutcome::Halted { signal: 0x1234 }));
}

#[test]
fn device_instructions_route_to_an_attached_device() {
    let mut machine = CpuV3Sim::default();
    machine
        .load_program(0, &device_round_trip_program())
        .unwrap();
    machine.attach_device(2, Box::new(EchoDevice { channels: [0; 16] }));
    assert_eq!(
        machine.run(16).unwrap(),
        RunOutcome::Halted {
            steps: 5,
            signal: 0x1234,
        }
    );
    let device: &EchoDevice = machine.device(2).unwrap();
    assert_eq!(device.channels[3], 0x1234);
    // Device traffic never aliases an ordinary physical memory word.
    assert_eq!(machine.memory(0xff23), 0);
}

#[test]
fn unconnected_device_reads_zero_and_writes_are_ignored() {
    let mut machine = CpuV3Sim::default();
    machine
        .load_program(0, &device_round_trip_program())
        .unwrap();
    assert_eq!(
        machine.run(16).unwrap(),
        RunOutcome::Halted {
            steps: 5,
            signal: 0,
        }
    );
    assert_eq!(machine.memory(0xff23), 0);
}

struct PendingMemoryWrite {
    envelope: CpuMemoryWriteEnvelope,
    value: Word,
    synchronized_by: Option<CpuMemoryAccess>,
}

impl Device for PendingMemoryWrite {
    fn read(&mut self, _memory: &mut [Word], _channel: u8) -> Word {
        Word::from(self.envelope.get().is_some())
    }

    fn write(&mut self, _memory: &mut [Word], _channel: u8, _value: Word) {}

    fn read_for_watch(&mut self, memory: &mut [Word], channel: u8, expected: Word) -> Word {
        if channel == 2 && expected == 1 {
            self.before_cpu_memory_access(memory, CpuMemoryAccess::Fence);
        }
        self.read(memory, channel)
    }

    fn before_cpu_memory_access(&mut self, memory: &mut [Word], access: CpuMemoryAccess) {
        if let Some((start, end)) = self.envelope.take() {
            self.synchronized_by = Some(access);
            memory[start..end].fill(self.value);
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn guard_pending_write(machine: &mut CpuV3Sim, start: usize, words: usize, value: Word) {
    let envelope = Rc::new(Cell::new(Some((start, start + words))));
    machine.attach_device(
        4,
        Box::new(PendingMemoryWrite {
            envelope: Rc::clone(&envelope),
            value,
            synchronized_by: None,
        }),
    );
    machine.set_memory_guard_device(4, Some(envelope));
}

#[test]
fn removing_a_memory_guard_retires_its_pending_output() {
    let mut machine = CpuV3Sim::with_physical_memory_words(0x400);
    guard_pending_write(&mut machine, 0x200, 1, 0x1234);
    machine.attach_device(4, Box::<DmaTestDevice>::default());
    assert_eq!(machine.memory(0x200), 0x1234);
    assert!(machine.memory_guard.is_none());

    guard_pending_write(&mut machine, 0x201, 1, 0x5678);
    assert!(machine.take_device(4).is_some());
    assert_eq!(machine.memory(0x201), 0x5678);
    assert!(machine.memory_guard.is_none());
}

#[test]
fn pending_memory_write_is_ordered_before_scalar_access_and_instruction_fetch() {
    let mut machine = CpuV3Sim::with_physical_memory_words(0x9000);
    machine.data_segments[0] = 2;
    machine.registers[1] = 0x0200;
    machine
        .load_program(0, &[load(2, 1, 0), store(2, 1, 0), nop()])
        .unwrap();

    guard_pending_write(&mut machine, 0x8200, 1, 0x1234);
    machine.step().unwrap();
    assert_eq!(machine.register(2), Some(0x1234));

    guard_pending_write(&mut machine, 0x8200, 1, 0x5678);
    machine.step().unwrap();
    assert_eq!(
        machine.physical_memory(PhysicalWordAddress::new(0x8200)),
        0x1234
    );

    guard_pending_write(&mut machine, 2, 1, halt());
    assert_eq!(machine.step(), Ok(StepOutcome::Halted { signal: 0 }));
}

#[test]
fn pending_memory_write_is_ordered_for_line_copy_and_fpu_memory_beats() {
    let mut machine = CpuV3Sim::with_physical_memory_words(0x400);
    machine.registers[1] = 0x100;
    machine.registers[2] = 0x200;
    let fld = fpu_aux(FpuAuxKind::IntegerRegister, 2, 0, 0, FpuAuxSubop::Fld, 1);
    let fst = fpu_aux(FpuAuxKind::IntegerRegister, 2, 0, 0, FpuAuxSubop::Fst, 1);
    machine
        .load_program(
            0,
            &[
                line_copy(1, 2),
                line_copy(1, 2),
                fld[0],
                fld[1],
                fst[0],
                fst[1],
            ],
        )
        .unwrap();

    // A write to the last word of the source line is visible to the copy.
    guard_pending_write(&mut machine, 0x10f, 1, 0x1234);
    machine.step().unwrap();
    assert_eq!(machine.memory(0x20f), 0x1234);

    // A write to the last word of the destination loses to the later copy.
    guard_pending_write(&mut machine, 0x20f, 1, 0x5678);
    machine.step().unwrap();
    assert_eq!(machine.memory(0x20f), 0x1234);

    // The guard also covers both halves of each lane in a vector transfer.
    guard_pending_write(&mut machine, 0x203, 1, 0x789a);
    machine.step().unwrap();
    assert_eq!(machine.fpu_register(1), Some(0x789a_0000));

    guard_pending_write(&mut machine, 0x203, 1, 0x5678);
    machine.step().unwrap();
    assert_eq!(machine.memory(0x203), 0x789a);
}

#[derive(Default)]
struct DmaTestDevice {
    watch: Option<(u8, u8, Word)>,
}

impl Device for DmaTestDevice {
    fn read(&mut self, memory: &mut [Word], channel: u8) -> Word {
        if channel == 1 {
            memory[0x200]
        } else {
            0
        }
    }

    fn write(&mut self, memory: &mut [Word], channel: u8, value: Word) {
        if channel == 1 {
            memory[0x200] = value;
        }
    }

    fn accesses_physical_memory(&self, channel: u8, _write: bool) -> bool {
        channel == 1
    }

    fn cpu_hold_watch(&self) -> Option<(u8, u8, Word)> {
        self.watch
    }

    fn observe_cpu_hold(&mut self, value: Word) {
        if self.watch.is_some_and(|(_, _, expected)| value != expected) {
            self.watch = None;
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[test]
fn register_polls_continue_and_other_devices_order_their_memory_access() {
    let mut machine = CpuV3Sim::with_physical_memory_words(0x400);
    machine
        .load_program(
            0,
            &[
                device_receive(1, 4, 2),
                device_receive(1, 3, 0),
                device_receive(1, 4, 2),
                device_receive(2, 3, 1),
                device_send(2, 3, 1),
            ],
        )
        .unwrap();
    machine.attach_device(3, Box::<DmaTestDevice>::default());
    guard_pending_write(&mut machine, 0x200, 1, 0x1234);

    machine.run(3).unwrap();
    assert_eq!(machine.register(1), Some(1));
    assert_eq!(machine.memory(0x200), 0);
    machine.step().unwrap();
    assert_eq!(machine.register(2), Some(0x1234));

    guard_pending_write(&mut machine, 0x200, 1, 0x5678);
    machine.step().unwrap();
    assert_eq!(machine.memory(0x200), 0x1234);
    assert_eq!(
        machine
            .device::<PendingMemoryWrite>(4)
            .unwrap()
            .synchronized_by,
        Some(CpuMemoryAccess::Device(DeviceMemoryAccess {
            device: 3,
            channel: 1,
            write: true
        })),
    );
}

#[test]
fn active_device_watch_passes_its_expected_value_without_retiring_instructions() {
    let mut machine = CpuV3Sim::with_physical_memory_words(0x400);
    machine.load_program(0, &[halt()]).unwrap();
    machine.attach_device(
        3,
        Box::new(DmaTestDevice {
            watch: Some((4, 2, 1)),
        }),
    );
    guard_pending_write(&mut machine, 0x200, 1, 0x1234);

    assert_eq!(machine.step(), Ok(StepOutcome::Running));
    assert_eq!(machine.retired_words(), 0);
    assert_eq!(machine.memory(0x200), 0x1234);
    assert_eq!(machine.step(), Ok(StepOutcome::Halted { signal: 0 }));
}
