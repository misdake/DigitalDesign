//! Native producer -> checked compiler -> placement/fixups -> boot -> real pixels.
use cpu_v3::{rcc_backend, StepOutcome};
use cpu_v3_tang_nano_20k::{
    boot,
    system_sim::{CpuV3SystemSim, VBlankMode},
};
use rcc::frontend::{rustc_check::RustcCheck, static_assets::AssetBank};
use std::{path::Path, time::Duration};

#[path = "../../../build_support/asset_relocation.rs"]
mod relocation;
use crate::shared_build_support_rcc_modules as resolver;

#[test]
fn native_descriptions_relocate_across_banks_without_changing_pixels() {
    run_native_fixture(false);
}

#[test]
fn geometry_program_assets_relocate_and_encode_draw_entries() {
    run_native_fixture(true);
}

fn run_native_fixture(program_asset: bool) {
    let system = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = std::env::var_os("RCC_RUSTC_TEST_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| system.join("../../target"))
        .join("sdk-native-assets")
        .join(if program_asset {
            "geometry"
        } else {
            "relocation"
        });
    std::fs::create_dir_all(&output).unwrap();
    let fixture = system.join("tests/fixtures/sdk_assets");
    assert!(std::process::Command::new("python")
        .arg("-B")
        .arg(fixture.join("producer.py"))
        .args(program_asset.then_some("--program"))
        .arg("--output")
        .arg(&output)
        .status()
        .unwrap()
        .success());
    let constants = std::fs::read_to_string(output.join("native_assets.rs")).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join("assets.json")).unwrap()).unwrap();
    let records =
        cpu_v3_tools::applications::asset_metadata::sector_relocations(&manifest).unwrap();
    let source = std::fs::read_to_string(fixture.join(if program_asset {
        "program.rs"
    } else {
        "main.rs"
    }))
    .unwrap();
    let mut baseline = None;
    for (label, start, end) in [("high", 0x4e0000, 0x7df800), ("low", 0x100000, 0x400000)] {
        let mut options = rcc_backend::CompilerOptions::for_separate_code_and_data_segments(0);
        options.stack_init = boot::SINGLE_BOOT_STACK;
        options.gpu_debug = program_asset && label == "low";
        options.asset_banks = vec![AssetBank { bytes: start..end }];
        let execute = program_asset && cfg!(feature = "geometry-control-upload") && label == "high";
        let mut constants = constants.clone();
        if program_asset {
            constants.push_str(&format!("\npub const EXECUTE_GP:bool = {execute};\n"));
        }
        let mut ir = resolver::GpuSources {
            local_dir: &fixture,
            shared_dir: &system.join("rcc"),
            constants: &constants,
            ordinary_dirs: &[],
        }
        .compile_checked(
            "native asset fixture",
            &source,
            &options,
            &RustcCheck::new(output.join(label).join("rustc")),
            &mut |_| {},
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(ir.assets.placed.len(), if program_asset { 4 } else { 3 });
        let address = |name: &str| {
            ir.assets
                .placed
                .iter()
                .find(|a| a.name == name)
                .unwrap()
                .address
        };
        let programs = program_asset.then(|| (address("FULL_BYTES"), address("PATCH_BYTES")));
        let mesh = ir
            .assets
            .placed
            .iter()
            .find(|a| a.name == "TRIANGLE_BYTES")
            .unwrap();
        assert_eq!(&mesh.data[..2], &[0, 0]);
        let expected = (mesh.address + 128) / 128;
        relocation::apply(&mut ir.assets.placed, &records).unwrap();
        let mesh = ir
            .assets
            .placed
            .iter()
            .find(|a| a.name == "TRIANGLE_BYTES")
            .unwrap();
        assert_eq!(
            usize::from(u16::from_le_bytes(mesh.data[..2].try_into().unwrap())),
            expected
        );
        let resources: Vec<_> = ir
            .assets
            .placed
            .iter()
            .map(|a| boot::BootResource::copy(a.address, a.load_data()))
            .chain(
                ir.assets
                    .buffers
                    .iter()
                    .map(|b| boot::BootResource::zero(b.address, b.bytes)),
            )
            .collect();
        let color = ir
            .assets
            .buffers
            .iter()
            .find(|buffer| buffer.name == "COLOR")
            .unwrap()
            .address;
        let words = ir.debug.static_data_end;
        let mut data = vec![0; words * 2];
        for (at, value) in ir.take_static_initializers() {
            data[at as usize * 2..at as usize * 2 + 2].copy_from_slice(&value.to_le_bytes());
        }
        let program = rcc_backend::try_compile(ir, &options, "main").unwrap();
        let code: Vec<_> = program.words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let package = boot::pack_application_with_data(&code, words, &data, &resources).unwrap();
        if execute {
            let (full, patch) = programs.unwrap();
            run_geometry_frame(&package, full, patch, color);
            continue;
        }
        if !program_asset {
            let export = output.join(label);
            std::fs::write(export.join("application.v3bin"), &code).unwrap();
            std::fs::write(export.join("application.static-data"), &data).unwrap();
            std::fs::write(export.join("application.static-words"), words.to_string()).unwrap();
            let mut recipe = String::from("format 2\napplication main.rs\n");
            for (i, resource) in resources.iter().enumerate() {
                if resource.zero_bytes != 0 {
                    recipe.push_str(&format!(
                        "zero {:#x} {}\n",
                        resource.address, resource.zero_bytes
                    ));
                } else {
                    let name = format!("resource-{i}.bin");
                    std::fs::write(export.join(&name), &resource.data).unwrap();
                    recipe.push_str(&format!(
                        "copy RESOURCE_{i} {:#x} {name}\n",
                        resource.address
                    ));
                }
            }
            std::fs::write(export.join("application.repack.conf"), recipe).unwrap();
            std::fs::write(output.join(format!("{label}.bin")), &package).unwrap();
        }
        let mut sim =
            CpuV3SystemSim::from_single_flash(&package, 0xa55a, VBlankMode::PauseOnFrameIndexWait)
                .unwrap()
                .with_functional_gpu();
        let mut halted = false;
        for _ in 0..8_000_000 {
            if sim.waiting_for_vblank() {
                sim.advance_host_time(Duration::from_micros(16667));
                sim.advance_vblank();
            }
            if let StepOutcome::Halted { signal } = sim.step().unwrap() {
                if let Some((full, patch)) = programs {
                    // Halt before submission. The high-level renderer does not execute microcode.
                    let ram = sim.cpu().physical_memory_slice();
                    check_geometry_cb(ram, signal, full, patch);
                } else {
                    assert_eq!(signal, 0x600d);
                }
                halted = true;
                break;
            }
        }
        assert!(halted, "bounded {label} native-asset run");
        assert!(sim.gpu().last_error().is_none());
        if program_asset {
            continue;
        }
        let rgb = sim.render_active_framebuffer();
        assert!(
            rgb.iter().filter(|&&p| p == 0xffffff).count() > 40,
            "font glyphs"
        );
        assert!(
            rgb.iter()
                .filter(|&&p| (p >> 16) & 255 > 100 && (p & 255) < 32)
                .count()
                > 500,
            "textured triangle"
        );
        let mut ppm = b"P6\n400 240\n255\n".to_vec();
        for &p in &rgb {
            ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
        std::fs::write(output.join(format!("{label}.ppm")), ppm).unwrap();
        if let Some(before) = &baseline {
            assert_eq!(before, &rgb, "relocation changes addresses, not pixels");
        } else {
            baseline = Some(rgb);
        }
    }
}

fn check_geometry_cb(ram: &[u16], signal: u16, full: usize, patch: usize) {
    let base = usize::from(signal) * 64;
    let cb: Vec<_> = ram[base..base + 512]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|w| u32::from(w[0]) | (u32::from(w[1]) << 16))
        .collect();
    let mut prefix = Vec::new();
    for (source, row, count, size) in [(full, 0, 32, 3), (patch, 336, 3, 3), (patch, 416, 3, 2)] {
        prefix.push(0x4000_0003);
        for i in 0..count {
            let src = ((source + i * 128) >> 5) as u32;
            prefix.push(0x1000_0000 | (src << 10) | ((row + i as u32 * 16) << 1) | (size << 1));
        }
        prefix.push(0x4000_0001);
    }
    assert_eq!(&cb[..prefix.len()], prefix);
    assert_eq!(
        cb.iter()
            .copied()
            .filter(|w| w >> 28 == 3)
            .collect::<Vec<_>>(),
        [
            0x3000_01aa,
            0x3000_0002,
            0x3000_0102,
            0x3000_01aa,
            0x3000_0002
        ]
    );
    // The last raw sector overwrites rows 400..415. Only fresh bindings
    // after that transfer can satisfy the final draw.
    let last_upload = 0x1000_0000 | ((((patch + 256) >> 5) as u32) << 10) | (400 << 1) | 4;
    let begin = cb.iter().rposition(|&w| w == last_upload).unwrap() + 1;
    let end = cb.iter().rposition(|w| w >> 28 == 3).unwrap();
    for row in [320, 368] {
        let dma = 0x1000_0000 | (row << 1) | 4;
        assert!(
            cb[begin..end].iter().any(|&w| w & 0xf000_03ff == dma),
            "missing reload at row {row}"
        );
    }
    assert_eq!(&ram[patch / 2 + 132..patch / 2 + 192], &[0; 60]);
}

fn run_geometry_frame(package: &[u8], full: usize, patch: usize, color: usize) {
    use cpu_v3_tang_nano_20k::system_cycle_emu::System;
    let mut system = System::from_preloaded_cold(package, 0xa55a).unwrap();
    while system.clock().logic_edges < 3_000_000 {
        if let Some(cpu) = system.step().unwrap().cpu {
            assert!(!cpu.fault, "fault {} at {}", cpu.fault_code, cpu.fault_pc);
            if cpu.halted {
                assert_eq!(system.statistics.gpu_completed, 1);
                check_geometry_cb(
                    system.backing(),
                    u16::try_from(cpu.halt_signal).unwrap(),
                    full,
                    patch,
                );
                let pixels = &system.backing()[color / 2..color / 2 + 96_000];
                // A uniformly bright buffer (including the 0xa55a preload)
                // must not satisfy the rendered-triangle test.
                assert!(pixels.iter().filter(|&&v| v == pixels[0]).count() > 48_000);
                assert!(
                    pixels
                        .iter()
                        .filter(|&&v| v != pixels[0] && v & 0xf800 > 0x8000)
                        .count()
                        > 500
                );
                return;
            }
        }
    }
    panic!("GPU program frame timed out: {:?}", system.statistics);
}
