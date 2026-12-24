#![allow(dead_code, unused_imports)]
use cpu_v3::rcc_backend::{CodeReplica, CompilerOptions, FunctionOrder};
use cpu_v3_boot_format as boot;
use rcc_modules::layout as gpu_layout;
use std::path::PathBuf;
#[path = "../../build_support/application_entry.rs"]
mod application_entry;
#[path = "../../build_support/applications.rs"]
mod applications;
#[path = "../../build_support/artifact.rs"]
mod artifact;
#[path = "../../build_support/rcc_modules.rs"]
mod rcc_modules;
fn main() {
    // Recursive frontend passes handle imported syntax and bounded const calls.
    // Windows' small main-thread stack must not limit ordinary application size.
    let result = std::thread::Builder::new()
        .name("application build".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(build)
        .expect("start application compiler")
        .join()
        .unwrap_or_else(|failure| std::panic::resume_unwind(failure));
    if let Err(error) = result {
        error.report();
        std::process::exit(1);
    }
}
fn build() -> Result<(), cpu_v3_tools::diagnostics::BuildDiagnostic> {
    let package = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = package.parent().unwrap().parent().unwrap().to_owned();
    let output = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut application = applications::prepare(&root, &output);
    std::fs::write(output.join("boot_resources.rs"), &application.constants).unwrap();
    let mut resources = application
        .project
        .resources(&root)
        .expect("boot resources");
    let mut options = CompilerOptions::for_separate_code_and_data_segments(0);
    options.stack_init = boot::SINGLE_BOOT_STACK;
    let tankracer = application
        .project
        .application
        .ends_with("applications/tankracer/driving/main.rs");
    options.preserve_fpu_across_calls = tankracer;
    options.use_direct_call_clobbers = tankracer;
    options.pack_storage =
        std::env::var("CPU_V3_BOOT_EXAMPLE").as_deref() == Ok("tankracer_combined");
    println!("cargo:rerun-if-env-changed=RCC_GPU_DEBUG");
    options.gpu_debug = match std::env::var("RCC_GPU_DEBUG") {
        Err(std::env::VarError::NotPresent) => false,
        Ok(value) if value == "0" => false,
        Ok(value) if value == "1" => true,
        _ => panic!("RCC_GPU_DEBUG must be 0 or 1"),
    };
    let combined = tankracer && options.pack_storage && !options.gpu_debug;
    if combined {
        options.code_replicas = [
            ("integer.rs", "sar", &[6][..]),
            ("integer.rs", "integer::mul", &[2]),
            ("integer.rs", "from_i16", &[2]),
            ("integer.rs", "trunc_shift", &[5, 6]),
            ("mem.rs", "mem_copy", &[1, 3, 4, 6]),
            ("gpu_layout.rs", "gpu_asset_bank_end", &[1, 6]),
            ("gpu_arena.rs", "gpu_arena_handle", &[6]),
            ("scene_creation.rs", "component_kind", &[6]),
            ("finish_driver.rs", "opponent", &[5]),
            ("attitude.rs", "attitude::get", &[2, 3, 4, 6]),
            ("attitude.rs", "attitude::put", &[2, 6]),
            ("effect_pool.rs", "effect_pool::restore", &[2, 3]),
            ("level_io.rs", "level_io::at", &[4]),
            ("sampling.rs", "raw", &[5]),
            ("gpu_window.rs", "gpu_window_low_valid", &[6]),
            ("attitude.rs", "attitude::put", &[4]),
            ("collision.rs", "collision::transform", &[2]),
            ("effect_pool.rs", "effect_pool::released", &[5]),
            ("entities.rs", "binding_for_tick", &[2]),
            ("frame_output/live_fx/pickup_mesh.rs", "depth", &[1]),
            (
                "frame_output/live_renderer/static_resources.rs",
                "live_blast_quad_base",
                &[6],
            ),
            ("integer.rs", "distance_xyz", &[2, 5]),
            ("integer.rs", "from_i16", &[4, 6]),
            ("integer.rs", "integer::mul", &[3, 4]),
            ("integer.rs", "rate_step", &[2, 3]),
            ("integer.rs", "sar", &[1, 2, 4, 5]),
            ("integer.rs", "shl", &[5]),
            ("integer.rs", "trunc_shift", &[4]),
            ("level_io.rs", "level_io::copy", &[4, 5]),
            ("random.rs", "random::next", &[5]),
            ("rcc_std/heap.rs", "heap_allocated_size", &[1]),
            ("rcc_std/heap.rs", "swap_heap", &[6]),
            ("rcc_std/mem.rs", "mem_copy", &[2, 5]),
            ("scene_creation.rs", "page", &[6]),
            ("spatial.rs", "spatial::select", &[3, 4]),
        ]
        .into_iter()
        .map(|(source, function, caller_segments)| CodeReplica {
            source,
            function,
            caller_segments,
        })
        .collect();
    }
    let default_order = combined.then(|| {
        let profile = match (
            std::env::var("TANKRACER_PRESET").as_deref(),
            std::env::var("TANKRACER_RATE_AUDIO").as_deref(),
        ) {
            (Ok("30fps"), Ok("engine-sequence")) => "layout-30fps-engine-sequence.json",
            (Ok("30fps"), _) => "layout-30fps.json",
            _ => "layout-20fps.json",
        };
        root.join("applications/tankracer").join(profile)
    });
    options.function_order = function_order(default_order);
    let compiled = application.compile(&root, &output, &options, &resources)?;
    let buffers: Vec<_> = compiled
        .buffers
        .iter()
        .map(|b| {
            serde_json::json!({
                "name": b.name, "address": b.address, "bytes": b.bytes, "alignment": b.alignment,
            })
        })
        .collect();
    std::fs::write(
        output.join("application.buffers.json"),
        serde_json::to_vec_pretty(&buffers).unwrap(),
    )
    .unwrap();
    let options = compiled.options;
    let program = compiled.program;
    match &options.function_order {
        FunctionOrder::Train(_) => {
            std::fs::write(
                output.join("application.order.json"),
                serde_json::to_vec(&program.function_order).unwrap(),
            )
            .unwrap();
        }
        FunctionOrder::Replay(rows) if rows != &program.function_order => {
            println!(
                "cargo:warning=RCC function order no longer fits this image. Using normal layout."
            );
        }
        _ => {}
    }
    let static_words = compiled.static_words;
    resources.extend(compiled.assets);
    let source = &application.project.application;
    let code: Vec<u8> = program
        .words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let image =
        boot::pack_application_with_data(&code, static_words, &compiled.static_data, &resources)
            .expect("single application image");
    std::fs::write(output.join("application.v3bin"), &code).unwrap();
    std::fs::write(
        output.join("application.static-data"),
        &compiled.static_data,
    )
    .unwrap();
    std::fs::write(
        output.join("application.static-words"),
        format!("{static_words}\n"),
    )
    .unwrap();
    std::fs::write(output.join("cpu-v3-boot.bin"), &image).unwrap();
    let map = format!(
        "application={}\nrcc_gpu_debug={}\n{}",
        source.display(),
        options.gpu_debug,
        boot::boot_image_map(&code, &image)
    );
    std::fs::write(output.join("cpu-v3-boot.map"), map).unwrap();
    std::fs::write(
        output.join("application.dbg"),
        artifact::debug_text(&program),
    )
    .unwrap();
    std::fs::write(output.join("application.asm"), &program.listing).unwrap();
    let mut assets: Vec<String> = [
        "application.v3bin",
        "cpu-v3-boot.bin",
        "cpu-v3-boot.map",
        "boot_resources.rs",
        "application.static-words",
        "application.static-data",
        "application.dbg",
        "application.asm",
        "application.buffers.json",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    if matches!(options.function_order, FunctionOrder::Train(_)) {
        assets.push("application.order.json".into());
    }
    // One complete existing-input recipe includes both declared and source assets.
    let mut repack = String::from("format 2\napplication app.rs\n");
    std::fs::create_dir_all(output.join("application.resources")).unwrap();
    for (index, resource) in resources.iter().enumerate() {
        if resource.zero_bytes != 0 {
            repack.push_str(&format!(
                "zero {:#x} {}\n",
                resource.address, resource.zero_bytes
            ));
        } else {
            let name = format!("application.resources/{index}.bin");
            std::fs::write(output.join(&name), &resource.data).unwrap();
            repack.push_str(&format!(
                "copy RESOURCE_{index} {:#x} {name}\n",
                resource.address
            ));
            assets.push(name);
        }
    }
    std::fs::write(output.join("application.repack.conf"), repack).unwrap();
    assets.push("application.repack.conf".into());
    for segment in &program.code_segments {
        let stem = format!("application.cseg{}", segment.cseg);
        for (suffix, data) in [
            (
                "v3bin",
                segment
                    .words
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect::<Vec<_>>(),
            ),
            ("asm", segment.listing.as_bytes().to_vec()),
            ("dbg", segment.debug.render().into_bytes()),
        ] {
            let name = format!("{stem}.{suffix}");
            std::fs::write(output.join(&name), data).unwrap();
            assets.push(name);
        }
    }
    assets.extend(application.extra_assets.iter().cloned());
    artifact::write(
        artifact::BuildRecord {
            output: &output,
            inputs: &application.inputs,
            program: &program,
            static_words,
            application: application.description(&root),
            resources: &resources,
            options: &options,
        },
        &mut assets,
    );
    let mut bindings = String::from("const ASSETS: &[(&str, &[u8])] = &[\n");
    for name in assets {
        bindings.push_str(&format!(
            "({name:?},include_bytes!(concat!(env!(\"OUT_DIR\"),\"/{name}\"))),\n"
        ));
    }
    bindings.push_str("];\n");
    std::fs::write(output.join("boot_asset_bindings.rs"), bindings).unwrap();
    Ok(())
}

/// Only training needs an execution trace. Ordinary builds replay the small
/// sequence of whole-function swaps produced by the linker.
fn function_order(default: Option<PathBuf>) -> FunctionOrder {
    println!("cargo:rerun-if-env-changed=RCC_LAYOUT_TRACE");
    println!("cargo:rerun-if-env-changed=RCC_FUNCTION_ORDER");
    if let Some(path) = std::env::var_os("RCC_LAYOUT_TRACE") {
        assert!(
            std::env::var_os("RCC_FUNCTION_ORDER").is_none(),
            "set either RCC_LAYOUT_TRACE or RCC_FUNCTION_ORDER"
        );
        println!("cargo:rerun-if-changed={}", PathBuf::from(&path).display());
        let bytes = std::fs::read(path).expect("read RCC_LAYOUT_TRACE");
        assert!(
            !bytes.is_empty() && bytes.len() % 4 == 0,
            "expected a stream of u32 PCs"
        );
        return FunctionOrder::Train(
            bytes
                .chunks_exact(4)
                .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                .collect(),
        );
    }
    let path = match std::env::var_os("RCC_FUNCTION_ORDER") {
        Some(value) if value == "off" => return FunctionOrder::Default,
        Some(value) => PathBuf::from(value),
        None => match default {
            Some(path) => path,
            None => return FunctionOrder::Default,
        },
    };
    println!("cargo:rerun-if-changed={}", path.display());
    let bytes = std::fs::read(path).expect("read RCC function order");
    FunctionOrder::Replay(serde_json::from_slice(&bytes).expect("parse RCC function order"))
}
