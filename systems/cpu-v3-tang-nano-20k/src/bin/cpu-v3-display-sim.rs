//! Host display simulator consuming an explicit, already built CB06 package.

use cpu_v3::StepOutcome;
use cpu_v3_tang_nano_20k::display::{render_frame_at, write_ppm};
#[cfg(feature = "display-window")]
use cpu_v3_tang_nano_20k::display::{ACTIVE_DISPLAY_CONFIG, HDMI_HEIGHT, HDMI_WIDTH};
use cpu_v3_tang_nano_20k::host_io::{HostIo, RealtimeHostIo, XInputProfile, XInputSource};
use cpu_v3_tang_nano_20k::system_emu::{CpuV3SystemEmu, DeviceWrite};
use cpu_v3_tang_nano_20k::system_sim::{CpuV3SystemSim, VBlankMode};
#[cfg(feature = "display-window")]
use cpu_v3_tang_nano_20k::{
    host_io::ControllerSource,
    input_device::{ControllerSnapshot, InputMode},
};
use cpu_v3_tang_nano_20k::{DeviceSubmission, GPU_COMMAND_COUNT, GPU_COMMAND_START, GPU_DEVICE};
use cpu_v3_tang_nano_20k::{DISPLAY_CONTROL, DISPLAY_DEVICE, DISPLAY_NEXT_SWAP};
use std::io::{BufWriter, Write};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[path = "cpu-v3-display-sim/recording.rs"]
mod recording;
#[cfg(feature = "display-window")]
type PreviewWindow = minifb::Window;
#[cfg(not(feature = "display-window"))]
type PreviewWindow = ();

#[cfg(feature = "display-window")]
#[derive(Clone, Default)]
struct Keyboard(std::rc::Rc<std::cell::RefCell<KeyboardState>>);
#[cfg(not(feature = "display-window"))]
#[derive(Clone, Default)]
struct Keyboard;

#[cfg(feature = "display-window")]
const KEYBOARD_BUTTONS: &[(minifb::Key, u16)] = {
    use minifb::Key;
    &[
        (Key::Backspace, 0), // Select
        (Key::Enter, 3),     // Start
        (Key::W, 4),
        (Key::Up, 4),
        (Key::D, 5),
        (Key::Right, 5),
        (Key::S, 6),
        (Key::Down, 6),
        (Key::A, 7),
        (Key::Left, 7),
        (Key::LeftShift, 8), // L2
        (Key::R, 9),         // R2
        (Key::Q, 10),        // L1
        (Key::E, 11),        // R1
        (Key::T, 12),        // Triangle
        (Key::Space, 13),    // Circle
        (Key::F, 15),        // Square
    ]
};

#[cfg(feature = "display-window")]
#[derive(Default)]
struct KeyboardState {
    down: [bool; KEYBOARD_BUTTONS.len()],
    pressed_until: [Option<Instant>; KEYBOARD_BUTTONS.len()],
    escape: bool,
    bookmark: bool,
}

#[cfg(feature = "display-window")]
impl minifb::InputCallback for Keyboard {
    fn add_char(&mut self, _char: u32) {}

    fn set_key_state(&mut self, key: minifb::Key, down: bool) {
        let mut state = self.0.borrow_mut();
        if key == minifb::Key::Escape && down {
            state.escape = true;
        }
        if key == minifb::Key::F9 && down {
            state.bookmark = true;
        }
        if let Some(index) = KEYBOARD_BUTTONS.iter().position(|&(bound, _)| key == bound) {
            if down && !state.down[index] {
                // Preserve a press and release drained by one minifb update through
                // the next host input poll and 30 Hz game sample.
                state.pressed_until[index] = Some(Instant::now() + Duration::from_millis(50));
            }
            state.down[index] = down;
        }
    }
}

#[cfg(feature = "display-window")]
struct WindowInput {
    keyboard: Keyboard,
    xinput: Option<XInputSource>,
    tankracer: bool,
}

#[cfg(feature = "display-window")]
impl ControllerSource for WindowInput {
    fn poll(&mut self) -> Option<ControllerSnapshot> {
        let gamepad = self.xinput.as_mut().and_then(XInputSource::poll);
        let now = Instant::now();
        let state = self.keyboard.0.borrow();
        let mut held = 0;
        for (index, &(_, button)) in KEYBOARD_BUTTONS.iter().enumerate() {
            if state.down[index] || state.pressed_until[index].is_some_and(|until| now < until) {
                let button = if self.tankracer {
                    match button {
                        8 => 1,   // Shift -> L3 (horn)
                        9 => 12,  // R -> Triangle (rear view)
                        12 => 0,  // T -> Select (restart)
                        13 => 14, // Space -> Cross (fire)
                        _ => button,
                    }
                } else {
                    button
                };
                held |= 1 << button;
            }
        }
        if held == 0 {
            if let Some(snapshot) = gamepad {
                return Some(snapshot);
            }
        }
        let mut right_x = 128;
        if self.tankracer {
            let turret = held & ((1 << 10) | (1 << 11));
            right_x = match turret {
                1024 => 0,
                2048 => 255,
                _ => 128,
            };
            held &= !((1 << 10) | (1 << 11));
        }
        Some(ControllerSnapshot {
            mode: if self.tankracer {
                InputMode::Analog
            } else {
                InputMode::Digital
            },
            buttons_active_low: !held,
            left: [128; 2],
            right: [right_x, 128],
        })
    }
}

