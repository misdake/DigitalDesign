use cpu_v3_tang_nano_20k::system_sim::{CpuV3SystemSim, VBlankMode};
use std::{env, fs, io::Write};
use visibility::system::{command::DeviceSubmission, functional::Executor};
fn main() {
    let args: Vec<_> = env::args().collect();
    let package = fs::read(&args[1]).unwrap();
    let mut out = std::io::BufWriter::new(fs::File::create(&args[2]).unwrap());
    let mut sim = CpuV3SystemSim::from_single_flash(&package, 0xd00d, VBlankMode::Manual).unwrap();
    let mut gpu = Executor::default();
    // Merge ownership across both passes. The second pass loads the same depth
    // and color planes, and only replaces the first pass on a passing fragment.
    let mut owners = vec![0u32; 400 * 240];
    let mut hits = vec![0u128; 65536];
    let live = args.get(3).is_some_and(|s| s == "--live");
    for f in 0..1600 {
        if live && f > 0 {
            sim.advance_host_time(std::time::Duration::from_millis(
                (f * 1000 + 29) / 30 - ((f - 1) * 1000 + 29) / 30,
            ));
        }
        owners.fill(0);
        let mut ids = Vec::new();
        for _ in 0..100 {
            sim.run(10000).unwrap();
            if sim.gpu().busy() {
                let mut dev = sim.gpu().clone();
                let start = dev.take_submission().unwrap();
                let cmd =
                    DeviceSubmission::from_device_words(start.count_minus_one, start.base_sector)
                        .unwrap();
                let result = gpu
                    .execute(sim.cpu_mut().physical_memory_mut(), cmd)
                    .unwrap();
                if !result.ids.is_empty() {
                    for (owner, new) in owners.iter_mut().zip(result.owner) {
                        if new != 0 {
                            *owner = new;
                        }
                    }
                    ids.extend(result.ids);
                }
                dev.complete(false);
                sim.cpu_mut().attach_device(4, Box::new(dev));
            }
            if sim.blocked_on_vblank() {
                break;
            }
        }
        assert!(!ids.is_empty() && sim.blocked_on_vblank() && sim.advance_vblank());
        hits.fill(0);
        for &v in &owners {
            assert_ne!(v, 0, "uncovered opaque pixel at frame {f}");
            hits[(v / 128) as usize] |= 1u128 << (v % 128);
        }
        write!(out, "{f}").unwrap();
        for (addr, n, count) in ids {
            write!(out, " {addr}:{n}:{count}:{}", hits[(addr / 128) as usize]).unwrap();
        }
        writeln!(out).unwrap();
        if f % 100 == 0 {
            out.flush().unwrap();
        }
    }
}
