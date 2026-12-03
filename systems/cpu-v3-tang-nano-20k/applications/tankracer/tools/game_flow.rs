//! Fork a settled game frame, feed the same input to both CPUs, and compare output.
use cpu_v3::{RunOutcome, StepOutcome};
use cpu_v3_boot_format::BOOT_DEPTH_BYTES;
use cpu_v3_tang_nano_20k::{
    framebuffer_word_at,
    system_emu::CpuV3SystemEmu,
    system_sim::{CpuV3SystemSim, VBlankMode},
    ObservationDevice, FRAMEBUFFER_HEIGHT, FRAMEBUFFER_WIDTH,
};
use serde_json::Value;
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};

const BOUNDARY: u8 = 12;
const OBSERVATION: u8 = 7;
const INPUT_AND_WORLD_CAMERA_WORDS: usize = 1 + 60 + 240 + 24;
const KEYS: usize = 1 + 58;
const TURN: u16 = 3;
const FIRE: u16 = 128;
const TURN_SETUP_STEPS: usize = 25_000_000;
const FRAME_STEPS: usize = 8_000_000;
const MAX_CAPTURE_FRAMES: usize = 1024;
const PLAYER_POSITION: usize = 178 + 18;
const PLAYER_BODY_MATRIX: usize = 18;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
mod ordinary_camera_check;
mod ordinary_gpu_ab;

fn sim_io(sim: &CpuV3SystemSim) -> &ObservationDevice {
    sim.cpu().device(OBSERVATION).unwrap()
}

fn emu_io(emu: &CpuV3SystemEmu) -> &ObservationDevice {
    emu.device(OBSERVATION).unwrap()
}

fn run_sim(
    sim: &mut CpuV3SystemSim,
    frame: u16,
    limit: usize,
    stack_floor: Option<u16>,
) -> Result<()> {
    let mut recent = [(0, 0); 256];
    let mut cursor = 0;
    for _ in 0..limit {
        let cpu = sim.cpu();
        recent[cursor] = (cpu.code_segment(), cpu.pc());
        cursor = (cursor + 1) % recent.len();
        let sp = cpu.registers()[13];
        if stack_floor.is_some_and(|floor| sp < floor) {
            return Err(format!(
                "frame {frame}: stack {sp:#06x} crossed the physics heap at CSEG {}:{:#06x}",
                cpu.code_segment(),
                cpu.pc()
            )
            .into());
        }
        if sim_io(sim).last(BOUNDARY) == Some(frame) {
            if sim_io(sim).pending_input() != 0
                || sim.gpu().busy()
                || sim.gpu().last_error().is_some()
            {
                return Err(format!("frame {frame} retained input or unfinished GPU work").into());
            }
            return Ok(());
        }
        if sim.waiting_for_vblank() || sim.blocked_on_vblank() {
            sim.advance_vblank();
        }
        if let StepOutcome::Halted { signal } = sim.step().map_err(|e| format!("{e:?}"))? {
            let cpu = sim.cpu();
            if signal == 0xe001 {
                if let Some(fault) = cpu.physical_memory_slice()[..4096]
                    .windows(16)
                    .find(|row| row[0] == 0xfa17)
                {
                    eprintln!("GPU fault record: {:04x?}", fault);
                }
                eprintln!(
                    "Recent CPU sites: {:?}",
                    recent
                        .iter()
                        .cycle()
                        .skip(cursor)
                        .take(recent.len())
                        .filter(|&&(segment, _)| segment != 0)
                        .step_by(5)
                        .map(|(segment, pc)| format!("{segment}:{pc:04x}"))
                        .collect::<Vec<_>>()
                );
            }
            return Err(format!(
                "sim halted at {signal:#06x} before frame {frame}, cseg={} pc={:#06x} f0={}",
                cpu.code_segment(),
                cpu.pc(),
                cpu.fpu_registers()[0],
            )
            .into());
        }
    }
    Err(format!("sim timed out before frame {frame}").into())
}