fn window_focus(window: &mut Option<PreviewWindow>, keyboard: &Keyboard) -> Option<bool> {
    #[cfg(feature = "display-window")]
    if let Some(window) = window {
        window.update();
        let mut state = keyboard.0.borrow_mut();
        let focused = window.is_active();
        if !focused {
            *state = KeyboardState::default();
        }
        if !window.is_open() || state.escape || window.is_key_down(minifb::Key::Escape) {
            return None;
        }
        return Some(focused);
    }
    #[cfg(not(feature = "display-window"))]
    let _ = (window, keyboard);
    Some(true)
}

enum CpuBackend {
    Instruction(Box<CpuV3SystemSim>),
    Native(Box<CpuV3SystemEmu>),
}
#[derive(Default)]
struct SubmissionPause {
    target: Option<usize>,
    seen: usize,
    count: Option<u16>,
    capture: Option<(DeviceWrite, Option<u16>, Vec<u16>)>,
    halt: Option<(u16, u16)>,
    fault_pc: Option<u16>,
    recording: bool,
    event: Option<DeviceWrite>,
}
impl SubmissionPause {
    fn observe(&mut self, write: DeviceWrite, memory: &[u16]) -> bool {
        if self.recording
            && ((write.device == GPU_DEVICE && write.channel == GPU_COMMAND_START)
                || (write.device == DISPLAY_DEVICE
                    && write.channel == DISPLAY_CONTROL
                    && write.value & DISPLAY_NEXT_SWAP != 0))
        {
            self.event = Some(write);
        }
        if write.device != GPU_DEVICE {
            return true;
        }
        if write.channel == GPU_COMMAND_COUNT {
            self.count = Some(write.value);
        }
        if write.channel == GPU_COMMAND_START {
            self.seen += 1;
            let count = self.count.take();
            if self.target == Some(self.seen) {
                self.capture = Some((write, count, memory.to_vec()));
                return false;
            }
        }
        true
    }
}
impl CpuBackend {
    fn frame_counters(&self, presentation: usize, advances: usize) -> serde_json::Value {
        let (retired, logic, native) = match self {
            Self::Instruction(s) => (s.cpu().retired_words(), None, None),
            Self::Native(s) => (
                s.core().retired_words() as u64,
                Some(s.cycles()),
                Some(s.native_cycles()),
            ),
        };
        serde_json::json!({"presentation":presentation,"cpu_advances":advances,
            "retired_words":retired,"logic_cycles":logic,"native_cycles":native})
    }
    fn host_event(&mut self, host: &mut HostIo, elapsed: Duration, focused: bool) {
        match self {
            Self::Instruction(s) => host.advance(s, elapsed, focused),
            Self::Native(s) => host.advance_input(s.as_mut(), elapsed, focused),
        }
    }
    fn realtime_input(&mut self, host: &mut RealtimeHostIo, focused: bool) {
        match self {
            Self::Instruction(s) => host.pump(s, focused),
            Self::Native(s) => host.pump_input(s.as_mut(), focused),
        }
    }
    fn step(&mut self, pause: &mut SubmissionPause) -> Result<Option<bool>, String> {
        match self {
            Self::Instruction(s) => {
                let pc = s.cpu().pc();
                let result = s.step_observing(|w, m| pause.observe(w, m)).map_err(|e| {
                    pause.fault_pc = Some(e.address);
                    format!("instruction CPU fault: {e:?}")
                })?;
                Ok(result.map(|outcome| {
                    if let StepOutcome::Halted { signal } = outcome {
                        pause.halt = Some((signal, pc));
                        true
                    } else {
                        false
                    }
                }))
            }
            Self::Native(s) => {
                let Some(o) = s.step_observing(|w, m| pause.observe(w, m)).map_err(|e| {
                    format!("native CPU fault at logic cycle {}: {e:?}", s.cycles())
                })?
                else {
                    return Ok(None);
                };
                if o.fault {
                    pause.fault_pc = Some(o.fault_pc as u16);
                    return Err(format!(
                        "native core fault {} at logic cycle {}, PC {:#06x}",
                        o.fault_code,
                        s.cycles(),
                        s.core().program_counter()
                    ));
                }
                if o.halted {
                    pause.halt = Some((o.halt_signal as u16, (o.pc as u16).wrapping_sub(1)));
                }
                Ok(Some(o.halted))
            }
        }
    }
    fn diagnostic_state(
        &self,
        halt: Option<(u16, u16)>,
        logical: Option<u16>,
        stack_top: u16,
        fault: Option<&str>,
        fault_pc: Option<u16>,
    ) -> serde_json::Value {
        let (pc, segment, dseg, registers) = match self {
            Self::Instruction(s) => (
                s.cpu().pc(),
                s.cpu().code_segment(),
                s.cpu().data_segments(),
                s.cpu().registers().to_owned(),
            ),
            Self::Native(s) => (
                s.core().program_counter(),
                s.core().segments().0,
                s.core().data_segments(),
                s.core().architectural_gprs(),
            ),
        };
        let read = |logical: u16, count: usize| -> Vec<u16> {
            let mut words = Vec::new();
            let mut address = usize::from(logical);
            while words.len() < count && address < 65536 {
                let chunk = (0x4000 - (address & 0x3fff)).min(count - words.len());
                let physical = (usize::from(dseg[address >> 14]) << 14) | (address & 0x3fff);
                let values = match self {
                    Self::Instruction(s) => s
                        .cpu()
                        .physical_memory_slice()
                        .get(physical..physical + chunk)
                        .map(|w| w.to_vec()),
                    Self::Native(s) => s.inspect_cpu_words(physical, chunk).ok(),
                };
                let Some(values) = values else {
                    break;
                };
                words.extend(values);
                address += chunk;
            }
            words
        };
        let sp = registers[13];
        let stack_count = usize::from(stack_top.saturating_sub(sp)).min(4096);
        serde_json::json!({"pc":pc,"code_segment":segment,"data_segments":dseg,
            "halt_signal":halt.map(|h|h.0),"halt_pc":halt.map(|h|h.1),"fault_words":logical.map(|l|read(l,16)).unwrap_or_default(),
            "sp":sp,"lr":registers[14],"stack_words":read(sp,stack_count),"stack_truncated":usize::from(stack_top.saturating_sub(sp))>stack_count,
            "cpu_fault":fault,"fault_pc":fault_pc,"gpu_error":self.gpu_error()})
    }
    fn gpu_error(&self) -> Option<String> {
        match self {
            Self::Instruction(s) => s.gpu().last_error().map(|e| format!("{e:?}")),
            Self::Native(s) => s.gpu().last_error().map(|e| format!("{e:?}")),
        }
    }
    fn vblank(&mut self) -> bool {
        match self {
            Self::Instruction(s) => s.advance_vblank(),
            Self::Native(s) => s.advance_vblank(),
        }
    }
    fn display_index(&self) -> u16 {
        match self {
            Self::Instruction(sim) => sim.display_state().frame_index,
            Self::Native(emu) => emu.display_state().frame_index,
        }
    }
    fn can_yield_vblank(&self) -> bool {
        // Only the architectural backend has an explicit host-event time base.
        // Native Device0 and memory need every clock; a CPU hold is insufficient
        // proof that those owners can be skipped.
        matches!(self, Self::Instruction(s) if s.blocked_on_vblank())
    }
    fn render(&mut self) -> Vec<u32> {
        match self {
            Self::Native(s) => s.render_frame(),
            Self::Instruction(s) => {
                s.synchronize_active_framebuffer();
                if s.cpu()
                    .device::<cpu_v3_tang_nano_20k::DisplayDevice>(
                        cpu_v3_tang_nano_20k::DISPLAY_DEVICE,
                    )
                    .is_some_and(cpu_v3_tang_nano_20k::DisplayDevice::front_valid)
                {
                    render_frame_at(s.cpu(), s.display_state().active_base)
                } else {
                    vec![
                        0;
                        cpu_v3_tang_nano_20k::display::HDMI_WIDTH
                            * cpu_v3_tang_nano_20k::display::HDMI_HEIGHT
                    ]
                }
            }
        }
    }
}

