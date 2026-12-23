//! Exercise the RCC program using simulated DS2, GPU completion and display events.
use cpu_v3_tang_nano_20k::{
    input_device::{ControllerSnapshot, InputMode},
    system_sim::{CpuV3SystemSim, VBlankMode},
};
#[cfg(feature = "geometry-control-upload")]
mod render;

fn main() {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap();
    let file = args.next().unwrap();
    match command.as_str() {
        "check" => check(&file),
        #[cfg(feature = "geometry-control-upload")]
        "render" => render::run(&file),
        _ => panic!("expected check or render"),
    }
}

fn check(file: &str) {
    let pkg = std::fs::read(file).unwrap();
    let mut sim =
        CpuV3SystemSim::from_single_flash(&pkg, 0xd00d, VBlankMode::PauseOnFrameIndexWait).unwrap();
    let mut count = 0;
    let mut starts = Vec::new();
    let mut growth = [30u16, 30, 30, 30, 0, 0, 0, 0, 0];

    let mut case =
        |keys: u16, frame: u16, level: Option<u16>, shown: bool, paused: bool, fade: [u16; 5]| {
            sim.publish_input(Some(ControllerSnapshot {
                mode: InputMode::Analog,
                buttons_active_low: !keys,
                right: [128; 2],
                left: [128; 2],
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
                    sim.advance_host_time(std::time::Duration::from_micros(24800));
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
            let ram = sim.cpu_mut().physical_memory_mut();
            let info = 0x80000 + usize::from(frame) * 2;
            let sector = 0x2100 + ram[info] * 32;
            assert_eq!(jobs, [(sector, ram[info + 1])], "case {count}");
            let source = |i: usize| {
                let n = usize::from(sector) * 64 + i * 2;
                ((ram[n + 1] & 4095) << 4) | (ram[n] >> 12)
            };
            let motion = 0x4a00 + 3 * frame;
            assert_eq!(source(1), 0x2400 + slot);
            assert_eq!(source(2), motion, "case {count}");

            assert_eq!(source(4), motion + 2);
            let actual = (source(5) - 0x2440) / 3;
            if let Some(level) = level {
                assert_eq!(actual, level, "height at {count}");
            }
            assert!(actual <= 200);
            for i in 0..3 {
                assert_eq!(source(i + 5), 0x2440 + actual * 3 + i as u16);
            }
            let ridge = 0x3e00 + actual * 3;
            assert_eq!(
                [source(3), source(8), source(9)],
                [ridge, ridge + 1, ridge + 2]
            );
            let patches = 0x82200 + usize::from(ram[info]) * 8;
            for (index, n) in fade.into_iter().enumerate().skip(1) {
                assert_eq!(
                    source(ram[patches + index] as usize),
                    0x2c40 + n,
                    "layer {index} tick {count}"
                );
            }
            let wind = ram[patches + 6] as usize;
            for i in 0..2 {
                assert_eq!(source(wind + i), 0x4380 + (count % 150) * 2 + i as u16);
            }
            assert_eq!(source(wind + 2), motion + 1);
            assert_eq!(source(wind + 3), 0x44c0 + actual);
            assert_eq!(source(wind + 4), 0x2ca0 + count % 150);
            let forest = usize::from(sector) * 64 + 1024;
            for (band, h) in [20, 24, 28, 32, 40, 48, 60, 76, 92].into_iter().enumerate() {
                let height = (actual * h + 100) / 200;
                let current = growth[band];
                growth[band] = if height >= 34 {
                    0
                } else if height <= 31 && fade[0] > (band / 2) as u16 {
                    (current + 1).min(30)
                } else {
                    current.saturating_sub(1).min(8)
                };
                let pos = if band == 0 {
                    patches
                } else {
                    forest + 8 - band
                };
                assert_eq!(
                    source(ram[pos] as usize),
                    0x2c60 + growth[band],
                    "band {band}, tick {count}"
                );
            }
            assert_eq!(source(ram[patches + 5] as usize), 0x2430 + u16::from(shown));
            if shown {
                let base = 0x82800 + 384 + 13 * 25 + 1;
                let relief = ((actual.saturating_sub(20) * 77 + 512) >> 10).min(12);
                let id = [
                    16 + 2 * relief,
                    42 + 2 * fade[0],
                    68 + 2 * fade[1],
                    94 + 2 * fade[2],
                    120 + 2 * fade[3],
                    146 + 2 * fade[4],
                    if paused { 174 } else { 172 },
                    176,
                ];
                for (j, code) in id.into_iter().enumerate() {
                    let key = 2 * j as u16;
                    assert_eq!(ram[base + j * 3], key | ((key + 1) << 8));
                    assert_eq!(
                        ram[base + j * 3 + 1],
                        code | ((code + 1) << 8),
                        "icon {j} tick {count}"
                    );
                }
            } else {
                assert!(ram[0x82800..0x82800 + 375]
                    .iter()
                    .all(|word| *word == 0xffff));
            }
            assert_eq!(retraces, 2);
            assert_eq!(
                sim.display_state().active_base,
                0x200000 + u32::from(slot) * 0x20000
            );
            let pages = sim
                .cpu()
                .device::<cpu_v3_tang_nano_20k::DisplayDevice>(3)
                .unwrap()
                .pcm_pages()
                .expect("PCM start");
            let tick = usize::from(count + 1) * 1600;
            let page = (tick / 4096 % 422) as u16;
            assert_eq!(
                pages[0],
                if page < 48 {
                    16 + page
                } else {
                    624 + page - 48
                }
            );
            if tick % 4096 < 1600 {
                for &effect in &pages[1..] {
                    assert!((504..=509).contains(&effect));
                    if effect != 504 {
                        starts.push(effect);
                    }
                }
            }
            count += 1;
        };
    let on = [12; 5];
    case(0, 0, Some(180), true, false, on);
    case(0x4000, 1, Some(180), true, true, on);
    for (peak, rest) in [(0, 20), (200, 180)] {
        for t in 1..=90 {
            let level = match t {
                14 => Some(peak),
                90 => Some(rest),
                _ => None,
            };
            case(if t < 12 { 0x2000 } else { 0 }, 1, level, true, true, on);
        }
    }
    let mut visible = on;
    for (j, key) in [128, 32, 0x8000, 16, 64].into_iter().enumerate() {
        for tick in 1..=12 {
            visible[j] = 12 - tick;
            case(
                if tick <= 3 { key } else { 0 },
                1,
                Some(180),
                true,
                true,
                visible,
            );
        }
    }
    case(8, 1, Some(180), false, true, visible);
    for t in 1..=7 {
        case(
            if t == 1 { 0x2000 } else { 0 },
            1,
            None,
            false,
            true,
            visible,
        );
    }
    for tick in 1..=90 {
        case(
            if tick == 1 { 0x2000 } else { 0 },
            1,
            if tick == 90 { Some(180) } else { None },
            false,
            true,
            visible,
        );
    }
    case(16, 1, Some(180), false, true, [0, 0, 0, 1, 0]);
    case(8, 1, Some(180), true, true, [0, 0, 0, 2, 0]);
    for t in 1..=12 {
        case(
            if t == 1 { 0x1000 } else { 0 },
            t,
            Some(180),
            true,
            false,
            [t, t, t, (t + 2).min(12), t],
        );
    }
    case(0x400, 13, Some(180), true, false, on);
    case(0, 13, Some(180), true, false, on);
    case(0x800, 14, Some(180), true, false, on);
    case(0, 15, Some(180), true, false, on);
    case(0x800, 16, Some(180), true, false, on);
    for n in 0..2160 {
        case(0, (18 + 2 * n) % 4320, Some(180), true, false, on);
    }
    // Pause and a held mountain toggle share the first boundary. Holding
    // the button for eleven frames must not retrigger the cue.
    assert_eq!(&starts[..3], &[507, 506, 505]);
    assert!(starts.contains(&509));
    println!("{count} swaps, {} button cues, music wrap, shortcut icons, fades, spring, tree motion and DMA selections passed", starts.len());
}
