//! Measure the two functional GPU scheduling modes on the same live controller trace.
use super::{fs, CpuV3SystemSim, Path, Result, StepOutcome, VBlankMode, Value};
use cpu_v3_boot_format::BOOT_DEPTH_BYTES;
use cpu_v3_tang_nano_20k::{
    input_device::{ControllerSnapshot, InputMode},
    DisplayDevice, GpuWorkerStats, DISPLAY_CONTROL, DISPLAY_DEVICE, DISPLAY_NEXT_SWAP,
    FRAMEBUFFER_SLOT_WORDS, GPU_COMMAND_START, GPU_DEVICE,
};
use sha2::{Digest, Sha256};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

const MAX_STEPS_PER_FRAME: usize = 12_000_000;
const MAX_FRAMES: usize = 65_535;

pub fn run(
    artifact: &Path,
    pad: &Path,
    frames: usize,
    raster_threads: usize,
    output: &Path,
) -> Result<()> {
    let pad = fs::read(pad)?;
    if frames == 0 || frames > MAX_FRAMES || pad.len() % 2 != 0 || frames > pad.len() / 2 {
        return Err("the .pad recording must contain the requested number of u16 samples".into());
    }
    if raster_threads == 0 {
        return Err("raster thread count must be positive".into());
    }
    let pads = pad[..frames * 2]
        .chunks_exact(2)
        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
        .collect::<Vec<_>>();
    let regions = state_regions(artifact)?;
    let package = fs::read(artifact.join("cpu-v3-boot.bin"))?;
    fs::create_dir(output)?;
    std::env::set_var("RAYON_NUM_THREADS", raster_threads.to_string());
    let serial = capture(&package, &pads, &regions, false)?;
    let parallel = capture(&package, &pads, &regions, true)?;
    write_report(output, "serial", &serial)?;
    write_report(output, "parallel", &parallel)?;
    for (frame, (a, b)) in serial.frames.iter().zip(&parallel.frames).enumerate() {
        if a != b {
            return Err(format!("frame {frame} differs: serial {a}; parallel {b}").into());
        }
    }
    let summary = serde_json::json!({
        "frames": frames,
        "raster_threads": raster_threads,
        "cb06_sha256": format!("{:x}", Sha256::digest(&package)),
        "pad_prefix_sha256": format!("{:x}", Sha256::digest(&pad[..frames * 2])),
        "state_regions": regions.iter().map(|(name, _)| name).collect::<Vec<_>>(),
        "serial": serial.performance(),
        "parallel": parallel.performance(),
    });
    fs::write(
        output.join("summary.json"),
        serde_json::to_vec_pretty(&summary)?,
    )?;
    println!("{frames} presents match in RGB565, D16, game banks and display ownership");
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

fn state_regions(artifact: &Path) -> Result<Vec<(String, Range<usize>)>> {
    let buffers: Value =
        serde_json::from_slice(&fs::read(artifact.join("application.buffers.json"))?)?;
    [
        "DRIVING_WORLD",
        "DRIVING_MOTION",
        "DRIVING_PICKUP_EFFECTS",
        "DRIVING_DYNAMIC_WORLD",
        "DRIVING_WEAPONS",
        "DRIVING_ACTORS",
    ]
    .map(|name| {
        let buffer = buffers
            .as_array()
            .and_then(|buffers| buffers.iter().find(|buffer| buffer["name"] == name))
            .ok_or_else(|| format!("missing game-state buffer {name}"))?;
        let start = buffer["address"].as_u64().ok_or("missing buffer base")? as usize / 2;
        let words = buffer["bytes"].as_u64().ok_or("missing buffer length")? as usize / 2;
        Ok((name.into(), start..start + words))
    })
    .into_iter()
    .collect()
}

struct Run {
    frames: Vec<Value>,
    durations: Vec<Duration>,
    cpu_steps: usize,
    gpu_stats: Option<GpuWorkerStats>,
    first_present_gpu_stats: Option<GpuWorkerStats>,
}

impl Run {
    fn performance(&self) -> Value {
        let mut race_times = self.durations[1..].to_vec();
        race_times.sort_unstable();
        let percentile = |p: usize| {
            race_times
                .get((race_times.len() * p).div_ceil(100).saturating_sub(1))
                .map(|elapsed| elapsed.as_secs_f64() * 1_000.0)
        };
        let race_seconds = race_times.iter().sum::<Duration>().as_secs_f64();
        let within_frame =
            race_times.partition_point(|&duration| duration.as_nanos() <= 33_333_333);
        let steady_worker = self
            .gpu_stats
            .as_ref()
            .zip(self.first_present_gpu_stats.as_ref());
        let estimated_cpu_seconds = steady_worker.map(|(end, start)| {
            let worker_ns = |stats: &GpuWorkerStats| {
                stats.snapshot_ns + stats.preflight_ns + stats.wait_ns + stats.merge_ns
            };
            race_seconds - Duration::from_nanos(worker_ns(end) - worker_ns(start)).as_secs_f64()
        });
        serde_json::json!({
            "cpu_steps": self.cpu_steps,
            "first_present_seconds": self.durations[0].as_secs_f64(),
            "race_seconds": race_seconds,
            "race_frames_per_second": (race_seconds > 0.0).then(|| race_times.len() as f64 / race_seconds),
            "race_p50_ms": percentile(50),
            "race_p95_ms": percentile(95),
            "race_p99_ms": percentile(99),
            "race_fraction_within_33_333_ms": (!race_times.is_empty()).then(|| within_frame as f64 / race_times.len() as f64),
            "estimated_cpu_work_seconds": estimated_cpu_seconds,
            "gpu": self.gpu_stats.as_ref().map(|end| worker_delta(end, &GpuWorkerStats::default())),
            "race_gpu": steady_worker.map(|(end, start)| worker_delta(end, start)),
        })
    }
}

fn worker_delta(end: &GpuWorkerStats, start: &GpuWorkerStats) -> Value {
    serde_json::json!({
        "submissions": end.submissions - start.submissions,
        "completed": end.completed - start.completed,
        "snapshot_ns": end.snapshot_ns - start.snapshot_ns,
        "preflight_ns": end.preflight_ns - start.preflight_ns,
        "execute_ns": end.execute_ns - start.execute_ns,
        "wait_ns": end.wait_ns - start.wait_ns,
        "merge_ns": end.merge_ns - start.merge_ns,
        "merged_words": end.merged_words - start.merged_words,
        "busy_polls": end.busy_polls - start.busy_polls,
        "guard_waits": end.guard_waits - start.guard_waits,
        "raster_batches": end.raster_batches - start.raster_batches,
    })
}

fn write_report(output: &Path, mode: &str, run: &Run) -> Result<()> {
    fs::write(
        output.join(format!("{mode}-frames.json")),
        serde_json::to_vec_pretty(&run.frames)?,
    )?;
    Ok(())
}

fn capture(
    package: &[u8],
    pads: &[u16],
    regions: &[(String, Range<usize>)],
    parallel: bool,
) -> Result<Run> {
    let sim = CpuV3SystemSim::from_single_flash(package, 0xd00d, VBlankMode::Manual)?;
    let mut sim = if parallel {
        sim.with_parallel_functional_gpu()
    } else {
        sim.with_functional_gpu()
    };
    let mut frames = Vec::with_capacity(pads.len());
    let mut durations = Vec::with_capacity(pads.len());
    let mut cpu_steps = 0;
    let mut previous_base = None;
    let mut first_present_gpu_stats = None;
    for (frame, &held) in pads.iter().enumerate() {
        sim.publish_input(Some(ControllerSnapshot {
            mode: InputMode::Digital,
            buttons_active_low: !held,
            left: [128; 2],
            right: [128; 2],
        }));
        // Time is a fixed 30 Hz game event after boot. No host sleep is included.
        if frame != 0 {
            let dt_ms = if (frame - 1) % 3 == 2 { 34 } else { 33 };
            sim.advance_host_time(Duration::from_millis(dt_ms));
        }
        let started = Instant::now();
        let mut submits = 0;
        let mut swapped = false;
        for step in 0..MAX_STEPS_PER_FRAME {
            // Startup can enter its timer wait between host advances. The same
            // fallback also supplies the first 34 ms tick if its phase differs.
            if (frame == 0 || step >= 100_000) && step % 10_000 == 0 {
                sim.advance_host_time(Duration::from_millis(1));
            }
            if sim.blocked_on_vblank() || sim.waiting_for_vblank() {
                sim.advance_vblank();
            }
            let mut pending = false;
            let status = sim
                .step_observing(|event, _| {
                    submits += usize::from(
                        event.device == GPU_DEVICE && event.channel == GPU_COMMAND_START,
                    );
                    pending = event.device == DISPLAY_DEVICE
                        && event.channel == DISPLAY_CONTROL
                        && event.value == DISPLAY_NEXT_SWAP;
                    true
                })
                .map_err(|fault| format!("frame {frame}: {fault:?}"))?;
            cpu_steps += 1;
            if let Some(StepOutcome::Halted { signal }) = status {
                return Err(
                    format!("application halted at frame {frame} with {signal:#06x}").into(),
                );
            }
            if pending && sim.advance_vblank() {
                swapped = true;
                break;
            }
        }
        durations.push(started.elapsed());
        if frame == 0 {
            first_present_gpu_stats = sim.gpu_parallel_stats().cloned();
        }
        let gpu = sim.gpu();
        if !swapped || gpu.busy() || gpu.last_error().is_some() {
            return Err(format!(
                "frame {frame}: swapped={swapped}, GPU busy={}, GPU error={:?}",
                gpu.busy(),
                gpu.last_error()
            )
            .into());
        }
        let state = sim.display_state();
        if state.swap_pending || previous_base == Some(state.active_base) || submits == 0 {
            return Err(format!(
                "frame {frame}: invalid flip {state:?}, {submits} GPU submissions"
            )
            .into());
        }
        previous_base = Some(state.active_base);
        let display = sim.cpu().device::<DisplayDevice>(DISPLAY_DEVICE).unwrap();
        let memory = sim.cpu().physical_memory_slice();
        let base = state.active_base as usize;
        let depth = BOOT_DEPTH_BYTES.start / 2..BOOT_DEPTH_BYTES.end / 2;
        frames.push(serde_json::json!({
            "frame": frame,
            "held": held,
            "submissions": submits,
            "vblank_index": state.frame_index,
            "active_base_word": base,
            "linear_rgb565": display.linear_rgb565(),
            "rgb565_sha256": hash_words(&memory[base..base + FRAMEBUFFER_SLOT_WORDS as usize]),
            "d16_sha256": hash_words(&memory[depth]),
            "game_sha256": regions.iter().map(|(_, range)| hash_words(&memory[range.clone()])).collect::<Vec<_>>(),
        }));
    }
    Ok(Run {
        frames,
        durations,
        cpu_steps,
        gpu_stats: sim.gpu_parallel_stats().cloned(),
        first_present_gpu_stats,
    })
}

fn hash_words(words: &[u16]) -> String {
    let mut sha = Sha256::new();
    // Rust's native u16 storage may differ in endianness from this receipt.
    let mut bytes = [0; 8_192];
    for chunk in words.chunks(bytes.len() / 2) {
        for (&word, destination) in chunk.iter().zip(bytes.chunks_exact_mut(2)) {
            destination.copy_from_slice(&word.to_le_bytes());
        }
        sha.update(&bytes[..chunk.len() * 2]);
    }
    format!("{:x}", sha.finalize())
}
