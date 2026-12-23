//! Record a 30 Hz application or sample every refresh with --60.
//! Arguments: boot.bin output-prefix frame-count [--60] [input.txt]
//! Each input line sets "frame buttons-hex left-x" until the next event.
use cpu_v3_tang_nano_20k::{
    audio::Recorder,
    input_device::{ControllerSnapshot, InputMode},
    system_sim::{CpuV3SystemSim, VBlankMode},
};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
    time::Duration,
};

fn main() {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(record)
        .unwrap()
        .join()
        .unwrap();
}
fn record() {
    let mut args = std::env::args().skip(1);
    let image = fs::read(args.next().expect("boot.bin")).unwrap();
    let prefix = args.next().expect("output prefix");
    let frames = args.next().expect("frame count").parse::<usize>().unwrap();
    let mut args = args.peekable();
    let every_refresh = args.next_if(|s| s == "--60").is_some();
    let input = args
        .next()
        .map(|p| fs::read_to_string(p).unwrap())
        .unwrap_or_default();
    let mut events = input
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let mut fields = line.split_whitespace();
            let f: usize = fields.next().unwrap().parse().unwrap();
            let buttons = u16::from_str_radix(fields.next().unwrap(), 16).unwrap();
            let x = fields.next().unwrap().parse::<u8>().unwrap();
            (f, buttons, x)
        })
        .peekable();
    let mut sim =
        CpuV3SystemSim::from_single_flash(&image, 0xd00d, VBlankMode::PauseOnFrameIndexWait)
            .unwrap()
            .with_functional_gpu();
    assert_eq!(CpuV3SystemSim::framebuffer_dimensions(), (400, 240));
    assert!(frames > 0, "frame count must be positive");
    let mut video = BufWriter::new(fs::File::create_new(format!("{prefix}.rgb")).unwrap());
    let mut audio = Recorder::open(Some(Path::new(&format!("{prefix}.wav")))).unwrap();
    let mut keys = 0u16;
    let mut lx = 128;
    let mut rgb = Vec::with_capacity(400 * 240 * 3);
    for f in 0..frames {
        if events.peek().is_some_and(|e| e.0 == f) {
            (_, keys, lx) = events.next().unwrap();
        }
        sim.publish_input(Some(ControllerSnapshot {
            mode: InputMode::Analog,
            buttons_active_low: !keys,
            right: [128; 2],
            left: [lx, 128],
        }));
        for tick in 0..if every_refresh { 1 } else { 2 } {
            sim.run(2_000_000).unwrap();
            assert!(
                sim.gpu().last_error().is_none(),
                "GPU at {f} {:?}",
                sim.gpu().last_error()
            );
            assert!(sim.waiting_for_vblank(), "no wait {f} {tick}");
            audio.write(&sim.audio_refresh()).unwrap();
            sim.advance_host_time(Duration::from_nanos(16_666_667));
            let shown = sim.advance_vblank();
            if !every_refresh {
                assert_eq!(shown, tick == 1, "unexpected presentation at {f} {tick}");
            }
        }
        rgb.clear();
        for p in sim.render_active_framebuffer_synced() {
            rgb.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
        video.write_all(&rgb).unwrap();
        if f % 100 == 0 {
            eprintln!("frame {f}");
        }
    }
    assert!(events.next().is_none(), "unused input");
    video.flush().unwrap();
    audio.finish().unwrap();
}
