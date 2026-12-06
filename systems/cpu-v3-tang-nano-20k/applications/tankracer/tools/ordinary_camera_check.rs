//! Run the ordinary controller path and inspect the View sent to the GPU.
use super::{fs, CpuV3SystemSim, Path, Result, StepOutcome, VBlankMode};
use cpu_v3_tang_nano_20k::{
    host_io::{TankRacerXInput, XInputSample},
    input_device::{ControllerSnapshot, InputMode},
    GPU_COMMAND_COUNT, GPU_COMMAND_START, GPU_DEVICE,
};
use gpu_v2::system::command::abi::DeviceSubmission;
use std::{collections::VecDeque, time::Duration};

const RIGHT: u16 = 1 << 5;
const LEFT: u16 = 1 << 7;
const THROTTLE: u16 = 1 << 9;
const REAR: u16 = 1 << 12;
const RESTART: u16 = 1;
const START: u16 = 1 << 3;
const PAUSE_AT: usize = 25;
const TURN_AT: usize = 112;
const REAR_AT: usize = 124;
const FRONT_AT: usize = 127;
const LEFT_AT: usize = 130;
const FRAMES: usize = 152;
const RESTARTED_FRAMES: usize = 4;
const INPUT_DEVICE: u8 = 5;
const INPUT_ACK: u8 = 8;

fn buttons(frame: usize) -> u16 {
    match frame {
        0..TURN_AT => THROTTLE,
        TURN_AT..REAR_AT => THROTTLE | RIGHT,
        REAR_AT..FRONT_AT => THROTTLE | REAR,
        LEFT_AT..FRAMES => THROTTLE | LEFT,
        _ => THROTTLE,
    }
}

fn publish(sim: &mut CpuV3SystemSim, held: u16, xbox: Option<&mut TankRacerXInput>) {
    let snapshot = if let Some(mapper) = xbox {
        let mut buttons = 0;
        for (ds2, xinput) in [
            (START, 0x0010),
            (RESTART, 0x0020),
            (REAR, 0x8000),
            (LEFT, 0x0004),
        ] {
            if held & ds2 != 0 {
                buttons |= xinput;
            }
        }
        mapper.map(XInputSample {
            buttons,
            right_trigger: if held & THROTTLE != 0 { 255 } else { 0 },
            left: [if held & RIGHT != 0 { 16_384 } else { 0 }, 0],
            ..XInputSample::default()
        })
    } else {
        ControllerSnapshot {
            mode: InputMode::Analog,
            // Right is a real D-pad input. Left uses the DS2 stick here and
            // the D-pad in the XInput schedule.
            buttons_active_low: !(held & !LEFT),
            left: [if held & LEFT != 0 { 64 } else { 128 }, 128],
            right: [128; 2],
        }
    };
    sim.publish_input(Some(snapshot));
}

fn submitted_forward(memory: &[u16], count: u16, root: u16) -> Result<Option<[i32; 4]>> {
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
                return Ok(Some(std::array::from_fn(|i| {
                    i32::from(memory[start + i * 2]) | (i32::from(memory[start + i * 2 + 1]) << 16)
                })));
            }
        }
    }
    Ok(None)
}

pub fn run(app: &Path, output: &Path) -> Result<()> {
    fs::create_dir(output)?;
    let bytes = fs::read(app.join("cpu-v3-boot.bin"))?;
    let on_time = run_schedule(&bytes, output, false)?;
    let late = run_schedule(&bytes, output, true)?;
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
    let turn = |a: [i32; 4], b: [i32; 4]| {
        i64::from(a[0]) * i64::from(b[2]) - i64::from(a[2]) * i64::from(b[0])
    };
    let right = turn(a, b);
    let left = turn(views[LEFT_AT - 1], views[FRAMES - 1]);
    if right.abs().min(left.abs()) < 1 << 25
        || right.signum() == left.signum()
        || dot(b, rear) >= -(1 << 30)
        || dot(rear, front) >= -(1 << 30)
        || pictures[REAR_AT] == pictures[REAR_AT - 1]
        || pictures[FRONT_AT] == pictures[REAR_AT]
    {
        return Err(format!(
            "expected opposite steering and held rear View: right {right}, left {left}, views {b:?} {rear:?} {front:?}"
        )
        .into());
    }
    println!(
        "{FRAMES} updates and presents match between DS2 and XInput, including trigger throttle, D-pad and stick steering, held rear view, pause and restart."
    );
    Ok(())
}

struct Run {
    views: Vec<[i32; 4]>,
    pictures: Vec<u64>,
    samples: Vec<u64>,
}