fn run_emu(emu: &mut CpuV3SystemEmu, frame: u16) -> Result<()> {
    for _ in 0..FRAME_STEPS {
        if emu_io(emu).last(BOUNDARY) == Some(frame) {
            if emu_io(emu).pending_input() != 0
                || emu.gpu().busy()
                || emu.gpu().last_error().is_some()
            {
                return Err(
                    format!("frame {frame} retained input or unfinished native GPU work").into(),
                );
            }
            return Ok(());
        }
        if emu.waiting_for_vblank() || emu.blocked_on_vblank() {
            emu.advance_vblank();
        }
        let value = emu.step().map_err(|e| format!("{e:?}"))?;
        if value.fault || value.halted {
            return Err(format!(
                "emu stopped at {:#06x} before frame {frame}",
                value.halt_signal
            )
            .into());
        }
    }
    Err(format!("emu timed out before frame {frame}").into())
}

struct Region {
    name: String,
    start: usize,
    words: usize,
}

fn replay_buffers(artifact: &Path, sim: &CpuV3SystemSim) -> Result<Vec<Region>> {
    let buffers: Value =
        serde_json::from_slice(&fs::read(artifact.join("application.buffers.json"))?)?;
    let mut regions = Vec::new();
    for buffer in buffers.as_array().ok_or("missing static buffer layout")? {
        let name = buffer["name"].as_str().ok_or("buffer without a name")?;
        if name.starts_with("DRIVING_") {
            let start = buffer["address"]
                .as_u64()
                .ok_or("buffer without an address")? as usize
                / 2;
            let words = buffer["bytes"].as_u64().ok_or("buffer without a length")? as usize / 2;
            regions.push(Region {
                name: name.into(),
                start,
                words,
            });
        }
    }
    if regions.len() != 7 {
        return Err("combined fixture requires seven physics banks".into());
    }
    for (channel, name, words) in [
        (10, "car cores", 8 * 266),
        (13, "shared RNG", 2),
        (14, "racers", 8 * 30),
    ] {
        let start = sim_io(sim)
            .last(channel)
            .ok_or("missing live game-state pointer")? as usize;
        if start == 0 || start + words > 0x8000 {
            return Err(format!("{name} is outside resident DSEG0/1").into());
        }
        regions.push(Region {
            name: name.into(),
            start,
            words,
        });
    }
    Ok(regions)
}

fn compare(
    sim: &CpuV3SystemSim,
    emu: &CpuV3SystemEmu,
    frame: u16,
    regions: &[Region],
) -> Result<()> {
    for region in regions {
        let expected =
            &sim.cpu().physical_memory_slice()[region.start..region.start + region.words];
        let actual = emu.inspect_cpu_words(region.start, region.words)?;
        if let Some(word) = expected.iter().zip(&actual).position(|(a, b)| a != b) {
            return Err(format!(
                "frame {frame} {} word {word}: sim={:#06x} emu={:#06x}",
                region.name, expected[word], actual[word]
            )
            .into());
        }
    }
    let depth_base = BOOT_DEPTH_BYTES.start / 2;
    let depth_words = BOOT_DEPTH_BYTES.len() / 2;
    let depth = &sim.cpu().physical_memory_slice()[depth_base..depth_base + depth_words];
    if depth != &emu.physical_memory()[depth_base..depth_base + depth_words] {
        return Err(format!("frame {frame} D16 plane differs").into());
    }
    let sim_display = sim.display_state();
    let emu_display = emu.display_state();
    let pixels = sim.render_active_framebuffer();
    if sim_display != emu_display
        || sim_display.swap_pending
        || pixels.iter().all(|pixel| *pixel == 0)
        || pixels != emu.render_active_framebuffer()
    {
        return Err(format!(
            "frame {frame} display differs: sim={sim_display:?} emu={emu_display:?}"
        )
        .into());
    }
    Ok(())
}

