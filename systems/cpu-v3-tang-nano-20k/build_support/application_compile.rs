//! Approved application source loading, entry and diagnostic specialization.
use super::{ApplicationFrontend, ApplicationSource};
use crate::artifact::Inputs;
use crate::{application_entry, rcc_modules};
use cpu_v3::rcc_backend::{self, CompilerOptions};
use cpu_v3_tools::diagnostics::BuildDiagnostic;
use rcc::frontend::compile_program_named;
use std::path::{Path, PathBuf};
#[path = "asset_relocation.rs"]
mod asset_relocation;

pub struct CompiledApplication {
    pub options: CompilerOptions,
    pub program: rcc_backend::CpuV3Program,
    pub static_words: usize,
    pub static_data: Vec<u8>,
    pub assets: Vec<crate::boot::BootResource>,
    pub buffers: Vec<rcc::frontend::static_buffers::StaticBuffer>,
}

pub(super) struct CompileRequest<'a> {
    pub path: &'a Path,
    pub constants: &'a str,
    pub shared: &'a Path,
    pub frontend: ApplicationFrontend,
    pub policy: &'a ApplicationSource,
    pub reserved: &'a [crate::boot::BootResource],
}

pub(super) fn compile_program(
    request: CompileRequest<'_>,
    options: &CompilerOptions,
    inputs: &mut Inputs,
) -> Result<CompiledApplication, BuildDiagnostic> {
    let CompileRequest {
        path,
        constants,
        shared,
        frontend,
        policy,
        reserved,
    } = request;
    let mut options = options.clone();
    if let Some(begin) = policy.heap_begin {
        options.heap_begin = begin;
    }
    if let Some(words) = policy.heap_words {
        options.heap_size = words;
    }
    if let Some(top) = policy.stack_top {
        options.stack_init = top;
    }
    options.asset_banks = asset_banks(reserved);
    options.asset_dependencies = policy
        .sector_relocations
        .iter()
        .filter(|r| r.asset != r.target)
        .map(|r| (r.asset.clone(), r.target.clone()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let options = &options;
    let explicit_gpu = matches!(frontend, ApplicationFrontend::ExplicitGpu);
    let entry = policy.entry;
    inputs.watch(path);
    let source = std::fs::read_to_string(path).map_err(|e| BuildDiagnostic::new("source", e))?;
    let source = if explicit_gpu {
        application_entry::select(&source, entry).map_err(|e| BuildDiagnostic::new("entry", e))?
    } else {
        source
    };
    let entry = if explicit_gpu { "main" } else { entry };
    let source_dir = path.parent().unwrap();
    inputs.entry(
        &path.display().to_string(),
        &rcc::frontend::ModuleSource {
            namespace: rcc::frontend::ModuleNamespace::Scoped,
            source: source.clone(),
            origin: Some(path.to_owned()),
        },
    );
    inputs.embedded_standard_library();
    let mut dependencies = vec![];
    let mut program = if explicit_gpu {
        rcc_modules::GpuSources {
            local_dir: source_dir,
            shared_dir: shared,
            constants,
            ordinary_dirs: &policy.ordinary_dirs,
        }
        .compile_checked_source(
            &path.display().to_string(),
            &source,
            options,
            &rcc::frontend::rustc_check::RustcCheck::new(
                std::env::var_os("CPU_V3_BUILD_DIAGNOSTIC")
                    .and_then(|path| {
                        PathBuf::from(path)
                            .parent()
                            .map(|parent| parent.join("rustc"))
                    })
                    .unwrap_or_else(|| {
                        PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("member-ownership")
                    }),
            ),
            &mut |module| dependencies.push(module.to_owned()),
            &mut |name, module| inputs.module(name, module),
        )
        .map_err(|error| match error {
            rcc_modules::GpuCompileError::Root(error) => BuildDiagnostic::new("source", error),
            rcc_modules::GpuCompileError::Source(error) => source_failure(error),
        })
    } else {
        compile_program_named(&path.display().to_string(), &source, options, &mut |name| {
            let module = rcc_modules::load_module_source(
                source_dir,
                shared,
                constants,
                name,
                &mut |module| dependencies.push(module.to_owned()),
            )?;
            inputs.module(&format!("{name}.rs"), &module);
            Ok(module.source)
        })
        .map_err(source_failure)
    }?;
    if let Some(placement) = policy.function_code_segment {
        let segments: std::collections::HashMap<_, _> = program
            .debug
            .funcs
            .iter()
            .filter_map(|info| {
                let source = &program.debug.files[usize::from(info.file)];
                let name = program
                    .debug
                    .symbol_names
                    .get(&info.name)
                    .map_or(info.name.as_str(), String::as_str);
                placement(source, name).map(|segment| (info.name.as_str(), segment))
            })
            .collect();
        for function in &mut program.funcs {
            if let Some(&segment) = segments.get(function.name) {
                function.cseg = Some(segment);
            }
        }
    }
    let static_words = program.debug.static_data_end;
    if options.heap_size != 0 && static_words > usize::from(options.heap_begin) {
        return Err(BuildDiagnostic::new(
            "target memory layout",
            format!(
                "static data ends at {static_words:#06x}, crossing heap start {:#06x}",
                options.heap_begin
            ),
        ));
    }
    let mut static_data = vec![0; static_words * 2];
    for (address, value) in program.take_static_initializers() {
        static_data[address as usize * 2..address as usize * 2 + 2]
            .copy_from_slice(&value.to_le_bytes());
    }
    for input in &program.assets.inputs {
        inputs.watch(&input.path);
        assert_eq!(
            std::fs::read(&input.path).unwrap(),
            input.data,
            "included bytes changed during compilation"
        );
    }
    asset_relocation::apply_retained(
        &mut program.assets.placed,
        &program.assets.discarded,
        &policy.sector_relocations,
    )
    .map_err(|e| BuildDiagnostic::new("asset relocation", e))?;
    let mut assets: Vec<crate::boot::BootResource> = program
        .assets
        .placed
        .iter()
        .map(|asset| crate::boot::BootResource::copy(asset.address, asset.load_data()))
        .chain(
            program
                .assets
                .buffers
                .iter()
                .map(|buffer| crate::boot::BootResource::zero(buffer.address, buffer.bytes)),
        )
        .collect();
    for path in dependencies {
        inputs.watch(&path);
    }
    let buffers = program.assets.buffers.clone();
    let program = rcc_backend::try_compile(program, options, entry)
        .map_err(|e| BuildDiagnostic::new("target compilation", e))?;
    if program
        .cseg
        .is_some_and(|cseg| usize::from(cseg) != crate::boot::SINGLE_BOOT_CODE_WORD >> 16)
    {
        return Err(BuildDiagnostic::new(
            "CSEG placement",
            "the cold application entry must use CSEG7",
        ));
    }
    for segment in &program.code_segments {
        // Main memory's free instruction windows. CSEG0 is CPU data; CSEG7 is entry.
        // GPU/asset banks are not implicit instruction storage on this system.
        if !(1..=6).contains(&segment.cseg) || segment.code_base != 0 {
            return Err(BuildDiagnostic::new(
                "CSEG placement",
                "additional system CSEGs must be 1..6 at offset zero",
            ));
        }
        assets.push(crate::boot::BootResource::copy(
            usize::from(segment.cseg) << 17,
            segment.words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        ));
    }
    Ok(CompiledApplication {
        options: options.clone(),
        program,
        static_words,
        static_data,
        assets,
        buffers,
    })
}

fn source_failure(error: rcc::frontend::CompileError) -> BuildDiagnostic {
    let location = error
        .location()
        .map(|(file, line, column)| (file.to_owned(), line, column));
    let mut result = BuildDiagnostic::new("compilation", error);
    result.location = location;
    result
}

fn asset_banks(
    reserved: &[crate::boot::BootResource],
) -> Vec<rcc::frontend::static_assets::AssetBank> {
    use crate::rcc_modules::layout;
    let mut banks = Vec::new();
    for (first, end) in [
        (layout::GPU_ASSET_FIRST_SECTOR, layout::GPU_ASSET_END_SECTOR),
        (
            layout::GPU_ASSET_LOW_FIRST_SECTOR,
            layout::GPU_ASSET_LOW_END_SECTOR,
        ),
    ] {
        let mut ranges =
            std::iter::once(first as usize * 128..end as usize * 128).collect::<Vec<_>>();
        for resource in reserved {
            let occupied =
                resource.address..resource.address + resource.data.len().max(resource.zero_bytes);
            ranges = ranges
                .into_iter()
                .flat_map(|range| {
                    let mut free = Vec::new();
                    if occupied.end <= range.start || occupied.start >= range.end {
                        free.push(range);
                    } else {
                        if range.start < occupied.start {
                            free.push(range.start..occupied.start);
                        }
                        if occupied.end < range.end {
                            free.push(occupied.end..range.end);
                        }
                    }
                    free
                })
                .collect();
        }
        banks.extend(
            ranges
                .into_iter()
                .map(|bytes| rcc::frontend::static_assets::AssetBank { bytes }),
        );
    }
    banks
}
