//! Run the ordinary controller path and inspect the View sent to the GPU.
use super::{CpuV3SystemSim, Path, Result, StepOutcome, VBlankMode, fs};
use cpu_v3_tang_nano_20k::{
    GPU_COMMAND_COUNT, GPU_COMMAND_START, GPU_DEVICE,
    input_device::{ControllerSnapshot, InputMode},
};
use gpu_v2::system::command::abi::DeviceSubmission;
use std::time::Duration;

const RIGHT: u16 = 1 << 5;
const THROTTLE: u16 = 1 << 14;
const REAR: u16 = 1 << 9;
const QUIT: u16 = 1;
const START: u16 = 1 << 3;
const PAUSE_AT: usize = 105;
const TURN_AT: usize = 112;
const REAR_AT: usize = 124;
const FRONT_AT: usize = 127;
const FRAMES: usize = 130;
const INPUT_DEVICE: u8 = 5;
const INPUT_ACK: u8 = 8;

fn buttons(frame: usize) -> u16 {
    match frame {
        0..TURN_AT => THROTTLE,
        TURN_AT..REAR_AT => THROTTLE | RIGHT,
        REAR_AT..FRONT_AT => THROTTLE | REAR,
        FRONT_AT..FRAMES => THROTTLE,
        _ => QUIT,
    }
}

fn publish(sim: &mut CpuV3SystemSim, held: u16) {
    sim.publish_input(Some(ControllerSnapshot {
        mode: InputMode::Digital,
        buttons_active_low: !held,
        left: [128; 2],
        right: [128; 2],
    }));
}

fn submitted_forward(memory: &[u16], count: u16, root: u16) -> Result<[i32; 4]> {
    let list = DeviceSubmission::from_device_words(count, root)?;
    let base = usize::from(root) * 64;
    let mut spans = Vec::new();
    if let Some(segments) = list.segment_count() {
        for link in memory[base + 64 - 2 * segments..base + 64].chunks_exact(2) {
            let first = usize::from(link[1] & 31);
            let end = 1 + usize::from(link[1] >> 5);
            let base = usize::from(link[0]) * 64;
            spans.push(base + first * 2..base + end * 2);
        }
    } else {
        spans.push(base..base + 2 * (usize::from(count) + 1));
    }
    for span in spans {
        for command in memory[span].chunks_exact(2) {
            // A 128-byte DMA_LOCAL to View23. The third GPU row is the
            // positive-forward depth row and carries the eye translation.
            if command[1] >> 12 == 1 && command[0] & 1023 == (92 << 3) | (2 << 1) {
                let sector = ((command[1] & 4095) << 4) | (command[0] >> 12);
                let start = usize::from(sector) * 64 + 16;
                return Ok(std::array::from_fn(|i| {
                    i32::from(memory[start + i * 2]) | (i32::from(memory[start + i * 2 + 1]) << 16)
                }));
            }
        }
    }
    Err("missing View in GPU submission".into())
}

pub fn run(app: &Path, output: &Path) -> Result<()> {
    fs::create_dir(output)?;
    let bytes = fs::read(app.join("cpu-v3-boot.bin"))?;
    let on_time = run_schedule(&bytes, Some(output), false)?;
    let late = run_schedule(&bytes, None, true)?;
    if on_time.views != late.views || on_time.pictures != late.pictures {
        return Err("wall-time stalls changed the fixed-tick View or picture sequence".into());
    }
    if late.samples[FRAMES - 1] <= on_time.samples[FRAMES - 1] {
        return Err("overrun schedule did not take longer to finish".into());
    }
    fs::write(
        output.join("tick-wall-times-ms.json"),
        serde_json::to_vec_pretty(&[on_time.samples, late.samples])?,
    )?;
    let views = on_time.views;
    let pictures = on_time.pictures;
    fs::write(
        output.join("views.json"),
        serde_json::to_vec_pretty(&views)?,
    )?;
    fs::write(
        output.join("frame-hashes.json"),
        serde_json::to_vec_pretty(&pictures)?,
    )?;
    let a = views[TURN_AT - 1];
    let b = views[REAR_AT - 1];
    let rear = views[REAR_AT];
    let front = views[FRONT_AT];
    let dot = |a: [i32; 4], b: [i32; 4]| {
        i64::from(a[0]) * i64::from(b[0]) + i64::from(a[2]) * i64::from(b[2])
    };
    let turn = (i64::from(a[0]) * i64::from(b[2]) - i64::from(a[2]) * i64::from(b[0])).abs();
    if turn < 1 << 25
        || dot(b, rear) >= -(1 << 30)
        || dot(rear, front) >= -(1 << 30)
        || pictures[REAR_AT] == pictures[REAR_AT - 1]
        || pictures[FRONT_AT] == pictures[REAR_AT]
    {
        return Err(format!(
            "expected turning, rear and restored forward View: {a:?} {b:?} {rear:?} {front:?}"
        )
        .into());
    }
    println!("{FRAMES} fixed updates and presents match across on-time, late and paused schedules");
    Ok(())
}