fn capture_frame(
    sim: &CpuV3SystemSim,
    directory: &Path,
    frame: usize,
    capture_planes: bool,
) -> Result<()> {
    let display = sim.display_state();
    let pixels = sim.render_active_framebuffer();
    if display.swap_pending || pixels.iter().all(|pixel| *pixel == 0) {
        return Err(format!("frame {frame} has no settled picture").into());
    }
    let mut ppm = format!("P6\n{FRAMEBUFFER_WIDTH} {FRAMEBUFFER_HEIGHT}\n255\n").into_bytes();
    ppm.reserve(pixels.len() * 3);
    for pixel in pixels {
        let [b, g, r, _] = pixel.to_le_bytes();
        ppm.extend_from_slice(&[r, g, b]);
    }
    fs::write(directory.join(format!("{frame:05}.ppm")), ppm)?;
    if capture_planes {
        // Serialize visible pixels in row order and omit native tile padding.
        let depth_base = (BOOT_DEPTH_BYTES.start / 2) as u32;
        let memory = sim.cpu().physical_memory_slice();
        let mut color = Vec::with_capacity((FRAMEBUFFER_WIDTH * FRAMEBUFFER_HEIGHT) as usize * 2);
        let mut depth = Vec::with_capacity((FRAMEBUFFER_WIDTH * FRAMEBUFFER_HEIGHT) as usize * 2);
        for y in 0..FRAMEBUFFER_HEIGHT {
            for x in 0..FRAMEBUFFER_WIDTH {
                let offset = framebuffer_word_at(0, x, y);
                color.extend(memory[(display.active_base + offset) as usize].to_le_bytes());
                depth.extend(memory[(depth_base + offset) as usize].to_le_bytes());
            }
        }
        fs::write(directory.join(format!("{frame:05}.rgb565")), color)?;
        fs::write(directory.join(format!("{frame:05}.d16")), depth)?;
    }
    Ok(())
}

struct PreparedProps {
    collider_start: usize,
    command_start: usize,
    command_sectors: usize,
    push_end: usize,
    objects: Vec<usize>,
    draw_counts: Vec<usize>,
    origin: [i32; 3],
}

