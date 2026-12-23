//! Headless renderer. Feed a generated SDRAM snapshot to the actual GPU cycle model.
#[path = "../../../../ip/gpu-v2/tests/support/vliw_gpu_native.rs"]
mod memory;
use gpu_v2::system::{
    vliw_command::DeviceSubmission,
    vliw_cycle::{
        command::DeviceBus,
        draw::{Gpu, Input},
        postquad::Profile,
    },
};
use std::{fs, path::Path};

pub fn run(file: &str) {
    let image = fs::read(file).unwrap();
    let arg = |i: usize| u32::from_le_bytes(image[i..i + 4].try_into().unwrap());
    assert_eq!(arg(0), u32::MAX);
    let jobs = [4, 12].map(|i| DeviceSubmission::new(arg(i), arg(i + 4) * 4).unwrap());
    let base = arg(20) as usize / 2;
    let offset = 24;
    let mut index = 0;
    let mut start = 7;
    let mut ram = vec![0u16; 0x400000];
    let (words, remainder) = image[offset..].as_chunks::<2>();
    assert!(remainder.is_empty() && words.len() <= ram.len());
    for (dst, src) in ram.iter_mut().zip(words) {
        *dst = u16::from_le_bytes(*src);
    }
    let mut memory = memory::Memory::new(ram);
    let mut gpu = Gpu::with_all_commands(Profile::Native);
    // Independently calculated XYZ, normal and attribute stream.
    let expected = fs::read(Path::new(&file).with_extension("vtx")).unwrap();
    let mut emitted = 0;
    let mut busy = false;
    let mut draws = 0;
    let mut pixels = 0;
    for edge in 0..1_800_000 {
        let mut i = Input {
            reset: edge < 2,
            ce: true,
            ..Default::default()
        };
        if edge == start || edge == start + 1 {
            let job = &jobs[index];
            i.bus = DeviceBus {
                index: 4,
                channel: u8::from(edge == start + 1),
                write: true,
                data: if edge == start {
                    job.count_minus_one
                } else {
                    job.base_sector
                },
                ..Default::default()
            };
        }
        for settle in 0..16 {
            let o = gpu.outputs(i);
            // CLEAR owns the physical write port directly, bypassing the router.
            let mut pins_out = o.control.transport.router;
            pins_out.physical = o.physical;
            pins_out.write_data = o.write_data;
            let pins = memory.feedback(pins_out, i.reset);
            if settle > 0 && pins == i.physical {
                break;
            }
            i.physical = pins;
            assert!(settle < 15);
        }
        let o = gpu.outputs(i);
        let vertex = o.render.producer.frontend.meshlet.core;
        if vertex.emit_valid {
            let word = u32::from_le_bytes(expected[emitted..emitted + 4].try_into().unwrap());
            assert_eq!(
                vertex.emit_data.value as u32,
                word,
                "vertex {} component {}",
                emitted / 20,
                emitted / 4 % 5
            );
            emitted += 4;
        }
        if busy && !o.control.processor.busy {
            assert!(o.render.idle && o.physical_drained);
            println!("CB {}: {} edges", index, edge - start);
            if index + 1 < jobs.len() {
                index += 1;
                start = edge + 1;
                busy = false;
                gpu.clock(i).unwrap();
                memory.clock();
                continue;
            }
            assert_eq!(emitted, expected.len());
            assert_eq!(draws, 113);
            assert_eq!(emitted, 2971 * 20);
            assert!(pixels > 0);
            let mut rgb = Vec::with_capacity(400 * 240 * 3);
            for y in 0..240 {
                for x in 0..400 {
                    let at = ((x / 16) * 16 + y / 16) * 256 + (y % 16) * 16 + x % 16;
                    let v = memory.backing()[base + at];
                    rgb.extend(
                        [
                            (v >> 11) * 255 / 31,
                            ((v >> 5) & 63) * 255 / 63,
                            (v & 31) * 255 / 31,
                        ]
                        .map(|c| c as u8),
                    );
                }
            }
            fs::write(Path::new(&file).with_extension("rgb"), rgb).unwrap();
            println!(
                "{draws} draws, {pixels} fragment results, {} edges ({:.3} ms at 54 MHz)",
                edge - 7,
                (edge - 7) as f64 / 54000.
            );
            println!("native cycles {}", memory.native_cycles());
            return;
        }
        busy = o.control.processor.busy;
        draws += usize::from(o.control.processor.start && o.render.producer.frontend.meshlet.ready);
        pixels += usize::from(o.render.backend.final_result);
        gpu.clock(i)
            .unwrap_or_else(|e| panic!("edge {edge} command {}: {e}", gpu.control.processor.pc()));
        memory.clock();
    }
    panic!("GPU did not retire");
}
