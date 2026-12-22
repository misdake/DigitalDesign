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
    let mode = args.next().expect("expected check, render or timeline");
    let file = args
        .next()
        .expect("expected a CB06 image or GPU test fixture");
    match mode.as_str() {
        "check" => check(&file),
        #[cfg(feature = "geometry-control-upload")]
        "render" => render::run(&file),
        #[cfg(feature = "geometry-control-upload")]
        "timeline" => timeline::run(&file),
        _ => panic!(
            "expected check, render or timeline (the last two require geometry-control-upload)"
        ),
    }
}

fn check(file: &str) {
    // Check the packaged demo against its expected clip lengths and CB layout.
    const WALK: u16 = 59;
    const RUN: u16 = 90;
    const END_RUN: u16 = 111;
    const STATIC_SECTOR: u16 = (0x100400u32 / 128) as u16;
    const DYNAMIC_SECTOR: u16 = (0x300000u32 / 128) as u16;
    const STATIC_STRIDE: u16 = 1;
    const POSE_STRIDE: u16 = 16;
    const STATIC_LAST: u16 = 17;
    const DYNAMIC_LAST: u16 = 391;
    let pkg = std::fs::read(file).unwrap();
    let mut sim =
        CpuV3SystemSim::from_single_flash(&pkg, 0xd00d, VBlankMode::PauseOnFrameIndexWait).unwrap();
    let mut count = 0;
    let mut case = |keys: u16, action: u16, pose: u16, stick: [u8; 2]| {
        sim.publish_input(Some(ControllerSnapshot {
            mode: InputMode::Analog,
            buttons_active_low: !keys,
            right: [128; 2],
            left: stick,
        }));
        let slot = 1 ^ (count & 1);
        let mut jobs = vec![];
        let mut retraces = 0;
        for _ in 0..50 {
            sim.run(2000).unwrap();
            if sim.gpu().busy() {
                let mut dev = sim.gpu().clone();
                let job = dev.take_submission().unwrap();
                jobs.push((job.base_sector, job.count_minus_one));
                sim.advance_host_time(std::time::Duration::from_micros(if jobs.len() == 1 {
                    1900
                } else {
                    15400
                }));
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
            jobs,
            [
                (
                    STATIC_SECTOR + (2 * action + slot) * STATIC_STRIDE,
                    STATIC_LAST
                ),
                (
                    DYNAMIC_SECTOR + (2 * pose + slot) * POSE_STRIDE,
                    DYNAMIC_LAST
                )
            ],
            "frame {count}"
        );
        let ram = sim.cpu_mut().physical_memory_mut();
        let u = 0x101000 / 2;
        let word =
            |k: usize| (u32::from(ram[u + 2 * k]) | (u32::from(ram[u + 2 * k + 1]) << 16)) as i32;
        let (c, s, d) = (word(11), word(15), word(17));
        assert_eq!(word(13), -s);
        if stick == [128; 2] {
            assert_eq!((c, s, d), (65536, 0, 84 * 2048));
        } else {
            let i = count - 196 + 1;
            let angle = if i < 50 {
                2 * i as i32
            } else {
                98 - 2 * (i as i32 - 49)
            };
            let a = (angle as f64).to_radians();
            assert_eq!(
                (c, s, d),
                (
                    (a.cos() * 65536.).round() as i32,
                    (a.sin() * 65536.).round() as i32,
                    84 * 2048
                )
            );
        }
        let digit = 0x101100 / 2 + slot as usize * 64;
        assert_eq!(ram[digit], if count == 0 { 0x482a } else { 0x4821 });
        assert_eq!(ram[digit + 16], if count == 0 { 0x4836 } else { 0x4833 });
        assert_eq!(ram[digit + 32], if count == 0 { 0x482a } else { 0x4823 });
        assert_eq!(retraces, 2);
        assert_eq!(
            sim.display_state().active_base,
            0x200000 + u32::from(slot) * 0x20000
        );
        count += 1;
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
            case(held, action, base + n % (end - base), [128; 2]);
        }
    }
    for i in 1..=160 {
        case(
            if i < 50 { 16 } else { 64 },
            2,
            RUN + i % (END_RUN - RUN),
            if i < 50 { [255, 0] } else { [0, 255] },
        );
    }
    println!("{count} presents, {} matched CB starts", 2 * count);
}
