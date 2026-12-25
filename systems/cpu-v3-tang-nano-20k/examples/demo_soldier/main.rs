//! Exercise the compiled 20K program against simulated controller and VBlank.
//! GPU data and timing are checked separately in the native cycle runner.
use cpu_v3_tang_nano_20k::{
    input_device::{ControllerSnapshot, InputMode},
    system_sim::{CpuV3SystemSim, VBlankMode},
};
#[cfg(feature = "geometry-control-upload")]
mod render;
#[cfg(feature = "geometry-control-upload")]
mod timeline;

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args
        .next()
        .expect("expected check, render, timeline or timeline-trio");
    let file = args
        .next()
        .expect("expected a CB06 image or GPU test fixture");
    match mode.as_str() {
        "check" => check(&file),
        #[cfg(feature = "geometry-control-upload")]
        "render" => render::run(&file),
        #[cfg(feature = "geometry-control-upload")]
        "timeline" => timeline::run(&file, false),
        #[cfg(feature = "geometry-control-upload")]
        "timeline-trio" => timeline::run(&file, true),
        _ => panic!(
            "expected check, render, timeline or timeline-trio (GPU modes require geometry-control-upload)"
        ),
    }
}

fn check(file: &str) {
    // Check the packaged demo against its expected clip lengths and CB layout.
    const WALK: u16 = 118;
    const RUN: u16 = 180;
    const END_RUN: u16 = 222;
    const STATIC_SECTOR: u16 = (0x100500u32 / 128) as u16;
    const DYNAMIC_SECTOR: u16 = (0x330000u32 / 128) as u16;
    const STATIC_STRIDE: u16 = 1;
    const POSE_STRIDE: u16 = 16;
    const STATIC_LAST: u16 = 23;
    const DYNAMIC_LAST: u16 = 507;
    let pkg = std::fs::read(file).unwrap();
    let mut sim =
        CpuV3SystemSim::from_single_flash(&pkg, 0xd00d, VBlankMode::PauseOnFrameIndexWait).unwrap();
    let mut count = 0;
    let mut previous_ms = None;
    let mut last = [(0i32, 0i32); 3];
    let mut motion = [0u32; 3];
    let mut previous_ticks = 1;
    let mut case = |keys: u16, action: u16, pose: u16, stick: [u8; 2], yaw: i32, right: [u8; 2]| {
        sim.publish_input(Some(ControllerSnapshot {
            mode: InputMode::Analog,
            buttons_active_low: !keys,
            right,
            left: stick,
        }));
        let slot = 1 ^ (count & 1);
        let mut jobs = vec![];
        let mut actors = vec![];
        // Most frames finish before VBlank in this control-only test.
        // Occasionally cross one refresh while the GPU is still busy.
        let late = action == 3 && count % 4 == 1;
        let mut retraces = 0;
        for _ in 0..100 {
            sim.run(2000).unwrap();
            if sim.gpu().busy() {
                let mut dev = sim.gpu().clone();
                let job = dev.take_submission().unwrap();
                if !jobs.is_empty() {
                    let ram = sim.cpu_mut().physical_memory_mut();
                    let word = |k: usize| {
                        let at = 0x101000 / 2 + 2 * k;
                        (u32::from(ram[at]) | (u32::from(ram[at + 1]) << 16)) as i32
                    };
                    assert_eq!(word(13), -word(15));
                    actors.push((word(11), word(15), word(19), word(17)));
                }
                jobs.push((job.base_sector, job.count_minus_one));
                sim.advance_host_time(std::time::Duration::from_micros(if jobs.len() == 1 {
                    1900
                } else {
                    9100
                }));
                if late && jobs.len() == 3 {
                    assert!(!sim.advance_vblank());
                    retraces += 1;
                }
                dev.complete(false);
                sim.cpu_mut().attach_device(4, Box::new(dev));
            }
            if sim.waiting_for_vblank() || sim.blocked_on_vblank() {
                retraces += 1;
                if sim.advance_vblank() {
                    break;
                }
            }
        }
        assert_eq!(
            jobs[0],
            (
                STATIC_SECTOR + (2 * action + slot) * STATIC_STRIDE,
                STATIC_LAST
            ),
            "frame {count}, keys {keys}, jobs {jobs:?}"
        );
        assert_eq!(jobs.len(), if action == 3 { 4 } else { 2 });
        for (i, &(base, len)) in jobs[1..].iter().enumerate() {
            assert_eq!(len, DYNAMIC_LAST);
            let n = (base - DYNAMIC_SECTOR) / POSE_STRIDE;
            assert_eq!(base, DYNAMIC_SECTOR + n * POSE_STRIDE);
            let (c, s, x, z) = actors[i];
            if action == 3 {
                let frame = n;
                assert!(frame < END_RUN);
                assert!((3469 * 16..=29299 * 16).contains(&(x + 16384 * 16)));
                assert!((20972 * 16..=33842 * 16).contains(&z));
                for &(_, _, bx, bz) in &actors[..i] {
                    assert!(f64::from(x - bx).hypot(f64::from(z - bz)) > 0.85 * 65536.);
                }
                if last[i].1 != 0 {
                    let speed =
                        f64::from(x - last[i].0).hypot(f64::from(z - last[i].1)) * 60. / 65536.;
                    let clip = usize::from(frame >= WALK) + usize::from(frame >= RUN);
                    if previous_ticks == 1 {
                        assert!(
                            (speed - [0., 1.715, 4.461][clip]).abs() < 0.012,
                            "speed={speed} pose={frame}"
                        );
                    } else {
                        // Both steps may straddle a turn or gait change.
                        assert!(speed <= 2.0 * 4.473);
                        if clip == 2 && speed > 4.473 {
                            assert!((speed - 2.0 * 4.461).abs() < 0.024);
                        }
                    }
                    motion[clip] += 1;
                }
                last[i] = (x, z);
            } else {
                assert_eq!(n, pose);
                let a = f64::from(yaw).to_radians();
                assert_eq!(
                    (c, s, x, z),
                    (
                        (a.cos() * 65536.).round() as i32,
                        (a.sin() * 65536.).round() as i32,
                        0,
                        84 * 2048
                    )
                );
            }
        }
        let ram = sim.cpu_mut().physical_memory_mut();
        assert_eq!(ram[0x100000 / 2], 0x2000 + slot * 512);
        let normal = 0x100044 / 2;
        let light = [0, 1, 2].map(|i| ram[normal + i] as i16);
        let squared = light.map(|v| i64::from(v).pow(2)).iter().sum::<i64>();
        assert!(
            (squared - (1 << 28)).abs() <= 32768,
            "invalid light {light:?}"
        );
        let tag = 0x101a00 / 2 + slot as usize * 64 + 32;
        let source = if light[2] > 0 { 0x5ef4 } else { 0x5ef0 };
        assert_eq!([ram[tag], ram[tag + 16]], [source, source + 2]);
        let digit = 0x101100 / 2 + slot as usize * 64;
        let glyphs = previous_ms.unwrap_or([10, 22, 10]);
        for i in 0..3 {
            assert_eq!(ram[digit + 16 * i], 0x4820 + glyphs[i]);
        }
        previous_ms = Some(if action == 3 { [2, 21, 2] } else { [1, 13, 0] });
        assert_eq!(retraces, if late { 2 } else { 1 });
        previous_ticks = retraces;
        assert_eq!(
            sim.display_state().active_base,
            0x200000 + u32::from(slot) * 0x20000
        );
        if action != 3 {
            last = [(0, 0); 3];
        }
        count += 1;
        (retraces, light)
    };
    for (key, action, base, end) in [
        (0, 2, RUN, END_RUN),
        (0x800, 0, 0, WALK),
        (32, 1, WALK, RUN),
        (0x400, 0, 0, WALK),
        (128, 2, RUN, END_RUN),
    ] {
        for n in 0..=end - base {
            let held = if n < 5 { key } else { 0 };
            case(held, action, base + n % (end - base), [128; 2], 0, [128; 2]);
        }
    }
    for i in 1..=160 {
        case(
            if i < 50 { 16 } else { 64 },
            2,
            RUN + i % (END_RUN - RUN),
            if i < 50 { [255, 0] } else { [0, 255] },
            if i < 50 { i as i32 } else { 98 - i as i32 },
            [128; 2],
        );
    }
    for f in 0..900 {
        case(if f < 4 { 8 } else { 0 }, 3, 0, [128; 2], 0, [128; 2]);
    }
    case(8, 2, RUN + 161 % (END_RUN - RUN), [128; 2], -62, [128; 2]);
    // SELECT replays from the opening pose. A stick movement takes over.
    case(1, 2, RUN, [128; 2], 0, [128; 2]);
    case(1, 2, RUN + 1, [128; 2], 0, [128; 2]);
    case(0, 2, RUN + 2, [255, 128], 1, [128; 2]);
    // Move the light without turning the character. Check wrap, the pole
    // limit, and both opposite directions in the real Global64 descriptor.
    for i in 1..=70 {
        let (_, light) = case(0, 2, RUN + (2 + i) % (END_RUN - RUN), [128; 2], 1, [255, 0]);
        let a = (f64::from(i) - 35.).to_radians();
        let p = f64::from((30 + i).min(80)).to_radians();
        for (v, expected) in
            light
                .into_iter()
                .zip([p.cos() * a.sin(), -p.sin(), -p.cos() * a.cos()])
        {
            assert!((f64::from(v) - expected * 16384.).abs() < 1.);
        }
    }
    let (_, down) = case(0, 2, RUN + 73 % (END_RUN - RUN), [128; 2], 1, [0, 255]);
    assert!(down[0] > 0 && down[1] > -16135);
    // Replay to completion with occasional missed VBlanks in Trio. Derive
    // expected headings from the shots, independent of packed cue lookup.
    let mut tick = 0;
    while tick <= 2160 {
        let (start, duration, hold, a, b, clip, base, frames) = match tick {
            0..300 => (0, 300, 48, 0, -105, 2, RUN, END_RUN - RUN),
            300..660 => (300, 360, 12, -105, -255, 1, WALK, RUN - WALK),
            660..960 => (660, 300, 0, -32, -32, 0, 0, WALK),
            960..1740 => (960, 780, 0, 0, 0, 3, 0, 1),
            _ => (1740, 420, 12, -150, 0, 2, RUN, END_RUN - RUN),
        };
        let t = tick - start;
        let u = ((f64::from(t) - hold as f64) / f64::from(duration - hold - 30)).clamp(0., 1.);
        let yaw = (f64::from(a) + f64::from(b - a) * u * u * (3. - 2. * u)).round_ties_even();
        let (ticks, light) = case(
            u16::from(tick == 0),
            clip,
            base + t % frames,
            [128; 2],
            yaw as i32,
            [128; 2],
        );
        match tick {
            716 => assert!(light[0] < -15000),
            842 => assert!(light[0] > 15000),
            897 => assert!(light[1] < -15000),
            _ => (),
        }
        tick += ticks;
    }
    assert!(motion.iter().all(|&n| n > 0));
    println!("{count} presents, idle/walk/run steps {motion:?}");
}
