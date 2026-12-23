//! Observe real CPU, GPU and display on their shared SDRAM service.
use cpu_v3_tang_nano_20k::{
    input_device::{ControllerSnapshot, InputMode},
    system_cycle_emu::System,
};
pub fn run(file: &str, trio: bool) {
    let pkg = std::fs::read(file).unwrap();
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || measure(&pkg, trio))
        .unwrap()
        .join()
        .unwrap()
}
fn measure(pkg: &[u8], trio: bool) {
    let mut sys = System::from_preloaded_cold(pkg, 0xa55a).unwrap();
    sys.publish_input(Some(ControllerSnapshot {
        mode: InputMode::Analog,
        buttons_active_low: if trio { !8 } else { 0xffff },
        right: [128; 2],
        left: [128; 2],
    }));
    while !sys.application_ready() {
        let edge = sys.step().unwrap();
        if edge.instant.logic_rise && sys.clock().logic_edges.is_multiple_of(100_000) {
            println!("prefix {}", sys.clock().logic_edges);
        }
        assert!(sys.clock().logic_edges < 1000000);
    }
    let start = sys.clock().logic_edges;
    let mut prev = false;
    let mut counts = [0u64; 8];
    let mut total = [0u64; 8];
    let mut gpu_poll = 0;
    let mut vblank_poll = 0;
    let mut n = 0u64;
    let t = std::time::Instant::now();
    loop {
        let mut event = false;
        let edge = sys.step_observing(|o| {
            if !o.instant.logic_rise {
                return;
            }
            let (Some(g), Some(b)) = (o.gpu, o.bus) else { return; };
            let busy = g.control.processor.busy;
            let front = !g.render.producer.idle;
            let back = !g.render.backend.idle;
            let key = (busy as usize) * 4 + (front as usize) * 2 + back as usize;
            counts[key] += 1;
            total[key] += 1;
            if b.read && b.index == 4 && b.channel == 2 {
                gpu_poll += u64::from(busy);
            }
            if b.read && b.index == 3 && matches!(b.channel, 0 | 3) {
                vblank_poll += 1;
            }
            let submit_or_reset = b.write && matches!((b.index, b.channel), (4, 1) | (0, 11) | (3, 3));
            let read_timer = b.read && b.index == 0 && b.channel == 11;
            if busy != prev || submit_or_reset || read_timer {
                println!(
                    "{n} busy={busy} bus={}.{} W{} R{} in={} out={} gpu_polls={gpu_poll} display_reads={vblank_poll} states={counts:?}",
                    b.index, b.channel, b.write as u8, b.read as u8, b.data, o.device_read_data
                );
                event = true;
                counts = [0; 8];
                gpu_poll = 0;
                vblank_poll = 0;
            }
            prev = busy;
        }).unwrap();
        if let Some(cpu) = edge.cpu {
            assert!(!cpu.fault && !cpu.halted);
        }
        if !edge.instant.logic_rise {
            continue;
        }
        if event || n.is_multiple_of(100_000) {
            println!(
                "{} {:.1}s retired={} accepts={:?} waits={:?}",
                n,
                t.elapsed().as_secs_f64(),
                sys.statistics.cpu_retired_words,
                sys.statistics.accepts,
                sys.statistics.wait_cycles
            );
        }
        n = sys.clock().logic_edges - start;
        if sys.statistics.present_requests >= 2 || n > 5000000 {
            break;
        }
    }
    println!("end {n} total={total:?} {:?}", sys.statistics);
    assert_eq!(sys.statistics.gpu_completed, if trio { 8 } else { 4 });
    assert_eq!(sys.statistics.presents_applied, 1);
}