struct Options {
    vblank_fast_forward: bool,
    max_cpu_steps: Option<usize>,
    max_cpu_cycles: Option<usize>,
    native: bool,
    package: Option<PathBuf>,
    artifact: Option<PathBuf>,
    freeze_submit: Option<usize>,
    trace_submit: Option<usize>,
    stop_after_present: Option<usize>,
    output: PathBuf,
    frames: usize,
    audio_out: Option<std::path::PathBuf>,
    ppm: bool,
    window: bool,
    realtime: bool,
    paced: bool,
    keyboard: bool,
    tankracer: bool,
    record_tankracer: bool,
    replay_tankracer: Option<PathBuf>,
    parallel_gpu: bool,
    raster_threads: Option<usize>,
    wall_seconds: Option<u64>,
    host_tick_us: u32,
    xinput_slot: Option<u32>,
}

fn options() -> Result<Options, String> {
    let mut options = Options {
        vblank_fast_forward: true,
        max_cpu_steps: None,
        max_cpu_cycles: None,
        native: false,
        package: None,
        artifact: None,
        freeze_submit: None,
        trace_submit: None,
        stop_after_present: None,
        output: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/display-sim"),
        frames: 120,
        audio_out: None,
        ppm: false,
        window: false,
        realtime: false,
        paced: false,
        keyboard: false,
        tankracer: false,
        record_tankracer: false,
        replay_tankracer: None,
        parallel_gpu: false,
        raster_threads: None,
        wall_seconds: None,
        host_tick_us: 16_667,
        xinput_slot: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--no-vblank-fast-forward" => options.vblank_fast_forward = false,
            "--max-cpu-steps" => {
                options.max_cpu_steps = Some(
                    args.next()
                        .ok_or("--max-cpu-steps requires a value")?
                        .parse()
                        .map_err(|_| "invalid --max-cpu-steps")?,
                );
            }
            "--cpu-mode" => {
                options.native = match args.next().as_deref() {
                    Some("instruction") => false,
                    Some("native") => true,
                    _ => return Err("--cpu-mode requires instruction or native".into()),
                }
            }
            "--max-cpu-cycles" => {
                options.max_cpu_cycles = Some(
                    args.next()
                        .ok_or("--max-cpu-cycles requires a value")?
                        .parse()
                        .map_err(|_| "invalid --max-cpu-cycles")?,
                )
            }
            "--artifact" => {
                options.artifact =
                    Some(args.next().ok_or("--artifact requires a directory")?.into());
            }
            "--package" => {
                options.package = Some(args.next().ok_or("--package requires a path")?.into())
            }
            "--out-dir" => options.output = args.next().ok_or("--out-dir requires a path")?.into(),
            "--trace-submit" => {
                options.trace_submit = Some(
                    args.next()
                        .ok_or("--trace-submit requires a one-based index")?
                        .parse()
                        .map_err(|_| "invalid --trace-submit")?,
                );
            }
            "--freeze-submit" => {
                options.freeze_submit = Some(
                    args.next()
                        .ok_or("--freeze-submit requires a one-based index")?
                        .parse()
                        .map_err(|_| "invalid --freeze-submit")?,
                )
            }
            "--stop-after-present" => {
                options.stop_after_present = Some(
                    args.next()
                        .ok_or("--stop-after-present requires a count")?
                        .parse()
                        .map_err(|_| "invalid --stop-after-present")?,
                )
            }
            "--frames" => {
                options.frames = args
                    .next()
                    .ok_or("--frames requires a value")?
                    .parse()
                    .map_err(|_| "invalid --frames")?;
            }
            "--audio-out" => {
                options.audio_out = Some(args.next().ok_or("--audio-out requires a path")?.into())
            }
            "--ppm" => options.ppm = true,
            "--window" => {
                options.window = true;
                options.realtime = true;
            }
            "--realtime" => options.realtime = true,
            "--paced" => {
                options.paced = true;
                options.realtime = true;
            }
            "--keyboard" => options.keyboard = true,
            "--tankracer" => options.tankracer = true,
            "--record-tankracer" => options.record_tankracer = true,
            "--replay-tankracer" => {
                options.record_tankracer = true;
                options.replay_tankracer = Some(
                    args.next()
                        .ok_or("--replay-tankracer requires a .pad path")?
                        .into(),
                );
            }
            "--wall-seconds" => {
                options.wall_seconds = Some(
                    args.next()
                        .ok_or("--wall-seconds requires a value")?
                        .parse()
                        .map_err(|_| "invalid --wall-seconds")?,
                );
            }
            "--gpu-mode" => {
                options.parallel_gpu = match args.next().as_deref() {
                    Some("serial") => false,
                    Some("parallel") => true,
                    _ => return Err("--gpu-mode requires serial or parallel".into()),
                };
            }
            "--raster-threads" => {
                options.raster_threads = Some(
                    args.next()
                        .ok_or("--raster-threads requires a value")?
                        .parse()
                        .map_err(|_| "invalid --raster-threads")?,
                );
            }
            "--host-tick-us" => {
                options.host_tick_us = args
                    .next()
                    .ok_or("--host-tick-us requires a value")?
                    .parse()
                    .map_err(|_| "invalid --host-tick-us")?
            }
            "--xinput-slot" => {
                options.xinput_slot = Some(
                    args.next()
                        .ok_or("--xinput-slot requires a value")?
                        .parse()
                        .map_err(|_| "invalid --xinput-slot")?,
                );
                options.realtime = true;
            }
            _ => return Err(format!("unknown argument `{arg}`")),
        }
    }
    if options.native && options.max_cpu_steps.is_some()
        || !options.native && options.max_cpu_cycles.is_some()
    {
        return Err(
            "use --max-cpu-steps with instruction mode; --max-cpu-cycles with native mode".into(),
        );
    }
    if options.stop_after_present == Some(0) {
        return Err("--stop-after-present must be positive".into());
    }
    if options.stop_after_present.is_some() && options.freeze_submit.is_some() {
        return Err("choose --stop-after-present or --freeze-submit".into());
    }
    if options.trace_submit == Some(0) || (options.trace_submit.is_some() && options.native) {
        return Err("--trace-submit requires instruction mode and a one-based index".into());
    }
    if options.freeze_submit == Some(0) {
        return Err("--freeze-submit is one-based".into());
    }
    if options.max_cpu_steps == Some(0) || options.max_cpu_cycles == Some(0) || options.frames == 0
    {
        return Err("step and frame limits must be non-zero".into());
    }
    if options.host_tick_us == 0 || options.host_tick_us > 1_000_000 {
        return Err("--host-tick-us must be between 1 and 1000000".into());
    }
    if options.keyboard && !options.window {
        return Err("--keyboard requires --window".into());
    }
    if options.record_tankracer
        && (!options.tankracer || options.native || options.artifact.is_none())
    {
        return Err(
            "--record-tankracer requires --tankracer, instruction mode and --artifact".into(),
        );
    }
    if options.replay_tankracer.is_some() && (options.keyboard || options.xinput_slot.is_some()) {
        return Err("--replay-tankracer is the controller source for the replay".into());
    }
    if options.native && options.parallel_gpu {
        return Err("--gpu-mode parallel requires --cpu-mode instruction".into());
    }
    if options.raster_threads == Some(0) {
        return Err("--raster-threads must be positive".into());
    }
    if options
        .wall_seconds
        .is_some_and(|seconds| !options.paced || !(1..=7200).contains(&seconds))
    {
        return Err("--wall-seconds requires --paced and a value between 1 and 7200".into());
    }
    Ok(options)
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
fn run() -> Result<(), String> {
    if std::env::args()
        .skip(1)
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        println!("cpu-v3-display-sim --package EXISTING-CB06 [--cpu-mode instruction|native]\n  [--gpu-mode serial|parallel] [--raster-threads N]\n  [--frames N] [--max-cpu-steps N | --max-cpu-cycles N] [--out-dir DIR] [--ppm] [--audio-out PATH.wav|PATH.m4a|PATH.aac]\n  [--window] [--keyboard] [--xinput-slot 0..3] [--paced [--wall-seconds N]]\n  [--tankracer]  Tank Racer controller bindings and vblank title");
        println!("  [--trace-submit N]  write layout.pc for the instruction interval ending at GPU START N");
        println!("  [--record-tankracer | --replay-tankracer INPUT.pad] --artifact SNAPSHOT");
        return Ok(());
    }
    let options = options()?;
    if let Some(threads) = options.raster_threads {
        // Rayon reads this when creating the first functional raster pool.
        std::env::set_var("RAYON_NUM_THREADS", threads.to_string());
    }
    let package_path = options.package.as_ref().ok_or(
        "--package requires an existing CB06 image; build one with cpu-v3-app build APPLICATION --out NEW-DIRECTORY",
    )?;
    let package =
        std::fs::read(package_path).map_err(|e| format!("read application package: {e}"))?;
    std::fs::create_dir_all(&options.output).map_err(|e| e.to_string())?;
    let frozen_package = options.output.join("application.cb06");
    std::fs::write(&frozen_package, &package).map_err(|e| e.to_string())?;
    let diagnostics = options
        .artifact
        .as_ref()
        .map(|artifact| {
            cpu_v3_tang_nano_20k::runtime_diagnostics::RuntimeDiagnostics::new(
                artifact,
                &frozen_package,
                &options.output,
            )
        })
        .transpose()?;
    let mut audio = cpu_v3_tang_nano_20k::audio::Recorder::open(options.audio_out.as_deref())?;
    let mut system = if options.native {
        CpuBackend::Native(Box::new(
            CpuV3SystemEmu::from_single_flash(&package, 0xd00d, VBlankMode::Manual)
                .map_err(|e| format!("load native application: {e}"))?
                .with_functional_gpu(),
        ))
    } else {
        let instruction = CpuV3SystemSim::from_single_flash(&package, 0xd00d, VBlankMode::Manual)
            .map_err(|e| format!("load application: {e}"))?;
        CpuBackend::Instruction(Box::new(if options.parallel_gpu {
            instruction.with_parallel_functional_gpu()
        } else {
            instruction.with_functional_gpu()
        }))
    };
    let budget = if options.native {
        options.max_cpu_cycles
    } else {
        options.max_cpu_steps
    }
    .unwrap_or(5_000_000);
    let mut pause = SubmissionPause {
        target: options.freeze_submit,
        recording: options.record_tankracer,
        ..Default::default()
    };
    let mut recording = options
        .record_tankracer
        .then(|| {
            recording::Recording::open(
                options.artifact.as_ref().unwrap(),
                &options.output,
                options.replay_tankracer.as_deref(),
            )
        })
        .transpose()?;
    let started = Instant::now();

    let keyboard = Keyboard::default();
    #[cfg(feature = "display-window")]
    let mut window = if options.window {
        let title = if options.tankracer {
            "Tank Racer 20K".into()
        } else {
            format!(
                "CPU V3 400x240 framebuffer ({} HDMI preview)",
                ACTIVE_DISPLAY_CONFIG.name
            )
        };
        let mut window = minifb::Window::new(
            &title,
            HDMI_WIDTH,
            HDMI_HEIGHT,
            minifb::WindowOptions::default(),
        )
        .map_err(|error| format!("create display preview window: {error}"))?;
        if options.paced {
            window.limit_update_rate(None);
        }
        if options.keyboard {
            window.set_input_callback(Box::new(keyboard.clone()));
        }
        Some(window)
    } else {
        None
    };
    #[cfg(not(feature = "display-window"))]
    if options.window {
        return Err("--window requires --features display-window".into());
    }

    #[cfg(not(feature = "display-window"))]
    let mut window: Option<PreviewWindow> = None;
    let profile = if options.tankracer {
        XInputProfile::TankRacer
    } else {
        XInputProfile::Standard
    };
    let xinput = options
        .xinput_slot
        .map(|slot| XInputSource::with_profile(slot, profile))
        .transpose()
        .map_err(|error| error.to_string())?;
    #[cfg(feature = "display-window")]
    let io = if options.keyboard {
        HostIo::with_input(WindowInput {
            keyboard: keyboard.clone(),
            xinput,
            tankracer: options.tankracer,
        })
    } else {
        xinput.map(HostIo::with_input).unwrap_or_default()
    };
    #[cfg(not(feature = "display-window"))]
    let io = xinput.map(HostIo::with_input).unwrap_or_default();
    let mut realtime = options.realtime.then(|| RealtimeHostIo::new(io));
    // This explicit deterministic event schedule is independent of CPU progress.
    // The per-event CPU budget is a work limit, never a clock conversion.
    let mut deterministic = HostIo::default();
    let chunk = budget.div_ceil(options.frames);
    let mut pixels = Vec::new();
    let trace_after = options.trace_submit.map(|n| n - 1);
    let mut pcs = Vec::new();
    let mut executed = 0_usize;
    let mut halted = false;
    let mut cpu_fault = None;
    let mut samples = 0;
    let mut presented = 0;
    let mut last_present_index = system.display_index();
    #[cfg(feature = "display-window")]
    let mut title_vblanks = None;
    let mut frame_counters = vec![system.frame_counters(0, 0)];
    let mut vblank_yields = 0_usize;
    let mut focus_checked = Instant::now();
    let mut timer_pumped = focus_checked;
    let tick = Duration::from_micros(u64::from(options.host_tick_us));
    let mut deadline = focus_checked;
    let wall_limit = options.wall_seconds.map(Duration::from_secs);
    let mut paced_stop = None;
    'samples: for _ in 0..options.frames {
        let sample_start = Instant::now();
        if wall_limit.is_some_and(|limit| started.elapsed() >= limit) {
            paced_stop = Some("wall-limit");
            break;
        }
        deadline += tick;
        if deadline <= sample_start {
            deadline = sample_start + tick;
        }
        let Some(mut focused) = window_focus(&mut window, &keyboard) else {
            paced_stop = Some("window-closed");
            break;
        };
        if let Some(host) = realtime.as_mut() {
            system.realtime_input(host, focused);
        } else {
            system.host_event(
                &mut deterministic,
                Duration::from_micros(u64::from(options.host_tick_us)),
                focused,
            );
        }
        let next = if options.paced {
            budget
        } else {
            executed.saturating_add(chunk).min(budget)
        };
        while executed < next && !halted {
            if options.vblank_fast_forward && system.can_yield_vblank() {
                vblank_yields += 1;
                break;
            }
            if let Some(host) = realtime.as_mut() {
                if !options.paced || executed.is_multiple_of(256) {
                    let now = Instant::now();
                    if options.paced && now >= deadline {
                        break;
                    }
                    if now.duration_since(focus_checked) >= Duration::from_millis(8) {
                        let Some(current_focus) = window_focus(&mut window, &keyboard) else {
                            paced_stop = Some("window-closed");
                            break 'samples;
                        };
                        focused = current_focus;
                        focus_checked = now;
                    }
                    if !options.paced
                        || now.duration_since(timer_pumped) >= Duration::from_millis(1)
                    {
                        system.realtime_input(host, focused);
                        timer_pumped = now;
                    }
                }
            }
            if let (Some(recording), CpuBackend::Instruction(sim)) = (&mut recording, &mut system) {
                if !recording.before_step(sim, started, executed, pause.seen)? {
                    paced_stop = Some("replay-end");
                    break 'samples;
                }
            }
            if trace_after == Some(pause.seen) {
                if let CpuBackend::Instruction(sim) = &system {
                    let cpu = sim.cpu();
                    let pc = (u32::from(cpu.code_segment()) << 16) | u32::from(cpu.pc());
                    pcs.extend_from_slice(&pc.to_le_bytes());
                }
            }
            let stopped = match system.step(&mut pause) {
                Ok(Some(stopped)) => stopped,
                Ok(None) => break 'samples,
                Err(error) => {
                    cpu_fault = Some(error);
                    break 'samples;
                }
            };
            if let (Some(recording), Some(write)) = (&mut recording, pause.event.take()) {
                recording.event(
                    if write.device == GPU_DEVICE {
                        "gpu_start"
                    } else {
                        "flip_request"
                    },
                    started.elapsed(),
                    executed,
                    system.display_index(),
                    pause.seen,
                    write.value,
                )?;
            }
            halted = stopped;
            if options.freeze_submit.is_some() {
                if let Some(error) = system.gpu_error() {
                    return Err(format!(
                        "GPU prefix failed after {executed} CPU advances: {error}"
                    ));
                }
            }
            executed += 1;
        }
        if options.paced && !halted && executed < budget {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
        if audio.enabled() {
            match &system {
                CpuBackend::Instruction(s) => audio.write(&s.audio_refresh())?,
                CpuBackend::Native(s) => audio.write(&s.audio_refresh())?,
            }
        }
        let swapped = system.vblank();
        #[cfg(feature = "display-window")]
        if let Some(recording) = &mut recording {
            if std::mem::take(&mut keyboard.0.borrow_mut().bookmark) {
                recording.event(
                    "bookmark",
                    started.elapsed(),
                    executed,
                    system.display_index(),
                    pause.seen,
                    0,
                )?;
            }
        }
        if swapped {
            presented += 1;
            if let (Some(recording), CpuBackend::Instruction(sim)) = (&mut recording, &system) {
                recording.present(
                    presented,
                    started.elapsed(),
                    executed,
                    system.display_index(),
                    pause.seen,
                    sim.gpu_parallel_stats(),
                )?;
            }
            let mut counters = system.frame_counters(presented, executed);
            if options.tankracer {
                let index = system.display_index();
                let vblanks = index.wrapping_sub(last_present_index);
                last_present_index = index;
                counters["vblanks"] = serde_json::json!(vblanks);
                #[cfg(feature = "display-window")]
                if let Some(window) = window.as_mut().filter(|_| title_vblanks != Some(vblanks)) {
                    let unit = if vblanks == 1 { "vblank" } else { "vblanks" };
                    window.set_title(&format!("Tank Racer 20K | {vblanks} {unit}"));
                    title_vblanks = Some(vblanks);
                }
            }
            frame_counters.push(counters);
        }
        samples += 1;
        if pixels.is_empty() || swapped || !options.paced {
            pixels = system.render();
            #[cfg(feature = "display-window")]
            if let Some(window) = window.as_mut() {
                window
                    .update_with_buffer(&pixels, HDMI_WIDTH, HDMI_HEIGHT)
                    .map_err(|error| format!("window update failed: {error}"))?;
            }
        }
        if options.stop_after_present.is_some_and(|n| presented >= n)
            || options.paced && (halted || executed == budget || system.gpu_error().is_some())
        {
            break;
        }
    }
    if let Some(recording) = &mut recording {
        recording.finish()?;
        if let (CpuBackend::Instruction(sim), Some((signal, _))) = (&system, pause.halt) {
            recording.halt(sim, &options.output, signal)?;
        }
    }
    if let CpuBackend::Instruction(sim) = &mut system {
        sim.sync_gpu();
    }
    let diagnostic = diagnostics
        .as_ref()
        .map(|diagnostics| {
            diagnostics.finish(&system.diagnostic_state(
                pause.halt,
                diagnostics.fault_logical,
                diagnostics.stack_top,
                cpu_fault.as_deref(),
                pause.fault_pc,
            ))
        })
        .transpose()?;
    let present_error = options
        .stop_after_present
        .filter(|&target| presented < target)
        .map(|target| {
            format!(
                "only {presented} real swaps within {executed} CPU advances; requested {target}"
            )
        });
    if let Some((write, count, memory)) = pause.capture.as_ref() {
        std::fs::create_dir_all(&options.output).map_err(|e| e.to_string())?;
        let count = count.ok_or("target START has no preceding COUNT")?;
        let descriptor = DeviceSubmission::from_device_words(count, write.value)?;
        let raw = options.output.join("physical-pre-submit.bin");
        let mut writer = BufWriter::new(std::fs::File::create(&raw).map_err(|e| e.to_string())?);
        for word in memory {
            writer
                .write_all(&word.to_le_bytes())
                .map_err(|e| e.to_string())?;
        }
        writer.flush().map_err(|e| e.to_string())?;
        std::fs::write(options.output.join("application.cb06"), &package)
            .map_err(|e| e.to_string())?;
        // Diagnostic architectural registers are not a resumable CPU/cache checkpoint.
        let architecture=match &system{
            CpuBackend::Instruction(s)=>format!("{{\"pc\":{},\"code_segment\":{},\"gprs\":{:?},\"data_segments\":{:?},\"retired_words\":{}}}",s.cpu().pc(),s.cpu().code_segment(),s.cpu().registers(),s.cpu().data_segments(),s.cpu().retired_words()),
            CpuBackend::Native(s)=>{let c=s.core();format!("{{\"pc\":{},\"code_segment\":{},\"gprs\":{:?},\"data_segments\":{:?},\"retired_words\":{}}}",c.program_counter(),c.segments().0,c.architectural_gprs(),c.data_segments(),c.retired_words())}
        };
        std::fs::write(options.output.join("cpu-architecture.json"), architecture)
            .map_err(|e| e.to_string())?;
        let (mode, logic, native) = match &system {
            CpuBackend::Native(s) => (
                "native",
                s.cycles().to_string(),
                s.native_cycles().to_string(),
            ),
            CpuBackend::Instruction(_) => ("instruction", "null".into(), "null".into()),
        };
        let metadata = format!(
            r#"{{
 "kind":"physical-gpu-preimage","boundary":"before-external-device-write",
 "cpu_checkpoint":false,"implicit_cache_maintenance":false,"backend":"{}",
 "submission_ordinal":{},"functional_prefix_submissions":{},"cpu_step_calls":{},
 "logic_cycles":{},"native_cycles":{},"device":{},"channel":{},"value":{},
 "base_sector":{},"count_minus_one":{},"memory_words":{},"byte_order":"little-endian",
 "gpu_display":"functional-without-memory-competition"
}}"#,
            mode,
            pause.seen,
            pause.seen - 1,
            executed,
            logic,
            native,
            write.device,
            write.channel,
            write.value,
            descriptor.base_sector,
            descriptor.count_minus_one,
            memory.len()
        );
        std::fs::write(options.output.join("pre-submit.json"), metadata)
            .map_err(|e| e.to_string())?;
        pixels = system.render();
        println!(
            "paused before GPU START {} after {} CPU advances, wrote {}",
            pause.seen,
            executed,
            raw.display()
        );
    } else if let Some(target) = options.freeze_submit {
        return Err(format!("GPU START {target} not reached within {executed} CPU advances; observed {} START writes",pause.seen));
    }
    audio.finish()?;
    if options.ppm {
        if pixels.is_empty() {
            pixels = system.render();
        }
        let path = options.output.join("frame-final.ppm");
        write_ppm(&path, &pixels).map_err(|error| format!("write {}: {error}", path.display()))?;
        println!("wrote {}", path.display());
    }
    match &system{
        CpuBackend::Instruction(_)=>println!("simulated {executed} CPU step calls and {samples} explicit display samples"),
        CpuBackend::Native(s)=>println!("simulated {} CPU logic cycles / {} native SDRAM cycles, {} retired words and {samples} explicit display samples; CSEG {}, PC {:#06x}; GPU/Display functional without memory competition; host wall {:.3}s",s.cycles(),s.native_cycles(),s.core().retired_words(),s.core().segments().0,s.core().program_counter(),started.elapsed().as_secs_f64()),
    }
    if let CpuBackend::Native(s) = &system {
        let display = s
            .device::<cpu_v3_tang_nano_20k::DisplayDevice>(cpu_v3_tang_nano_20k::DISPLAY_DEVICE)
            .unwrap();
        let markers = s
            .device::<cpu_v3_tang_nano_20k::ObservationDevice>(7)
            .unwrap();
        let accepted = pause.seen - usize::from(pause.capture.is_some());
        let stop = if pause.capture.is_some() {
            "pre-submit"
        } else if options.stop_after_present.is_some_and(|n| presented >= n) {
            "present-limit"
        } else if halted {
            "halt"
        } else if let Some(reason) = paced_stop {
            reason
        } else {
            "cycle-limit"
        };
        std::fs::create_dir_all(&options.output).map_err(|e| e.to_string())?;
        std::fs::write(options.output.join("application.cb06"), &package)
            .map_err(|e| e.to_string())?;
        let summary = format!(
            r#"{{
 "backend":"native","logic_cycles":{},"native_cycles":{},"retired_words":{},
 "accepted_gpu_submissions":{},"gpu_busy":{},"gpu_error":{},
 "front_valid":{},"presented_swaps":{},"active_base_word":{},"linear_rgb565":{},
 "samples":{},"host_wall_seconds":{},"stop_reason":"{}","observation_phase":{},"observation_frame":{},
 "gpu_display":"functional-without-memory-competition","flash_install":"preloaded-cb06-not-spi-time","input":"no-controller-unless-explicit-xinput"
}}"#,
            s.cycles(),
            s.native_cycles(),
            s.core().retired_words(),
            accepted,
            s.gpu().busy(),
            system.gpu_error().is_some(),
            display.front_valid(),
            presented,
            s.display_state().active_base,
            display.linear_rgb565(),
            samples,
            started.elapsed().as_secs_f64(),
            stop,
            markers.last(1).unwrap_or(0),
            markers.last(2).unwrap_or(0)
        );
        std::fs::write(options.output.join("summary-native.json"), summary)
            .map_err(|e| e.to_string())?;
        println!("accepted GPU submissions {accepted}, valid front {}, real swaps {presented}, stop {stop}",display.front_valid());
    }
    if let CpuBackend::Instruction(s) = &system {
        let display = s
            .cpu()
            .device::<cpu_v3_tang_nano_20k::DisplayDevice>(cpu_v3_tang_nano_20k::DISPLAY_DEVICE)
            .unwrap();
        let accepted = pause.seen - usize::from(pause.capture.is_some());
        let stop = if pause.capture.is_some() {
            "pre-submit"
        } else if options.stop_after_present.is_some_and(|n| presented >= n) {
            "present-limit"
        } else if halted {
            "halt"
        } else if let Some(reason) = paced_stop {
            reason
        } else if executed < budget {
            "sample-limit"
        } else {
            "step-limit"
        };
        std::fs::create_dir_all(&options.output).map_err(|e| e.to_string())?;
        std::fs::write(options.output.join("application.cb06"), &package)
            .map_err(|e| e.to_string())?;
        let summary = format!(
            r#"{{"backend":"instruction","cpu_step_calls":{},"logic_cycles":null,"native_cycles":null,"accepted_gpu_submissions":{},"gpu_busy":{},"gpu_error":{},"front_valid":{},"presented_swaps":{},"active_base_word":{},"linear_rgb565":{},"samples":{},"host_wall_seconds":{},"stop_reason":"{}","vblank_yields":{},"vblank_fast_forward":{},"flash_install":"preloaded-cb06-not-spi-time","input":"no-controller-unless-explicit-xinput","gpu_display":"functional-without-memory-competition"}}"#,
            executed,
            accepted,
            s.gpu().busy(),
            system.gpu_error().is_some(),
            display.front_valid(),
            presented,
            s.display_state().active_base,
            display.linear_rgb565(),
            samples,
            started.elapsed().as_secs_f64(),
            stop,
            vblank_yields,
            options.vblank_fast_forward
        );
        std::fs::write(options.output.join("summary-instruction.json"), summary)
            .map_err(|e| e.to_string())?;
        println!("accepted GPU submissions {accepted}, valid front {}, real swaps {presented}, stop {stop}; instruction host wall {:.3}s",display.front_valid(),started.elapsed().as_secs_f64());
    }
    let summary_path = options.output.join(if options.native {
        "summary-native.json"
    } else {
        "summary-instruction.json"
    });
    let mut summary: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&summary_path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    summary["halt_signal"] = serde_json::json!(pause.halt.map(|h| h.0));
    summary["cpu_fault"] = serde_json::json!(cpu_fault);
    summary["gpu_mode"] = serde_json::json!(if options.parallel_gpu {
        "parallel"
    } else {
        "serial"
    });
    summary["raster_threads"] = serde_json::json!(options.raster_threads);
    summary["paced"] = serde_json::json!(options.paced);
    summary["keyboard"] = serde_json::json!(options.keyboard);
    summary["tankracer"] = serde_json::json!(options.tankracer);
    summary["input"] = serde_json::json!(match (options.keyboard, options.xinput_slot.is_some()) {
        (true, true) => "keyboard-and-xinput",
        (true, false) => "keyboard",
        (false, true) => "xinput",
        (false, false) if options.replay_tankracer.is_some() => "game-recording",
        (false, false) => "none",
    });
    if let CpuBackend::Instruction(sim) = &system {
        if let Some(stats) = sim.gpu_parallel_stats() {
            summary["gpu_parallel"] = serde_json::json!({
                "submissions": stats.submissions,
                "completed": stats.completed,
                "snapshot_ns": stats.snapshot_ns,
                "preflight_ns": stats.preflight_ns,
                "execute_ns": stats.execute_ns,
                "wait_ns": stats.wait_ns,
                "merge_ns": stats.merge_ns,
                "merged_words": stats.merged_words,
                "busy_polls": stats.busy_polls,
                "guard_waits": stats.guard_waits,
                "raster_batches": stats.raster_batches,
            });
        }
    }
    std::fs::write(summary_path, serde_json::to_vec_pretty(&summary).unwrap())
        .map_err(|e| e.to_string())?;
    if let Some(error) = system.gpu_error() {
        println!("GPU retained execution error: {error}");
    }
    std::fs::write(
        options.output.join("frame-counters.json"),
        serde_json::to_vec_pretty(&frame_counters).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if let Some(diagnostic) = diagnostic.as_ref() {
        if matches!(
            diagnostic["kind"].as_str(),
            Some("assertion" | "gpu_fault" | "cpu_fault" | "gpu_error")
        ) {
            return Err(cpu_v3_tang_nano_20k::runtime_diagnostics::render(
                diagnostic,
            ));
        }
    }
    if let Some(error) = cpu_fault.or_else(|| system.gpu_error()) {
        return Err(error);
    }
    if let Some(target) = options.trace_submit {
        if pause.seen < target {
            return Err(format!(
                "trace requested START {target}, observed {}",
                pause.seen
            ));
        }
        std::fs::create_dir_all(&options.output).map_err(|e| e.to_string())?;
        std::fs::write(options.output.join("layout.pc"), pcs).map_err(|e| e.to_string())?;
    }
    if let Some(error) = present_error {
        let detail = diagnostic
            .as_ref()
            .filter(|d| d["kind"] == "halt")
            .map(cpu_v3_tang_nano_20k::runtime_diagnostics::render)
            .unwrap_or_default();
        return Err(format!("{error}\n{detail}"));
    }
    Ok(())
}
