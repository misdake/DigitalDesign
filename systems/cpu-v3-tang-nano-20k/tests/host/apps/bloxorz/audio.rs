//! Run the first solution and step on the level-two soft switch. Inspect the
//! actual display queues, including the silence after each multi-page cue.
use super::*;
use cpu_v3_tang_nano_20k::{
    input_device::{ControllerSnapshot, InputMode},
    system_sim::{CpuV3SystemSim, VBlankMode},
    DisplayDevice, DISPLAY_DEVICE,
};

#[test]
fn music_continues_through_goal_and_held_rolls_strike_once() {
    let (program, resources, out) = application("sound", Some("run(410);"));
    let constants = std::fs::read_to_string(out.join("renderer_assets.rs")).unwrap();
    let page = |name: &str| -> u16 {
        constants
            .split_once(&format!("pub const {name}:u16="))
            .unwrap()
            .1
            .split_once(';')
            .unwrap()
            .0
            .parse()
            .unwrap()
    };
    let mut expected = Vec::new();
    for name in [
        "ENTRY", "FLAT", "UPRIGHT", "FLAT", "FLAT", "FLAT", "FLAT", "CLEAR", "ENTRY", "FLAT",
        "SWITCH",
    ] {
        let first = page(&format!("CUE_{name}"));
        expected.extend(first..first + page(&format!("CUE_{name}_PAGES")));
    }
    let silence = page("SILENT_PAGE");
    let first = page("MUSIC_PAGE");
    let mut sim = CpuV3SystemSim::new(VBlankMode::PauseOnFrameIndexWait).with_functional_gpu();
    sim.cpu_mut().set_boot_window(&program.words);
    preload(sim.cpu_mut().physical_memory_mut(), &resources);
    let mut effects = Vec::new();
    for tick in 0..410 {
        let input: u16 = match tick {
            48..76 | 130..170 | 378..381 => 1 << 5, // right
            98..101 | 190..193 => 1 << 6,           // down
            348..351 => 1 << 4,                     // up
            _ => 0,
        };
        sim.publish_input(Some(ControllerSnapshot {
            mode: InputMode::Analog,
            buttons_active_low: !input,
            right: [128; 2],
            left: [128; 2],
        }));
        sim.run(2_000_000).unwrap();
        assert!(sim.waiting_for_vblank() && sim.gpu().last_error().is_none());
        sim.advance_host_time(std::time::Duration::from_nanos(16_666_667));
        assert!(sim.advance_vblank());
        let pages = sim
            .cpu()
            .device::<DisplayDevice>(DISPLAY_DEVICE)
            .unwrap()
            .pcm_pages()
            .unwrap();
        let sample = (tick + 1) * 800;
        assert_eq!(pages[0], first + (sample / 4096) as u16);
        if sample % 4096 < 800 && pages[1] != silence {
            effects.push(pages[1]);
        }
    }
    assert_eq!(effects, expected);
}