struct Run {
    views: Vec<[i32; 4]>,
    pictures: Vec<u64>,
    samples: Vec<u64>,
}

fn run_schedule(bytes: &[u8], output: Option<&Path>, stall: bool) -> Result<Run> {
    let mut sim =
        CpuV3SystemSim::from_single_flash(bytes, 0xd00d, VBlankMode::Manual)?.with_functional_gpu();
    publish(&mut sim, buttons(0));
    let mut views = Vec::with_capacity(FRAMES);
    let mut pictures = Vec::new();
    let mut samples = Vec::with_capacity(FRAMES + 1);
    let mut count = 0;
    let mut submission = None;
    let mut halt = None;
    let mut wall_ms = 0;
    let mut vblank = 1;
    let mut pause = None;
    let mut pause_stage = 0;
    let mut paused_input_samples = 0;
    for step in 0..300_000_000 {
        if step % 50_000 == 0 {
            sim.advance_host_time(Duration::from_millis(1));
            wall_ms += 1;
        }
        if let Some(start) = pause {
            if pause_stage == 0 && wall_ms - start >= 90 {
                publish(&mut sim, buttons(PAUSE_AT));
                pause_stage = 1;
            }
            if pause_stage == 1 && wall_ms - start >= 180 {
                publish(&mut sim, buttons(PAUSE_AT) | START);
                pause_stage = 2;
            }
        }
        while wall_ms * 60 >= vblank * 1000 {
            vblank += 1;
            if sim.advance_vblank() {
                let frame = pictures.len();
                if frame >= views.len() {
                    return Err("display presented without a submitted View".into());
                }
                let pixels = sim.render_active_framebuffer();
                let hash = pixels.iter().fold(0xcbf29ce484222325u64, |h, p| {
                    (h ^ u64::from(*p)).wrapping_mul(0x100000001b3)
                });
                pictures.push(hash);
                if let Some(output) = output
                    .filter(|_| [1, TURN_AT - 1, REAR_AT - 1, REAR_AT, FRONT_AT].contains(&frame))
                {
                    let mut ppm = b"P6\n400 240\n255\n".to_vec();
                    for pixel in pixels {
                        ppm.extend_from_slice(&[
                            (pixel >> 16) as u8,
                            (pixel >> 8) as u8,
                            pixel as u8,
                        ]);
                    }
                    fs::write(output.join(format!("frame-{frame:03}.ppm")), ppm)?;
                }
            }
        }
        let step = sim
            .step_observing(|event, memory| {
                if event.device == GPU_DEVICE && event.channel == GPU_COMMAND_COUNT {
                    count = event.value;
                } else if event.device == GPU_DEVICE && event.channel == GPU_COMMAND_START {
                    submission = Some(submitted_forward(memory, count, event.value));
                } else if event.device == INPUT_DEVICE && event.channel == INPUT_ACK {
                    if pause.is_some() && pause_stage < 2 {
                        paused_input_samples += 1;
                    } else {
                        samples.push(wall_ms);
                    }
                }
                true
            })
            .map_err(|e| format!("{e:?}"))?;
        if let Some(view) = submission.take() {
            if pause.is_some() && pause_stage < 2 {
                return Err("the world submitted another frame while paused".into());
            }
            views.push(view?);
            if let Some(error) = sim.gpu().last_error() {
                return Err(format!("frame {} GPU error {error:?}", views.len()).into());
            }
            let held = buttons(views.len());
            if stall && views.len() == PAUSE_AT {
                pause = Some(wall_ms);
                publish(&mut sim, held | START);
            } else {
                publish(&mut sim, held);
            }
            if stall && views.len() % 8 == 0 {
                sim.advance_host_time(Duration::from_millis(75));
                wall_ms += 75;
            }
        }
        if let Some(StepOutcome::Halted { signal }) = step {
            halt = Some(signal);
            break;
        }
    }
    if halt != Some(0x600d)
        || views.len() != FRAMES
        || pictures.len() != FRAMES
        || samples.len() != FRAMES + 1
    {
        return Err(format!(
            "halt={halt:?}; {} Views, {} presents, {} input samples",
            views.len(),
            pictures.len(),
            samples.len()
        )
        .into());
    }
    if stall && (pause_stage != 2 || paused_input_samples != 2) {
        return Err("the pause and resume controller edges were not both observed".into());
    }
    for (i, times) in samples.windows(2).enumerate() {
        let spacing = if (i + 2) % 3 == 0 { 34 } else { 33 };
        if times[1] - times[0] < spacing {
            return Err(format!("tick {} caught up after a missed refresh", i + 2).into());
        }
    }
    Ok(Run {
        views,
        pictures,
        samples,
    })
}