impl PreparedProps {
    fn load(artifact: &Path, assets: &Value) -> Result<Option<Self>> {
        let info = &assets["rendering"]["prop_ring"];
        let Some(props) = info["props"].as_array() else {
            return Ok(None);
        };
        let buffers: Value =
            serde_json::from_slice(&fs::read(artifact.join("application.buffers.json"))?)?;
        let buffers = buffers
            .as_array()
            .ok_or("missing runtime buffer directory")?;
        let buffer = |name: &str| -> Result<&Value> {
            buffers
                .iter()
                .find(|entry| entry["name"] == name)
                .ok_or_else(|| format!("missing buffer {name}").into())
        };
        let address = |entry: &Value| -> Result<usize> {
            Ok(entry["address"].as_u64().ok_or("missing buffer address")? as usize / 2)
        };
        let ring = buffer("RACE_PROP_STORAGE")?;
        let command_start = address(ring)?;
        let render: Value = serde_json::from_slice(&fs::read(
            artifact.join("tankracer-driving-assets/render/assets.json"),
        )?)?;
        if render["render_scale"].as_f64() != Some(0.125) {
            return Err("prop witness expects the default ENGLAND render scale".into());
        }
        let mut origin = [0; 3];
        for (axis, value) in origin.iter_mut().enumerate() {
            let world = render["origin"][axis]
                .as_f64()
                .ok_or("missing render origin")?;
            *value = (world * 8192.).round() as i32;
        }
        let objects = props
            .iter()
            .map(|id| {
                id.as_u64()
                    .and_then(|id| id.checked_sub(1))
                    .map(|id| id as usize)
                    .ok_or("invalid authored prop identity")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let draw_counts = info["draw_counts"]
            .as_array()
            .filter(|rows| rows.len() == objects.len())
            .ok_or("missing resident prop draw ownership")?
            .iter()
            .map(|row| {
                row.as_u64()
                    .filter(|count| *count != 0 && *count <= 8)
                    .map(|count| count as usize)
                    .ok_or("invalid resident prop draw count")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(Some(Self {
            collider_start: address(buffer("DRIVING_WORLD")?)?,
            command_start,
            command_sectors: info["command_sectors"]
                .as_u64()
                .ok_or("missing resident prop command size")? as usize,
            push_end: command_start
                + ring["bytes"].as_u64().ok_or("missing prop buffer size")? as usize / 2,
            objects,
            draw_counts,
            origin,
        }))
    }

    fn matrices(&self, sim: &CpuV3SystemSim, frame: u16) -> Result<Vec<[u16; 24]>> {
        let memory = sim.cpu().physical_memory_slice();
        let push = self.command_start + self.command_sectors * 64;
        let mut sectors = Vec::new();
        for cmd in memory[self.command_start..push].chunks_exact(2) {
            // DMA_LOCAL of one World sector into the vertex transform work area.
            if cmd[1] >> 12 != 1 || cmd[0] & 1023 != 644 {
                continue;
            }
            let at = usize::from(((cmd[1] & 4095) << 4) | (cmd[0] >> 12)) * 64;
            if at >= push && at < self.push_end && !sectors.contains(&at) {
                sectors.push(at);
            }
        }
        // RaceProps records each model's draws in manifest order. Check all
        // World sectors for that object, including models with several draws.
        let expected = self.draw_counts.iter().sum::<usize>();
        if sectors.len() != expected {
            return Err(format!(
                "frame {frame}: {} resident prop World sectors, expected {expected}",
                sectors.len()
            )
            .into());
        }
        let word32 = |at: usize| i32::from(memory[at]) | (i32::from(memory[at + 1]) << 16);
        let lifetimes = sim_io(sim).last(9).map(usize::from);
        let mut matrices = Vec::new();
        let mut first = 0;
        for (&object, &count) in self.objects.iter().zip(&self.draw_counts) {
            let visible = lifetimes.is_none_or(|base| memory[base + object * 8 + 7] & 129 == 1);
            let collider = self.collider_start + object * 60;
            let basis = collider + if memory[collider + 58] != 0 { 26 } else { 8 };
            let mut matrix = [0; 24];
            for (axis, row) in matrix.chunks_exact_mut(8).enumerate() {
                for (col, words) in row.chunks_exact_mut(2).enumerate() {
                    let raw = if col == 3 {
                        word32(collider + 2 + axis * 2) * 8 - self.origin[axis]
                    } else if visible {
                        word32(basis + (col * 3 + axis) * 2) << 4
                    } else {
                        0
                    };
                    words.copy_from_slice(&[raw as u16, (raw >> 16) as u16]);
                }
            }
            if sectors[first..first + count]
                .iter()
                .any(|&at| memory[at..at + 24] != matrix)
            {
                return Err(format!(
                    "frame {frame}: entity {} has a stale Prepared World matrix",
                    object + 1
                )
                .into());
            }
            matrices.push(matrix);
            first += count;
        }
        Ok(matrices)
    }
}

fn main() -> Result<()> {
    let args = std::env::args_os().collect::<Vec<_>>();
    if args.get(1).is_some_and(|arg| arg == "--ordinary-gpu-ab") {
        if args.len() != 7 {
            return Err(
                "usage: tankracer-game-flow --ordinary-gpu-ab ARTIFACT PAD FRAMES RASTER-THREADS OUTPUT"
                    .into(),
            );
        }
        return ordinary_gpu_ab::run(
            Path::new(&args[2]),
            Path::new(&args[3]),
            args[4].to_str().ok_or("invalid frame count")?.parse()?,
            args[5]
                .to_str()
                .ok_or("invalid raster thread count")?
                .parse()?,
            Path::new(&args[6]),
        );
    }
    if args.get(1).is_some_and(|arg| arg == "--ordinary-camera") {
        if args.len() != 4 {
            return Err("usage: tankracer-game-flow --ordinary-camera ARTIFACT OUTPUT".into());
        }
        return ordinary_camera_check::run(Path::new(&args[2]), Path::new(&args[3]));
    }
    let mut sim_only = false;
    let mut capture_planes = false;
    if args.len() < 3
        || args
            .get(3)
            .is_some_and(|arg| arg.to_string_lossy().starts_with("--"))
    {
        return Err("usage: tankracer-game-flow ARTIFACT INPUT-WORDS [FRAME-DIRECTORY [--sim-only] [--capture-planes]]".into());
    }
    for arg in args.iter().skip(4) {
        if arg == "--sim-only" && !sim_only {
            sim_only = true;
        } else if arg == "--capture-planes" && !capture_planes {
            capture_planes = true;
        } else {
            return Err(format!("invalid frame capture option: {}", arg.to_string_lossy()).into());
        }
    }
    let capture = args.get(3).map(Path::new);
    let artifact = Path::new(&args[1]);
    let assets: Value = serde_json::from_slice(&fs::read(
        artifact.join("tankracer-driving-assets/assets.json"),
    )?)?;
    if assets["host_replay"] != true || assets["recorded_updates"] != 1 {
        return Err("the test requires a one-snapshot host replay image".into());
    }
    let view_words = match assets["host_render_view_words"].as_u64() {
        None | Some(24) => 24,
        Some(48) => 48,
        _ => return Err("unrecognized replay camera layout".into()),
    };
    let manifest: Value =
        serde_json::from_slice(&fs::read(artifact.join("application.build.json"))?)?;
    let target = &manifest["target"];
    let stack_floor = (target["heap_begin"].as_u64().ok_or("missing heap start")?
        + target["heap_words"].as_u64().ok_or("missing heap size")?)
    .try_into()?;
    let input = fs::read(&args[2])?;
    let marker = input.get(..2).map(|m| u16::from_le_bytes([m[0], m[1]]));
    let yaw_words = match marker {
        Some(1) => 0,
        Some(2) if assets["host_opponent_yaw_words"].as_u64() == Some(8) => 8,
        _ => return Err("unrecognized replay frame marker".into()),
    };
    let words_per_frame = INPUT_AND_WORLD_CAMERA_WORDS + view_words + yaw_words;
    if input.len() % (words_per_frame * 2) != 0
        || input.len() > MAX_CAPTURE_FRAMES * words_per_frame * 2
    {
        return Err("invalid host input length".into());
    }
    let words = input
        .chunks_exact(2)
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
        .collect::<Vec<_>>();
    let frames = words.chunks_exact(words_per_frame).collect::<Vec<_>>();
    if frames
        .iter()
        .any(|input| Some(input[0]) != marker || input[1] == 0)
    {
        return Err("missing frame marker or elapsed time".into());
    }
    if frames.is_empty() {
        return Err("the replay needs at least one frame".into());
    }
    let turn = frames.iter().position(|frame| frame[KEYS] & TURN != 0);
    let fire = frames.iter().position(|frame| frame[KEYS] & FIRE != 0);
    let package = fs::read(artifact.join("cpu-v3-boot.bin"))?;
    let mut sim = CpuV3SystemSim::from_single_flash(&package, 0xd00d, VBlankMode::Manual)?
        .with_functional_gpu();
    run_sim(&mut sim, 0, TURN_SETUP_STEPS, None)?;
    let regions = replay_buffers(artifact, &sim)?;
    let props = PreparedProps::load(artifact, &assets)?;
    if let Some(directory) = capture {
        fs::create_dir(directory)?;
        let last = frames.len() - 1;
        let mut samples = Vec::new();
        if !sim_only {
            samples.extend(turn);
            samples.extend(fire);
            samples.extend([frames.len() / 2, last]);
        }
        samples.sort_unstable();
        samples.dedup();
        let recorded_start = assets["recorded_sequence"]
            .as_u64()
            .ok_or("missing recording sequence")?;
        let core = regions
            .iter()
            .find(|region| region.name == "car cores")
            .ok_or("missing player core")?
            .start;
        let position = core + PLAYER_POSITION;
        let body = core + PLAYER_BODY_MATRIX;
        let rng = regions
            .iter()
            .find(|region| region.name == "shared RNG")
            .ok_or("missing shared RNG")?
            .start;
        let mut trace = BufWriter::new(fs::File::create(
            directory.with_file_name("trajectory.csv"),
        )?);
        write!(trace, "sequence,x,y,z,rng")?;
        for (field, length) in [("body_matrix", 9), ("body_position", 3)] {
            for axis in 0..length {
                write!(trace, ",{field}[{axis}]")?;
            }
        }
        writeln!(trace)?;
        let mut prop_trace = None;
        if props.is_some() {
            let mut output = BufWriter::new(fs::File::create(
                directory.with_file_name("prop-changes.csv"),
            )?);
            writeln!(output, "sequence,object")?;
            prop_trace = Some(output);
        }
        let mut elapsed_ms = 0;
        let mut last_props = Vec::new();
        let mut prop_changes = 0;
        let mut overflow_frames = 0;
        let mut peak_overflow = 0;
        for (index, controls) in frames.iter().enumerate() {
            let mut native = if samples.binary_search(&index).is_ok() {
                Some(CpuV3SystemEmu::from_instruction_sim(sim.fork_quiescent()?)?)
            } else {
                None
            };
            sim_io(&sim).supply_input(controls);
            let boundary = (index + 1) as u16;
            run_sim(&mut sim, boundary, FRAME_STEPS, Some(stack_floor))?;
            if let Some(native) = &mut native {
                emu_io(native).supply_input(controls);
                run_emu(native, boundary)?;
                compare(&sim, native, boundary, &regions)?;
                println!(
                    "recording {}: game state, RGB565 and D16 match",
                    recorded_start + index as u64
                );
            }
            if let (Some(props), Some(output)) = (&props, &mut prop_trace) {
                let matrices = props.matrices(&sim, boundary)?;
                let mut changes = 0;
                let poses = last_props.iter().zip(&matrices);
                for (&owner, (before, after)) in props.objects.iter().zip(poses) {
                    if before != after {
                        let object = owner + 1;
                        writeln!(output, "{},{object}", recorded_start + index as u64)?;
                        changes += 1;
                    }
                }
                if let Some(writes) = sim_io(&sim).last(8) {
                    if index != 0 && changes != usize::from(writes) {
                        return Err(format!(
                            "frame {boundary}: {changes} changed prop poses, {writes} written"
                        )
                        .into());
                    }
                }
                prop_changes += changes;
                last_props = matrices;
            }
            if let Some(dropped) = sim_io(&sim).last(11) {
                overflow_frames += usize::from(dropped != 0);
                peak_overflow = peak_overflow.max(dropped);
            }
            capture_frame(&sim, directory, index, capture_planes)?;
            let memory = sim.cpu().physical_memory_slice();
            let word32 = |at: usize| u32::from(memory[at]) | (u32::from(memory[at + 1]) << 16);
            write!(
                trace,
                "{},{},{},{},{}",
                recorded_start + index as u64,
                word32(position) as i32,
                word32(position + 2) as i32,
                word32(position + 4) as i32,
                word32(rng)
            )?;
            for field in 0..12 {
                write!(trace, ",{}", word32(body + field * 2) as i32)?;
            }
            writeln!(trace)?;
            elapsed_ms += u32::from(controls[1]);
            if boundary % 125 == 0 {
                println!("Captured {boundary} frames, {elapsed_ms} ms");
            }
        }
        sim_io(&sim).supply_input(&[0]);
        match sim.run(1_000_000).map_err(|error| format!("{error:?}"))? {
            RunOutcome::Halted { signal: 0x600d, .. } => {}
            other => return Err(format!("capture did not exit cleanly: {other:?}").into()),
        }
        trace.flush()?;
        if let Some(output) = &mut prop_trace {
            output.flush()?;
        }
        if let Some(props) = &props {
            println!(
                "Verified {} resident prop matrices per frame, {prop_changes} updates",
                props.objects.len()
            );
        }
        if sim_io(&sim).writes(11) != 0 {
            println!(
                "Render queue overflow: {overflow_frames} frames, peak {peak_overflow} records"
            );
        }
        println!("Captured {} frames, {elapsed_ms} ms total", frames.len());
        if overflow_frames != 0 {
            return Err(format!(
                "live renderer dropped draws in {overflow_frames} frames (peak {peak_overflow} records)"
            ).into());
        }
        return Ok(());
    }
    let turn = turn.ok_or("no steering input")?;
    let fire = fire.ok_or("no fire input")?;
    if fire <= turn {
        return Err("the fixture must steer before the first shot".into());
    }
    let mut next = 0;
    for (label, start, end) in [
        ("steer", turn, (turn + 4).min(fire)),
        ("fire", fire, (fire + 4).min(frames.len())),
    ] {
        while next < start {
            sim_io(&sim).supply_input(frames[next]);
            next += 1;
            run_sim(&mut sim, next as u16, FRAME_STEPS, Some(stack_floor))?;
        }
        let checkpoint = sim.fork_quiescent()?;
        let mut native = CpuV3SystemEmu::from_instruction_sim(checkpoint)?;
        for controls in &frames[start..end] {
            sim_io(&sim).supply_input(controls);
            emu_io(&native).supply_input(controls);
            next += 1;
            run_sim(&mut sim, next as u16, FRAME_STEPS, Some(stack_floor))?;
            run_emu(&mut native, next as u16)?;
            compare(&sim, &native, next as u16, &regions)?;
        }
        println!("{label}: {start}..{end}, identical game state, RGB565 and D16");
    }
    Ok(())
}
