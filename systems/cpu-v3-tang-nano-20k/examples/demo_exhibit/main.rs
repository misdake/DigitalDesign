//! Drive the real application with explicitly injected clock intervals.
use cpu_v3_tang_nano_20k::{
    input_device::{ControllerSnapshot, InputMode},
    system_sim::{CpuV3SystemSim, VBlankMode},
};
use std::{env, fs, time::Duration};

const SQUARE: u16 = 1 << 15;
const CROSS: u16 = 1 << 14;
const CIRCLE: u16 = 1 << 13;
const LEFT: u16 = 1 << 7;
const RIGHT: u16 = 1 << 5;
const START: u16 = 1 << 3;

fn frame(sim: &mut CpuV3SystemSim, buttons: u16, us: u64) -> String {
    sim.publish_input(Some(ControllerSnapshot {
        mode: InputMode::Digital,
        buttons_active_low: !buttons,
        left: [128; 2],
        right: [128; 2],
    }));
    // The first frame expands a music page before resetting its timer.
    // Warm-up carries a zero duration. Subsequent frames sample this interval.
    sim.run(12000).unwrap();
    assert!(!sim.blocked_on_vblank());
    sim.advance_host_time(Duration::from_micros(us));
    sim.run(800000).unwrap();
    assert!(sim.gpu().last_error().is_none());
    assert!(sim.waiting_for_vblank() && !sim.advance_vblank());
    sim.run(800000).unwrap();
    assert!(sim.waiting_for_vblank() && sim.advance_vblank());
    let start = 0xfbf0 * 64 + 13 * 25;
    let bytes: Vec<_> = sim.cpu_mut().physical_memory_mut()[start..start + 25]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}
fn main() {
    let bin = fs::read(env::args().nth(1).unwrap()).unwrap();
    let mut sim =
        CpuV3SystemSim::from_single_flash(&bin, 0xd00d, VBlankMode::PauseOnFrameIndexWait)
            .unwrap()
            .with_functional_gpu();
    frame(&mut sim, 0, 0);
    let zero = frame(&mut sim, SQUARE, 33330);
    assert!(zero.starts_with(" OVER 0 "));
    assert_eq!(frame(&mut sim, 0, 33331), zero);
    let first = frame(&mut sim, CROSS, 41000);
    let second = frame(&mut sim, START, 50000);
    assert!(
        first.starts_with(" OVER 1 ") && first.contains("CHASE  F2    33331 US"),
        "{first}"
    );
    assert!(
        second.starts_with(" OVER 2 ") && second.contains("ONBRD  F3    41000 US"),
        "{second}"
    );
    let prev = frame(&mut sim, LEFT, 33331);
    assert!(
        prev.contains("LOG 1    / 2    CHASE  F2    33331 US"),
        "{prev}"
    );
    assert_eq!(frame(&mut sim, RIGHT, 0), second);
    assert_eq!(frame(&mut sim, CIRCLE, 0), zero);
    println!("Threshold, camera tag, pause, history and clear passed");
    if env::args().any(|s| s == "--wrap") {
        // Resume at index zero. 1601 late frames must evict only the first.
        frame(&mut sim, START | 1, 33331);
        for _ in 1..=1600 {
            frame(&mut sim, 0, 33331);
        }
        let last = frame(&mut sim, START, 0);
        assert!(
            last.contains("OVER 1601  LOG 1600 / 1600 ONBRD  F0    33331 US"),
            "{last}"
        );
        let oldest = frame(&mut sim, RIGHT, 0);
        assert!(
            oldest.contains("LOG 1    / 1600 ONBRD  F1    33331 US"),
            "{oldest}"
        );
        assert_eq!(frame(&mut sim, LEFT, 0), last);
        frame(&mut sim, 0, 0);
        let prev = frame(&mut sim, LEFT, 0);
        assert!(
            prev.contains("LOG 1599 / 1600 ONBRD  F1599 33331 US"),
            "{prev}"
        );
        assert_eq!(frame(&mut sim, 1, 0), zero);
        println!("1600-event wrap, forward/backward navigation and reset passed");
    }
}