fn run_schedule(bytes: &[u8], output: &Path, stall: bool) -> Result<Run> {
    let mut sim =
        CpuV3SystemSim::from_single_flash(bytes, 0xd00d, VBlankMode::Manual)?.with_functional_gpu();
    let mut xbox = stall.then(TankRacerXInput::default);
    publish(&mut sim, buttons(0), xbox.as_mut());
    let total_frames = FRAMES + RESTARTED_FRAMES;
    let mut views = Vec::with_capacity(total_frames);
    let mut pictures = Vec::new();
    let mut samples = Vec::with_capacity(FRAMES);
    let mut count = 0;
    let mut submission = None;
    let mut pending_presents = VecDeque::<bool>::new();
    let mut wall_ms = 0;
    let mut vblank = 1;
    let mut pause = None;
    let mut pause_stage = 0;
    let mut paused_input_samples = 0;
    let mut pause_presents = 0;
    for step in 0..350_000_000 {
        if step % 50_000 == 0 {
            sim.advance_host_time(Duration::from_millis(1));
            wall_ms += 1;
        }
        if let Some(start) = pause {
            if pause_stage == 0 && wall_ms - start >= 90 {
                publish(&mut sim, buttons(PAUSE_AT), xbox.as_mut());
                pause_stage = 1;
            }
            if pause_stage == 1 && wall_ms - start >= 180 {
                publish(&mut sim, buttons(PAUSE_AT) | START, xbox.as_mut());
                pause_stage = 2;
            }
        }
        while wall_ms * 60 >= vblank * 1000 {
            vblank += 1;
            if sim.advance_vblank() {
                let frame = pictures.len();
                let world = pending_presents
                    .pop_front()
                    .ok_or("display presented without a GPU submission")?;
                let pixels = sim.render_active_framebuffer();
                let hash = pixels.iter().fold(0xcbf29ce484222325u64, |h, p| {
                    (h ^ u64::from(*p)).wrapping_mul(0x100000001b3)
                });
                if !world {
                    if !stall || pictures.last() == Some(&hash) {
                        return Err("pause did not present a distinct overlay".into());
                    }
                    pause_presents += 1;
                    if frame == PAUSE_AT && pause_presents == 1 {
                        write_picture(&output.join("paused.ppm"), &pixels)?;
                    } else if frame == FRAMES && pause_presents == 2 {
                        publish(&mut sim, THROTTLE | RESTART, xbox.as_mut());
                    } else {
                        return Err(format!("unexpected pause present after frame {frame}").into());
                    }
                    continue;
                }
                pictures.push(hash);
                if stall && frame == PAUSE_AT {
                    write_picture(&output.join("resumed.ppm"), &pixels)?;
                } else if !stall && frame >= FRAMES {
                    write_picture(
                        &output.join(format!("restarted-{:03}.ppm", frame - FRAMES)),
                        &pixels,
                    )?;
                } else if !stall
                    && (frame < RESTARTED_FRAMES
                        || [
                            PAUSE_AT - 1,
                            PAUSE_AT,
                            TURN_AT - 1,
                            REAR_AT - 1,
                            REAR_AT,
                            FRONT_AT,
                        ]
                        .contains(&frame))
                {
                    write_picture(&output.join(format!("frame-{frame:03}.ppm")), &pixels)?;
                }
            }
        }
        if pictures.len() == total_frames {
            break;
        }
        let step = sim
            .step_observing(|event, memory| {
                if event.device == GPU_DEVICE && event.channel == GPU_COMMAND_COUNT {
                    count = event.value;
                } else if event.device == GPU_DEVICE && event.channel == GPU_COMMAND_START {
                    submission = Some(submitted_forward(memory, count, event.value));
                } else if event.device == INPUT_DEVICE
                    && event.channel == INPUT_ACK
                    && views.len() < FRAMES
                {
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
            if let Some(error) = sim.gpu().last_error() {
                return Err(format!("frame {} GPU error {error:?}", views.len() + 1).into());
            }
            let view = view?;
            pending_presents.push_back(view.is_some());
            let Some(view) = view else { continue };
            if (pause.is_some() && pause_stage < 2)
                || (stall && views.len() >= FRAMES && pause_presents != 2)
            {
                return Err("the world submitted another frame while paused".into());
            }
            views.push(view);
            let frame = views.len();
            let held = match frame {
                PAUSE_AT if stall => {
                    pause = Some(wall_ms);
                    buttons(frame) | START
                }
                FRAMES if stall => THROTTLE | START,
                FRAMES => THROTTLE | RESTART,
                frame if frame == FRAMES + 1 => THROTTLE | RESTART,
                frame if frame >= FRAMES => THROTTLE,
                _ => buttons(frame),
            };
            if frame < total_frames {
                publish(&mut sim, held, xbox.as_mut());
            }
            if stall && frame % 8 == 0 {
                sim.advance_host_time(Duration::from_millis(75));
                wall_ms += 75;
            }
        }
        if let Some(StepOutcome::Halted { signal }) = step {
            return Err(format!(
                "application halted at frame {} with 0x{signal:04x}",
                views.len()
            )
            .into());
        }
    }
    if views.len() < total_frames || pictures.len() != total_frames || samples.len() != FRAMES {
        return Err(format!(
            "{} Views, {} presents, {} input samples",
            views.len(),
            pictures.len(),
            samples.len()
        )
        .into());
    }
    if stall && (pause_stage != 2 || paused_input_samples != 2) {
        return Err("the pause and resume controller edges were not both observed".into());
    }
    for i in 0..RESTARTED_FRAMES {
        let restarted = FRAMES + i;
        if views[i] != views[restarted] || pictures[i] != pictures[restarted] {
            return Err(format!(
                "restart frame {i} differs from the opening race: View {:?} vs {:?}, pixel hash {:016x} vs {:016x}",
                views[i], views[restarted], pictures[i], pictures[restarted]
            ).into());
        }
    }
    views.truncate(FRAMES);
    pictures.truncate(FRAMES);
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

fn write_picture(path: &Path, pixels: &[u32]) -> Result<()> {
    let mut ppm = b"P6\n400 240\n255\n".to_vec();
    for &pixel in pixels {
        ppm.extend_from_slice(&[(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8]);
    }
    fs::write(path, ppm)?;
    Ok(())
}
