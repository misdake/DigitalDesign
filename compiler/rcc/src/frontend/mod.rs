//! rcc frontend: parse the Rust subset (see spec.md) with `syn`, validate it,
//! and lower it onto `FuncBuilder` to produce `IrFunc`s.
//!
//! anything outside the subset is a hard error with a source span.

use crate::CompareOp;
use crate::{
    BinOp, BlockId, Cmp, CmpRhs, FpuBinOp, FpuMulWindow, FpuScalarBinOp, FpuSpecialOp, FpuUnOp,
    FpuVecUnOp, Instr, IrFunc, ShiftOp, UnOp, VReg,
};
use crate::{BoolExpr, FuncBuilder, RccConfig, VarId};
use crate::{DebugVar, VarLoc};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use syn::{BinOp as SBinOp, Block, Expr, Item, ItemFn, Lit, Pat, Stmt, Type, UnOp as SUnOp};

mod aggregate_values;
mod byte_slices;
mod cfg;
mod constants;
mod cseg;
mod diagnostics;
mod enum_values;
mod fixed_literals;
mod liveness;
mod modules;
mod ownership_containers;
mod references;
mod resource;
pub mod rustc_check;
pub mod static_assets;
pub mod static_buffers;
mod storage;
mod temporaries;
mod value_methods;
/// Parse once on the ordinary function produced by method/resource lowering.
fn inline_hint(function: &ItemFn) -> Result<crate::InlineHint, syn::Error> {
    let mut hint = None;
    for attr in &function.attrs {
        if attr.path.is_ident("allow")
            || attr.path.is_ident("doc")
            || attr.path.is_ident("link_cseg")
        {
            continue;
        }
        if !attr.path.is_ident("inline") {
            return Err(err(
                attr,
                "attributes are not supported (except #[allow], #[doc], #[inline], #[link_cseg])",
            ));
        }
        if hint.is_some() {
            return Err(err(attr, "duplicate or conflicting inline attributes"));
        }
        let value = match attr.parse_meta()? {
            syn::Meta::Path(_) => crate::InlineHint::Hint,
            syn::Meta::List(list) if list.nested.len() == 1 => match list.nested.first() {
                Some(syn::NestedMeta::Meta(syn::Meta::Path(path))) if path.is_ident("never") => {
                    crate::InlineHint::Never
                }
                Some(syn::NestedMeta::Meta(syn::Meta::Path(path))) if path.is_ident("always") => {
                    return Err(err(
                        attr,
                        "#[inline(always)] is not supported; use best-effort #[inline]",
                    ))
                }
                _ => return Err(err(attr, "expected #[inline] or #[inline(never)]")),
            },
            _ => return Err(err(attr, "expected #[inline] or #[inline(never)]")),
        };
        hint = Some(value);
    }
    Ok(hint.unwrap_or_default())
}

fn typed_pattern(pattern: Pat, ty: Type) -> Pat {
    Pat::Type(syn::PatType {
        attrs: Vec::new(),
        pat: Box::new(pattern),
        colon_token: Default::default(),
        ty: Box::new(ty),
    })
}
pub use diagnostics::CompileError;

#[cfg(doc)]
pub mod spec {}

/// a compiled program: functions plus the frontend half of the debug info
pub struct Program {
    pub funcs: Vec<IrFunc>,
    pub debug: FrontendDebug,
    pub assets: static_assets::Assets,
}

impl Program {
    /// Transfer startup stores to a loader-owned data image. The caller must load
    /// these words before entry; ordinary simulator/legacy compilation keeps stores.
    pub fn take_static_initializers(&mut self) -> Vec<(u16, u16)> {
        let mut words = Vec::new();
        for function in &mut self.funcs {
            for block in &mut function.blocks {
                let mut instructions = Vec::new();
                let mut lines = Vec::new();
                for (index, instruction) in block.insts.drain(..).enumerate() {
                    if let Instr::StoreStatic { addr, value } = instruction {
                        words.push((addr, value));
                    } else {
                        instructions.push(instruction);
                        lines.push(block.lines.get(index).copied().flatten());
                    }
                }
                block.insts = instructions;
                block.lines = lines;
            }
        }
        words.sort_unstable_by_key(|w| w.0);
        words
    }
}

/// debug data collected by the frontend (the driver adds addresses and the
/// pc->line table to complete the picture)
#[derive(Clone, Default)]
pub struct FrontendDebug {
    /// Check profile of the actual selected source.
    pub gpu_debug: bool,
    pub symbol_names: HashMap<String, String>,
    /// Explicit application code segment; None preserves the single-window format.
    pub default_cseg: Option<u16>,
    /// Exclusive word address of allocated statics, before function linking.
    /// Includes imported modules and the standard library; not the arena limit.
    pub static_data_end: usize,
    pub files: Vec<String>,
    pub funcs: Vec<FnDebug>,
    pub globals: Vec<DebugVar>,
    pub consts: Vec<(String, String, u16)>,
    /// struct layouts, so a debugger can expand a value (spec §9b)
    pub types: Vec<crate::DebugType>,
}

#[derive(Clone)]
pub struct FnDebug {
    pub name: String,
    pub file: u16,
    pub locals: Vec<DebugVar>,
}

/// parse rcc source text into a list of functions (IR), or report the first
/// subset violation with a span
pub fn parse_source(src: &str) -> Result<Program, CompileError> {
    parse_source_with(src, 0)
}

/// like `parse_source`, with the static data section starting at `data_base`
pub fn parse_source_with(src: &str, data_base: u16) -> Result<Program, CompileError> {
    parse_source_with_config(
        src,
        &crate::RccOptions {
            data_base,
            ..crate::RccOptions::default()
        },
    )
}
/// Low-level parser with an explicit target check profile; no module loading or auto-init.
pub fn parse_source_with_config(src: &str, opts: &impl RccConfig) -> Result<Program, CompileError> {
    let source_name = "<source>";
    let file =
        syn::parse_file(src).map_err(|error| CompileError::from_syn(source_name, src, error))?;
    let (funcs, debug, assets) = parse_files(
        vec![file],
        opts.data_base(),
        opts.static_data_limit(),
        opts.static_data_limit_name(),
        &["<source>".to_string()],
        false,
        ParseChecks {
            gpu_debug: opts.gpu_debug(),
            ..ParseChecks::default()
        },
    )
    .map_err(|(_, error)| CompileError::from_syn(source_name, src, error))?;
    Ok(Program {
        funcs,
        debug,
        assets,
    })
}

/// the rcc standard library, embedded and appended to every program compiled
/// via `compile_program` (unused functions are dropped by the linker)
const STD_SOURCES: &[(&str, &str)] = &[
    ("rcc_std/div.rs", include_str!("../rcc_std/div.rs")),
    ("rcc_std/heap.rs", include_str!("../rcc_std/heap.rs")),
    ("rcc_std/mem.rs", include_str!("../rcc_std/mem.rs")),
    ("rcc_std/mul.rs", include_str!("../rcc_std/mul.rs")),
    ("rcc_std/vec.rs", include_str!("../rcc_std/vec.rs")),
];

/// The embedded standard library sources, exposed so tooling (such as the
/// debugger) can display library source text without reading it from disk.
pub fn std_sources() -> &'static [(&'static str, &'static str)] {
    STD_SOURCES
}

/// compile a full program: the user source, any `mod name;` files resolved
/// through `loader`, plus the rcc standard library, with automatic library
/// initialization driven by `opts`
pub fn compile_program(
    src: &str,
    opts: &impl RccConfig,
    loader: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Program, CompileError> {
    compile_program_named("<main>", src, opts, loader)
}

/// like `compile_program`, with the main source file named for debug output
pub fn compile_program_named(
    main_name: &str,
    src: &str,
    opts: &impl RccConfig,
    loader: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Program, CompileError> {
    compile_program_named_with_libraries(main_name, src, opts, &[], &mut |name| {
        loader(name).map(|source| ModuleSource {
            namespace: crate::frontend::ModuleNamespace::Scoped,
            source,
            origin: None,
        })
    })
}

/// Symbol resolution policy, independent of resource-library authority.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum ModuleNamespace {
    #[default]
    Scoped,
    /// Compatibility exports only; this never grants resource-library authority.
    Flat,
}

/// Source text, resolution policy and actual host-loader origin. Synthetic
/// modules may omit origin; source text cannot grant itself a library path.
pub struct ModuleSource {
    pub namespace: ModuleNamespace,
    pub source: String,
    pub origin: Option<PathBuf>,
}

/// Compile with explicitly approved resource-library roots. The host loader
/// reads the actual named source; it must not label an override as a trusted
/// file. Origins participating in a library must be absolute existing paths.
/// Every approved root must be explicitly loaded with its library marker;
/// omitting a root cannot disable protection of its raw helper modules.
pub fn compile_program_named_with_libraries(
    main_name: &str,
    src: &str,
    opts: &impl RccConfig,
    approved_roots: &[PathBuf],
    loader: &mut dyn FnMut(&str) -> Result<ModuleSource, String>,
) -> Result<Program, CompileError> {
    compile_with_check(main_name, src, opts, approved_roots, loader, None)
}

/// Validate ownership with rustc before the same target frontend erases resources.
pub fn compile_program_named_checked(
    main_name: &str,
    src: &str,
    opts: &impl RccConfig,
    check: &rustc_check::RustcCheck,
    loader: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Program, CompileError> {
    compile_program_named_with_libraries_checked(main_name, src, opts, &[], check, &mut |name| {
        loader(name).map(|source| ModuleSource {
            namespace: crate::frontend::ModuleNamespace::Scoped,
            source,
            origin: None,
        })
    })
}

pub fn compile_program_named_with_libraries_checked(
    main_name: &str,
    src: &str,
    opts: &impl RccConfig,
    approved_roots: &[PathBuf],
    check: &rustc_check::RustcCheck,
    loader: &mut dyn FnMut(&str) -> Result<ModuleSource, String>,
) -> Result<Program, CompileError> {
    compile_with_check(main_name, src, opts, approved_roots, loader, Some(check))
}

fn compile_with_check(
    main_name: &str,
    src: &str,
    opts: &impl RccConfig,
    approved_roots: &[PathBuf],
    loader: &mut dyn FnMut(&str) -> Result<ModuleSource, String>,
    check: Option<&rustc_check::RustcCheck>,
) -> Result<Program, CompileError> {
    let loaded = modules::load(main_name, src, approved_roots, check.is_some(), loader)?;
    let mut srcs = loaded.sources;
    let mut origins = loaded.origins;
    let mut module_graph = loaded.graph;
    srcs.extend(
        STD_SOURCES
            .iter()
            .map(|(name, text)| (name.to_string(), text.to_string())),
    );
    origins.resize(srcs.len(), None);
    module_graph
        .children
        .resize_with(srcs.len(), Default::default);
    module_graph.parents.resize(srcs.len(), None);
    module_graph.compatibility.resize(srcs.len(), true);

    let mut files = vec![];
    let mut names = vec![];
    for (name, text) in &srcs {
        names.push(name.clone());
        files.push(
            syn::parse_file(text).map_err(|error| CompileError::from_syn(name, text, error))?,
        );
    }
    let (mut funcs, debug, assets) = parse_files(
        files,
        opts.data_base(),
        opts.static_data_limit(),
        opts.static_data_limit_name(),
        &names,
        opts.optimizations().is_disabled(),
        ParseChecks {
            asset_banks: opts.asset_banks(),
            asset_dependencies: opts.asset_dependencies(),
            pack_storage: opts.pack_storage(),
            resources: Some(resource::Sources {
                origins: &origins,
                approved_roots,
            }),
            rustc: check,
            modules: Some(&module_graph),
            gpu_debug: opts.gpu_debug(),
        },
    )
    .map_err(|(file, error)| {
        let (name, text) = &srcs[file.min(srcs.len() - 1)];
        CompileError::from_syn(name, text, error)
    })?;
    auto_init(&mut funcs, opts)
        .map_err(|error| CompileError::from_syn(&srcs[0].0, &srcs[0].1, error))?;
    Ok(Program {
        funcs,
        debug,
        assets,
    })
}

/// insert library initialization calls at the start of `main`, driven by
/// which library functions the program's call graph reaches
fn auto_init(out: &mut [IrFunc], opts: &impl RccConfig) -> Result<(), syn::Error> {
    // reachability over the call graph from main
    let mut reachable: HashSet<&str> = HashSet::new();
    let mut work = vec!["main"];
    reachable.insert("main");
    while let Some(n) = work.pop() {
        let Some(f) = out.iter().find(|f| f.name == n) else {
            continue;
        };
        for b in &f.blocks {
            for i in &b.insts {
                if let Instr::Call { func, .. } = i {
                    if reachable.insert(func) {
                        work.push(func);
                    }
                }
            }
        }
    }
    let heap_used = ["malloc", "try_malloc", "free"]
        .iter()
        .any(|name| reachable.contains(name));
    let vec_used = reachable.iter().any(|name| name.starts_with("vec_"));
    if !heap_used && !vec_used {
        return Ok(());
    }
    let Some(main) = out.iter_mut().find(|f| f.name == "main") else {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "library initialization requires a `fn main`",
        ));
    };
    let mut heap_init = vec![];
    let mut vec_init = vec![];
    if heap_used {
        let begin = main.fresh_vreg(crate::RegClass::Gpr);
        let size = main.fresh_vreg(crate::RegClass::Gpr);
        heap_init.push(Instr::LoadImm {
            dst: begin,
            value: opts.heap_begin(),
        });
        heap_init.push(Instr::LoadImm {
            dst: size,
            value: opts.heap_size(),
        });
        heap_init.push(Instr::Call {
            func: "init_heap",
            args: vec![begin, size],
            rets: vec![],
        });
    }
    if vec_used {
        let capacity = main.fresh_vreg(crate::RegClass::Gpr);
        vec_init.push(Instr::LoadImm {
            dst: capacity,
            value: opts.vec_init_cap(),
        });
        vec_init.push(Instr::Call {
            func: "init_vec",
            args: vec![capacity],
            rets: vec![],
        });
    }
    // Prepend in reverse execution order: heap -> vec -> existing data init.
    if !vec_init.is_empty() {
        prepend_init_block(
            main,
            vec_init,
            format!("runtime vector: initial capacity {}", opts.vec_init_cap()),
        );
    }
    if !heap_init.is_empty() {
        prepend_init_block(
            main,
            heap_init,
            format!(
                "runtime heap: 0x{:04x}..0x{:04x}",
                opts.heap_begin(),
                opts.heap_begin().wrapping_add(opts.heap_size())
            ),
        );
    }
    Ok(())
}

fn prepend_init_block(main: &mut IrFunc, insts: Vec<Instr>, detail: String) {
    let old_entry = main.entry;
    let new_entry = main.blocks.len();
    let block = crate::Block {
        lines: vec![None; insts.len()],
        insts,
        term: Some(crate::Terminator::Jmp { target: old_entry }),
        ..Default::default()
    };
    main.blocks.push(block);
    main.block_notes
        .push(Some(intern(&format!("global init: {detail}"))));
    main.block_lines.push(None);
    main.blocks[old_entry].preds.push(new_entry);
    main.entry = new_entry;
}

#[derive(Default)]
struct ParseChecks<'a> {
    asset_banks: &'a [static_assets::AssetBank],
    asset_dependencies: &'a [(String, String)],
    pack_storage: bool,
    gpu_debug: bool,
    resources: Option<resource::Sources<'a>>,
    rustc: Option<&'a rustc_check::RustcCheck>,
    modules: Option<&'a modules::Graph>,
}

fn parse_files(
    mut files: Vec<syn::File>,
    data_base: u16,
    static_data_limit: usize,
    static_data_limit_name: &'static str,
    file_names: &[String],
    materialize_debug_locals: bool,
    checks: ParseChecks<'_>,
) -> Result<(Vec<IrFunc>, FrontendDebug, static_assets::Assets), (usize, syn::Error)> {
    if checks.rustc.is_some() {
        resource::drop_syntax::validate_attributes(&files)?;
    }
    cfg::prepare(&mut files, checks.gpu_debug)?;
    let csegs = cseg::prepare(&mut files)?;
    let domains = if checks.rustc.is_some() {
        resource::checked_domains(&files, file_names, checks.resources)?
    } else {
        Default::default()
    };
    let labels = if let Some(modules) = checks.modules.filter(|_| checks.rustc.is_some()) {
        modules.prepare(&mut files, &domains, file_names)?
    } else {
        modules::Labels::default()
    };
    let mut storage_live = if checks.rustc.is_some() {
        liveness::collect(&files, None)
    } else {
        Default::default()
    };
    storage_live.follow(checks.asset_dependencies, &labels.storage);
    let origins = checks.resources.map_or(&[][..], |sources| sources.origins);
    let mut plan = None;
    if checks.pack_storage {
        // Measure descriptions before addresses compete for the fitted banks.
        // The real pass below checks every extent against the plan again.
        let mut measured_files = files.clone();
        let measurement = [storage::MEASUREMENT_BANK];
        let measured_assets = static_assets::prepare_live(
            &mut measured_files,
            file_names,
            origins,
            &measurement,
            &storage_live,
            None,
        )?;
        let measured_storage = static_buffers::prepare(
            &mut measured_files,
            &measurement,
            &[],
            &domains,
            &storage_live,
            None,
        )?;
        plan = Some(
            storage::pack(
                checks.asset_banks,
                &measured_assets.placed,
                &measured_storage.buffers,
            )
            .map_err(|error| (0, syn::Error::new(proc_macro2::Span::call_site(), error)))?,
        );
    }
    let mut assets = static_assets::prepare_live(
        &mut files,
        file_names,
        origins,
        checks.asset_banks,
        &storage_live,
        plan.as_ref().map(|plan| plan.assets.as_slice()),
    )?;
    for asset in assets.placed.iter_mut().chain(&mut assets.discarded) {
        if let Some(label) = labels.storage.get(&asset.name) {
            asset.name = label.clone();
        }
    }
    let storage = static_buffers::prepare(
        &mut files,
        checks.asset_banks,
        &assets.placed,
        &domains,
        &storage_live,
        plan.map(|plan| plan.buffers),
    )?;
    assets.buffers = storage.buffers;
    for buffer in &mut assets.buffers {
        if let Some(label) = labels.storage.get(&buffer.name) {
            buffer.name = label.clone();
        }
    }
    if checks.rustc.is_none() {
        struct LegacyLiteral(Option<syn::Error>);
        impl<'ast> syn::visit::Visit<'ast> for LegacyLiteral {
            fn visit_lit(&mut self, literal: &'ast Lit) {
                if matches!(literal,Lit::Int(value) if value.suffix()=="u8") && self.0.is_none() {
                    self.0 = Some(err(literal, "unsupported literal suffix `u8`"));
                }
            }
        }
        for (fi, file) in files.iter().enumerate() {
            let mut guard = LegacyLiteral(None);
            syn::visit::Visit::visit_file(&mut guard, file);
            if let Some(error) = guard.0 {
                return Err((fi, error));
            }
        }
    }
    if let Some(check) = checks.rustc {
        rustc_check::validate(&files, file_names, &domains, checks.modules, check)?;
        fixed_literals::prepare(&mut files)?;
        constants::runtime_assertions(&mut files, checks.gpu_debug, false);
    }
    resource::drop_syntax::lower(&mut files, checks.rustc.is_some())?;
    let value_methods = value_methods::prepare(&mut files, checks.rustc.is_some())?;
    value_methods::prepare_ownership_calls(&mut files, &value_methods)?;
    let carriers = ownership_containers::prepare(&mut files, checks.rustc.is_some())?;
    resource::lower(
        &mut files,
        file_names,
        checks.resources,
        checks.rustc.is_some(),
        &carriers,
    )?;
    references::validate(&files, checks.rustc.is_some())?;
    if checks.rustc.is_some() {
        constants::prepare(
            &mut files,
            &value_methods,
            checks.gpu_debug,
            &storage.statics,
        )?;
    }
    let data_live = if checks.rustc.is_some() {
        liveness::collect(&files, Some(&value_methods))
    } else {
        Default::default()
    };
    let mut fns: Vec<(usize, &syn::ItemFn)> = vec![];
    let mut consts: HashMap<String, (u16, Ty)> = HashMap::new();
    let mut globals = Globals {
        checked: checks.rustc.is_some(),
        value_methods,
        next_addr: usize::from(data_base),
        limit: static_data_limit,
        limit_name: static_data_limit_name,
        ..Globals::default()
    };
    // Struct definitions come first: a field may name a struct declared later, and
    // `ty_of` recognises a type path as a struct only through this name set.
    let mut raw_structs: std::collections::BTreeMap<String, (usize, &syn::ItemStruct)> =
        std::collections::BTreeMap::new();
    let mut raw_enums: std::collections::BTreeMap<String, (usize, &syn::ItemEnum)> =
        std::collections::BTreeMap::new();
    for (fi, file) in files.iter().enumerate() {
        for item in &file.items {
            if let Item::Enum(e) = item {
                let name = e.ident.to_string();
                if raw_enums.insert(name.clone(), (fi, e)).is_some() {
                    return Err((fi, err(&e.ident, format!("enum `{name}` defined twice"))));
                }
            }
        }
    }
    for (fi, file) in files.iter().enumerate() {
        for item in &file.items {
            if let Item::Struct(s) = item {
                if !s.generics.params.is_empty() {
                    return Err((fi, err(&s.generics, "generics are not supported")));
                }
                let name = s.ident.to_string();
                if raw_structs.insert(name.clone(), (fi, s)).is_some() {
                    return Err((fi, err(&s.ident, format!("struct `{name}` defined twice"))));
                }
            }
        }
    }
    let mut type_names: TypeNames = raw_structs
        .keys()
        .map(|name| (name.clone(), NominalKind::Struct))
        .collect();
    if checks.rustc.is_some() {
        type_names.insert("u8".into(), NominalKind::Byte);
    }
    for (name, (fi, item)) in &raw_enums {
        let def = enum_def(item, checks.rustc.is_some()).map_err(|error| (*fi, error))?;
        type_names.insert(name.clone(), NominalKind::Enum);
        globals.enums.insert(name.clone(), def);
    }
    if checks.rustc.is_some() {
        byte_slices::literals(&files, &mut globals, &data_live)?;
    }
    let mut deferred_statics: Vec<(usize, &syn::ItemStatic)> = vec![];
    for (fi, file) in files.iter().enumerate() {
        let result: Result<(), syn::Error> = (|| {
            for item in &file.items {
                globals.unallocated = !data_live.item(item);
                let data_start = globals.data_words.len();
                match item {
                    Item::Fn(f) => {
                        inline_hint(f)?;
                        fns.push((fi, f))
                    }
                    Item::Use(_) => { /* ignored: for the IDE only */ }
                    Item::Const(c) => {
                        if checks.rustc.is_some()
                            && byte_slices::constant(c, &consts, &mut globals)?
                        {
                            if globals.unallocated {
                                globals.data_words.truncate(data_start);
                            }
                            continue;
                        }
                        let ty = ty_of(&c.ty, &type_names)?;
                        if !matches!(ty, Ty::U8 | Ty::U16 | Ty::I16) {
                            return Err(err(&c.ty, "const must be u16 or i16"));
                        }
                        let v = if ty == Ty::U8 {
                            const_eval_byte(&c.expr, &consts)?
                        } else {
                            const_eval(&c.expr, &consts)?
                        };
                        let name = c.ident.to_string();
                        if consts.insert(name.clone(), (v, ty)).is_some() {
                            return Err(err(&c.ident, format!("const `{name}` defined twice")));
                        }
                    }
                    Item::Static(s) => {
                        // an aggregate static needs the resolved struct layouts, so it
                        // is laid out after the struct pass; scalars and buffers of
                        // scalars keep their original allocation order
                        if static_is_aggregate(s, &type_names) {
                            deferred_statics.push((fi, s));
                        } else {
                            add_static(s, &consts, &mut globals)?;
                        }
                    }
                    Item::Verbatim(_) => { /* attributes on use items land here */ }
                    Item::Mod(_) => { /* already resolved by compile_program */ }
                    Item::Struct(_) | Item::Enum(_) => { /* collected before this loop */ }
                    Item::Trait(_) => return Err(err(item, "traits are not supported")),
                    Item::Impl(_) => return Err(err(item, "impl blocks are not supported")),
                    Item::Macro(_) => return Err(err(item, "macros are not supported")),
                    _ => {
                        return Err(err(
                            item,
                            "item not supported (only fn/use/const/static are allowed)",
                        ))
                    }
                }
                if globals.unallocated {
                    globals.data_words.truncate(data_start);
                }
            }
            Ok(())
        })();
        result.map_err(|error| (fi, error))?;
    }
    // Resolve the layouts now that the consts (array lengths) are known.
    {
        let mut builder = LayoutBuilder {
            raw: &raw_structs,
            consts: &consts,
            names: &type_names,
            done: StructTable::new(),
            visiting: vec![],
        };
        for (name, (fi, item)) in &raw_structs {
            let def = builder.layout(name, item).map_err(|error| (*fi, error))?;
            builder.done.insert(name.clone(), def);
        }
        globals.structs = builder.done;
        globals.type_names = type_names.clone();
    }
    // aggregate statics now that the layouts exist (they land after the scalars)
    let layouts = globals.structs.clone();
    for (fi, s) in &deferred_statics {
        globals.unallocated = !data_live.contains(&s.ident.to_string());
        let data_start = globals.data_words.len();
        add_aggregate_static(s, &consts, &layouts, &type_names, &mut globals)
            .map_err(|error| (*fi, error))?;
        if globals.unallocated {
            globals.data_words.truncate(data_start);
        }
    }
    globals.unallocated = false;
    // collect signatures first (functions can call each other regardless of order)
    let mut sigs: HashMap<String, Sig> = HashMap::new();
    let mut names = vec![];
    for (fi, f) in &fns {
        let name = f.sig.ident.to_string();
        let sig = signature(
            f,
            &consts,
            &globals.type_names,
            &globals.structs,
            checks.rustc.is_some(),
        )
        .map_err(|error| (*fi, error))?;
        if sigs.insert(name.clone(), sig).is_some() {
            return Err((
                *fi,
                err(&f.sig.ident, format!("function `{name}` defined twice")),
            ));
        }
        names.push(intern(&name));
    }
    let mut out = vec![];
    let mut debug = FrontendDebug {
        symbol_names: labels.symbols,
        gpu_debug: checks.gpu_debug,
        default_cseg: csegs.default,
        files: file_names.to_vec(),
        static_data_end: globals.next_addr,
        ..FrontendDebug::default()
    };
    for (name, (fi, f)) in names.into_iter().zip(fns) {
        let (mut ir, fdbg) = lower_fn(
            name,
            f,
            &sigs,
            &consts,
            &globals,
            fi as u16,
            materialize_debug_locals,
        )
        .map_err(|error| (fi, error))?;
        ir.inline_hint = inline_hint(f).map_err(|error| (fi, error))?;
        ir.cseg = csegs.function(fi, &f.attrs).map_err(|error| (fi, error))?;
        out.push(ir);
        debug.funcs.push(fdbg);
    }
    emit_data_init(&mut out, &globals).map_err(|error| (0, error))?;
    for function in &mut out {
        function.cseg = function.cseg.or(csegs.default);
    }

    // globals/consts for the debugger
    for (name, (addr, ty)) in &globals.scalars {
        if !data_live.contains(name) {
            continue;
        }
        debug.globals.push(DebugVar {
            name: name.clone(),
            ty: ty.display(),
            loc: VarLoc::Global(*addr),
            scope: None,
        });
    }
    for (name, (addr, elem, len)) in &globals.arrays {
        if !data_live.contains(name) {
            continue;
        }
        debug.globals.push(DebugVar {
            name: name.clone(),
            ty: Ty::Array(Box::new(elem.clone()), *len).display(),
            loc: VarLoc::Global(*addr),
            scope: None,
        });
    }
    for (name, (addr, ty)) in &globals.aggregates {
        if !data_live.contains(name) {
            continue;
        }
        debug.globals.push(DebugVar {
            name: name.clone(),
            ty: ty.display(),
            loc: VarLoc::Global(*addr),
            scope: None,
        });
    }
    for (name, def) in &globals.structs {
        debug.types.push(crate::DebugType {
            name: name.clone(),
            size: def.size,
            align: def.align,
            fields: def
                .fields
                .iter()
                .map(|f| crate::DebugTypeField {
                    name: f.name.clone(),
                    offset: f.offset,
                    ty: f.ty.display(),
                })
                .collect(),
        });
    }
    for (name, (v, ty)) in &consts {
        debug.consts.push((name.clone(), ty.display(), *v));
    }
    Ok((out, debug, assets))
}

/// initialize non-zero static words at the start of main (__data_init)
fn emit_data_init(out: &mut [IrFunc], globals: &Globals) -> Result<(), syn::Error> {
    if globals.data_words.is_empty() {
        return Ok(());
    }
    let Some(main) = out.iter_mut().find(|f| f.name == "main") else {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "static data requires a `fn main` to host __data_init",
        ));
    };
    let mut inits = vec![];
    for &(addr, value) in &globals.data_words {
        if value != 0 {
            inits.push(Instr::StoreStatic { addr, value });
        }
    }
    if !inits.is_empty() {
        let nonzero_words = globals
            .data_words
            .iter()
            .filter(|(_, value)| *value != 0)
            .count();
        let first = globals
            .data_words
            .iter()
            .map(|(addr, _)| *addr)
            .min()
            .unwrap();
        let end = globals
            .data_words
            .iter()
            .map(|(addr, _)| addr.saturating_add(1))
            .max()
            .unwrap();
        prepend_init_block(
            main,
            inits,
            format!("static data: {nonzero_words} nonzero words in 0x{first:04x}..0x{end:04x}"),
        );
    }
    Ok(())
}

fn intern(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

/// source line of a syntax node (for listing comments)
fn line_of(t: &impl syn::spanned::Spanned) -> u32 {
    t.span().start().line as u32
}

fn end_line_of(t: &impl syn::spanned::Spanned) -> u32 {
    t.span().end().line as u32
}

fn err(tokens: &impl syn::spanned::Spanned, msg: impl std::fmt::Display) -> syn::Error {
    syn::Error::new(tokens.span(), msg.to_string())
}

/// integer literal value (handles 0x/0o/0b prefixes, `_` separators, suffixes)
fn lit_int_value(i: &syn::LitInt) -> Result<u64, syn::Error> {
    let text = i.to_string().replace('_', "");
    let suffix = i.suffix();
    let digits = &text[..text.len() - suffix.len()];
    let v = if let Some(h) = digits.strip_prefix("0x") {
        u64::from_str_radix(h, 16)
    } else if let Some(o) = digits.strip_prefix("0o") {
        u64::from_str_radix(o, 8)
    } else if let Some(b) = digits.strip_prefix("0b") {
        u64::from_str_radix(b, 2)
    } else {
        digits.parse::<u64>()
    };
    v.map_err(|_| err(i, "invalid integer literal"))
}

// ---------------------------------------------------------------------------
// constants and globals (data section)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Globals {
    unallocated: bool,
    checked: bool,
    byte_literals: HashMap<Vec<u8>, u16>,
    byte_constants: HashMap<String, Vec<u8>>,
    value_methods: value_methods::Methods,
    scalars: HashMap<String, (u16, Ty)>,
    arrays: HashMap<String, (u16, Ty, usize)>,
    /// aggregate statics (structs, tuples, buffers of structs): the symbol is its
    /// address, the type says how to read it (spec §9.4)
    aggregates: HashMap<String, (u16, Ty)>,
    /// (addr, value) words for __data_init
    data_words: Vec<(u16, u16)>,
    next_addr: usize,
    limit: usize,
    limit_name: &'static str,
    /// resolved struct layouts, by name
    structs: StructTable,
    /// C-style enums, by name (spec §9d)
    enums: EnumTable,
    /// every struct name in the program (ty_of recognises a type path through it)
    type_names: TypeNames,
}

/// a nominal type a `ty_of` path may name
#[derive(Clone, Copy, PartialEq, Debug)]
enum NominalKind {
    Byte,
    Struct,
    Enum,
}

/// every struct/enum name in the program, mapped to its kind; `ty_of` needs only
/// this, while the layout pass needs the resolved definitions
type TypeNames = std::collections::BTreeMap<String, NominalKind>;

/// one field of a struct: its name, type and word offset in the layout
#[derive(Clone, Debug)]
struct StructField {
    name: String,
    ty: Ty,
    offset: u16,
}

/// a resolved struct layout: fields in declaration order in 16-bit words, the
/// total size padded up to `align`, and the alignment itself
#[derive(Clone, Debug)]
struct StructDef {
    fields: Vec<StructField>,
    size: u16,
    align: u16,
}

/// resolved layouts by struct name (ordered, so listings and debug output are
/// deterministic)
type StructTable = std::collections::BTreeMap<String, StructDef>;

/// a C-style enum: variants in declaration order with their discriminants, plus
/// whether `#[derive(PartialEq)]` was written (spec §9d)
#[derive(Clone, Debug)]
struct EnumDef {
    variants: Vec<(String, u16)>,
    partial_eq: bool,
    repr_u16: bool,
}

/// resolved enums by name
type EnumTable = std::collections::BTreeMap<String, EnumDef>;

/// Storage size in 16-bit words; a native Q16.16 scalar occupies two words.
fn word_size(
    ty: &Ty,
    structs: &StructTable,
    at: &impl syn::spanned::Spanned,
) -> Result<u16, syn::Error> {
    match ty {
        Ty::U8
        | Ty::U16
        | Ty::I16
        | Ty::Ptr
        | Ty::Bool
        | Ty::ArrayRef(_)
        | Ty::Reference(..)
        | Ty::Enum(_) => Ok(1),
        Ty::Fix32 | Ty::ByteSlice => Ok(2),
        Ty::FnPtr { .. } => Ok(1),
        Ty::Tuple(elems) => u16::try_from(elems.len())
            .map_err(|_| err(at, "tuple is larger than the 16-bit address space")),
        Ty::Array(elem, n) => {
            let elem = word_size(elem, structs, at)?;
            u16::try_from(usize::from(elem) * n)
                .map_err(|_| err(at, "aggregate is larger than the 16-bit address space"))
        }
        Ty::Struct(name) => structs
            .get(name)
            .map(|def| def.size)
            .ok_or_else(|| err(at, format!("unknown struct `{name}`"))),
        _ => Err(err(
            at,
            format!("{} cannot be stored as a value here", ty.display()),
        )),
    }
}

/// a value that lives in memory as a word range: a struct, a tuple or a buffer
fn is_aggregate(ty: &Ty) -> bool {
    // an enum is a plain word, not an address (spec §9d)
    matches!(
        ty,
        Ty::Struct(_) | Ty::Tuple(_) | Ty::Array(..) | Ty::ByteSlice
    )
}

/// the word size of an aggregate
fn aggregate_size(
    ty: &Ty,
    structs: &StructTable,
    at: &impl syn::spanned::Spanned,
) -> Result<u16, syn::Error> {
    if !is_aggregate(ty) {
        return Err(err(
            at,
            format!(
                "{} is not an aggregate (struct, tuple or Buf)",
                ty.display()
            ),
        ));
    }
    word_size(ty, structs, at)
}

/// One-word values use the ordinary GPR ABI, while retaining addressable
/// aggregate storage inside a function.
fn word_aggregate(ty: &Ty, structs: &StructTable) -> bool {
    match ty {
        Ty::Struct(name) => structs.get(name).is_some_and(|def| def.size == 1),
        Ty::Tuple(elems) => elems.len() == 1,
        Ty::Array(elem, 1) => match elem.as_ref() {
            Ty::U8
            | Ty::U16
            | Ty::I16
            | Ty::Ptr
            | Ty::Bool
            | Ty::ArrayRef(_)
            | Ty::Enum(_)
            | Ty::FnPtr { .. } => true,
            elem => word_aggregate(elem, structs),
        },
        _ => false,
    }
}

/// alignment of a value type in words: scalars are naturally aligned to one word,
/// an array takes its element's alignment, and a struct its own `#[repr(align)]`
fn type_align(ty: &Ty, structs: &StructTable) -> u16 {
    match ty {
        Ty::Array(elem, _) => type_align(elem, structs),
        Ty::Struct(name) => structs.get(name).map_or(1, |def| def.align),
        _ => 1,
    }
}

fn align_up(value: u16, align: u16) -> u16 {
    if align <= 1 {
        value
    } else {
        value.div_ceil(align) * align
    }
}

/// `#[repr(align(N))]` (N in bytes, like Rust) and `#[repr(C)]`; anything else
/// except `#[allow]`/`#[doc]` is an error. The target measures alignment in
/// 16-bit words, so the accepted byte alignments map to 1, 2, 4 and 8 words.
fn struct_align(s: &syn::ItemStruct) -> Result<u16, syn::Error> {
    let mut align = 1u16;
    for attr in &s.attrs {
        if attr.path.is_ident("allow") || attr.path.is_ident("doc") {
            continue;
        }
        if attr.path.is_ident("derive") {
            let syn::Meta::List(list) = attr.parse_meta()? else {
                return Err(err(
                    attr,
                    "ordinary value derives support Copy and Clone only",
                ));
            };
            if list.nested.iter().all(|item| matches!(item,
                syn::NestedMeta::Meta(syn::Meta::Path(path)) if path.is_ident("Copy") || path.is_ident("Clone"))) {
                continue;
            }
            return Err(err(
                attr,
                "ordinary value derives support Copy and Clone only",
            ));
        }
        if !attr.path.is_ident("repr") {
            return Err(err(
                attr,
                "attributes are not supported (only #[allow], #[doc] and #[repr])",
            ));
        }
        let syn::Meta::List(list) = attr.parse_meta()? else {
            return Err(err(attr, "#[repr] needs C or align(N)"));
        };
        let mut seen = false;
        for nested in &list.nested {
            match nested {
                syn::NestedMeta::Meta(syn::Meta::Path(path)) if path.is_ident("C") => {
                    seen = true;
                }
                syn::NestedMeta::Meta(syn::Meta::List(inner)) if inner.path.is_ident("align") => {
                    let Some(syn::NestedMeta::Lit(syn::Lit::Int(bytes))) = inner.nested.first()
                    else {
                        return Err(err(nested, "align needs a byte count, like align(4)"));
                    };
                    let bytes: u16 = bytes.base10_parse()?;
                    align = match bytes {
                        2 => 1,
                        4 => 2,
                        8 => 4,
                        16 => 8,
                        _ => {
                            return Err(err(
                                nested,
                                "align must be 2, 4, 8 or 16 bytes (1, 2, 4 or 8 words)",
                            ))
                        }
                    };
                    seen = true;
                }
                other => {
                    return Err(err(
                        other,
                        "only #[repr(C)] and #[repr(align(N))] are supported",
                    ))
                }
            }
        }
        if !seen {
            return Err(err(attr, "#[repr] needs C or align(N)"));
        }
    }
    Ok(align)
}

/// resolve every struct definition into a layout. Definitions may appear in any
/// order and may nest, so this recurses on demand and reports a cycle instead of
/// looping forever.
struct LayoutBuilder<'a> {
    raw: &'a std::collections::BTreeMap<String, (usize, &'a syn::ItemStruct)>,
    consts: &'a HashMap<String, (u16, Ty)>,
    names: &'a TypeNames,
    done: StructTable,
    visiting: Vec<String>,
}

impl LayoutBuilder<'_> {
    fn layout(
        &mut self,
        name: &str,
        at: &impl syn::spanned::Spanned,
    ) -> Result<StructDef, syn::Error> {
        if let Some(def) = self.done.get(name) {
            return Ok(def.clone());
        }
        let Some((_, item)) = self.raw.get(name) else {
            return Err(err(at, format!("unknown struct `{name}`")));
        };
        if self.visiting.iter().any(|v| v == name) {
            return Err(err(
                item,
                format!("struct `{name}` contains itself; only sized, non-recursive layouts are supported"),
            ));
        }
        self.visiting.push(name.to_string());
        let align = struct_align(item)?;
        let mut fields = vec![];
        let mut offset: u16 = 0;
        match &item.fields {
            syn::Fields::Named(named) => {
                for field in &named.named {
                    let Some(ident) = &field.ident else { continue };
                    let fname = ident.to_string();
                    let fty = ty_of_maybe_array(&field.ty, self.consts, self.names)?;
                    if fty == Ty::ByteSlice {
                        return Err(err(&field.ty, "byte slices are supported as constants, locals and parameters, not struct fields"));
                    }
                    if matches!(fty, Ty::Vec2 | Ty::Vec3 | Ty::Vec4) {
                        return Err(err(
                            &field.ty,
                            "vecN struct fields are not supported yet (spec §12)",
                        ));
                    }
                    // Owned buffers also depend on their element's layout;
                    // views only store a pointer and must not recurse.
                    let mut stored_ty = &fty;
                    while let Ty::Array(elem, _) = stored_ty {
                        stored_ty = elem;
                    }
                    if let Ty::Struct(inner) = stored_ty {
                        self.layout(inner, &field.ty)?;
                    }
                    let size = word_size(&fty, &self.done, &field.ty)?;
                    let falign = type_align(&fty, &self.done);
                    offset = align_up(offset, falign);
                    fields.push(StructField {
                        name: fname,
                        ty: fty,
                        offset,
                    });
                    offset = offset.checked_add(size).ok_or_else(|| {
                        err(&field.ty, "struct is larger than the 16-bit address space")
                    })?;
                }
            }
            syn::Fields::Unnamed(_) => {
                return Err(err(
                    item,
                    "tuple structs are not supported (use named fields)",
                ))
            }
            syn::Fields::Unit => {
                return Err(err(
                    item,
                    "unit structs are not supported (give it a field)",
                ))
            }
        }
        let def = StructDef {
            fields,
            size: align_up(offset, align),
            align,
        };
        self.visiting.pop();
        self.done.insert(name.to_string(), def.clone());
        Ok(def)
    }
}

/// evaluate a constant expression (literals, other consts, wrapping arithmetic)
fn const_eval(e: &Expr, consts: &HashMap<String, (u16, Ty)>) -> Result<u16, syn::Error> {
    const_eval_context(e, consts, false)
}
fn const_eval_byte(e: &Expr, consts: &HashMap<String, (u16, Ty)>) -> Result<u16, syn::Error> {
    const_eval_context(e, consts, true)
}
fn const_eval_context(
    e: &Expr,
    consts: &HashMap<String, (u16, Ty)>,
    byte_context: bool,
) -> Result<u16, syn::Error> {
    fn is_byte(e: &Expr, consts: &HashMap<String, (u16, Ty)>) -> bool {
        match e {
            Expr::Paren(p) => is_byte(&p.expr, consts),
            Expr::Lit(lit) => {
                matches!(&lit.lit, Lit::Byte(_))
                    || matches!(&lit.lit, Lit::Int(i) if i.suffix() == "u8")
            }
            Expr::Path(_) => path_ident(e)
                .ok()
                .and_then(|name| consts.get(&name))
                .is_some_and(|(_, ty)| *ty == Ty::U8),
            Expr::Cast(c) => matches!(c.ty.as_ref(), Type::Path(p) if p.path.is_ident("u8")),
            Expr::Unary(u) => is_byte(&u.expr, consts),
            Expr::Binary(b) if matches!(b.op, SBinOp::Shl(_) | SBinOp::Shr(_)) => {
                is_byte(&b.left, consts)
            }
            Expr::Binary(b) => is_byte(&b.left, consts) || is_byte(&b.right, consts),
            _ => false,
        }
    }
    let byte_context = byte_context || is_byte(e, consts);
    let value = const_eval_inner(e, consts, byte_context)?;
    Ok(if byte_context { value & 255 } else { value })
}
fn const_eval_inner(
    e: &Expr,
    consts: &HashMap<String, (u16, Ty)>,
    byte_context: bool,
) -> Result<u16, syn::Error> {
    match e {
        Expr::Paren(p) => const_eval_context(&p.expr, consts, byte_context),
        // a braced const argument (`Buf<u16, {N + 1}>`) arrives as a block
        Expr::Block(b) => match b.block.stmts.as_slice() {
            [Stmt::Expr(inner)] => const_eval_context(inner, consts, byte_context),
            _ => Err(err(e, "not a constant expression")),
        },
        Expr::Lit(lit) => match &lit.lit {
            Lit::Byte(byte) => Ok(u16::from(byte.value())),
            Lit::Bool(boolean) => Ok(u16::from(boolean.value)),
            Lit::Int(i) => {
                let v = lit_int_value(i)?;
                if v > u16::MAX as u64 {
                    return Err(err(&lit.lit, "literal out of 16-bit range"));
                }
                Ok(v as u16)
            }
            _ => Err(err(&lit.lit, "not a constant expression")),
        },
        Expr::Path(_) => {
            let name = path_ident(e)?;
            consts
                .get(&name)
                .map(|&(v, _)| v)
                .ok_or_else(|| err(e, format!("unknown const `{name}`")))
        }
        Expr::Unary(u) => match u.op {
            SUnOp::Neg(_) => Ok(const_eval_context(&u.expr, consts, byte_context)?.wrapping_neg()),
            SUnOp::Not(_) => Ok(!const_eval_context(&u.expr, consts, byte_context)?),
            _ => Err(err(&u.op, "not a constant expression")),
        },
        Expr::Cast(c) if matches!(c.ty.as_ref(), Type::Path(p) if p.path.is_ident("u8") || p.path.is_ident("u16") || p.path.is_ident("i16")) => {
            const_eval(&c.expr, consts)
        }
        Expr::Binary(b) => {
            let (a, c) = (
                const_eval_context(&b.left, consts, byte_context)?,
                const_eval_context(&b.right, consts, byte_context)?,
            );
            match b.op {
                SBinOp::Add(_) => Ok(a.wrapping_add(c)),
                SBinOp::Sub(_) => Ok(a.wrapping_sub(c)),
                SBinOp::BitAnd(_) => Ok(a & c),
                SBinOp::BitOr(_) => Ok(a | c),
                SBinOp::BitXor(_) => Ok(a ^ c),
                SBinOp::Shl(_) => Ok(a.wrapping_shl(c as u32)),
                SBinOp::Shr(_) => Ok(a.wrapping_shr(c as u32)),
                SBinOp::Mul(_) => Ok(a.wrapping_mul(c)),
                SBinOp::Div(_) => {
                    if c == 0 {
                        return Err(err(&b.op, "division by zero in const expression"));
                    }
                    Ok(a / c)
                }
                SBinOp::Rem(_) => {
                    if c == 0 {
                        return Err(err(&b.op, "remainder by zero in const expression"));
                    }
                    Ok(a % c)
                }
                _ => Err(err(&b.op, "not a constant expression")),
            }
        }
        Expr::Cast(c) => {
            // u16/i16 casts are free
            let _ = ty_of(&c.ty, &TypeNames::new())?;
            const_eval(&c.expr, consts)
        }
        _ => Err(err(e, "not a constant expression")),
    }
}

/// whether a static's type is an aggregate, which needs the resolved layouts and
/// is therefore laid out after the struct pass (spec §9.4). Scalar buffers stay on
/// the original path so their addresses do not move.
/// `enum E { A = 1, B }`: fieldless variants only, no generics; explicit
/// u16 literal discriminants, repr(u16), Copy/Clone/PartialEq/Eq, allow and doc are accepted and
/// anything else is an error (spec §9d)
fn enum_def(item: &syn::ItemEnum, checked: bool) -> Result<EnumDef, syn::Error> {
    if !item.generics.params.is_empty() {
        return Err(err(&item.generics, "generics are not supported"));
    }
    let mut partial_eq = false;
    let mut repr_u16 = false;
    for attr in &item.attrs {
        if attr.path.is_ident("allow") || attr.path.is_ident("doc") {
            continue;
        }
        if attr.path.is_ident("repr") {
            let syn::Meta::List(list) = attr.parse_meta()? else {
                return Err(err(attr, "enum representation must be #[repr(u16)]"));
            };
            if repr_u16
                || list.nested.len() != 1
                || !matches!(list.nested.first(),
                Some(syn::NestedMeta::Meta(syn::Meta::Path(path))) if path.is_ident("u16"))
            {
                return Err(err(attr, "enum representation must be #[repr(u16)]"));
            }
            repr_u16 = true;
            continue;
        }
        if attr.path.is_ident("derive") {
            let syn::Meta::List(list) = attr.parse_meta()? else {
                return Err(err(attr, "expected #[derive(PartialEq)]"));
            };
            for nested in &list.nested {
                match nested {
                    syn::NestedMeta::Meta(syn::Meta::Path(path)) if path.is_ident("PartialEq") => {
                        partial_eq = true;
                    }
                    syn::NestedMeta::Meta(syn::Meta::Path(path))
                        if path.is_ident("Copy")
                            || path.is_ident("Clone")
                            || path.is_ident("Eq") => {}
                    other => {
                        return Err(err(
                            other,
                            "enum derives support Copy, Clone, PartialEq and Eq only",
                        ))
                    }
                }
            }
            continue;
        }
        return Err(err(
            attr,
            "enum attributes support repr(u16), Copy/Clone/PartialEq/Eq, doc and allow only",
        ));
    }
    let variants = enum_values::discriminants(item)?;
    if variants.is_empty() {
        return Err(err(item, "an enum needs at least one variant"));
    }
    // Checked application/library sources define an explicit wire-sized enum.
    // Keep the existing unchecked frontend ABI for legacy callers unchanged.
    if checked && !repr_u16 {
        return Err(err(item, "checked enum declarations require #[repr(u16)]"));
    }
    Ok(EnumDef {
        variants,
        partial_eq,
        repr_u16,
    })
}

fn static_is_aggregate(s: &syn::ItemStatic, structs: &TypeNames) -> bool {
    match s.ty.as_ref() {
        syn::Type::Tuple(_) => true,
        syn::Type::Path(tp) => {
            if tp.path.segments.len() != 1 {
                return false;
            }
            let seg = &tp.path.segments[0];
            if structs.get(&seg.ident.to_string()) == Some(&NominalKind::Struct) {
                return true;
            }
            if seg.ident == "Buf" {
                if let syn::PathArguments::AngleBracketed(args) = &seg.arguments {
                    if let Some(syn::GenericArgument::Type(syn::Type::Path(inner))) =
                        args.args.first()
                    {
                        return inner.path.segments.len() == 1
                            && structs.get(&inner.path.segments[0].ident.to_string())
                                == Some(&NominalKind::Struct);
                    }
                }
            }
            false
        }
        _ => false,
    }
}

/// `static NAME: Point = Point { .. };`, `static T: (u16, u16) = (1, 2);`,
/// `static TBL: Buf<Point, 2> = Buf::new([..]);` — constants only (spec §9.4)
fn add_aggregate_static(
    s: &syn::ItemStatic,
    consts: &HashMap<String, (u16, Ty)>,
    structs: &StructTable,
    names: &TypeNames,
    g: &mut Globals,
) -> Result<(), syn::Error> {
    if s.mutability.is_some() {
        return Err(err(
            s,
            "static mut is not supported; write via addr_of(&X) (see spec §9.2)",
        ));
    }
    let ty = ty_of_maybe_array(s.ty.as_ref(), consts, names)?;
    let size = word_size(&ty, structs, s)?;
    let addr = reserve_static(g, size as usize, &s.ident)?;
    let mut words: Vec<(u16, u16)> = vec![];
    const_words(
        &ty,
        s.expr.as_ref(),
        consts,
        structs,
        &g.enums,
        addr,
        &mut words,
    )?;
    g.data_words.extend(words);
    let name = s.ident.to_string();
    let duplicate = g.aggregates.contains_key(&name)
        || g.scalars.contains_key(&name)
        || g.arrays.contains_key(&name);
    if duplicate || g.aggregates.insert(name.clone(), (addr, ty)).is_some() {
        return Err(err(&s.ident, format!("static `{name}` defined twice")));
    }
    Ok(())
}

/// fold a constant aggregate initializer into `(address, value)` words
fn const_words(
    ty: &Ty,
    expr: &Expr,
    consts: &HashMap<String, (u16, Ty)>,
    structs: &StructTable,
    enums: &EnumTable,
    base: u16,
    out: &mut Vec<(u16, u16)>,
) -> Result<(), syn::Error> {
    match ty {
        Ty::Enum(name) => {
            let Expr::Path(path) = expr else {
                return Err(err(expr, "a static enum field needs a fieldless variant"));
            };
            let segments = &path.path.segments;
            if segments.len() != 2 || segments[0].ident != name {
                return Err(err(expr, "static enum type mismatch"));
            }
            let value = enums
                .get(name)
                .and_then(|definition| {
                    definition
                        .variants
                        .iter()
                        .find(|(variant, _)| segments[1].ident == variant)
                })
                .map(|(_, value)| *value)
                .ok_or_else(|| err(expr, "unknown static enum variant"))?;
            out.push((base, value));
            Ok(())
        }
        Ty::Struct(name) => {
            let def = structs
                .get(name)
                .cloned()
                .ok_or_else(|| err(expr, format!("unknown struct `{name}`")))?;
            let Expr::Struct(se) = expr else {
                return Err(err(
                    expr,
                    format!("a static {name} needs a {name} {{ .. }} literal"),
                ));
            };
            for value in &se.fields {
                let syn::Member::Named(ident) = &value.member else {
                    return Err(err(&value.member, "only named struct fields are supported"));
                };
                let fname = ident.to_string();
                let Some(field) = def.fields.iter().find(|f| f.name == fname) else {
                    return Err(err(
                        &value.member,
                        format!("struct `{name}` has no field `{fname}`"),
                    ));
                };
                const_words(
                    &field.ty,
                    &value.expr,
                    consts,
                    structs,
                    enums,
                    base + field.offset,
                    out,
                )?;
            }
            Ok(())
        }
        Ty::Tuple(elems) => {
            let Expr::Tuple(t) = expr else {
                return Err(err(expr, "a static tuple needs a tuple literal"));
            };
            if t.elems.len() != elems.len() {
                return Err(err(
                    expr,
                    format!(
                        "tuple has {} elements, expected {}",
                        t.elems.len(),
                        elems.len()
                    ),
                ));
            }
            for (i, (e, elem)) in t.elems.iter().zip(elems).enumerate() {
                const_words(elem, e, consts, structs, enums, base + i as u16, out)?;
            }
            Ok(())
        }
        Ty::Array(elem, n) => {
            let inner = buf_initializer(expr)?;
            let size = word_size(elem, structs, inner)?;
            let elements: Vec<&Expr> = match inner {
                Expr::Repeat(r) => {
                    let m = const_eval(&r.len, consts)? as usize;
                    if m != *n {
                        return Err(err(
                            inner,
                            format!("Buf repeat count {m} does not match declared length {n}"),
                        ));
                    }
                    (0..*n).map(|_| r.expr.as_ref()).collect()
                }
                Expr::Array(arr) => {
                    if arr.elems.len() != *n {
                        return Err(err(
                            inner,
                            format!("initializer has {} elements, expected {n}", arr.elems.len()),
                        ));
                    }
                    arr.elems.iter().collect()
                }
                other => {
                    return Err(err(
                        other,
                        "a static Buf needs an initializer list or [v; N]",
                    ))
                }
            };
            for (i, e) in elements.into_iter().enumerate() {
                const_words(
                    elem,
                    e,
                    consts,
                    structs,
                    enums,
                    base + (i as u16) * size,
                    out,
                )?;
            }
            Ok(())
        }
        Ty::Fix32 => {
            let Expr::Call(call) = expr else {
                return Err(err(
                    expr,
                    "a static fix32 needs zero(), one(), from_int(), from_ratio(), degrees() or from_words()",
                ));
            };
            let Expr::Path(path) = call.func.as_ref() else {
                return Err(err(expr, "a static fix32 needs a constant constructor"));
            };
            let segments = &path.path.segments;
            if segments.len() != 2 || segments[0].ident != "fix32" {
                return Err(err(expr, "a static fix32 needs a constant constructor"));
            }
            let words = match (segments[1].ident.to_string().as_str(), call.args.len()) {
                ("zero", 0) => (0, 0),
                ("one", 0) => (0, 1),
                ("from_ratio", 2) => {
                    let raw = crate::fixed_constants::ratio(
                        const_eval(&call.args[0], consts)? as i16,
                        const_eval(&call.args[1], consts)?,
                    )
                    .ok_or_else(|| err(call, "fix32 ratio denominator must not be zero"))?;
                    (raw as u16, (raw >> 16) as u16)
                }
                ("degrees", 1) => {
                    let raw = crate::fixed_constants::degrees(
                        const_eval(&call.args[0], consts)? as i16,
                    );
                    (raw as u16, (raw >> 16) as u16)
                }
                ("from_int", 1) => (0, const_eval(&call.args[0], consts)?),
                ("from_words", 2) => (
                    const_eval(&call.args[0], consts)?,
                    const_eval(&call.args[1], consts)?,
                ),
                _ => {
                    return Err(err(
                        expr,
                        "a static fix32 needs zero(), one(), from_int(), from_ratio(), degrees() or from_words()",
                    ))
                }
            };
            out.push((base, words.0));
            out.push((base + 1, words.1));
            Ok(())
        }
        scalar => {
            if !matches!(scalar, Ty::U8 | Ty::U16 | Ty::I16 | Ty::Ptr | Ty::Bool) {
                return Err(err(
                    expr,
                    format!("{} cannot be a static value", scalar.display()),
                ));
            }
            out.push((base, const_eval(expr, consts)?));
            Ok(())
        }
    }
}

fn reserve_static(
    g: &mut Globals,
    words: usize,
    at: &impl syn::spanned::Spanned,
) -> Result<u16, syn::Error> {
    if g.unallocated {
        return Ok(0);
    }
    let start = g.next_addr;
    let end = start
        .checked_add(words)
        .ok_or_else(|| err(at, "static data address overflow"))?;
    if end > g.limit {
        return Err(err(
            at,
            format!(
                "static data reaches reserved {} at {:#06x}",
                g.limit_name, g.limit
            ),
        ));
    }
    g.next_addr = end;
    Ok(start as u16)
}

/// `static NAME: Ty = expr;` or `static NAME: [Ty; N] = [..];`
fn add_static(
    s: &syn::ItemStatic,
    consts: &HashMap<String, (u16, Ty)>,
    g: &mut Globals,
) -> Result<(), syn::Error> {
    if s.mutability.is_some() {
        return Err(err(
            s,
            "static mut is not supported; write via addr_of(&X) (see spec §9.2)",
        ));
    }
    let name = s.ident.to_string();
    if let Some(owned) = buf_type(s.ty.as_ref(), consts, &TypeNames::new())? {
        let Ty::Array(elem, len) = owned else {
            unreachable!("buf_type returns an array")
        };
        if !matches!(*elem, Ty::U16 | Ty::I16) {
            return Err(err(
                &s.ty,
                "a static Buf element must be u16 or i16 (struct and enum statics are not supported yet)",
            ));
        }
        let elem = *elem;
        let init: Vec<u16> = match buf_initializer(s.expr.as_ref())? {
            Expr::Array(arr) => arr
                .elems
                .iter()
                .map(|e| const_eval(e, consts))
                .collect::<Result<_, _>>()?,
            Expr::Repeat(r) => {
                let m = const_eval(&r.len, consts)? as usize;
                if m != len {
                    return Err(err(
                        &s.expr,
                        format!("Buf repeat count {m} does not match declared length {len}"),
                    ));
                }
                let v = const_eval(&r.expr, consts)?;
                vec![v; len]
            }
            other => {
                return Err(err(
                    other,
                    "a static Buf needs an initializer list or [v; N]",
                ))
            }
        };
        if init.len() != len {
            return Err(err(
                &s.expr,
                format!("initializer has {} elements, expected {len}", init.len()),
            ));
        }
        let addr = reserve_static(g, len, &s.ident)?;
        for (i, w) in init.iter().enumerate() {
            g.data_words.push((addr + i as u16, *w));
        }
        if g.arrays.insert(name.clone(), (addr, elem, len)).is_some() {
            return Err(err(&s.ident, format!("static `{name}` defined twice")));
        }
        return Ok(());
    }
    match s.ty.as_ref() {
        Type::Array(_) => Err(err(
            &s.ty,
            "native arrays are not part of the subset; write Buf<T, N> (spec §10)",
        )),
        t => {
            let ty = ty_of(t, &TypeNames::new())?;
            if ty == Ty::Fix32 {
                let addr = reserve_static(g, 2, &s.ident)?;
                const_words(
                    &ty,
                    &s.expr,
                    consts,
                    &g.structs,
                    &g.enums,
                    addr,
                    &mut g.data_words,
                )?;
                if g.scalars.insert(name.clone(), (addr, ty)).is_some() {
                    return Err(err(&s.ident, format!("static `{name}` defined twice")));
                }
                return Ok(());
            }
            if !matches!(ty, Ty::U8 | Ty::U16 | Ty::I16 | Ty::Bool) {
                return Err(err(
                    t,
                    "static requires a supported scalar, struct, tuple or Buf",
                ));
            }
            let v = const_eval(&s.expr, consts)?;
            let addr = reserve_static(g, 1, &s.ident)?;
            g.data_words.push((addr, v));
            if g.scalars.insert(name.clone(), (addr, ty)).is_some() {
                return Err(err(&s.ident, format!("static `{name}` defined twice")));
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// types
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Debug)]
enum Ty {
    U8,
    U16,
    I16,
    /// unsuffixed integer literal; adopts the type it unifies with
    UntypedInt,
    Ptr,
    /// Typed, one-word unchecked array view (same target representation as Ptr).
    ArrayRef(Box<Ty>),
    /// A checked Rust borrow; one address word, with no ownership transfer.
    Reference(Box<Ty>, bool),
    /// Immutable packed bytes: word address plus explicit byte length.
    ByteSlice,
    Bool,
    FnPtr {
        params: Vec<Ty>,
        ret: Box<Ty>,
    },
    /// Buf<u16, N> / Buf<i16, N>, memory-resident (data section or stack frame)
    Array(Box<Ty>, usize),
    /// a struct: the value *is* its word address, like an array (spec §9b). The
    /// name keys `Globals::structs`, which owns the layout.
    Struct(String),
    /// a tuple of scalars: memory-resident like a struct, element `i` at offset
    /// `i` (spec §9c)
    Tuple(Vec<Ty>),
    /// a C-style enum: one word holding the variant's discriminant (spec §9d)
    Enum(String),
    /// CpuV3 FPU v2 source types. `fix32` occupies one scalar F register;
    /// vec2/vec3/vec4 occupy consecutive ranges of 2/3/4 registers.
    Fix32,
    Vec2,
    Vec3,
    Vec4,
    Unit,
    Never,
}
impl Ty {
    fn is_int(&self) -> bool {
        matches!(self, Ty::U8 | Ty::U16 | Ty::I16 | Ty::UntypedInt)
    }
    fn is_fpu(&self) -> bool {
        matches!(self, Ty::Fix32 | Ty::Vec2 | Ty::Vec3 | Ty::Vec4)
    }
    /// whether this is a multi-lane FPU vector type
    fn is_vector(&self) -> bool {
        matches!(self, Ty::Vec2 | Ty::Vec3 | Ty::Vec4)
    }
    /// contiguous F-register count of an FPU type (`1` for a scalar, `2/3/4`
    /// for vec2/vec3/vec4; non-FPU types are one word)
    fn fpu_lanes(&self) -> u8 {
        match self {
            Ty::Vec2 => 2,
            Ty::Vec3 => 3,
            Ty::Vec4 => 4,
            _ => 1,
        }
    }
    fn display(&self) -> String {
        match self {
            Ty::ByteSlice => "&[u8]".into(),
            Ty::U8 => "u8".into(),
            Ty::U16 => "u16".into(),
            Ty::I16 => "i16".into(),
            Ty::UntypedInt => "integer literal".into(),
            Ty::Ptr => "Ptr".into(),
            Ty::ArrayRef(elem) => format!("Array<{}>", elem.display()),
            Ty::Reference(elem, mutable) => {
                format!("&{}{}", if *mutable { "mut " } else { "" }, elem.display())
            }
            Ty::Bool => "bool".into(),
            Ty::FnPtr { params, ret } => format!(
                "fn({}) -> {}",
                params
                    .iter()
                    .map(|t| t.display())
                    .collect::<Vec<_>>()
                    .join(", "),
                ret.display()
            ),
            Ty::Array(elem, n) => format!("Buf<{}, {n}>", elem.display()),
            Ty::Struct(name) => name.clone(),
            Ty::Enum(name) => name.clone(),
            Ty::Tuple(elems) => format!(
                "({})",
                elems
                    .iter()
                    .map(|t| t.display())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Ty::Fix32 => "fix32".into(),
            Ty::Vec2 => "vec2".into(),
            Ty::Vec3 => "vec3".into(),
            Ty::Vec4 => "vec4".into(),
            Ty::Unit => "()".into(),
            Ty::Never => "!".into(),
        }
    }
}

#[derive(Clone)]
struct Sig {
    params: Vec<Ty>,
    ret: Ty,
    unsafe_call: bool,
}

/// `structs` is the nominal-type table (structs *and* enums): `ty_of` only needs to
/// know which kind a name is
fn ty_of(ty: &Type, structs: &TypeNames) -> Result<Ty, syn::Error> {
    match ty {
        Type::Path(tp) => {
            if tp.path.segments.len() != 1 {
                return Err(err(
                    ty,
                    "unsupported type (expected u16/i16/Ptr/Array<T>/fn pointer/struct)",
                ));
            }
            let seg = &tp.path.segments[0];
            if seg.ident == "Array" {
                let syn::PathArguments::AngleBracketed(args) = &seg.arguments else {
                    return Err(err(
                        ty,
                        "Array needs one element type: Array<u16> or Array<i16>",
                    ));
                };
                if args.args.len() != 1 {
                    return Err(err(
                        ty,
                        "Array needs one element type: Array<u16> or Array<i16>",
                    ));
                }
                let Some(syn::GenericArgument::Type(elem)) = args.args.first() else {
                    return Err(err(
                        ty,
                        "Array needs one element type: Array<u16> or Array<i16>",
                    ));
                };
                let elem = ty_of(elem, structs)?;
                // one list for both array spellings: this set must stay equal to
                // `buf_type`'s (see the whitelist test in rcc_errors.rs)
                if !matches!(elem, Ty::U16 | Ty::I16 | Ty::Struct(_) | Ty::Enum(_)) {
                    return Err(err(
                        ty,
                        "Array element type must be u16, i16, a struct or an enum",
                    ));
                }
                return Ok(Ty::ArrayRef(Box::new(elem)));
            }
            if seg.ident == "Buf" {
                return Err(err(
                    ty,
                    "a Buf cannot be a parameter or a cast target; pass Array<T> (a view) or Ptr \
                     (returning one is fine, spec §10/§14)",
                ));
            }
            if !seg.arguments.is_empty() {
                return Err(err(ty, "generics are only supported for Array<u16/i16>"));
            }
            let name = seg.ident.to_string();
            match name.as_str() {
                "u16" => Ok(Ty::U16),
                "i16" => Ok(Ty::I16),
                "Ptr" => Ok(Ty::Ptr),
                "bool" => Ok(Ty::Bool),
                "fix32" => Ok(Ty::Fix32),
                "vec2" => Ok(Ty::Vec2),
                "vec3" => Ok(Ty::Vec3),
                "vec4" => Ok(Ty::Vec4),
                "usize" => Err(err(
                    ty,
                    "rcc has no `usize`: one word is `u16`, so write `const N: u16 = 6;`. A named \\
                     length only builds for the target though (Rust const generics take `usize`), so \\
                     spell the literal (`Buf<u16, 6>`) when the source must build on the host too",
                )),
                _ => match structs.get(&name) {
                    Some(NominalKind::Byte) => Ok(Ty::U8),
                    Some(NominalKind::Struct) => Ok(Ty::Struct(name)),
                    Some(NominalKind::Enum) => Ok(Ty::Enum(name)),
                    None => Err(err(
                        ty,
                        "type not supported (only u16/i16/Ptr/Array<T>/fn pointer/fix32/vecN/struct/enum)",
                    )),
                },
            }
        }
        Type::BareFn(bf) => {
            if bf.unsafety.is_some() {
                return Err(err(
                    ty,
                    "unsafe function pointers are not supported; call directly",
                ));
            }
            let params = bf
                .inputs
                .iter()
                .map(|a| ty_of(&a.ty, structs))
                .collect::<Result<Vec<_>, _>>()?;
            let ret = match &bf.output {
                syn::ReturnType::Default => Ty::Unit,
                syn::ReturnType::Type(_, t) => ty_of(t, structs)?,
            };
            if is_aggregate(&ret) {
                return Err(err(
                    ty,
                    "a fn pointer cannot return an aggregate; call the function directly (spec §14)",
                ));
            }
            Ok(Ty::FnPtr {
                params,
                ret: Box::new(ret),
            })
        }
        Type::Tuple(t) => {
            if t.elems.is_empty() {
                return Ok(Ty::Unit); // `()` is the unit type
            }
            if t.elems.len() > 4 {
                return Err(err(ty, "tuples hold at most 4 elements"));
            }
            let mut elems = vec![];
            for e in &t.elems {
                let elem = ty_of(e, structs)?;
                if !matches!(elem, Ty::U8 | Ty::U16 | Ty::I16 | Ty::Ptr | Ty::Bool) {
                    return Err(err(e, "tuple elements must be u16, i16, Ptr or bool"));
                }
                elems.push(elem);
            }
            Ok(Ty::Tuple(elems))
        }
        Type::Never(_) => Ok(Ty::Unit),
        Type::Paren(p) => ty_of(&p.elem, structs),
        Type::Array(_) => Err(err(
            ty,
            "native arrays are not part of the subset; write Buf<T, N> (spec §10)",
        )),
        Type::Reference(_)
            if structs.get("u8") == Some(&NominalKind::Byte) && byte_slices::slice(ty) =>
        {
            Ok(Ty::ByteSlice)
        }
        Type::Reference(reference) => references::ty(reference, structs),
        Type::Slice(_) => Err(err(
            ty,
            "slice types are not supported (pass Array<T> or Ptr)",
        )),
        _ => Err(err(ty, "unsupported type")),
    }
}

/// type annotation that may be an owned array type (valid only in let/static
/// positions and struct fields)
fn ty_of_maybe_array(
    ty: &Type,
    consts: &HashMap<String, (u16, Ty)>,
    structs: &TypeNames,
) -> Result<Ty, syn::Error> {
    if let Some(owned) = buf_type(ty, consts, structs)? {
        return Ok(owned);
    }
    match ty {
        Type::Array(_) => Err(err(
            ty,
            "native arrays are not part of the subset; write Buf<T, N> (spec §10)",
        )),
        _ => ty_of(ty, structs),
    }
}

/// `Buf<T, N>` — the owned array type (spec §10). Native `[T; N]` is **not** part of
/// the subset: Rust arrays index by `usize`, so a word-sized `u16` index would not
/// type-check on the host, and the orphan rule forbids adding `Index<u16>` to them.
fn buf_type(
    ty: &Type,
    consts: &HashMap<String, (u16, Ty)>,
    structs: &TypeNames,
) -> Result<Option<Ty>, syn::Error> {
    let Type::Path(tp) = ty else {
        return Ok(None);
    };
    if tp.path.segments.len() != 1 || tp.path.segments[0].ident != "Buf" {
        return Ok(None);
    }
    let syn::PathArguments::AngleBracketed(args) = &tp.path.segments[0].arguments else {
        return Err(err(ty, "Buf needs two parameters, like Buf<u16, 8>"));
    };
    let mut args = args.args.iter();
    let Some(syn::GenericArgument::Type(elem_ty)) = args.next() else {
        return Err(err(ty, "Buf needs two parameters, like Buf<u16, 8>"));
    };
    let len = match args.next() {
        Some(syn::GenericArgument::Const(len)) => const_eval(len, consts)?,
        // syn parses a bare identifier as a *type* argument, but `Buf<u16, N>` names
        // the const `N` (Rust requires braces around anything more complex)
        Some(syn::GenericArgument::Type(Type::Path(tp)))
            if tp.path.segments.len() == 1 && tp.path.segments[0].arguments.is_empty() =>
        {
            let name = tp.path.segments[0].ident.to_string();
            consts.get(&name).map(|&(v, _)| v).ok_or_else(|| {
                err(
                    ty,
                    format!("the Buf length must be a constant: unknown const `{name}`"),
                )
            })?
        }
        _ => return Err(err(ty, "Buf needs two parameters, like Buf<u16, 8>")),
    };
    if args.next().is_some() {
        return Err(err(ty, "Buf needs two parameters, like Buf<u16, 8>"));
    }
    let elem = ty_of(elem_ty, structs)?;
    if !matches!(elem, Ty::U16 | Ty::I16 | Ty::Struct(_) | Ty::Enum(_)) {
        return Err(err(
            elem_ty,
            "Buf element type must be u16, i16, a struct or an enum",
        ));
    }
    let n = len as usize;
    Ok(Some(Ty::Array(Box::new(elem), n)))
}

/// the `[v; N]` / `[e0, e1, ...]` inside `Buf::new(...)` (or `Buf(...)`)
fn buf_initializer(init: &Expr) -> Result<&Expr, syn::Error> {
    let Expr::Call(call) = init else {
        return Err(err(
            init,
            "a Buf is initialized with Buf::new([v; N]) or Buf::new([e0, e1, ...])",
        ));
    };
    let Expr::Path(func) = call.func.as_ref() else {
        return Err(err(init, "a Buf is initialized with Buf::new([v; N])"));
    };
    let segs: Vec<String> = func
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    if segs.as_slice() != ["Buf", "new"] && segs.as_slice() != ["Buf"] {
        return Err(err(
            init,
            "a Buf is initialized with Buf::new([v; N]) or Buf::new([e0, e1, ...])",
        ));
    }
    if call.args.len() != 1 {
        return Err(err(init, "Buf::new takes one array literal"));
    }
    Ok(&call.args[0])
}

/// initialize an array at `base` (a frame slot, a struct field, ...). The
/// initializer is `Buf::new([v; N])` or `Buf::new([e0, e1, ...])`.
fn init_array_at(
    l: &mut FnLower,
    base: VReg,
    elem: &Ty,
    n: usize,
    init: &Expr,
) -> Result<(), syn::Error> {
    // an aggregate-returning call writes straight into the destination
    if aggregate_expression_into(l, init, base, &Ty::Array(Box::new(elem.clone()), n))? {
        return Ok(());
    }
    let init = buf_initializer(init)?;
    // a struct element spans several words, so element `i` starts at `i * size`
    if let Ty::Struct(name) = elem {
        let name = name.clone();
        let def = l
            .globals
            .structs
            .get(&name)
            .cloned()
            .ok_or_else(|| err(init, format!("unknown struct `{name}`")))?;
        let stride = i16::try_from(def.size).map_err(|_| {
            err(
                init,
                "struct array element is larger than the address space",
            )
        })?;
        let element_at = |l: &mut FnLower, index: usize| {
            let offset = stride
                .checked_mul(index as i16)
                .expect("struct array fits the address space");
            place_addr(l, base, offset)
        };
        match init {
            Expr::Repeat(r) => {
                let m = const_eval(&r.len, l.consts)? as usize;
                if m != n {
                    return Err(err(
                        init,
                        format!("array repeat count {m} does not match declared length {n}"),
                    ));
                }
                let first = element_at(l, 0);
                init_struct_at(l, first, &name, &r.expr)?;
                // copy the initialized element over the rest
                for index in 1..n {
                    let dst = element_at(l, index);
                    copy_aggregate_words(l, dst, first, def.size);
                }
                return Ok(());
            }
            Expr::Array(arr) => {
                if arr.elems.len() != n {
                    return Err(err(
                        init,
                        format!(
                            "array initializer has {} elements, expected {n}",
                            arr.elems.len()
                        ),
                    ));
                }
                for (index, e) in arr.elems.iter().enumerate() {
                    let addr = element_at(l, index);
                    init_struct_at(l, addr, &name, e)?;
                }
                return Ok(());
            }
            _ => {
                return Err(err(
                    init,
                    "a struct Buf needs Buf::new([v; N]) or a list of struct literals",
                ))
            }
        }
    }
    match init {
        Expr::Repeat(r) => {
            let m = const_eval(&r.len, l.consts)? as usize;
            if m != n {
                return Err(err(
                    init,
                    format!("array repeat count {m} does not match declared length {n}"),
                ));
            }
            let (v, _) = expr(l, &r.expr)?.reg(l, &r.expr, "array initializer")?;
            let (v, _) = coerce(l, v, elem, elem, &r.expr)?;
            if n > 32 {
                // Keep large fills compact. Eight adjacent stores amortize the
                // loop without growing code with the declared buffer length.
                // The initializer above is still evaluated exactly once.
                let full = (n & !7) as u16;
                let index = l.b.new_var();
                let zero = l.b.load_imm(0);
                l.b.set(index, zero);
                l.b.while_loop(
                    |b| {
                        let i = b.get(index);
                        b.cmp(i, CmpRhs::Imm(full), CompareOp::Less)
                    },
                    |b| {
                        let i = b.get(index);
                        let address = b.bin(BinOp::Add, base, i);
                        for offset in 0..8 {
                            b.store_mem(address, offset, v);
                        }
                        let next = b.bin_imm(BinOp::Add, i, 8);
                        b.set(index, next);
                    },
                );
                for i in usize::from(full)..n {
                    l.b.store_mem(base, i as i16, v);
                }
            } else {
                for i in 0..n as i16 {
                    l.b.store_mem(base, i, v);
                }
            }
            Ok(())
        }
        Expr::Array(arr) => {
            if arr.elems.len() != n {
                return Err(err(
                    init,
                    format!(
                        "array initializer has {} elements, expected {n}",
                        arr.elems.len()
                    ),
                ));
            }
            for (i, e) in arr.elems.iter().enumerate() {
                let (v, _) = expr(l, e)?.reg(l, e, "array initializer")?;
                let (v, _) = coerce(l, v, elem, elem, e)?;
                l.b.store_mem(base, i as i16, v);
            }
            Ok(())
        }
        _ => Err(err(
            init,
            "array initializer must be [v; N] or [e0, e1, ...]",
        )),
    }
}

// Expose small, fixed value snapshots to normal forwarding/DCE. Keep the same
// forward word order as mem_copy, including when unsafe source/destination alias.
fn copy_aggregate_words(l: &mut FnLower, destination: VReg, source: VReg, words: u16) {
    if l.globals.checked && words <= 4 {
        for offset in 0..words {
            let value = l.b.load_mem(source, offset as i16);
            l.b.store_mem(destination, offset as i16, value);
        }
    } else {
        let length = l.b.load_imm(words);
        l.b.call("mem_copy", &[destination, source, length], 0);
    }
}

/// initialize a struct value at `base`: a struct literal, or a copy of another
/// value of the same struct type (a struct value is its address, spec §9b)
fn init_struct_at(l: &mut FnLower, base: VReg, name: &str, init: &Expr) -> Result<(), syn::Error> {
    let def = l
        .globals
        .structs
        .get(name)
        .cloned()
        .ok_or_else(|| err(init, format!("unknown struct `{name}`")))?;
    let Expr::Struct(se) = init else {
        // an aggregate-returning call writes straight into the destination
        if aggregate_expression_into(l, init, base, &Ty::Struct(name.to_string()))? {
            return Ok(());
        }
        // a copy from another value of the same struct type
        let (src_base, src_offset, src_ty, _) = place_addr_of(l, init)?;
        if src_ty != Ty::Struct(name.to_string()) {
            return Err(err(
                init,
                format!("expected {name}, got {}", src_ty.display()),
            ));
        }
        let src = place_addr(l, src_base, src_offset);
        copy_aggregate_words(l, base, src, def.size);
        return Ok(());
    };
    if se.path.segments.len() != 1 {
        return Err(err(&se.path, "unsupported struct literal path"));
    }
    let literal = se.path.segments[0].ident.to_string();
    if literal != name {
        return Err(err(&se.path, format!("expected {name}, got {literal}")));
    }
    if let Some(rest) = &se.rest {
        return Err(err(
            rest,
            "struct update syntax (`..base`) is not supported",
        ));
    }
    let mut seen: Vec<String> = vec![];
    for value in &se.fields {
        let fname = match &value.member {
            syn::Member::Named(ident) => ident.to_string(),
            syn::Member::Unnamed(index) => {
                return Err(err(index, "only named struct fields are supported"))
            }
        };
        let Some(field) = def.fields.iter().find(|field| field.name == fname) else {
            let known = def
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(err(
                &value.member,
                format!("struct `{name}` has no field `{fname}` (fields: {known})"),
            ));
        };
        if seen.contains(&fname) {
            return Err(err(
                &value.member,
                format!("field `{fname}` is initialized twice"),
            ));
        }
        seen.push(fname);
        let field_ty = field.ty.clone();
        let field_offset = field.offset as i16;
        match &field_ty {
            Ty::Struct(inner) => {
                let inner = inner.clone();
                let addr = place_addr(l, base, field_offset);
                init_struct_at(l, addr, &inner, &value.expr)?;
            }
            Ty::Array(elem, n) => {
                let (elem, n) = ((**elem).clone(), *n);
                let addr = place_addr(l, base, field_offset);
                init_array_at(l, addr, &elem, n, &value.expr)?;
            }
            _ => {
                let (v, from) = expr(l, &value.expr)?.reg(l, &value.expr, "struct field")?;
                let (v, _) = coerce(l, v, &from, &field_ty, &value.expr)?;
                store_field(l, base, field_offset, v, &field_ty);
            }
        }
    }
    if seen.len() != def.fields.len() {
        let missing = def
            .fields
            .iter()
            .filter(|field| !seen.contains(&field.name))
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(err(
            init,
            format!("struct `{name}` is missing field(s): {missing}"),
        ));
    }
    Ok(())
}

/// the type a direct call returns when that type is an aggregate (sret, spec §14)
fn sret_call_return(l: &FnLower, e: &Expr) -> Option<Ty> {
    if let Expr::Unsafe(u) = e {
        let [Stmt::Expr(tail)] = u.block.stmts.as_slice() else {
            return None;
        };
        return sret_call_return(l, tail);
    }
    if let Expr::MethodCall(method) = e {
        let call = value_methods::call(l, method)?;
        return sret_call_return(l, &Expr::Call(call));
    }
    let Expr::Call(call) = e else {
        return None;
    };
    let Expr::Path(p) = call.func.as_ref() else {
        return None;
    };
    let name = p.path.get_ident()?.to_string();
    let sig = l.sigs.get(&name)?;
    is_aggregate(&sig.ret).then(|| sig.ret.clone())
}

/// Scoped/conditional values and sret calls write directly into `dst`.
/// Literal/place initialization remains with the type-specific caller.
fn aggregate_expression_into(
    l: &mut FnLower,
    e: &Expr,
    dst: VReg,
    expected: &Ty,
) -> Result<bool, syn::Error> {
    if aggregate_values::initialize(l, dst, expected, e)? {
        return Ok(true);
    }
    if let Expr::Unsafe(u) = e {
        let [Stmt::Expr(tail)] = u.block.stmts.as_slice() else {
            return Err(err(u, "aggregate unsafe scopes require a single tail call"));
        };
        if sret_call_return(l, tail).is_none() {
            return Err(err(u, "aggregate unsafe scopes require a single tail call"));
        }
        return unsafe_scope(l, u, |l| aggregate_expression_into(l, tail, dst, expected));
    }
    if let Expr::MethodCall(method) = e {
        if let Some(call) = value_methods::call(l, method) {
            return aggregate_expression_into(l, &Expr::Call(call), dst, expected);
        }
    }
    let Expr::Call(call) = e else {
        return Ok(false);
    };
    let Expr::Path(p) = call.func.as_ref() else {
        return Ok(false);
    };
    let Some(name) = p.path.get_ident().map(|i| i.to_string()) else {
        return Ok(false);
    };
    let Some(sig) = l.sigs.get(&name).cloned() else {
        return Ok(false);
    };
    if !is_aggregate(&sig.ret) {
        return Ok(false);
    }
    if sig.ret != *expected {
        return Err(err(
            e,
            format!("expected {}, got {}", expected.display(), sig.ret.display()),
        ));
    }
    check_unsafe_call(l, call, &sig)?;
    let preserve = temporaries::carries_address(expected, &l.globals.structs);
    temporaries::scope(l, preserve, |l| {
        let args = call_arg_values(l, call)?;
        let arg_tys: Vec<Ty> = args.iter().map(|(_, t)| t.clone()).collect();
        check_call_args(call, &sig.params, &arg_tys, &name)?;
        if word_aggregate(expected, &l.globals.structs) {
            let registers: Vec<_> = args.iter().map(|(v, _)| *v).collect();
            let result = l.b.call(intern(&name), &registers, 1)[0];
            l.b.store_mem(dst, 0, result);
            return Ok(true);
        }
        let mut all = vec![dst];
        all.extend(args.iter().map(|(v, _)| *v));
        l.b.call(intern(&name), &all, 0);
        Ok(true)
    })
}

/// initialize the aggregate `ty` at `dst` from `e`: a literal, a copy from
/// another value, or an aggregate-returning call (spec §14)
fn init_aggregate_at(l: &mut FnLower, dst: VReg, ty: &Ty, e: &Expr) -> Result<(), syn::Error> {
    match ty {
        Ty::ByteSlice => byte_slices::initialize(l, dst, e),
        Ty::Struct(name) => {
            let name = name.clone();
            init_struct_at(l, dst, &name, e)
        }
        Ty::Tuple(elems) => {
            let elems = elems.clone();
            init_tuple_at(l, dst, &elems, e)
        }
        Ty::Array(elem, n) => {
            let (elem, n) = ((**elem).clone(), *n);
            init_array_at(l, dst, &elem, n, e)
        }
        _ => Err(err(
            e,
            format!(
                "{} is not an aggregate (struct, tuple or Buf)",
                ty.display()
            ),
        )),
    }
}

/// initialize a tuple at `base`: a tuple literal, a copy from another tuple, or
/// an aggregate-returning call. Element `i` sits at offset `i`.
fn init_tuple_at(l: &mut FnLower, base: VReg, elems: &[Ty], init: &Expr) -> Result<(), syn::Error> {
    if let Expr::Tuple(t) = init {
        if t.elems.len() != elems.len() {
            return Err(err(
                init,
                format!(
                    "tuple has {} elements, expected {}",
                    t.elems.len(),
                    elems.len()
                ),
            ));
        }
        for (i, (e, ty)) in t.elems.iter().zip(elems).enumerate() {
            let (v, from) = expr(l, e)?.reg(l, e, "tuple element")?;
            let (v, _) = coerce(l, v, &from, ty, e)?;
            l.b.store_mem(base, i as i16, v);
        }
        return Ok(());
    }
    let tuple_ty = Ty::Tuple(elems.to_vec());
    if aggregate_expression_into(l, init, base, &tuple_ty)? {
        return Ok(());
    }
    let (src_base, src_offset, src_ty, _) = place_addr_of(l, init)?;
    if src_ty != tuple_ty {
        return Err(err(
            init,
            format!("expected {}, got {}", tuple_ty.display(), src_ty.display()),
        ));
    }
    let src = place_addr(l, src_base, src_offset);
    copy_aggregate_words(l, base, src, elems.len() as u16);
    Ok(())
}

/// `let (a, b) = expr;` — the value materializes in a frame slot and each name is
/// bound to its word (spec §9c)
fn let_tuple(
    l: &mut FnLower,
    pat: &syn::PatTuple,
    annotated: Option<Ty>,
    init: &Expr,
    at: &Stmt,
) -> Result<(), syn::Error> {
    // a tuple literal binds its elements directly, with no temporary
    if annotated.is_none() {
        if let Expr::Tuple(t) = init {
            if t.elems.len() != pat.elems.len() {
                return Err(err(
                    pat,
                    format!(
                        "pattern has {} names, the value has {} elements",
                        pat.elems.len(),
                        t.elems.len()
                    ),
                ));
            }
            let mut values = vec![];
            for e in &t.elems {
                let (v, ty) = expr(l, e)?.reg(l, e, "tuple element")?;
                let ty = if ty == Ty::UntypedInt { Ty::U16 } else { ty };
                if !matches!(ty, Ty::U8 | Ty::U16 | Ty::I16 | Ty::Ptr | Ty::Bool) {
                    return Err(err(e, "tuple elements must be u16, i16, Ptr or bool"));
                }
                values.push((v, ty));
            }
            return bind_tuple_names(l, pat, &values, at);
        }
    }
    let init_ty = match annotated {
        Some(ty) => ty,
        None => match sret_call_return(l, init) {
            Some(ty) => ty,
            None => peek_type(l, init).ok_or_else(|| {
                err(
                    init,
                    "cannot infer the tuple type here; annotate the binding",
                )
            })?,
        },
    };
    let Ty::Tuple(elems) = init_ty else {
        return Err(err(
            pat,
            format!("expected a tuple, got {}", init_ty.display()),
        ));
    };
    if elems.len() != pat.elems.len() {
        return Err(err(
            pat,
            format!(
                "pattern has {} names, the value has {} elements",
                pat.elems.len(),
                elems.len()
            ),
        ));
    }
    let slot = l.b.alloc_local_slots(elems.len() as u16);
    let base = l.b.addr_of_local(slot);
    init_tuple_at(l, base, &elems, init)?;
    let values: Vec<(VReg, Ty)> = elems
        .iter()
        .enumerate()
        .map(|(i, ty)| (l.b.load_mem(base, i as i16), ty.clone()))
        .collect();
    bind_tuple_names(l, pat, &values, at)
}

/// bind each name of a tuple pattern to its value
fn bind_tuple_names(
    l: &mut FnLower,
    pat: &syn::PatTuple,
    values: &[(VReg, Ty)],
    at: &Stmt,
) -> Result<(), syn::Error> {
    for (p, (v, ty)) in pat.elems.iter().zip(values) {
        match p {
            Pat::Wild(_) => {}
            Pat::Ident(pi) => {
                if pi.mutability.is_some() {
                    return Err(err(
                        &pi.ident,
                        "a tuple binding is immutable; copy it into a `let mut`",
                    ));
                }
                let name = pi.ident.to_string();
                // an address-taken name still gets its own frame slot
                let kind = if matches!(l.residents.remove(&name), Some(ResidentKind::Scalar)) {
                    let slot = l.b.alloc_local_slots(1);
                    l.b.store_local(slot, *v);
                    VarKind::Local { slot }
                } else {
                    let var = l.b.new_var_typed(if ty.is_fpu() {
                        crate::RegClass::Fpu
                    } else {
                        crate::RegClass::Gpr
                    });
                    l.b.set(var, *v);
                    VarKind::Ssa { var }
                };
                l.declare(
                    name,
                    VarInfo {
                        kind,
                        ty: ty.clone(),
                        mutable: false,
                    },
                    line_of(at),
                );
            }
            other => return Err(err(other, "unsupported tuple pattern element")),
        }
    }
    Ok(())
}

fn signature(
    f: &ItemFn,
    consts: &HashMap<String, (u16, Ty)>,
    structs: &TypeNames,
    layouts: &StructTable,
    checked: bool,
) -> Result<Sig, syn::Error> {
    if !f.sig.generics.params.is_empty() {
        return Err(err(&f.sig.generics, "generics are not supported"));
    }
    if f.sig.constness.is_some() || f.sig.asyncness.is_some() {
        return Err(err(&f.sig, "const/async functions are not supported"));
    }
    if f.sig.unsafety.is_some() && !checked {
        return Err(err(&f.sig, "unsafe functions require checked compilation"));
    }
    if f.sig.abi.is_some() || f.sig.variadic.is_some() {
        return Err(err(&f.sig, "extern/variadic functions are not supported"));
    }
    let mut params = vec![];
    for arg in &f.sig.inputs {
        match arg {
            syn::FnArg::Typed(pt) => params.push(ty_of(&pt.ty, structs)?),
            syn::FnArg::Receiver(r) => return Err(err(r, "methods are not supported")),
        }
    }
    if params.len() > 6 {
        return Err(err(&f.sig, "too many parameters (max 6)"));
    }
    let ret = match &f.sig.output {
        syn::ReturnType::Default => Ty::Unit,
        // a returned Buf is spelled like any other owned array type
        syn::ReturnType::Type(_, t) => ty_of_maybe_array(t, consts, structs)?,
    };
    if !checked && params.iter().any(is_aggregate) {
        return Err(err(
            &f.sig,
            "a struct, tuple or Buf cannot be a parameter; pass a view (`Array<Point>`) and index \
             it, pass the fields, or return it instead (spec §9b/§9c/§14)",
        ));
    }
    // an aggregate return is written through a hidden first parameter (sret)
    if is_aggregate(&ret) && !word_aggregate(&ret, layouts) && params.len() > 5 {
        return Err(err(
            &f.sig,
            "a function returning an aggregate takes at most 5 parameters: the destination \
             pointer is a hidden first parameter (spec §14)",
        ));
    }
    Ok(Sig {
        params,
        ret,
        unsafe_call: f.sig.unsafety.is_some(),
    })
}

// ---------------------------------------------------------------------------
// per-function lowering
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum VarKind {
    /// SSA value (register allocated)
    Ssa { var: VarId },
    /// memory-resident in the stack frame (address-taken locals and arrays)
    Local { slot: u16 },
}

struct VarInfo {
    kind: VarKind,
    ty: Ty,
    mutable: bool,
}

struct FnLower<'a> {
    b: FuncBuilder,
    sigs: &'a HashMap<String, Sig>,
    consts: &'a HashMap<String, (u16, Ty)>,
    globals: &'a Globals,
    residents: HashMap<String, ResidentKind>,
    scopes: Vec<HashMap<String, VarInfo>>,
    /// Inclusive end line for each lexical scope in `scopes`.
    scope_ends: Vec<u32>,
    debug_locals: Vec<DebugVar>,
    temporaries: Vec<crate::TemporaryLocal>,
    ret_ty: Ty,
    /// the hidden destination pointer of an aggregate return (sret, spec §14)
    sret_dst: Option<VarId>,
    /// true once the current block has ended (return/halt)
    dead: bool,
    /// Nesting depth of the narrow rcc `unsafe { ... }` boundary. Only raw Ptr
    /// dereference/conversion operations consume this permission.
    unsafe_depth: usize,
    unsafe_ops: usize,
    /// In no-opt builds, scalar locals use stable frame slots so the debugger
    /// can read them throughout their lexical lifetime.
    materialize_debug_locals: bool,
}

/// a lowered expression: a machine value, a boolean condition, or a function item
#[derive(Clone)]
enum Val {
    V(VReg, Ty),
    Bool(BoolExpr),
    FnItem(&'static str),
    Unit,
    /// the never type `!` (diverging expressions like halt)
    Never,
}
impl Val {
    fn reg(
        self,
        l: &mut FnLower,
        at: &impl syn::spanned::Spanned,
        what: &str,
    ) -> Result<(VReg, Ty), syn::Error> {
        match self {
            Val::V(v, ty) => Ok((v, ty)),
            // a condition used where a value is needed is materialized as a
            // stored 0/1 bool (spec §1.1)
            Val::Bool(c) => Ok((bool_value(l, c), Ty::Bool)),
            Val::FnItem(name) => Err(err(
                at,
                format!(
                "function `{name}` used as {what}; assign it to a fn pointer variable or call it"
            ),
            )),
            Val::Unit => Err(err(at, format!("unit value used as {what}"))),
            Val::Never => Ok((0, Ty::Never)),
        }
    }
}

impl FnLower<'_> {
    fn lookup(&self, name: &str) -> Option<&VarInfo> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    /// the destination register of an aggregate return (sret, spec §14)
    fn sret_dst_reg(&mut self) -> VReg {
        let var = self
            .sret_dst
            .expect("an aggregate-returning function has a destination");
        self.b.get(var)
    }
    fn declare(&mut self, name: String, info: VarInfo, start_line: u32) {
        let loc = match info.kind {
            VarKind::Ssa { .. } => VarLoc::Ssa,
            VarKind::Local { slot } => VarLoc::Frame(slot),
        };
        self.debug_locals.push(DebugVar {
            name: name.clone(),
            ty: info.ty.display(),
            loc,
            scope: Some((start_line, *self.scope_ends.last().unwrap())),
        });
        self.scopes.last_mut().unwrap().insert(name, info);
    }
    fn read_var(&mut self, kind: &VarKind) -> VReg {
        match kind {
            VarKind::Ssa { var } => self.b.get(*var),
            VarKind::Local { slot } => self.b.load_local(*slot),
        }
    }
    fn write_var(&mut self, kind: &VarKind, ty: &Ty, v: VReg) {
        let v = if *ty == Ty::U8 {
            self.b.bin_op(BinOp::And, v, crate::IntOperand::Imm(255))
        } else {
            v
        };
        match kind {
            VarKind::Ssa { var } => self.b.set(*var, v),
            VarKind::Local { slot } => self.b.store_local(*slot, v),
        }
    }
}

/// why a variable must live in the stack frame instead of a register
enum ResidentKind {
    Scalar,
    Array,
    // Only a scalar enum needs a new slot for a nominal method receiver.
    // Other receiver types retain their existing allocation/ABI.
    MethodReceiver,
}

fn scalar_resident(kind: Option<&ResidentKind>, ty: &Ty) -> bool {
    matches!(kind, Some(ResidentKind::Scalar))
        || (matches!(kind, Some(ResidentKind::MethodReceiver)) && matches!(ty, Ty::Enum(_)))
}

/// the root variable name of a place expression (`x`, `x.f`, `x[i].f` all give `x`)
fn place_base_name(e: &Expr) -> Option<String> {
    match e {
        Expr::Paren(p) => place_base_name(&p.expr),
        Expr::Path(_) => path_ident(e).ok(),
        Expr::Field(f) => place_base_name(&f.base),
        Expr::Index(i) => place_base_name(&i.expr),
        _ => None,
    }
}

/// prescan a function body for names that must be memory-resident:
/// variables whose address is taken (addr_of) and array-typed lets
fn scan_residents(
    blk: &Block,
    consts: &HashMap<String, (u16, Ty)>,
    structs: &TypeNames,
    out: &mut HashMap<String, ResidentKind>,
) -> Result<(), syn::Error> {
    for s in &blk.stmts {
        scan_stmt(s, consts, structs, out)?;
    }
    Ok(())
}
fn scan_stmt(
    s: &Stmt,
    consts: &HashMap<String, (u16, Ty)>,
    structs: &TypeNames,
    out: &mut HashMap<String, ResidentKind>,
) -> Result<(), syn::Error> {
    match s {
        Stmt::Local(local) => {
            if let Pat::Type(pt) = &local.pat {
                if matches!(ty_of_maybe_array(&pt.ty, consts, structs)?, Ty::Array(..)) {
                    if let Pat::Ident(p) = pt.pat.as_ref() {
                        out.insert(p.ident.to_string(), ResidentKind::Array);
                    }
                }
            }
            if let Some((_, init)) = &local.init {
                scan_expr(init, consts, structs, out)?;
            }
        }
        Stmt::Expr(e) | Stmt::Semi(e, _) => scan_expr(e, consts, structs, out)?,
        Stmt::Item(_) => {}
    }
    Ok(())
}
fn scan_expr(
    e: &Expr,
    consts: &HashMap<String, (u16, Ty)>,
    structs: &TypeNames,
    out: &mut HashMap<String, ResidentKind>,
) -> Result<(), syn::Error> {
    match e {
        Expr::Paren(x) => scan_expr(&x.expr, consts, structs, out),
        Expr::Binary(x) => {
            scan_expr(&x.left, consts, structs, out)?;
            scan_expr(&x.right, consts, structs, out)
        }
        Expr::Unary(x) => scan_expr(&x.expr, consts, structs, out),
        Expr::Reference(reference) => {
            if let Some(name) = references::resident_name(&reference.expr) {
                out.insert(name, ResidentKind::Scalar);
            }
            scan_expr(&reference.expr, consts, structs, out)
        }
        Expr::Cast(x) => scan_expr(&x.expr, consts, structs, out),
        Expr::Call(x) => {
            if let Expr::Path(p) = x.func.as_ref() {
                // taking the address of (or a view of) a scalar makes it
                // memory-resident; structs and arrays already are
                if p.path.is_ident("addr_of") || p.path.is_ident("view_of") {
                    if let Some(Expr::Reference(r)) = x.args.first() {
                        if let Some(name) = place_base_name(&r.expr) {
                            if matches!(out.get(&name), Some(ResidentKind::MethodReceiver)) {
                                out.insert(name, ResidentKind::Scalar);
                            } else {
                                out.entry(name).or_insert(ResidentKind::Scalar);
                            }
                        }
                    }
                }
            }
            for a in &x.args {
                scan_expr(a, consts, structs, out)?;
            }
            Ok(())
        }
        Expr::MethodCall(x) => {
            if let Some(name) = place_base_name(&x.receiver) {
                out.entry(name).or_insert(ResidentKind::MethodReceiver);
            }
            scan_expr(&x.receiver, consts, structs, out)?;
            for a in &x.args {
                scan_expr(a, consts, structs, out)?;
            }
            Ok(())
        }
        Expr::Index(x) => {
            scan_expr(&x.expr, consts, structs, out)?;
            scan_expr(&x.index, consts, structs, out)
        }
        Expr::Assign(x) => {
            scan_expr(&x.left, consts, structs, out)?;
            scan_expr(&x.right, consts, structs, out)
        }
        Expr::AssignOp(x) => {
            scan_expr(&x.left, consts, structs, out)?;
            scan_expr(&x.right, consts, structs, out)
        }
        Expr::If(x) => {
            scan_expr(&x.cond, consts, structs, out)?;
            scan_residents(&x.then_branch, consts, structs, out)?;
            if let Some((_, e)) = &x.else_branch {
                scan_expr(e, consts, structs, out)?;
            }
            Ok(())
        }
        Expr::While(x) => {
            scan_expr(&x.cond, consts, structs, out)?;
            scan_residents(&x.body, consts, structs, out)
        }
        Expr::Loop(x) => scan_residents(&x.body, consts, structs, out),
        Expr::ForLoop(x) => {
            scan_expr(&x.expr, consts, structs, out)?;
            scan_residents(&x.body, consts, structs, out)
        }
        Expr::Block(x) => scan_residents(&x.block, consts, structs, out),
        Expr::Unsafe(x) => scan_residents(&x.block, consts, structs, out),
        Expr::Return(x) => {
            if let Some(e) = &x.expr {
                scan_expr(e, consts, structs, out)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn lower_fn(
    name: &'static str,
    f: &ItemFn,
    sigs: &HashMap<String, Sig>,
    consts: &HashMap<String, (u16, Ty)>,
    globals: &Globals,
    file: u16,
    materialize_debug_locals: bool,
) -> Result<(IrFunc, FnDebug), syn::Error> {
    let sig = sigs.get(&f.sig.ident.to_string()).unwrap().clone();
    // An aggregate return is written through a hidden first parameter: the callee
    // takes one extra GPR argument and returns nothing in registers (spec §14).
    let sret = is_aggregate(&sig.ret) && !word_aggregate(&sig.ret, &globals.structs);
    let n_rets = if sig.ret == Ty::Unit || sret { 0 } else { 1 };
    let mut param_classes: Vec<crate::RegClass> = if sret {
        vec![crate::RegClass::Gpr]
    } else {
        vec![]
    };
    param_classes.extend(sig.params.iter().map(|ty| {
        if ty.is_fpu() {
            crate::RegClass::Fpu
        } else {
            crate::RegClass::Gpr
        }
    }));
    let (b, param_vars) = FuncBuilder::new_typed(name, &param_classes, n_rets);
    let sret_dst = if sret { Some(param_vars[0]) } else { None };

    // prescan: which names must be memory-resident
    let mut residents: HashMap<String, ResidentKind> = HashMap::new();
    scan_residents(&f.block, consts, &globals.type_names, &mut residents)?;

    let mut param_names = vec![];
    let mut l = FnLower {
        b,
        sigs,
        consts,
        globals,
        residents,
        scopes: vec![HashMap::new()],
        scope_ends: vec![end_line_of(&f.block)],
        debug_locals: vec![],
        temporaries: vec![],
        ret_ty: sig.ret.clone(),
        sret_dst,
        dead: false,
        unsafe_depth: 0,
        unsafe_ops: 0,
        materialize_debug_locals,
    };
    // with sret the hidden destination occupies parameter slot 0
    let declared_start = if sret { 1 } else { 0 };
    for (arg, (var, ty)) in f
        .sig
        .inputs
        .iter()
        .zip(param_vars[declared_start..].iter().zip(sig.params.iter()))
    {
        let syn::FnArg::Typed(pt) = arg else {
            unreachable!()
        };
        let (ident, mutable) = match pt.pat.as_ref() {
            Pat::Ident(p) => {
                let mutable = p.mutability.is_some();
                if mutable
                    && !globals.checked
                    && !matches!(
                        ty,
                        Ty::ArrayRef(_) | Ty::Struct(_) | Ty::Tuple(_) | Ty::ByteSlice
                    )
                {
                    return Err(err(
                        &p.ident,
                        "only Array<T> parameters may be declared mut",
                    ));
                }
                (p.ident.to_string(), mutable)
            }
            _ => return Err(err(&pt.pat, "unsupported parameter pattern")),
        };
        param_names.push(intern(&ident));
        // FPU vector parameters occupy contiguous F-register ranges, so the
        // ABI packs them by lane count and the value's SSA vreg carries them.
        if ty.is_fpu() {
            l.b.set_vreg_lanes(*var as VReg, ty.fpu_lanes());
            l.b.set_var_lanes(*var, ty.fpu_lanes());
        }
        // an address-taken param is copied into a frame slot at entry
        let resident = l.residents.remove(&ident);
        let kind = if word_aggregate(ty, &globals.structs) {
            let slot = l.b.alloc_local_slots(1);
            let value = l.b.get(*var);
            l.b.store_local(slot, value);
            VarKind::Local { slot }
        } else if is_aggregate(ty) {
            // The caller already owns this argument's isolated snapshot.
            VarKind::Ssa { var: *var }
        } else if scalar_resident(resident.as_ref(), ty) {
            if ty.is_fpu() {
                return Err(err(
                    &pt.pat,
                    "FPU values live in F registers and cannot be address-taken",
                ));
            }
            let slot = l.b.alloc_local_slots(1);
            let pv = l.b.get(*var);
            l.b.store_local(slot, pv);
            VarKind::Local { slot }
        } else if matches!(resident, Some(ResidentKind::Array)) {
            return Err(err(
                &pt.pat,
                "owned arrays cannot be parameters; pass Array<T> or Ptr",
            ));
        } else {
            VarKind::Ssa { var: *var }
        };
        l.declare(
            ident,
            VarInfo {
                kind,
                ty: ty.clone(),
                mutable,
            },
            line_of(arg),
        );
    }
    // params occupy the first entries of debug_locals (declaration order);
    // rewrite their locations to ABI registers (frame slot when address-taken)
    for (i, dv) in l.debug_locals.iter_mut().enumerate() {
        if let VarLoc::Ssa = dv.loc {
            dv.loc = VarLoc::ParamIndex((i + declared_start) as u8);
        }
    }
    let ret_names: Vec<&'static str> = if sig.ret == Ty::Unit {
        vec![]
    } else {
        vec!["r"]
    };
    l.b.set_names(&param_names, &ret_names);
    l.b.set_block_line(l.b.entry_block(), line_of(&f.sig.ident));

    // function body; a trailing tail-expression (no semicolon) is the return value
    let stmts = &f.block.stmts;
    let (head, tail) = match stmts.split_last() {
        Some((Stmt::Expr(t), head)) if sig.ret != Ty::Unit => (head, Some(t)),
        _ => (&stmts[..], None),
    };
    for s in head {
        if l.dead {
            return Err(err(s, "unreachable code (after return/halt)"));
        }
        stmt(&mut l, s)?;
    }
    // procedures without explicit return fall through to a plain ret
    if sig.ret == Ty::Unit && !l.dead {
        l.b.ret(&[]);
        l.dead = true;
    }
    if let Some(t) = tail {
        if l.dead {
            return Err(err(t, "unreachable code (after return/halt)"));
        }
        // Unlike ordinary statements, a trailing return expression does not
        // pass through `stmt`, so establish its source line explicitly.
        l.b.set_line_hint(line_of(t));
        // an aggregate tail is written into the caller's destination, not a register
        if is_aggregate(&sig.ret) {
            if word_aggregate(&sig.ret, &globals.structs) {
                let value = aggregate_word_value(&mut l, t, &sig.ret)?;
                if !l.dead {
                    l.b.ret(&[value]);
                    l.dead = true;
                }
                return finish_fn(l, name, file);
            }
            let dst = l.sret_dst_reg();
            let ret_ty = sig.ret.clone();
            init_aggregate_at(&mut l, dst, &ret_ty, t)
                .map_err(|e| syn::Error::new(e.span(), format!("in fn `{name}`: {e}")))?;
            if !l.dead {
                l.b.ret(&[]);
                l.dead = true;
            }
            return finish_fn(l, name, file);
        }
        let (v, from) = expr(&mut l, t)?
            .reg(&mut l, t, "tail expression")
            .map_err(|e| syn::Error::new(e.span(), format!("in fn `{name}`: {e}")))?;
        // a diverging tail (halt) terminates the block itself
        if !l.dead {
            let expected = sig.ret.clone();
            let (v, _) = coerce(&mut l, v, &from, &expected, t)?;
            l.b.ret(&[v]);
            l.dead = true;
        }
    }
    if sig.ret != Ty::Unit && !l.dead {
        return Err(err(
            &f.block,
            format!("function `{name}` may reach its end without returning a value"),
        ));
    }
    finish_fn(l, name, file)
}

fn finish_fn(l: FnLower, name: &str, file: u16) -> Result<(IrFunc, FnDebug), syn::Error> {
    let fdbg = FnDebug {
        name: name.to_string(),
        file,
        locals: l.debug_locals,
    };
    Ok((l.b.finish(), fdbg))
}

fn block(l: &mut FnLower, blk: &Block) -> Result<(), syn::Error> {
    l.scopes.push(HashMap::new());
    l.scope_ends.push(end_line_of(blk));
    for s in &blk.stmts {
        if l.dead {
            return Err(err(s, "unreachable code (after return/halt)"));
        }
        stmt(l, s)?;
    }
    l.scopes.pop();
    l.scope_ends.pop();
    Ok(())
}

fn stmt(l: &mut FnLower, s: &Stmt) -> Result<(), syn::Error> {
    l.b.set_line_hint(line_of(s));
    match s {
        Stmt::Local(local) => {
            let (inner_pat, annotated) = match &local.pat {
                Pat::Type(pt) => {
                    let ty = ty_of_maybe_array(&pt.ty, l.consts, &l.globals.type_names)?;
                    (pt.pat.as_ref(), Some(ty))
                }
                p => (p, None),
            };
            let init = local
                .init
                .as_ref()
                .ok_or_else(|| err(s, "let without initializer is not supported"))?;

            // `let (q, r) = divmod_pair(a, b);` — tuples destructure by value
            if let Pat::Tuple(pat) = inner_pat {
                return let_tuple(l, pat, annotated, &init.1, s);
            }

            let (ident, mutable) = match inner_pat {
                Pat::Ident(p) => (p.ident.to_string(), p.mutability.is_some()),
                _ => {
                    return Err(err(
                        &local.pat,
                        "unsupported pattern (only plain identifiers and tuples)",
                    ))
                }
            };

            // an aggregate binding: `let mut p: Point = Point { .. };`,
            // `let t = divmod_pair(a, b);` (the type then comes from the callee)
            let aggregate = match (
                &annotated,
                sret_call_return(l, &init.1)
                    .or_else(|| {
                        peek_type(l, &init.1).filter(|ty| l.globals.checked || *ty == Ty::ByteSlice)
                    })
                    .filter(is_aggregate),
            ) {
                (Some(ty), _) if is_aggregate(ty) => Some(ty.clone()),
                (None, Some(ret)) => Some(ret),
                _ => None,
            };
            if let Some(ty) = aggregate {
                let size = aggregate_size(&ty, &l.globals.structs, &init.1)?;
                let slot = l.b.try_alloc_local_slots(size).ok_or_else(|| {
                    err(
                        &init.1,
                        "aggregate storage exceeds the 16-bit local frame address range",
                    )
                })?;
                let base = l.b.addr_of_local(slot);
                init_aggregate_at(l, base, &ty, &init.1)?;
                l.declare(
                    ident,
                    VarInfo {
                        kind: VarKind::Local { slot },
                        ty,
                        mutable,
                    },
                    line_of(s),
                );
                return Ok(());
            }
            if matches!(l.residents.get(&ident), Some(ResidentKind::Array)) {
                return Err(err(
                    &local.pat,
                    "a Buf needs a type annotation like `let mut buf: Buf<u16, N> = Buf::new([0; N]);`",
                ));
            }
            if matches!(init.1.as_ref(), Expr::Struct(_)) {
                return Err(err(
                    &init.1,
                    "a struct literal needs a type annotation: `let p: Point = Point { .. };`",
                ));
            }

            let val = expr(l, &init.1)?;
            // fn pointer binding: `let f: fn(...) = some_fn;`
            let (v, ty) = match (val, &annotated) {
                (Val::FnItem(name), Some(Ty::FnPtr { .. })) => {
                    check_fn_sig(l, name, annotated.as_ref().unwrap(), &init.1)?;
                    let v = l.b.load_func_addr(name);
                    (v, annotated.clone().unwrap())
                }
                (Val::FnItem(name), None) => {
                    return Err(err(&init.1, format!(
                        "function `{name}` needs an explicit fn pointer type: `let f: fn(..) -> .. = {name};`"
                    )))
                }
                (Val::FnItem(name), Some(_)) => {
                    return Err(err(&init.1, format!(
                        "cannot assign function `{name}` to a non-fn-pointer variable"
                    )))
                }
                (val, _) => {
                    let (v, from) = val.reg(l, &init.1, "let initializer")?;
                    let to = annotated.clone().unwrap_or_else(|| from.clone());
                    let (v, _) = coerce(l, v, &from, &to, &init.1)?;
                    (v, to)
                }
            };
            if ty.is_fpu() && matches!(l.residents.get(&ident), Some(ResidentKind::Scalar)) {
                return Err(err(
                    &local.pat,
                    "FPU values live in F registers and cannot be address-taken",
                ));
            }
            // a scalar whose address is taken anywhere is memory-resident
            // (FPU values always stay in SSA: they live in F registers)
            let kind = if !ty.is_fpu()
                && (l.materialize_debug_locals || scalar_resident(l.residents.get(&ident), &ty))
            {
                let slot = l.b.alloc_local_slots(1);
                l.b.store_local(slot, v);
                VarKind::Local { slot }
            } else {
                let var = l.b.new_var_typed_lanes(
                    if ty.is_fpu() {
                        crate::RegClass::Fpu
                    } else {
                        crate::RegClass::Gpr
                    },
                    ty.fpu_lanes(),
                );
                l.b.set(var, v);
                VarKind::Ssa { var }
            };
            l.declare(ident, VarInfo { kind, ty, mutable }, line_of(s));
            Ok(())
        }
        Stmt::Expr(e) | Stmt::Semi(e, _) => stmt_expr(l, e),
        Stmt::Item(item) => Err(err(item, "items inside functions are not supported")),
    }
}

/// statements that are also expressions (control flow, assignment, calls)
fn stmt_expr(l: &mut FnLower, e: &Expr) -> Result<(), syn::Error> {
    match e {
        Expr::Block(b) => block(l, &b.block),
        Expr::Assign(a) => {
            // whole-aggregate assignment: `p = q;` / `p = make();` (spec §14)
            if let Some(ty) = peek_type(l, &a.left) {
                if is_aggregate(&ty) {
                    // Evaluate the complete RHS before the destination place.
                    // In particular, sret must not alias a view of the old value.
                    let size = aggregate_size(&ty, &l.globals.structs, &a.right)?;
                    return temporaries::scope(l, false, |l| {
                        let slot = temporaries::allocate(
                            l,
                            size,
                            &a.right,
                            "aggregate assignment exceeds the 16-bit local frame address range",
                        )?;
                        let value = l.b.addr_of_local(slot);
                        init_aggregate_at(l, value, &ty, &a.right)?;
                        let (base, offset, _, mutable) = place_addr_of(l, &a.left)?;
                        if !mutable {
                            return Err(err(
                                &a.left,
                                "the aggregate is not mutable (declare it with `let mut`)",
                            ));
                        }
                        let dst = place_addr(l, base, offset);
                        copy_aggregate_words(l, dst, value, size);
                        Ok(())
                    });
                }
            }
            if matches!(a.left.as_ref(), Expr::Field(_)) || references::is_dereference(&a.left) {
                let (base, offset, ty, mutable) = place_addr_of(l, &a.left)?;
                if !mutable {
                    return Err(err(
                        &a.left,
                        "the struct is not mutable (declare it with `let mut`)",
                    ));
                }
                let (v, from) = expr(l, &a.right)?.reg(l, &a.right, "field assignment")?;
                let (v, _) = coerce(l, v, &from, &ty, &a.right)?;
                store_field(l, base, offset, v, &ty);
                return Ok(());
            }
            if let Expr::Index(index) = a.left.as_ref() {
                ensure_mutable_array_view(l, &index.expr)?;
                let (base, off, elem, mutable) = array_index_addr(l, index)?;
                if !mutable {
                    return Err(err(
                        &a.left,
                        "the array field is not mutable (declare the struct with `let mut`)",
                    ));
                }
                let (v, from) = expr(l, &a.right)?.reg(l, &a.right, "array assignment")?;
                let (v, _) = coerce(l, v, &from, &elem, &a.right)?;
                l.b.store_mem(base, off, v);
                return Ok(());
            }
            let name = path_ident(&a.left)?;
            let info = l
                .lookup(&name)
                .ok_or_else(|| err(&a.left, format!("undefined variable `{name}`")))?;
            if !info.mutable {
                return Err(err(
                    &a.left,
                    format!("`{name}` is not mutable (declare with `let mut`)"),
                ));
            }
            let (kind, ty) = (info.kind.clone(), info.ty.clone());
            let val = expr(l, &a.right)?;
            // fn pointer reassignment: `f = other_fn;`
            if let (Val::FnItem(fname), Ty::FnPtr { .. }) = (&val, &ty) {
                check_fn_sig(l, fname, &ty, &a.right)?;
                let v = l.b.load_func_addr(fname);
                l.write_var(&kind, &ty, v);
                return Ok(());
            }
            let (v, from) = val.reg(l, &a.right, "assignment")?;
            let (v, _) = coerce(l, v, &from, &ty, &a.right)?;
            l.write_var(&kind, &ty, v);
            Ok(())
        }
        Expr::AssignOp(a) => {
            if matches!(a.left.as_ref(), Expr::Field(_)) || references::is_dereference(&a.left) {
                let (base, offset, ty, mutable) = place_addr_of(l, &a.left)?;
                if !mutable {
                    return Err(err(
                        &a.left,
                        "the struct is not mutable (declare it with `let mut`)",
                    ));
                }
                if !ty.is_int() {
                    return Err(err(&a.left, "compound assignment only works on integers"));
                }
                let cur = l.b.load_mem(base, offset);
                let (rhs, rhs_ty) = expr(l, &a.right)?.reg(l, &a.right, "compound assignment")?;
                let rhs = compound_rhs(l, rhs, &rhs_ty, &ty, &a.op, &a.right)?;
                let value = match a.op {
                    SBinOp::AddEq(_) => l.b.bin(BinOp::Add, cur, rhs),
                    SBinOp::SubEq(_) => l.b.bin(BinOp::Sub, cur, rhs),
                    SBinOp::BitAndEq(_) => l.b.bin(BinOp::And, cur, rhs),
                    SBinOp::BitOrEq(_) => l.b.bin(BinOp::Or, cur, rhs),
                    SBinOp::BitXorEq(_) => l.b.bin(BinOp::Xor, cur, rhs),
                    SBinOp::DivEq(_) | SBinOp::RemEq(_) => {
                        let result = divmod_value(
                            l,
                            &a.left,
                            cur,
                            &ty,
                            &a.right,
                            Some((rhs, ty.clone())),
                            matches!(a.op, SBinOp::RemEq(_)),
                        )?;
                        let (v, _) = result.reg(l, &a.right, "compound assignment")?;
                        v
                    }
                    SBinOp::MulEq(_) => {
                        l.b.mul(crate::MulWindow::Low, cur, crate::IntOperand::Reg(rhs))
                    }
                    SBinOp::ShlEq(_) | SBinOp::ShrEq(_) => {
                        let amount = shift_from_value(l, &a.right, &ty, rhs);
                        l.b.shift_op(shift_op(&a.op, &ty), cur, amount)
                    }
                    _ => return Err(err(&a.op, "unsupported compound assignment operator")),
                };
                store_field(l, base, offset, value, &ty);
                return Ok(());
            }
            if let Expr::Index(index) = a.left.as_ref() {
                ensure_mutable_array_view(l, &index.expr)?;
                let (base, off, elem, mutable) = array_index_addr(l, index)?;
                if !mutable {
                    return Err(err(
                        &a.left,
                        "the array field is not mutable (declare the struct with `let mut`)",
                    ));
                }
                let cur = l.b.load_mem(base, off);
                let (rhs, rhs_ty) = expr(l, &a.right)?.reg(l, &a.right, "compound assignment")?;
                let rhs = compound_rhs(l, rhs, &rhs_ty, &elem, &a.op, &a.right)?;
                let value = match a.op {
                    SBinOp::AddEq(_) => l.b.bin(BinOp::Add, cur, rhs),
                    SBinOp::SubEq(_) => l.b.bin(BinOp::Sub, cur, rhs),
                    SBinOp::BitAndEq(_) => l.b.bin(BinOp::And, cur, rhs),
                    SBinOp::BitOrEq(_) => l.b.bin(BinOp::Or, cur, rhs),
                    SBinOp::BitXorEq(_) => l.b.bin(BinOp::Xor, cur, rhs),
                    SBinOp::DivEq(_) | SBinOp::RemEq(_) => {
                        let result = divmod_value(
                            l,
                            &a.left,
                            cur,
                            &elem,
                            &a.right,
                            Some((rhs, elem.clone())),
                            matches!(a.op, SBinOp::RemEq(_)),
                        )?;
                        let (v, _) = result.reg(l, &a.right, "compound assignment")?;
                        v
                    }
                    SBinOp::MulEq(_) => {
                        l.b.mul(crate::MulWindow::Low, cur, crate::IntOperand::Reg(rhs))
                    }
                    SBinOp::ShlEq(_) | SBinOp::ShrEq(_) => {
                        let amount = shift_from_value(l, &a.right, &elem, rhs);
                        l.b.shift_op(shift_op(&a.op, &elem), cur, amount)
                    }
                    _ => return Err(err(&a.op, "unsupported compound assignment operator")),
                };
                store_field(l, base, off, value, &elem);
                return Ok(());
            }
            let name = path_ident(&a.left)?;
            let info = l
                .lookup(&name)
                .ok_or_else(|| err(&a.left, format!("undefined variable `{name}`")))?;
            if !info.mutable {
                return Err(err(
                    &a.left,
                    format!("`{name}` is not mutable (declare with `let mut`)"),
                ));
            }
            let (kind, ty) = (info.kind.clone(), info.ty.clone());
            if ty == Ty::Fix32 {
                let op = match a.op {
                    SBinOp::AddEq(_) => FpuBinOp::Add,
                    SBinOp::SubEq(_) => FpuBinOp::Sub,
                    SBinOp::MulEq(_) => FpuBinOp::Mul,
                    _ => return Err(err(&a.op, "unsupported fix32 compound assignment operator")),
                };
                let cur = l.read_var(&kind);
                let (rhs, rhs_ty) = expr(l, &a.right)?.reg(l, &a.right, "compound assignment")?;
                let (rhs, _) = coerce(l, rhs, &rhs_ty, &Ty::Fix32, &a.right)?;
                let v = l.b.fpu_bin(op, cur, rhs);
                l.write_var(&kind, &ty, v);
                return Ok(());
            }
            if ty.is_fpu() {
                let lanes = ty.fpu_lanes();
                let cur = l.read_var(&kind);
                let (rhs, rhs_ty) = expr(l, &a.right)?.reg(l, &a.right, "compound assignment")?;
                let v = match a.op {
                    SBinOp::AddEq(_) | SBinOp::SubEq(_) => {
                        let op = if matches!(a.op, SBinOp::AddEq(_)) {
                            FpuBinOp::Add
                        } else {
                            FpuBinOp::Sub
                        };
                        let (rhs, _) = coerce(l, rhs, &rhs_ty, &ty, &a.right)?;
                        l.b.fpu_vec_bin(op, cur, rhs, lanes)
                    }
                    SBinOp::MulEq(_) if rhs_ty == Ty::Fix32 => l.b.fpu_vec_muls(cur, rhs, lanes),
                    SBinOp::MulEq(_) => {
                        let (rhs, _) = coerce(l, rhs, &rhs_ty, &ty, &a.right)?;
                        l.b.fpu_vec_bin(FpuBinOp::Mul, cur, rhs, lanes)
                    }
                    _ => {
                        return Err(err(
                            &a.op,
                            format!("unsupported {} compound assignment operator", ty.display()),
                        ))
                    }
                };
                l.write_var(&kind, &ty, v);
                return Ok(());
            }
            if !ty.is_int() {
                return Err(err(&a.left, "compound assignment only works on integers"));
            }
            let cur = l.read_var(&kind);
            let (rhs, rhs_ty) = expr(l, &a.right)?.reg(l, &a.right, "compound assignment")?;
            let op = match a.op {
                SBinOp::AddEq(_) => BinOp::Add,
                SBinOp::SubEq(_) => BinOp::Sub,
                SBinOp::BitAndEq(_) => BinOp::And,
                SBinOp::BitOrEq(_) => BinOp::Or,
                SBinOp::BitXorEq(_) => BinOp::Xor,
                SBinOp::DivEq(_) | SBinOp::RemEq(_) => {
                    let result = divmod_value(
                        l,
                        &a.left,
                        cur,
                        &ty,
                        &a.right,
                        Some((rhs, rhs_ty)),
                        matches!(a.op, SBinOp::RemEq(_)),
                    )?;
                    let (v, _) = result.reg(l, &a.right, "compound assignment")?;
                    l.write_var(&kind, &ty, v);
                    return Ok(());
                }
                SBinOp::MulEq(_) => {
                    let v =
                        l.b.mul(crate::MulWindow::Low, cur, crate::IntOperand::Reg(rhs));
                    l.write_var(&kind, &ty, v);
                    return Ok(());
                }
                SBinOp::ShlEq(_) | SBinOp::ShrEq(_) => {
                    if !rhs_ty.is_int() {
                        return Err(err(&a.right, "shift amounts require an integer"));
                    }
                    let amount = shift_from_value(l, &a.right, &ty, rhs);
                    let sop = shift_op(&a.op, &ty);
                    let v = l.b.shift_op(sop, cur, amount);
                    l.write_var(&kind, &ty, v);
                    return Ok(());
                }
                _ => return Err(err(&a.op, "unsupported compound assignment operator")),
            };
            let v = l.b.bin(op, cur, rhs);
            l.write_var(&kind, &ty, v);
            Ok(())
        }
        Expr::Return(r) => {
            let ret_ty = l.ret_ty.clone();
            if is_aggregate(&ret_ty) {
                let Some(e) = &r.expr else {
                    return Err(err(
                        r,
                        format!("missing return value (expected {})", ret_ty.display()),
                    ));
                };
                if word_aggregate(&ret_ty, &l.globals.structs) {
                    let value = aggregate_word_value(l, e, &ret_ty)?;
                    l.b.ret(&[value]);
                    l.dead = true;
                    return Ok(());
                }
                let dst = l.sret_dst_reg();
                init_aggregate_at(l, dst, &ret_ty, e)?;
                l.b.ret(&[]);
                l.dead = true;
                return Ok(());
            }
            match (&ret_ty, &r.expr) {
                (Ty::Unit, None) => l.b.ret(&[]),
                (Ty::Unit, Some(e)) => {
                    return Err(err(
                        e,
                        "returning a value from a function without return type",
                    ))
                }
                (expected, Some(e)) => {
                    let (v, from) = expr(l, e)?.reg(l, e, "return value")?;
                    let (v, _) = coerce(l, v, &from, expected, e)?;
                    l.b.ret(&[v]);
                }
                (expected, None) => {
                    return Err(err(
                        r,
                        format!("missing return value (expected {})", expected.display()),
                    ))
                }
            }
            l.dead = true;
            Ok(())
        }
        Expr::If(_) | Expr::While(_) | Expr::Loop(_) | Expr::ForLoop(_) => control_flow(l, e),
        Expr::Match(m) => lower_match(l, m),
        Expr::Break(b) => {
            if b.expr.is_some() {
                return Err(err(&b.break_token, "`break` with a value is not supported"));
            }
            let label = jump_label(&b.label);
            if !l.b.break_labeled(label) {
                return Err(err(
                    e,
                    match label {
                        Some(name) => format!("no enclosing loop labeled '{name}"),
                        None => "`break` outside of a loop".to_string(),
                    },
                ));
            }
            l.dead = true;
            Ok(())
        }
        Expr::Continue(c) => {
            let label = jump_label(&c.label);
            if !l.b.continue_labeled(label) {
                return Err(err(
                    e,
                    match label {
                        Some(name) => format!("no enclosing loop labeled '{name}"),
                        None => "`continue` outside of a loop".to_string(),
                    },
                ));
            }
            l.dead = true;
            Ok(())
        }
        _ => {
            // expression statement for side effects (calls, stores, intrinsics)
            let val = expr(l, e)?;
            match val {
                Val::Unit | Val::V(_, _) | Val::Bool(_) | Val::Never => Ok(()),
                Val::FnItem(name) => Err(err(
                    e,
                    format!("function `{name}` as a statement; did you mean to call it?"),
                )),
            }
        }
    }
}

/// the `'name` of a labeled loop, for the builder's loop stack
fn loop_label(label: &Option<syn::Label>) -> Option<&'static str> {
    label.as_ref().map(|l| intern(&l.name.ident.to_string()))
}

/// the `'name` of a `break 'name` / `continue 'name` target
fn jump_label(label: &Option<syn::Lifetime>) -> Option<&'static str> {
    label.as_ref().map(|l| intern(&l.ident.to_string()))
}

/// `match` lowered to a chain of `Br`s (the IR has no jump-table terminator).
/// Patterns are integer literals, enum variants and `_` — no bindings, guards,
/// ranges or nesting. Exhaustiveness follows Rust: an enum match must list every
/// variant or have a `_` arm, and an integer match needs `_`.
fn lower_match(l: &mut FnLower, m: &syn::ExprMatch) -> Result<(), syn::Error> {
    let (scrut, scrut_ty) = expr(l, &m.expr)?.reg(l, &m.expr, "match scrutinee")?;
    if !matches!(scrut_ty, Ty::U8 | Ty::U16 | Ty::I16 | Ty::Ptr | Ty::Enum(_)) {
        return Err(err(
            &m.expr,
            format!(
                "match needs an integer or enum value, got {}",
                scrut_ty.display()
            ),
        ));
    }
    let mut arms: Vec<(Option<u16>, &syn::Arm)> = vec![];
    let mut seen: Vec<u16> = vec![];
    let mut wild = false;
    for arm in &m.arms {
        if let Some((_, guard)) = &arm.guard {
            return Err(err(guard, "match guards are not supported"));
        }
        let value = match &arm.pat {
            syn::Pat::Wild(_) => {
                wild = true;
                None
            }
            syn::Pat::Lit(lit) => Some(literal_pattern(lit)?),
            syn::Pat::Path(path) => Some(variant_pattern(l, &scrut_ty, path)?),
            syn::Pat::Ident(ident) => {
                return Err(err(
                    &ident.ident,
                    "match bindings are not supported; use `_` or a constant",
                ))
            }
            other => {
                return Err(err(
                    other,
                    "unsupported pattern (an integer literal, an enum variant or `_`)",
                ))
            }
        };
        if let Some(v) = value {
            if seen.contains(&v) {
                return Err(err(&arm.pat, format!("duplicate match arm for {v}")));
            }
            seen.push(v);
        }
        arms.push((value, arm));
    }
    if !wild {
        match &scrut_ty {
            Ty::Enum(name) => {
                let def = l
                    .globals
                    .enums
                    .get(name)
                    .cloned()
                    .ok_or_else(|| err(&m.expr, format!("unknown enum `{name}`")))?;
                let missing: Vec<&str> = def
                    .variants
                    .iter()
                    .filter(|(_, value)| !seen.contains(value))
                    .map(|(variant, _)| variant.as_str())
                    .collect();
                if !missing.is_empty() {
                    return Err(err(
                        m,
                        format!(
                            "match on `{name}` is not exhaustive: missing {} (add the arm or `_`)",
                            missing.join(", ")
                        ),
                    ));
                }
            }
            _ => return Err(err(m, "a match on integers needs a `_` arm")),
        }
    }
    let join = l.b.raw_block(&[]);
    for (value, arm) in arms {
        match value {
            Some(pattern) => {
                let body = l.b.raw_block(&[]);
                let next = l.b.raw_block(&[]);
                let cmp = l.b.cmp(scrut, CmpRhs::Imm(pattern), CompareOp::Equal);
                l.b.br(cmp, body, next);
                l.b.enter_block(body);
                lower_match_arm(l, arm)?;
                // wire this arm's body to the join and continue in `next`
                l.b.mid_if_else(next, join);
                l.dead = false;
            }
            None => {
                lower_match_arm(l, arm)?;
                l.b.end_if(join);
                l.dead = false;
                return Ok(());
            }
        }
    }
    l.b.end_if(join);
    l.dead = false;
    Ok(())
}

/// the body of one `match` arm (a block, or any other statement expression)
fn lower_match_arm(l: &mut FnLower, arm: &syn::Arm) -> Result<(), syn::Error> {
    match arm.body.as_ref() {
        Expr::Block(b) => block(l, &b.block),
        other => stmt_expr(l, other),
    }
}

/// an integer pattern literal (`3u16`, `-1i16`)
fn literal_pattern(lit: &syn::PatLit) -> Result<u16, syn::Error> {
    let negative = matches!(
        lit.expr.as_ref(),
        Expr::Unary(u) if matches!(u.op, SUnOp::Neg(_))
    );
    let inner = match lit.expr.as_ref() {
        Expr::Unary(u) => u.expr.as_ref(),
        other => other,
    };
    let Expr::Lit(value) = inner else {
        return Err(err(lit, "a match pattern must be an integer literal"));
    };
    let Lit::Int(int) = &value.lit else {
        return Err(err(lit, "a match pattern must be an integer literal"));
    };
    let v = lit_int_value(int)?;
    if v > u16::MAX as u64 {
        return Err(err(lit, "literal out of 16-bit range"));
    }
    let v = v as u16;
    Ok(if negative { v.wrapping_neg() } else { v })
}

/// an enum variant pattern (`Trace::Run`), checked against the scrutinee's enum
fn variant_pattern(l: &FnLower, scrut_ty: &Ty, path: &syn::PatPath) -> Result<u16, syn::Error> {
    if path.qself.is_some() || path.path.segments.len() != 2 {
        return Err(err(
            path,
            "a match pattern must be an integer literal, an enum variant or `_`",
        ));
    }
    let enum_name = path.path.segments[0].ident.to_string();
    let variant = path.path.segments[1].ident.to_string();
    let Some(def) = l.globals.enums.get(&enum_name) else {
        return Err(err(path, format!("unknown enum `{enum_name}`")));
    };
    let Some((_, value)) = def.variants.iter().find(|(name, _)| *name == variant) else {
        let known = def
            .variants
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(err(
            path,
            format!("enum `{enum_name}` has no variant `{variant}` (variants: {known})"),
        ));
    };
    if scrut_ty != &Ty::Enum(enum_name.clone()) {
        return Err(err(
            path,
            format!(
                "pattern `{enum_name}::{variant}` does not match {}",
                scrut_ty.display()
            ),
        ));
    }
    Ok(*value)
}

/// `/` and `%`: the software divide shared by the binary operators and the
/// compound assignments (`x /= d`, `x %= d`). A constant divisor becomes a shift,
/// a mask or a compile-time-verified magic multiply.
fn divmod_value(
    l: &mut FnLower,
    e: &Expr,
    lhs: VReg,
    lt: &Ty,
    right: &Expr,
    rhs_value: Option<(VReg, Ty)>,
    remainder: bool,
) -> Result<Val, syn::Error> {
    // Without a hardware divide, `/` and `%` usually call the rcc_std
    // software routine. Powers of two can use shifts for both signed and
    // unsigned words; other unsigned constants can use a magic multiply.

    let (rhs, rt) = match rhs_value {
        Some((value, ty)) => (value, ty),
        None => {
            let (value, ty) = expr(l, right)?.reg(l, right, "binary operand")?;
            (value, ty)
        }
    };
    // Type unification also admits identical FPU types for phis/if expressions;
    // it cannot decide whether an integer-only operator is supported.
    if !lt.is_int() || !rt.is_int() {
        return Err(err(
            e,
            format!(
                "division and remainder only work on integers (got {} and {})",
                lt.display(),
                rt.display()
            ),
        ));
    }
    let ty = unify_int(lt.clone(), rt.clone()).ok_or_else(|| {
        err(
            e,
            format!(
                "type mismatch: {} vs {} (cast with `as`)",
                lt.display(),
                rt.display()
            ),
        )
    })?;
    if ty == Ty::I16 {
        if let Some((value, _)) = immediate_operand(l, right) {
            let divisor = value as i16;
            let magnitude = divisor.unsigned_abs();
            if magnitude.is_power_of_two() {
                let shift = magnitude.trailing_zeros() as u8;
                if remainder && shift == 0 {
                    return Ok(Val::V(l.b.load_imm(0), ty));
                }
                // ASR rounds negative values down. Add magnitude - 1 only
                // when the dividend is negative to truncate toward zero.
                let quotient = if shift == 0 {
                    lhs
                } else {
                    let bias = if shift == 1 {
                        l.b.shift(ShiftOp::Lsr, lhs, 15)
                    } else {
                        let sign = l.b.shift(ShiftOp::Asr, lhs, 15);
                        l.b.shift(ShiftOp::Lsr, sign, 16 - shift)
                    };
                    let biased = l.b.bin(BinOp::Add, lhs, bias);
                    l.b.shift(ShiftOp::Asr, biased, shift)
                };
                let lowered = if remainder {
                    let product = l.b.shift(ShiftOp::Lsl, quotient, shift);
                    l.b.bin(BinOp::Sub, lhs, product)
                } else if divisor < 0 {
                    l.b.un(UnOp::Neg, quotient)
                } else {
                    quotient
                };
                return Ok(Val::V(lowered, ty));
            }
        }
    }
    if ty == Ty::U16 {
        if let Some((value, _)) = immediate_operand(l, right) {
            if value != 0 && value.is_power_of_two() {
                let lowered = if remainder {
                    let mask = l.b.load_imm(value - 1);
                    l.b.bin(crate::BinOp::And, lhs, mask)
                } else {
                    l.b.shift_op(
                        ShiftOp::Lsr,
                        lhs,
                        crate::IntOperand::Imm(value.trailing_zeros() as u16),
                    )
                };
                return Ok(Val::V(lowered, ty));
            }
            if let Some(magic) = magic_divide_u16(value) {
                let magic_constant = match magic {
                    MagicDivide::High { m, .. } | MagicDivide::Add { m, .. } => m,
                };
                let high = l.b.mul(
                    crate::MulWindow::Shift16,
                    lhs,
                    crate::IntOperand::Imm(magic_constant),
                );
                let quotient = match magic {
                    MagicDivide::High { s, .. } => {
                        if s == 0 {
                            high
                        } else {
                            l.b.shift(ShiftOp::Lsr, high, s)
                        }
                    }
                    MagicDivide::Add { s, .. } => {
                        // (x & t) + ((x ^ t) >> 1) is (x + t) >> 1
                        // without letting the 17-bit sum overflow
                        let both = l.b.bin(crate::BinOp::And, lhs, high);
                        let diff = l.b.bin(crate::BinOp::Xor, lhs, high);
                        let half = l.b.shift(ShiftOp::Lsr, diff, 1);
                        let average = l.b.bin(crate::BinOp::Add, both, half);
                        l.b.shift(ShiftOp::Lsr, average, s - 1)
                    }
                };
                if !remainder {
                    return Ok(Val::V(quotient, ty));
                }
                // x % d == x - (x / d) * d
                let product = l.b.mul(
                    crate::MulWindow::Low,
                    quotient,
                    crate::IntOperand::Imm(value),
                );
                return Ok(Val::V(l.b.bin(crate::BinOp::Sub, lhs, product), ty));
            }
        }
    }
    let name: crate::FuncName = match (ty == Ty::I16, remainder) {
        (false, false) => "div_u16",
        (false, true) => "rem_u16",
        (true, false) => "div_i16",
        (true, true) => "rem_i16",
    };
    let ret = l.b.call(name, &[lhs, rhs], 1);
    Ok(Val::V(ret[0], ty))
}

fn control_flow(l: &mut FnLower, e: &Expr) -> Result<(), syn::Error> {
    match e {
        Expr::If(i) => {
            match &i.else_branch {
                None => {
                    let then_b = l.b.raw_block(&[]);
                    let join = l.b.raw_block(&[]);
                    l.b.set_block_line(then_b, line_of(&i.if_token));
                    cond_lazy(l, &i.cond, then_b, join)?;
                    l.b.enter_block(then_b);
                    block(l, &i.then_branch)?;
                    l.b.end_if(join);
                    l.dead = false;
                }
                Some((_, else_e)) => {
                    let then_b = l.b.raw_block(&[]);
                    let else_b = l.b.raw_block(&[]);
                    let join = l.b.raw_block(&[]);
                    l.b.set_block_line(then_b, line_of(&i.if_token));
                    l.b.set_block_line(else_b, line_of(&i.if_token));
                    cond_lazy(l, &i.cond, then_b, else_b)?;
                    l.b.enter_block(then_b);
                    block(l, &i.then_branch)?;
                    let then_dead = l.dead;
                    l.dead = false;
                    l.b.mid_if_else(else_b, join);
                    match else_e.as_ref() {
                        Expr::Block(b) => block(l, &b.block)?,
                        Expr::If(nested) => control_flow(l, &Expr::If(nested.clone()))?,
                        _ => return Err(err(else_e, "expected block or else-if")),
                    }
                    let else_dead = l.dead;
                    l.b.end_if_else(join);
                    l.dead = then_dead && else_dead;
                }
            }
            Ok(())
        }
        Expr::While(w) => {
            let (header, body_b, exit) = l.b.begin_while();
            l.b.set_block_line(header, line_of(&w.while_token));
            l.b.set_block_line(body_b, line_of(&w.while_token));
            cond_lazy(l, &w.cond, body_b, exit)?;
            l.b.begin_loop_body(header, body_b, exit, loop_label(&w.label));
            block(l, &w.body)?;
            l.dead = !l.b.end_while(header, exit);
            Ok(())
        }
        Expr::Loop(lp) => {
            let (header, body_b, exit) = l.b.begin_while();
            l.b.jmp(body_b);
            l.b.begin_loop_body(header, body_b, exit, loop_label(&lp.label));
            block(l, &lp.body)?;
            l.dead = !l.b.end_while(header, exit);
            Ok(())
        }
        Expr::ForLoop(fl) => {
            let ident = match &fl.pat {
                Pat::Ident(p) => {
                    if p.mutability.is_some() {
                        return Err(err(&p.ident, "loop variable must not be declared mut"));
                    }
                    p.ident.to_string()
                }
                _ => return Err(err(&fl.pat, "unsupported loop pattern")),
            };
            let (from, to, inclusive) = match fl.expr.as_ref() {
                Expr::Range(r) => {
                    let from = r
                        .from
                        .as_deref()
                        .ok_or_else(|| err(&fl.expr, "range needs a start"))?;
                    let to =
                        r.to.as_deref()
                            .ok_or_else(|| err(&fl.expr, "range needs an end"))?;
                    let inclusive = matches!(r.limits, syn::RangeLimits::Closed(_));
                    (from, to, inclusive)
                }
                _ => return Err(err(&fl.expr, "for loops need a range (a..b or a..=b)")),
            };
            let (from_v, from_ty) = expr(l, from)?.reg(l, from, "range start")?;
            let (to_v, to_ty) = expr(l, to)?.reg(l, to, "range end")?;
            let ty = match unify_int(from_ty.clone(), to_ty.clone()) {
                Some(t) => t,
                None => {
                    return Err(err(
                        &fl.expr,
                        format!(
                            "range type mismatch: {} vs {}",
                            from_ty.display(),
                            to_ty.display()
                        ),
                    ))
                }
            };

            l.scopes.push(HashMap::new());
            l.scope_ends.push(end_line_of(&fl.body));
            let ivar = l.b.new_var();
            l.b.set(ivar, from_v);
            l.declare(
                ident,
                VarInfo {
                    kind: VarKind::Ssa { var: ivar },
                    ty: ty.clone(),
                    mutable: true, // incremented by the loop itself
                },
                line_of(fl),
            );

            let (header, body_b, exit) = l.b.begin_while();
            {
                let i = l.b.get(ivar);
                l.b.br(
                    Cmp {
                        lhs: i,
                        rhs: CmpRhs::Reg(to_v),
                        cond: if inclusive {
                            CompareOp::LessEqual
                        } else {
                            CompareOp::Less
                        },
                        signed: ty == Ty::I16,
                    },
                    body_b,
                    exit,
                );
            }
            l.b.set_block_line(body_b, line_of(&fl.for_token));
            l.b.begin_loop_body(header, body_b, exit, loop_label(&fl.label));
            // continue must hit the increment block, not the header
            let incr = l.b.begin_continue_block();
            l.b.set_block_line(incr, line_of(&fl.for_token));
            block(l, &fl.body)?;
            l.dead = false;
            l.b.end_continue_block(incr);
            // inclusive ranges: stop before the increment wraps the end value
            if inclusive {
                let i = l.b.get(ivar);
                let stop = l.b.raw_block(&[]);
                let go = l.b.raw_block(&[]);
                l.b.br(
                    Cmp {
                        lhs: i,
                        rhs: CmpRhs::Reg(to_v),
                        cond: CompareOp::Equal,
                        signed: ty == Ty::I16,
                    },
                    stop,
                    go,
                );
                l.b.enter_block(stop);
                l.b.jmp(exit);
                l.b.enter_block(go);
            }
            {
                let i = l.b.get(ivar);
                let one = l.b.load_imm(1);
                let i = l.b.bin(BinOp::Add, i, one);
                l.b.set(ivar, i);
            }
            let reachable = l.b.end_while(header, exit);
            l.scopes.pop();
            l.scope_ends.pop();
            l.dead = !reachable;
            Ok(())
        }
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------------------
// expressions
// ---------------------------------------------------------------------------

fn unsafe_scope<T>(
    l: &mut FnLower,
    u: &syn::ExprUnsafe,
    lower: impl FnOnce(&mut FnLower) -> Result<T, syn::Error>,
) -> Result<T, syn::Error> {
    if l.unsafe_depth != 0 {
        return Err(err(u, "nested unsafe blocks are not supported"));
    }
    let used_before = l.unsafe_ops;
    l.unsafe_depth += 1;
    l.scopes.push(HashMap::new());
    l.scope_ends.push(end_line_of(&u.block));

    let result = lower(l);

    l.scope_ends.pop();
    l.scopes.pop();
    l.unsafe_depth -= 1;
    let value = result?;
    if l.unsafe_ops == used_before {
        return Err(err(
            u,
            "unsafe block contains no raw Ptr operation, cache-line command or direct unsafe call",
        ));
    }
    Ok(value)
}

fn unsafe_block_value(l: &mut FnLower, u: &syn::ExprUnsafe) -> Result<Val, syn::Error> {
    unsafe_scope(l, u, |l| {
        let stmts = &u.block.stmts;
        let (head, tail) = match stmts.split_last() {
            Some((Stmt::Expr(t), head)) => (head, Some(t)),
            _ => (&stmts[..], None),
        };
        for statement in head {
            if l.dead {
                return Err(err(statement, "unreachable code (after return/halt)"));
            }
            stmt(l, statement)?;
        }
        match tail {
            Some(value) => expr(l, value),
            None => Ok(Val::Unit),
        }
    })
}

fn expr(l: &mut FnLower, e: &Expr) -> Result<Val, syn::Error> {
    let value = expr_inner(l, e)?;
    Ok(match value {
        Val::V(value, Ty::U8) => Val::V(
            l.b.bin_op(BinOp::And, value, crate::IntOperand::Imm(255)),
            Ty::U8,
        ),
        value => value,
    })
}
fn expr_inner(l: &mut FnLower, e: &Expr) -> Result<Val, syn::Error> {
    match e {
        Expr::Paren(p) => expr(l, &p.expr),
        Expr::Lit(lit) => match &lit.lit {
            Lit::Int(i) => {
                let v = lit_int_value(i)?;
                let suffix = i.suffix();
                let ty = match suffix {
                    "" => Ty::UntypedInt,
                    "u8" => Ty::U8,
                    "u16" => Ty::U16,
                    "i16" => Ty::I16,
                    _ => {
                        return Err(err(
                            &lit.lit,
                            format!("unsupported literal suffix `{suffix}`"),
                        ))
                    }
                };
                if v > u16::MAX as u64 {
                    return Err(err(&lit.lit, "literal out of 16-bit range"));
                }
                if ty == Ty::U8 && v > 255 {
                    return Err(err(&lit.lit, "literal out of 8-bit range"));
                }
                Ok(Val::V(l.b.load_imm(v as u16), ty))
            }
            Lit::ByteStr(literal) => byte_slices::literal(l, literal),
            Lit::Byte(byte) => Ok(Val::V(l.b.load_imm(u16::from(byte.value())), Ty::U8)),
            Lit::Bool(b) => Ok(Val::Bool(if b.value {
                true_cond(l)
            } else {
                false_cond(l)
            })),
            Lit::Str(_) => Err(err(&lit.lit, "string literals are not supported")),
            Lit::Float(_) => Err(err(&lit.lit, "float literals are not supported")),
            _ => Err(err(
                &lit.lit,
                "unsupported literal (only integers and bools)",
            )),
        },
        Expr::Path(p) => {
            // `E::A` names a variant constant (spec §9d)
            if p.path.segments.len() == 2 && p.qself.is_none() {
                let enum_name = p.path.segments[0].ident.to_string();
                let variant = p.path.segments[1].ident.to_string();
                if let Some(def) = l.globals.enums.get(&enum_name) {
                    let Some((_, value)) = def
                        .variants
                        .iter()
                        .find(|(name, _)| *name == variant)
                        .map(|(name, value)| (name.clone(), *value))
                    else {
                        let known = def
                            .variants
                            .iter()
                            .map(|(name, _)| name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(err(
                            &p.path,
                            format!("enum `{enum_name}` has no variant `{variant}` (variants: {known})"),
                        ));
                    };
                    return Ok(Val::V(l.b.load_imm(value), Ty::Enum(enum_name)));
                }
            }
            let name = path_ident(e)?;
            if let Some(info) = l.lookup(&name) {
                let (kind, ty) = (info.kind.clone(), info.ty.clone());
                if matches!(ty, Ty::Array(..)) {
                    return Err(err(&p, format!(
                        "array `{name}` used as a value; use {name}.as_array(), {name}.as_ptr(), or {name}.read(i)"
                    )));
                }
                if matches!(ty, Ty::Struct(_)) {
                    let shown = ty.display();
                    return Err(err(
                        &p,
                        format!(
                            "struct `{name}` used as a value; read a field (`{name}.x`), copy it \
                             with a typed `let` (e.g. `let q: {shown} = {name};`), or take its address"
                        ),
                    ));
                }
                if ty == Ty::ByteSlice {
                    let (base, offset, _, _) = place_addr_of(l, e)?;
                    return Ok(Val::V(place_addr(l, base, offset), ty));
                }
                let v = l.read_var(&kind);
                return Ok(Val::V(v, ty));
            }
            if let Some((v, ty)) = l.consts.get(&name) {
                let (v, ty) = (*v, ty.clone());
                return Ok(Val::V(l.b.load_imm(v), ty));
            }
            if let Some((addr, ty)) = l.globals.scalars.get(&name) {
                let (addr, ty) = (*addr, ty.clone());
                let base = l.b.load_imm(addr);
                let v = load_field(l, base, 0, &ty);
                return Ok(Val::V(v, ty));
            }
            if let Some(&(addr, _, _)) = l.globals.arrays.get(&name) {
                // a global array used as a value decays to its address (like C)
                return Ok(Val::V(l.b.load_imm(addr), Ty::Ptr));
            }
            if let Some((addr, ty)) = l.globals.aggregates.get(&name) {
                // an aggregate static *is* its address, like a local aggregate
                let (addr, ty) = (*addr, ty.clone());
                return Ok(Val::V(l.b.load_imm(addr), ty));
            }
            if let Some(sig) = l.sigs.get(&name) {
                if sig.unsafe_call {
                    return Err(err(p, "unsafe functions require direct calls"));
                }
                return Ok(Val::FnItem(intern(&name)));
            }
            Err(err(&p, format!("undefined name `{name}`")))
        }
        Expr::Unary(u) => match u.op {
            SUnOp::Deref(_) => references::read(l, &u.expr),
            SUnOp::Neg(_) => {
                let (v, ty) = expr(l, &u.expr)?.reg(l, &u.expr, "negation")?;
                if ty.is_fpu() {
                    if ty == Ty::Fix32 {
                        return Ok(Val::V(l.b.fpu_un(FpuUnOp::Neg, v), Ty::Fix32));
                    }
                    return Ok(Val::V(l.b.fpu_vec_un(FpuVecUnOp::Neg, v, ty.fpu_lanes()), ty));
                }
                if matches!(ty, Ty::U8 | Ty::U16) {
                    return Err(err(&u.op, "unary `-` is only allowed on i16"));
                }
                Ok(Val::V(l.b.un(UnOp::Neg, v), Ty::I16))
            }
            SUnOp::Not(_) => {
                let val = expr(l, &u.expr)?;
                match val {
                    Val::V(v, ty) if ty.is_int() => Ok(Val::V(l.b.un(UnOp::Inv, v), ty)),
                    // stored bool: `!b` is `b ^ 1`
                    Val::V(v, Ty::Bool) => {
                        let one = l.b.load_imm(1);
                        Ok(Val::V(l.b.bin(crate::BinOp::Xor, v, one), Ty::Bool))
                    }
                    Val::V(_, ty) => Err(err(
                        &u.op,
                        format!("`!` does not apply to {}", ty.display()),
                    )),
                    Val::Bool(c) => Ok(Val::Bool(BoolExpr::Not(Box::new(c)))),
                    Val::FnItem(_) => Err(err(&u.op, "`!` does not apply to functions")),
                    Val::Unit => Err(err(&u.op, "`!` does not apply to unit")),
                    Val::Never => Err(err(&u.op, "`!` does not apply to never")),
                }
            }
        },
        Expr::Binary(b) => {
            use SBinOp::*;
            match b.op {
                Add(_) | Sub(_) | BitAnd(_) | BitOr(_) | BitXor(_) => {
                    // a lone constant moves to the rhs of a commutative
                    // operation so it can select an immediate encoding
                    let commutative = !matches!(b.op, Sub(_));
                    let swap = commutative
                        && immediate_operand(l, &b.left).is_some()
                        && immediate_operand(l, &b.right).is_none();
                    let (left_e, right_e) = if swap {
                        (&b.right, &b.left)
                    } else {
                        (&b.left, &b.right)
                    };
                    let (lhs, lt) = expr(l, left_e)?.reg(l, left_e, "binary operand")?;
                    let literal_rhs = immediate_operand(l, right_e);
                    let (rhs, rt) = match literal_rhs {
                        Some((_, ref ty)) => (None, ty.clone()),
                        None => {
                            let (v, t) = expr(l, right_e)?.reg(l, right_e, "binary operand")?;
                            (Some(v), t)
                        }
                    };
                    if lt.is_fpu() || rt.is_fpu() {
                        let op = match b.op {
                            Add(_) => FpuBinOp::Add,
                            Sub(_) => FpuBinOp::Sub,
                            _ => {
                                return Err(err(
                                    &b.op,
                                    "bitwise operators do not apply to FPU values",
                                ))
                            }
                        };
                        if lt == Ty::Fix32 && rt == Ty::Fix32 {
                            let rhs = rhs.ok_or_else(|| {
                                err(e, "fix32 arithmetic takes two fix32 operands")
                            })?;
                            return Ok(Val::V(l.b.fpu_bin(op, lhs, rhs), Ty::Fix32));
                        }
                        if lt.is_vector() && lt == rt {
                            let rhs = rhs.ok_or_else(|| {
                                err(
                                    e,
                                    format!(
                                        "{} arithmetic takes two {} operands",
                                        lt.display(),
                                        lt.display()
                                    ),
                                )
                            })?;
                            return Ok(Val::V(
                                l.b.fpu_vec_bin(op, lhs, rhs, lt.fpu_lanes()),
                                lt,
                            ));
                        }
                        return Err(err(
                            e,
                            format!(
                                "type mismatch: {} vs {} (vector arithmetic needs two \
                                 vectors of the same type)",
                                lt.display(),
                                rt.display()
                            ),
                        ));
                    }
                    let ty = unify_int(lt.clone(), rt.clone()).ok_or_else(|| {
                        err(
                            e,
                            format!(
                                "type mismatch: {} vs {} (cast with `as`)",
                                lt.display(),
                                rt.display()
                            ),
                        )
                    })?;
                    let op = match b.op {
                        Add(_) => BinOp::Add,
                        Sub(_) => BinOp::Sub,
                        BitAnd(_) => BinOp::And,
                        BitOr(_) => BinOp::Or,
                        BitXor(_) => BinOp::Xor,
                        _ => unreachable!(),
                    };
                    let rhs_op = match rhs {
                        Some(v) => crate::IntOperand::Reg(v),
                        None => crate::IntOperand::Imm(literal_rhs.unwrap().0),
                    };
                    Ok(Val::V(l.b.bin_op(op, lhs, rhs_op), ty))
                }
                Shl(_) | Shr(_) => {
                    let (lhs, lt) = expr(l, &b.left)?.reg(l, &b.left, "shift value")?;
                    if !lt.is_int() {
                        return Err(err(&b.left, "shifts only work on integers"));
                    }
                    let amount = shift_operand(l, &b.right)?;
                    let amount = narrow_shift_amount(l, amount, &lt);
                    Ok(Val::V(l.b.shift_op(shift_op(&b.op, &lt), lhs, amount), lt))
                }
                Mul(_) => {
                    // a lone constant moves to the rhs to select MULI
                    let swap = immediate_operand(l, &b.left).is_some()
                        && immediate_operand(l, &b.right).is_none();
                    let (left_e, right_e) = if swap {
                        (&b.right, &b.left)
                    } else {
                        (&b.left, &b.right)
                    };
                    let (lhs, lt) = expr(l, left_e)?.reg(l, left_e, "binary operand")?;
                    let literal_rhs = immediate_operand(l, right_e);
                    let (rhs, rt) = match literal_rhs {
                        Some((_, ref ty)) => (None, ty.clone()),
                        None => {
                            let (v, t) = expr(l, right_e)?.reg(l, right_e, "binary operand")?;
                            (Some(v), t)
                        }
                    };
                    if lt.is_fpu() || rt.is_fpu() {
                        if lt == Ty::Fix32 && rt == Ty::Fix32 {
                            let rhs = rhs
                                .ok_or_else(|| err(e, "fix32 multiplication takes two fix32 operands"))?;
                            return Ok(Val::V(l.b.fpu_bin(FpuBinOp::Mul, lhs, rhs), Ty::Fix32));
                        }
                        // scalar broadcast: `vecN * fix32` and `fix32 * vecN`
                        if lt.is_vector() && rt == Ty::Fix32 {
                            let rhs = rhs.ok_or_else(|| {
                                err(e, "vector scaling needs a fix32 scalar")
                            })?;
                            return Ok(Val::V(l.b.fpu_vec_muls(lhs, rhs, lt.fpu_lanes()), lt));
                        }
                        if lt == Ty::Fix32 && rt.is_vector() {
                            let rhs = rhs.ok_or_else(|| {
                                err(e, "vector scaling needs a fix32 scalar")
                            })?;
                            return Ok(Val::V(l.b.fpu_vec_muls(rhs, lhs, rt.fpu_lanes()), rt));
                        }
                        if lt.is_vector() && lt == rt {
                            let rhs = rhs.ok_or_else(|| {
                                err(
                                    e,
                                    format!(
                                        "{} multiplication takes two {} operands",
                                        lt.display(),
                                        lt.display()
                                    ),
                                )
                            })?;
                            return Ok(Val::V(
                                l.b.fpu_vec_bin(FpuBinOp::Mul, lhs, rhs, lt.fpu_lanes()),
                                lt,
                            ));
                        }
                        return Err(err(
                            e,
                            format!(
                                "type mismatch: {} vs {} (multiply a vector by a fix32 or by \
                                 another vector of the same type)",
                                lt.display(),
                                rt.display()
                            ),
                        ));
                    }
                    // integers: hardware MUL on CpuV3, library call on CpuV2
                    let ty = unify_int(lt.clone(), rt.clone()).ok_or_else(|| {
                        err(
                            e,
                            format!(
                                "type mismatch: {} vs {} (cast with `as`)",
                                lt.display(),
                                rt.display()
                            ),
                        )
                    })?;
                    let rhs_op = match rhs {
                        Some(v) => crate::IntOperand::Reg(v),
                        None => crate::IntOperand::Imm(literal_rhs.unwrap().0),
                    };
                    Ok(Val::V(l.b.mul(crate::MulWindow::Low, lhs, rhs_op), ty))
                }
                Div(_) | Rem(_) => {
                    let (lhs, lt) = expr(l, &b.left)?.reg(l, &b.left, "binary operand")?;
                    divmod_value(l, e, lhs, &lt, &b.right, None, matches!(b.op, Rem(_)))
                }
                Lt(_) | Le(_) | Gt(_) | Ge(_) | Eq(_) | Ne(_) => {
                    // Put a constant operand on the rhs so the compare can
                    // select an immediate encoding. Swapping an ordered
                    // comparison also inverts its condition (`k < x` becomes
                    // `x > k`); equality is symmetric and needs no inversion.
                    let ordered = matches!(b.op, Lt(_) | Le(_) | Gt(_) | Ge(_));
                    let swap_operands = immediate_operand(l, &b.left).is_some()
                        && immediate_operand(l, &b.right).is_none();
                    let (left_e, right_e) = if swap_operands {
                        (&b.right, &b.left)
                    } else {
                        (&b.left, &b.right)
                    };
                    let (lhs, lt) = expr(l, left_e)?.reg(l, left_e, "comparison")?;
                    let (rhs, rt) = match immediate_operand(l, right_e) {
                        Some((value, ty)) => (CmpRhs::Imm(value), ty),
                        None => {
                            let (v, t) = expr(l, right_e)?.reg(l, right_e, "comparison")?;
                            (CmpRhs::Reg(v), t)
                        }
                    };
                    if matches!(lt, Ty::Enum(_)) {
                        if lt != rt {
                            return Err(err(
                                e,
                                format!(
                                    "cannot compare {} with {}",
                                    lt.display(),
                                    rt.display()
                                ),
                            ));
                        }
                        if !matches!(b.op, SBinOp::Eq(_) | SBinOp::Ne(_)) {
                            return Err(err(&b.op, "enums compare with `==`/`!=` only"));
                        }
                        let Ty::Enum(name) = &lt else { unreachable!() };
                        let partial_eq =
                            l.globals.enums.get(name).is_some_and(|def| def.partial_eq);
                        if !partial_eq {
                            return Err(err(
                                e,
                                format!(
                                    "enum `{name}` needs #[derive(PartialEq)] to be compared (spec §9d)"
                                ),
                            ));
                        }
                        return compare(e, b.op, lhs, lt, rhs, rt, swap_operands && ordered)
                            .map(Val::Bool);
                    }
                    compare(e, b.op, lhs, lt, rhs, rt, swap_operands && ordered).map(Val::Bool)
                }
                And(_) | Or(_) => {
                    // Build the branches before lowering either operand: calls
                    // and loads on the RHS must remain behind the short circuit.
                    let yes = l.b.raw_block(&[]);
                    let no = l.b.raw_block(&[]);
                    let join = l.b.raw_block(&[]);
                    cond_lazy(l, e, yes, no)?;
                    let result = l.b.new_var_typed(crate::RegClass::Gpr);
                    l.b.enter_block(yes);
                    let one = l.b.load_imm(1);
                    l.b.set(result, one);
                    l.b.mid_if_else(no, join);
                    let zero = l.b.load_imm(0);
                    l.b.set(result, zero);
                    l.b.end_if_else(join);
                    Ok(Val::V(l.b.get(result), Ty::Bool))
                }
                _ => Err(err(&b.op, "unsupported binary operator")),
            }
        }
        Expr::Cast(c) => {
            let (v, from) = expr(l, &c.expr)?.reg(l, &c.expr, "cast")?;
            let to = ty_of(&c.ty, &l.globals.type_names)?;
            cast(e, v, from, to).map(|(v, t)| Val::V(v, t))
        }
        Expr::Call(call) => call_expr(l, call),
        Expr::MethodCall(m) => method_call(l, m),
        Expr::Field(f) => {
            let (base, offset, ty, _) = struct_field_place(l, f)?;
            Ok(Val::V(load_field(l, base, offset, &ty), ty))
        }
        Expr::Index(index) if byte_slices::is_value(l, &index.expr) => byte_slices::index(l, index),
        Expr::Index(index) => {
            let (base, off, elem, _) = array_index_addr(l, index)?;
            if matches!(elem, Ty::Struct(_)) {
                // a struct element *is* its address, like the struct value itself
                return Ok(Val::V(place_addr(l, base, off), elem));
            }
            Ok(Val::V(l.b.load_mem(base, off), elem))
        }
        Expr::If(_) => {
            // if used as a value: `let x = if c { a } else { b };`
            control_flow_value(l, e)
        }
        Expr::Unsafe(u) => unsafe_block_value(l, u),
        Expr::Block(b) if l.globals.checked => {
            if_expr_branch(l, &b.block)
        }
        Expr::Block(b) => Err(err(&b, "blocks as expressions require checked compilation")),
        Expr::Tuple(_) => Err(err(
            e,
            "a tuple is memory-resident; bind it with `let (a, b) = ...`, a typed `let`, or return \
             it (spec §9c)",
        )),
        Expr::Match(_) => Err(err(
            e,
            "match is a statement in this version; assign inside its arms (or use if/else)",
        )),
        Expr::Closure(_) => Err(err(e, "closures are not supported")),
        Expr::Macro(_) => Err(err(e, "macros are not supported")),
        Expr::Reference(reference) if byte_slices::is_value(l, &reference.expr) => byte_slices::reference(l, reference),
        Expr::Reference(reference) => references::borrow(l, reference),
        _ => Err(err(e, "expression not supported in this subset (see spec)")),
    }
}

/// address, constant word offset, type and mutability of a **place**: a
/// frame-resident variable (a struct, an address-taken local), or a field chain
/// into one. The address of the place itself is `base + offset`.
fn place_addr_of(l: &mut FnLower, e: &Expr) -> Result<(VReg, i16, Ty, bool), syn::Error> {
    match e {
        Expr::Paren(p) => place_addr_of(l, &p.expr),
        Expr::Unary(unary) if matches!(unary.op, SUnOp::Deref(_)) => {
            references::dereference(l, &unary.expr)
        }
        Expr::Path(_) => {
            let name = path_ident(e)?;
            if let Some(info) = l.lookup(&name) {
                let (kind, ty, mutable) = (info.kind.clone(), info.ty.clone(), info.mutable);
                return match kind {
                    VarKind::Local { slot } => Ok((l.b.addr_of_local(slot), 0, ty, mutable)),
                    VarKind::Ssa { var } if is_aggregate(&ty) => Ok((l.b.get(var), 0, ty, mutable)),
                    VarKind::Ssa { .. } => Err(err(
                        e,
                        format!(
                            "`{name}` is not memory-resident; declare it as an array or struct so \
                             it gets a frame slot, or take its address with addr_of"
                        ),
                    )),
                };
            }
            if let Some((addr, ty)) = l.globals.scalars.get(&name) {
                let (addr, ty) = (*addr, ty.clone());
                return Ok((l.b.load_imm(addr), 0, ty, true));
            }
            if let Some((addr, elem, n)) = l.globals.arrays.get(&name) {
                let (addr, elem, n) = (*addr, elem.clone(), *n);
                return Ok((l.b.load_imm(addr), 0, Ty::Array(Box::new(elem), n), true));
            }
            if let Some((addr, ty)) = l.globals.aggregates.get(&name) {
                let (addr, ty) = (*addr, ty.clone());
                return Ok((l.b.load_imm(addr), 0, ty, true));
            }
            Err(err(e, format!("undefined name `{name}`")))
        }
        Expr::Field(f) => struct_field_place(l, f),
        Expr::Index(index) => {
            // the element address of an array or view (`p[i].x` reaches here)
            let (base, offset, elem, mutable) = array_index_addr(l, index)?;
            Ok((place_addr(l, base, offset), 0, elem, mutable))
        }
        _ => {
            if sret_call_return(l, e).is_some() {
                return Err(err(
                    e,
                    "a function returning an aggregate writes through a hidden destination pointer; \
                     bind it with `let` first (spec §14)",
                ));
            }
            Err(err(
                e,
                "expected a variable or a field of one (struct values live in memory)",
            ))
        }
    }
}

/// a place whose offset is folded in: `base + offset` when there is an offset
fn place_addr(l: &mut FnLower, base: VReg, offset: i16) -> VReg {
    if offset == 0 {
        base
    } else {
        let off = l.b.load_imm(offset as u16);
        l.b.bin(BinOp::Add, base, off)
    }
}

// Scalar FPU fields use the existing lossless two-word FLD/FST operations.
// Their addresses need only word alignment, just like ordinary struct fields.
fn load_field(l: &mut FnLower, base: VReg, offset: i16, ty: &Ty) -> VReg {
    if *ty == Ty::Fix32 {
        l.b.fpu_load(base, offset)
    } else {
        l.b.load_mem(base, offset)
    }
}

fn store_field(l: &mut FnLower, base: VReg, offset: i16, value: VReg, ty: &Ty) {
    let value = if *ty == Ty::U8 {
        l.b.bin_op(BinOp::And, value, crate::IntOperand::Imm(255))
    } else {
        value
    };
    if *ty == Ty::Fix32 {
        l.b.fpu_store(base, offset, value);
    } else {
        l.b.store_mem(base, offset, value);
    }
}

/// `a.b`: the address of the base place plus the field's offset, the field's type
/// and the base's mutability
fn struct_field_place(
    l: &mut FnLower,
    f: &syn::ExprField,
) -> Result<(VReg, i16, Ty, bool), syn::Error> {
    let (base, offset, base_ty, mutable) =
        if matches!(peek_type(l, &f.base), Some(Ty::Reference(..))) {
            references::auto_place(l, &f.base)?
        } else {
            place_addr_of(l, &f.base)?
        };
    // a tuple field is positional: element `i` sits at offset `i` (spec §9c)
    if let Ty::Tuple(elems) = &base_ty {
        let syn::Member::Unnamed(index) = &f.member else {
            return Err(err(
                &f.member,
                "a tuple has only positional fields (`.0`, `.1`, ...)",
            ));
        };
        let i = index.index as usize;
        let Some(elem) = elems.get(i) else {
            return Err(err(
                &index,
                format!(
                    "tuple has {} elements; index {i} is out of range",
                    elems.len()
                ),
            ));
        };
        return Ok((base, offset + i as i16, elem.clone(), mutable));
    }
    let Ty::Struct(name) = &base_ty else {
        return Err(err(
            &f.base,
            format!(
                "{} has no fields (only structs and tuples do)",
                base_ty.display()
            ),
        ));
    };
    let member = match &f.member {
        syn::Member::Named(ident) => ident.to_string(),
        syn::Member::Unnamed(index) => {
            return Err(err(
                &index,
                "only named struct fields are supported (use `name` not `.0`)",
            ))
        }
    };
    let def = l
        .globals
        .structs
        .get(name)
        .cloned()
        .ok_or_else(|| err(&f.base, format!("unknown struct `{name}`")))?;
    let Some(field) = def.fields.iter().find(|field| field.name == member) else {
        let known = def
            .fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(err(
            &f.member,
            format!("struct `{name}` has no field `{member}` (fields: {known})"),
        ));
    };
    Ok((
        base,
        offset + field.offset as i16,
        field.ty.clone(),
        mutable,
    ))
}

/// the type a place expression denotes, without lowering it: choosing between the
/// value path (an `Array<T>` view *is* a value) and the place path (a raw array is
/// storage) needs the type before any instructions are emitted
fn peek_type(l: &FnLower, e: &Expr) -> Option<Ty> {
    if let Some(ty) = references::peek(l, e) {
        return Some(ty);
    }
    match e {
        Expr::Lit(literal) if matches!(literal.lit, Lit::ByteStr(_)) => Some(Ty::ByteSlice),
        Expr::Reference(reference) if byte_slices::is_value(l, &reference.expr) => {
            Some(Ty::ByteSlice)
        }
        Expr::Paren(p) => peek_type(l, &p.expr),
        Expr::Call(call) => {
            if enum_values::is_conversion(call) {
                return enum_values::target(call, &l.globals.enums)
                    .ok()
                    .map(Ty::Enum);
            }
            let name = path_ident(&call.func).ok()?;
            let ty = &l.sigs.get(&name)?.ret;
            (matches!(ty, Ty::Enum(_) | Ty::Reference(..))
                || l.globals.checked && matches!(ty, Ty::Struct(_)))
            .then(|| ty.clone())
        }
        Expr::Struct(value) if l.globals.checked => {
            let name = value.path.get_ident()?.to_string();
            l.globals
                .structs
                .contains_key(&name)
                .then_some(Ty::Struct(name))
        }
        Expr::MethodCall(method) => {
            let call = value_methods::call(l, method)?;
            let name = path_ident(&call.func).ok()?;
            Some(l.sigs.get(&name)?.ret.clone())
        }
        Expr::Path(_) => {
            let Expr::Path(p) = e else { unreachable!() };
            if p.path.segments.len() == 2 {
                let enum_name = p.path.segments[0].ident.to_string();
                if l.globals.enums.contains_key(&enum_name) {
                    return Some(Ty::Enum(enum_name));
                }
            }
            let name = path_ident(e).ok()?;
            if let Some(info) = l.lookup(&name) {
                return Some(info.ty.clone());
            }
            if let Some((_, ty)) = l.globals.scalars.get(&name) {
                return Some(ty.clone());
            }
            if let Some((_, ty)) = l.globals.aggregates.get(&name) {
                return Some(ty.clone());
            }
            l.globals
                .arrays
                .get(&name)
                .map(|(_, elem, n)| Ty::Array(Box::new(elem.clone()), *n))
        }
        Expr::Field(f) => {
            let base = peek_type(l, &f.base)?;
            let Ty::Struct(name) = references::target(&base) else {
                return None;
            };
            let syn::Member::Named(ident) = &f.member else {
                return None;
            };
            let def = l.globals.structs.get(name)?;
            let member = ident.to_string();
            def.fields
                .iter()
                .find(|field| field.name == member)
                .map(|field| field.ty.clone())
        }
        Expr::Index(i) => match peek_type(l, &i.expr)? {
            Ty::ByteSlice => Some(Ty::U8),
            Ty::Array(elem, _) | Ty::ArrayRef(elem) => Some(*elem),
            _ => None,
        },
        _ => None,
    }
}

/// a struct element spans several words, so its index is scaled by the size
fn scaled_index(
    l: &mut FnLower,
    index: &Expr,
    size: u16,
    at: &impl syn::spanned::Spanned,
) -> Result<VReg, syn::Error> {
    let (off, off_ty) = expr(l, index)?.reg(l, index, "array index")?;
    if !matches!(off_ty, Ty::U16 | Ty::I16) {
        return Err(err(at, "array index must have type u16 or i16"));
    }
    if size == 1 {
        return Ok(off);
    }
    Ok(l.b.mul(crate::MulWindow::Low, off, crate::IntOperand::Imm(size)))
}

fn array_index_addr(
    l: &mut FnLower,
    index: &syn::ExprIndex,
) -> Result<(VReg, i16, Ty, bool), syn::Error> {
    // A plain `Array<T>` view is a value; an array *field* and a raw struct array
    // are places whose address is the base. The returned flag is the place's
    // mutability: a read ignores it, an assignment checks it.
    let place_base = matches!(index.expr.as_ref(), Expr::Field(_))
        || matches!(peek_type(l, &index.expr), Some(Ty::Array(..)));
    let (base, ty, mutable) = if place_base {
        let (b, off, ty, mutable) = place_addr_of(l, &index.expr)?;
        let base = if matches!(ty, Ty::ArrayRef(_)) {
            l.b.load_mem(b, off)
        } else {
            place_addr(l, b, off)
        };
        (base, ty, mutable)
    } else {
        let (base, ty) = expr(l, &index.expr)?.reg(l, &index.expr, "array index base")?;
        (base, ty, true)
    };
    let elem = match ty {
        Ty::ArrayRef(elem) => *elem,
        Ty::Array(elem, _) => *elem,
        _ => {
            return Err(err(
                &index.expr,
                "indexing requires Array<T>, an array field or a struct array",
            ))
        }
    };
    if let Expr::Lit(lit) = index.index.as_ref() {
        if let Lit::Int(value) = &lit.lit {
            if value.suffix().is_empty() {
                return Err(err(
                    &index.index,
                    "array index literals need an explicit u16 or i16 suffix",
                ));
            }
        }
    }
    if let Expr::Unary(unary) = index.index.as_ref() {
        if let Expr::Lit(lit) = unary.expr.as_ref() {
            if let Lit::Int(value) = &lit.lit {
                if value.suffix().is_empty() {
                    return Err(err(
                        &index.index,
                        "array index literals need an explicit u16 or i16 suffix",
                    ));
                }
            }
        }
    }
    let size = word_size(&elem, &l.globals.structs, &index.index)?;
    if let Some(off) = literal_mem_offset(&index.index)? {
        let scaled = i32::from(off)
            .checked_mul(i32::from(size))
            .and_then(|value| i16::try_from(value).ok())
            .ok_or_else(|| err(&index.index, "array offset out of range"))?;
        return Ok((base, scaled, elem, mutable));
    }
    let off = scaled_index(l, &index.index, size, &index.index)?;
    Ok((l.b.bin(BinOp::Add, base, off), 0, elem, mutable))
}

fn ensure_mutable_array_view(l: &FnLower, receiver: &Expr) -> Result<(), syn::Error> {
    if let Ok(name) = path_ident(receiver) {
        if let Some(info) = l.lookup(&name) {
            if !info.mutable {
                return Err(err(
                    receiver,
                    format!("`{name}` is not mutable (declare with `let mut`)"),
                ));
            }
        }
    }
    Ok(())
}

/// if as an expression: `if c { a } else { b }`
fn control_flow_value(l: &mut FnLower, e: &Expr) -> Result<Val, syn::Error> {
    let Expr::If(i) = e else { unreachable!() };
    let Some((_, else_e)) = &i.else_branch else {
        return Err(err(e, "if-expression needs an else branch"));
    };
    let then_b = l.b.raw_block(&[]);
    let else_b = l.b.raw_block(&[]);
    let join = l.b.raw_block(&[]);
    cond_lazy(l, &i.cond, then_b, else_b)?;
    l.b.enter_block(then_b);

    // then branch value
    let branch = if_expr_branch(l, &i.then_branch)?;
    let (tv, tt) = branch_register(l, branch, &i.then_branch)?;
    let r = l.b.new_var_typed_lanes(
        if tt.is_fpu() {
            crate::RegClass::Fpu
        } else {
            crate::RegClass::Gpr
        },
        tt.fpu_lanes(),
    );
    l.b.set(r, tv);
    l.b.mid_if_else(else_b, join);

    // else branch value
    let (ev, et) = match else_e.as_ref() {
        Expr::Block(b) => {
            let branch = if_expr_branch(l, &b.block)?;
            branch_register(l, branch, &b.block)?
        }
        Expr::If(_) => expr(l, else_e)?.reg(l, else_e, "else-if value")?,
        _ => {
            return Err(err(
                else_e,
                "if-expression branches must be blocks or else-if",
            ))
        }
    };
    // integer/FPU branches unify through unify_int; identical non-integer types
    // (bool, Ptr) unify with themselves
    let ty = unify_int(tt.clone(), et.clone())
        .or_else(|| (tt == et || references::compatible(&et, &tt)).then(|| tt.clone()))
        .or_else(|| references::compatible(&tt, &et).then(|| et.clone()))
        .ok_or_else(|| {
            err(
                e,
                format!(
                    "if-expression branches have different types: {} vs {}",
                    tt.display(),
                    et.display()
                ),
            )
        })?;
    l.b.set(r, ev);
    l.b.end_if_else(join);

    let v = l.b.get(r);
    l.b.set_line_hint(line_of(e));
    Ok(if ty == Ty::Unit {
        Val::Unit
    } else {
        Val::V(v, ty)
    })
}

fn branch_register(
    l: &mut FnLower,
    value: Val,
    at: &impl syn::spanned::Spanned,
) -> Result<(VReg, Ty), syn::Error> {
    match value {
        Val::Unit => Ok((l.b.load_imm(0), Ty::Unit)),
        value => value.reg(l, at, "branch value"),
    }
}

fn if_expr_branch(l: &mut FnLower, blk: &Block) -> Result<Val, syn::Error> {
    l.scopes.push(HashMap::new());
    l.scope_ends.push(end_line_of(blk));
    let result = (|| {
        let (statements, tail) = match blk.stmts.split_last() {
            Some((Stmt::Expr(tail), statements)) => (statements, Some(tail)),
            _ => (blk.stmts.as_slice(), None),
        };
        for statement in statements {
            stmt(l, statement)?;
            if l.dead {
                return Err(err(statement, "value block exits before its tail"));
            }
        }
        match tail {
            Some(tail) => {
                l.b.set_line_hint(line_of(tail));
                expr(l, tail)
            }
            None => Ok(Val::Unit),
        }
    })();
    l.scope_ends.pop();
    l.scopes.pop();
    result
}

// ---------------------------------------------------------------------------
// conditions
// ---------------------------------------------------------------------------

fn cond(l: &mut FnLower, e: &Expr) -> Result<BoolExpr, syn::Error> {
    match expr(l, e)? {
        Val::Bool(c) => Ok(c),
        // a stored bool is true when it is nonzero
        Val::V(v, Ty::Bool) => {
            let cmp = l.b.cmp(v, CmpRhs::Imm(0), CompareOp::NotEqual);
            Ok(BoolExpr::Cmp(cmp))
        }
        Val::V(_, ty) => Err(err(
            e,
            format!(
                "condition must be a boolean expression, got {} (compare something)",
                ty.display()
            ),
        )),
        Val::FnItem(_) => Err(err(e, "function used as a condition")),
        Val::Unit => Err(err(e, "unit used as a condition")),
        Val::Never => Err(err(e, "never used as a condition")),
    }
}

/// materialize a condition as a stored 0/1 bool: one comparison uses the ISA's
/// Boolean-producing form, `!` flips the low bit, and a compound condition becomes
/// a two-block diamond (which the diamond-conversion pass folds back into a
/// Boolean comparison when the shape allows).
fn bool_value(l: &mut FnLower, c: BoolExpr) -> VReg {
    match c {
        BoolExpr::Cmp(cmp) => match cmp.cond {
            CompareOp::Always => l.b.load_imm(1),
            CompareOp::Never => l.b.load_imm(0),
            _ => l.b.bool_value(cmp),
        },
        BoolExpr::Not(inner) => {
            let v = bool_value(l, *inner);
            let one = l.b.load_imm(1);
            l.b.bin(crate::BinOp::Xor, v, one)
        }
        c => {
            let r = l.b.new_var_typed(crate::RegClass::Gpr);
            let (else_b, join) = l.b.begin_if_else(c);
            let one = l.b.load_imm(1);
            l.b.set(r, one);
            l.b.mid_if_else(else_b, join);
            let zero = l.b.load_imm(0);
            l.b.set(r, zero);
            l.b.end_if_else(join);
            l.b.get(r)
        }
    }
}

fn compare(
    e: &Expr,
    op: SBinOp,
    lhs: VReg,
    lt: Ty,
    rhs: CmpRhs,
    rt: Ty,
    swapped: bool,
) -> Result<BoolExpr, syn::Error> {
    // fix32 comparisons use the scalar FPU CMP + the pending test; they are
    // always signed and have no immediate form.
    if lt.is_fpu() || rt.is_fpu() {
        if lt != Ty::Fix32 || rt != Ty::Fix32 {
            return Err(err(
                e,
                "FPU comparison is defined for fix32 scalars only; vectors have no comparison",
            ));
        }
        if let CmpRhs::Imm(_) = rhs {
            return Err(err(e, "fix32 comparisons do not take an immediate operand"));
        }
        let mut cond = compare_cond(&op, e)?;
        if swapped {
            cond = swapped_cond(cond);
        }
        return Ok(BoolExpr::Cmp(Cmp {
            lhs,
            rhs,
            cond,
            signed: true,
        }));
    }
    // a C-style enum compares by discriminant, equality only (spec §9d)
    if let (Ty::Enum(_), Ty::Enum(_)) = (&lt, &rt) {
        return Ok(BoolExpr::Cmp(Cmp {
            lhs,
            rhs,
            cond: compare_cond(&op, e)?,
            signed: false,
        }));
    }
    let signed = match unify_int(lt.clone(), rt.clone()) {
        Some(Ty::I16) => true,
        Some(t) if t.is_int() => false,
        _ if lt == Ty::Ptr && rt == Ty::Ptr => false,
        _ => {
            return Err(err(
                e,
                format!("cannot compare {} with {}", lt.display(), rt.display()),
            ))
        }
    };
    let mut cond = compare_cond(&op, e)?;
    if swapped {
        cond = swapped_cond(cond);
    }
    if matches!(
        op,
        SBinOp::Lt(_) | SBinOp::Le(_) | SBinOp::Gt(_) | SBinOp::Ge(_)
    ) && (lt == Ty::Ptr || rt == Ty::Ptr)
    {
        return Err(err(e, "ordered comparisons on pointers are not supported"));
    }
    Ok(BoolExpr::Cmp(Cmp {
        lhs,
        rhs,
        cond,
        signed,
    }))
}

/// the condition code for `rhs cond' lhs` when `lhs cond rhs` was written:
/// `a < b` becomes `b > a`, `a <= b` becomes `b >= a`, and so on. This is the
/// operand-swap mapping, not the logical negation (`CompareOp::invert`).
fn swapped_cond(cond: CompareOp) -> CompareOp {
    match cond {
        CompareOp::Equal => CompareOp::Equal,
        CompareOp::NotEqual => CompareOp::NotEqual,
        CompareOp::Less => CompareOp::Greater,
        CompareOp::LessEqual => CompareOp::GreaterEqual,
        CompareOp::Greater => CompareOp::Less,
        CompareOp::GreaterEqual => CompareOp::LessEqual,
        CompareOp::Never | CompareOp::Always => cond,
    }
}

fn compare_cond(op: &SBinOp, e: &Expr) -> Result<CompareOp, syn::Error> {
    Ok(match op {
        SBinOp::Lt(_) => CompareOp::Less,
        SBinOp::Le(_) => CompareOp::LessEqual,
        SBinOp::Gt(_) => CompareOp::Greater,
        SBinOp::Ge(_) => CompareOp::GreaterEqual,
        SBinOp::Eq(_) => CompareOp::Equal,
        SBinOp::Ne(_) => CompareOp::NotEqual,
        _ => return Err(err(e, "unsupported comparison operator")),
    })
}

/// lower a condition into a branch cascade to `t`/`f`, evaluating each
/// comparison exactly where the cascade reaches it — true short-circuit for
/// side effects (calls inside conditions run only when reached)
fn cond_lazy(l: &mut FnLower, e: &Expr, t: BlockId, f: BlockId) -> Result<(), syn::Error> {
    match e {
        Expr::Paren(p) => cond_lazy(l, &p.expr, t, f),
        Expr::Binary(b) => match b.op {
            SBinOp::And(_) => {
                let m = l.b.raw_block(&[]);
                l.b.set_block_line(m, line_of(&b.op));
                cond_lazy(l, &b.left, m, f)?;
                l.b.enter_block(m);
                cond_lazy(l, &b.right, t, f)
            }
            SBinOp::Or(_) => {
                let m = l.b.raw_block(&[]);
                l.b.set_block_line(m, line_of(&b.op));
                cond_lazy(l, &b.left, t, m)?;
                l.b.enter_block(m);
                cond_lazy(l, &b.right, t, f)
            }
            _ => {
                // a comparison: evaluate its operands right here, then branch
                let c = cond(l, e)?;
                let BoolExpr::Cmp(cmp) = c else {
                    return Err(err(e, "condition must be a boolean expression"));
                };
                l.b.br(cmp, t, f);
                Ok(())
            }
        },
        Expr::Unary(u) if matches!(u.op, SUnOp::Not(_)) => cond_lazy(l, &u.expr, f, t),
        Expr::Lit(lit) => match &lit.lit {
            Lit::Bool(b) => {
                // Keep both CFG edges while lowering: an unreachable RHS may
                // still refer to earlier SSA locals. Constant folding removes
                // the impossible edge after all blocks have been constructed.
                let BoolExpr::Cmp(cmp) = (if b.value { true_cond(l) } else { false_cond(l) })
                else {
                    unreachable!()
                };
                l.b.br(cmp, t, f);
                Ok(())
            }
            _ => Err(err(
                e,
                "condition must be a boolean expression (compare something)",
            )),
        },
        _ => {
            // a plain expression: a stored bool branches on "nonzero", everything
            // else gets the eager checker's precise message
            match expr(l, e)? {
                Val::V(v, Ty::Bool) => {
                    let cmp = l.b.cmp(v, CmpRhs::Imm(0), CompareOp::NotEqual);
                    l.b.br(cmp, t, f);
                    Ok(())
                }
                Val::Bool(c) => {
                    let BoolExpr::Cmp(cmp) = c else {
                        return Err(err(e, "condition must be a boolean expression"));
                    };
                    l.b.br(cmp, t, f);
                    Ok(())
                }
                Val::V(_, ty) => Err(err(
                    e,
                    format!(
                        "condition must be a boolean expression, got {} (compare something)",
                        ty.display()
                    ),
                )),
                Val::FnItem(_) => Err(err(e, "function used as a condition")),
                Val::Unit => Err(err(e, "unit used as a condition")),
                Val::Never => Err(err(e, "never used as a condition")),
            }
        }
    }
}

fn true_cond(l: &mut FnLower) -> BoolExpr {
    let zero = l.b.load_imm(0);
    BoolExpr::Cmp(Cmp {
        lhs: zero,
        rhs: CmpRhs::Imm(0),
        cond: CompareOp::Equal,
        signed: false,
    })
}
fn false_cond(l: &mut FnLower) -> BoolExpr {
    let zero = l.b.load_imm(0);
    BoolExpr::Cmp(Cmp {
        lhs: zero,
        rhs: CmpRhs::Imm(0),
        cond: CompareOp::NotEqual,
        signed: false,
    })
}

// ---------------------------------------------------------------------------
// calls and intrinsics
// ---------------------------------------------------------------------------

/// Read a one-word aggregate at the argument's evaluation point. Direct calls
/// and single-field constructors need no caller-frame snapshot.
fn aggregate_word_value(l: &mut FnLower, e: &Expr, ty: &Ty) -> Result<VReg, syn::Error> {
    match e {
        Expr::Paren(paren) => return aggregate_word_value(l, &paren.expr, ty),
        Expr::MethodCall(method) => {
            if let Some(call) = value_methods::call(l, method) {
                return aggregate_word_value(l, &Expr::Call(call), ty);
            }
        }
        Expr::Call(call) => {
            if let Expr::Path(path) = call.func.as_ref() {
                if let Some((name, sig)) = path.path.get_ident().and_then(|name| {
                    let name = name.to_string();
                    l.sigs.get(&name).cloned().map(|sig| (name, sig))
                }) {
                    if sig.ret == *ty {
                        check_unsafe_call(l, call, &sig)?;
                        let preserve = temporaries::carries_address(ty, &l.globals.structs);
                        return temporaries::scope(l, preserve, |l| {
                            let args = call_arg_values(l, call)?;
                            let types: Vec<_> = args.iter().map(|(_, ty)| ty.clone()).collect();
                            check_call_args(call, &sig.params, &types, &name)?;
                            let registers: Vec<_> = args.iter().map(|(value, _)| *value).collect();
                            Ok(l.b.call(intern(&name), &registers, 1)[0])
                        });
                    }
                }
            }
        }
        Expr::Struct(value) if value.rest.is_none() && value.fields.len() == 1 => {
            if let Ty::Struct(name) = ty {
                let def = l.globals.structs[name].clone();
                if value.path.is_ident(name) && def.fields.len() == 1 {
                    let field = &def.fields[0];
                    let initializer = &value.fields[0];
                    if matches!(&initializer.member, syn::Member::Named(name) if *name == field.name)
                    {
                        if is_aggregate(&field.ty) {
                            return aggregate_word_value(l, &initializer.expr, &field.ty);
                        }
                        let (value, from) =
                            expr(l, &initializer.expr)?.reg(l, e, "struct field")?;
                        return Ok(coerce(l, value, &from, &field.ty, e)?.0);
                    }
                }
            }
        }
        Expr::Path(_) | Expr::Field(_) | Expr::Index(_) => {
            let (base, offset, actual, _) = place_addr_of(l, e)?;
            if actual != *ty {
                return Err(err(
                    e,
                    format!("expected {}, got {}", ty.display(), actual.display()),
                ));
            }
            return Ok(l.b.load_mem(base, offset));
        }
        _ => {}
    }
    temporaries::scope(l, false, |l| {
        let slot = temporaries::allocate(
            l,
            1,
            e,
            "aggregate value exceeds the 16-bit local frame address range",
        )?;
        let destination = l.b.addr_of_local(slot);
        init_aggregate_at(l, destination, ty, e)?;
        Ok(l.b.load_mem(destination, 0))
    })
}

/// lower a call's arguments to (register, type) pairs, materializing function
/// items passed as fn pointers
fn call_arg_values(l: &mut FnLower, call: &syn::ExprCall) -> Result<Vec<(VReg, Ty)>, syn::Error> {
    let parameters = match call.func.as_ref() {
        Expr::Path(path) => path.path.get_ident().and_then(|name| {
            let name = name.to_string();
            l.sigs.get(&name).map(|sig| sig.params.clone()).or_else(|| {
                let info = l.lookup(&name)?;
                let Ty::FnPtr { params, .. } = &info.ty else {
                    return None;
                };
                Some(params.clone())
            })
        }),
        _ => None,
    };
    call.args
        .iter()
        .enumerate()
        .map(|(index, a)| {
            if let Some(ty) = parameters
                .as_ref()
                .and_then(|params| params.get(index))
                .filter(|ty| is_aggregate(ty))
            {
                if word_aggregate(ty, &l.globals.structs) {
                    return Ok((aggregate_word_value(l, a, ty)?, ty.clone()));
                }
                // Snapshot each value before evaluating the following argument.
                // Copying at callee entry would expose later argument side effects.
                let size = aggregate_size(ty, &l.globals.structs, a)?;
                let slot = temporaries::allocate(
                    l,
                    size,
                    a,
                    "aggregate argument storage exceeds the 16-bit local frame address range",
                )?;
                let destination = l.b.addr_of_local(slot);
                init_aggregate_at(l, destination, ty, a)?;
                return Ok((destination, ty.clone()));
            }
            match expr(l, a)? {
                Val::FnItem(fname) => {
                    let sig = l
                        .sigs
                        .get(fname)
                        .cloned()
                        .ok_or_else(|| err(a, format!("undefined function `{fname}`")))?;
                    let v = l.b.load_func_addr(fname);
                    Ok((
                        v,
                        Ty::FnPtr {
                            params: sig.params,
                            ret: Box::new(sig.ret),
                        },
                    ))
                }
                val => val.reg(l, a, "argument"),
            }
        })
        .collect::<Result<_, _>>()
}

fn check_unsafe_call(l: &mut FnLower, call: &syn::ExprCall, sig: &Sig) -> Result<(), syn::Error> {
    if sig.unsafe_call {
        if l.unsafe_depth == 0 {
            return Err(err(call, "unsafe function call requires an unsafe block"));
        }
        l.unsafe_ops += 1;
    }
    Ok(())
}

fn call_expr(l: &mut FnLower, call: &syn::ExprCall) -> Result<Val, syn::Error> {
    // This generated view is an argument of the enclosing method. Its fresh
    // receiver must survive through that method, not just this intrinsic.
    if matches!(call.func.as_ref(), Expr::Path(path) if path.path.is_ident("__rcc_value_view")) {
        return call_expr_inner(l, call);
    }
    let mark = l.temporaries.len();
    let result = call_expr_inner(l, call);
    let preserve = matches!(&result, Ok(Val::V(_, ty)) if temporaries::carries_address(ty, &l.globals.structs));
    temporaries::finish(l, mark, preserve);
    result
}

fn call_expr_inner(l: &mut FnLower, call: &syn::ExprCall) -> Result<Val, syn::Error> {
    let Expr::Path(p) = call.func.as_ref() else {
        return Err(err(&call.func, "unsupported callee"));
    };
    // intrinsic or fn-item path (possibly qualified like Ptr::from_addr)
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    if segs == ["Ptr", "from_addr"] {
        let (v, _) = exactly_args(l, &call.args, call, 1, "Ptr::from_addr")?[0]
            .clone()
            .reg(l, &call.args[0], "Ptr::from_addr")?;
        let (v, _) = coerce(l, v, &Ty::U16, &Ty::U16, &call.args[0])?;
        return Ok(Val::V(v, Ty::Ptr));
    }
    if segs.len() == 2 && matches!(segs[0].as_str(), "fix32" | "vec2" | "vec3" | "vec4") {
        return fpu_associated_call(l, &segs[0], &segs[1], call);
    }
    if segs.len() != 1 {
        return Err(err(&p, "unsupported path"));
    }
    let name = &segs[0];

    if matches!(name.as_str(), "dcache_line_copy" | "dcache_clean_line") {
        if l.unsafe_depth == 0 {
            return Err(err(call, format!("{name} requires an unsafe block")));
        }
        l.unsafe_ops += 1;
    }

    if enum_values::is_conversion(call) {
        return enum_values::lower(l, call);
    }

    // intrinsics with non-value arguments must be handled before generic arg
    // evaluation (assert takes a condition, addr_of takes a reference)
    match name.as_str() {
        "addr_of" => {
            if call.args.len() != 1 {
                return Err(err(call, "addr_of(&x) takes 1 argument"));
            }
            let Expr::Reference(r) = &call.args[0] else {
                return Err(err(
                    &call.args[0],
                    "addr_of expects a reference: addr_of(&x)",
                ));
            };
            let (base, offset, _, _) = place_addr_of(l, &r.expr)?;
            return Ok(Val::V(place_addr(l, base, offset), Ty::Ptr));
        }
        // the address of one value as a typed view: `view_of(&mut p)` for a struct or
        // scalar place (a Buf uses `.as_array()`)
        "view_of" | "__rcc_value_view" => {
            if call.args.len() != 1 {
                return Err(err(call, "view_of(&mut x) takes 1 argument"));
            }
            let Expr::Reference(r) = &call.args[0] else {
                return Err(err(
                    &call.args[0],
                    "view_of expects a mutable reference: view_of(&mut x)",
                ));
            };
            if r.mutability.is_none() && name == "view_of" {
                return Err(err(
                    &call.args[0],
                    "view_of expects a mutable reference: view_of(&mut x)",
                ));
            }
            if name == "__rcc_value_view" && value_methods::is_value_temporary(l, &r.expr) {
                // Checked value methods may borrow a fresh temporary. Its storage
                // lasts through the enclosing method and is initialized before later args.
                // The public view_of intrinsic still requires an existing place.
                let ty = peek_type(l, &r.expr).expect("recognized value receiver");
                let size = word_size(&ty, &l.globals.structs, &r.expr)?;
                let slot = temporaries::allocate(
                    l,
                    size,
                    &r.expr,
                    "value receiver exceeds the 16-bit local frame address range",
                )?;
                if is_aggregate(&ty) {
                    let destination = l.b.addr_of_local(slot);
                    init_aggregate_at(l, destination, &ty, &r.expr)?;
                } else {
                    let (value, _) = expr(l, &r.expr)?.reg(l, &r.expr, "enum receiver")?;
                    l.b.store_local(slot, value);
                }
                return Ok(Val::V(l.b.addr_of_local(slot), Ty::ArrayRef(Box::new(ty))));
            }
            let (base, offset, ty, mutable) = place_addr_of(l, &r.expr)?;
            if !mutable && r.mutability.is_some() {
                return Err(err(
                    &r.expr,
                    "view_of needs a mutable place (declare it with `let mut`)",
                ));
            }
            match ty {
                Ty::Array(..) => {
                    return Err(err(
                        &r.expr,
                        "use `buf.as_array()` for a Buf; view_of takes one value",
                    ))
                }
                Ty::ArrayRef(_) => return Err(err(&r.expr, "that expression is already a view")),
                _ => {}
            }
            let addr = place_addr(l, base, offset);
            return Ok(Val::V(addr, Ty::ArrayRef(Box::new(ty))));
        }
        "assert" => {
            if call.args.len() != 2 {
                return Err(err(call, "assert(cond, sig) takes 2 arguments"));
            }
            let (sig_v, _) = expr(l, &call.args[1])?.reg(l, &call.args[1], "assert signal")?;
            let fail = l.b.raw_block(&[]);
            let join = l.b.raw_block(&[]);
            cond_lazy(l, &call.args[0], join, fail)?;
            l.b.enter_block(fail);
            l.b.halt(sig_v);
            l.b.end_if(join);
            return Ok(Val::Unit);
        }
        "read_dseg_page" => {
            if call.args.len() != 1 {
                return Err(err(call, "read_dseg_page(index) takes 1 argument"));
            }
            let index = constant_below(&call.args[0], "DSEG page index", 4, l.consts)?;
            return Ok(Val::V(
                l.b.mfsr(crate::SpecialReg::DsegPage(index)),
                Ty::U16,
            ));
        }
        "write_dseg_page" => {
            if call.args.len() != 2 {
                return Err(err(call, "write_dseg_page(index, page) takes 2 arguments"));
            }
            let index = constant_below(&call.args[0], "DSEG page index", 4, l.consts)?;
            if l.unsafe_depth == 0 {
                return Err(err(call, "write_dseg_page requires unsafe"));
            }
            l.unsafe_ops += 1;
            if let Ok(value) = const_eval(&call.args[1], l.consts) {
                if value > 255 {
                    return Err(err(&call.args[1], "DSEG physical page must fit eight bits"));
                }
            }
            let (value, from) = expr(l, &call.args[1])?.reg(l, &call.args[1], "DSEG page")?;
            let (value, _) = coerce(l, value, &from, &Ty::U16, &call.args[1])?;
            l.b.mtsr_dseg_page(index, value);
            return Ok(Val::Unit);
        }
        "dev_recv" => {
            if call.args.len() != 2 {
                return Err(err(call, "dev_recv(dev, ch) takes 2 arguments"));
            }
            let device = constant_below(&call.args[0], "device index", 8, l.consts)?;
            let channel = constant_below(&call.args[1], "channel", 16, l.consts)?;
            return Ok(Val::V(l.b.dev_recv(device, channel), Ty::U16));
        }
        "dev_send" => {
            if call.args.len() != 3 {
                return Err(err(call, "dev_send(dev, ch, value) takes 3 arguments"));
            }
            let device = constant_below(&call.args[0], "device index", 8, l.consts)?;
            let channel = constant_below(&call.args[1], "channel", 16, l.consts)?;
            let (value, from) = expr(l, &call.args[2])?.reg(l, &call.args[2], "device value")?;
            let (value, _) = coerce(l, value, &from, &Ty::U16, &call.args[2])?;
            l.b.dev_send(device, channel, value);
            return Ok(Val::Unit);
        }
        "signal" => {
            if call.args.len() != 2 {
                return Err(err(call, "signal(type, value) takes 2 arguments"));
            }
            let signal_type = constant_u8(&call.args[0], "signal type", l.consts)?;
            if !(1..=15).contains(&signal_type) {
                return Err(err(
                    &call.args[0],
                    "signal type must be a compile-time constant in 1..=15",
                ));
            }
            let (value, from) = expr(l, &call.args[1])?.reg(l, &call.args[1], "signal value")?;
            let (value, _) = coerce(l, value, &from, &Ty::U16, &call.args[1])?;
            l.b.signal(signal_type, value);
            return Ok(Val::Unit);
        }
        _ => {}
    }

    // remaining calls take plain value arguments; function items passed as fn
    // pointer arguments are materialized to their address inline
    let args: Vec<(VReg, Ty)> = call_arg_values(l, call)?;
    if name.as_str() == "halt" {
        if args.len() != 1 {
            return Err(err(call, "halt(x) takes 1 argument"));
        }
        let v = args[0].0;
        l.b.halt(v);
        l.dead = true;
        return Ok(Val::Never);
    }
    if name.as_str() == "mtsr_dseg" {
        if args.len() != 1 {
            return Err(err(call, "mtsr_dseg(v) takes 1 argument"));
        }
        let (v, from) = &args[0];
        let (v, _) = coerce(l, *v, from, &Ty::U16, &call.args[0])?;
        l.b.mtsr_dseg(v);
        return Ok(Val::Unit);
    }
    if name.as_str() == "dcache_invalidate_all" {
        if !args.is_empty() {
            return Err(err(call, "dcache_invalidate_all() takes no arguments"));
        }
        l.b.dcache_invalidate_all();
        return Ok(Val::V(l.b.dev_recv(0, 5), Ty::U16));
    }
    if name.as_str() == "dcache_clean_all" {
        if !args.is_empty() {
            return Err(err(call, "dcache_clean_all() takes no arguments"));
        }
        let zero = l.b.load_imm(0);
        l.b.dev_send(0, 4, zero);
        return Ok(Val::V(l.b.dev_recv(0, 5), Ty::U16));
    }
    if name.as_str() == "dcache_line_copy" {
        if args.len() != 2 {
            return Err(err(
                call,
                "dcache_line_copy(source, destination) takes 2 arguments",
            ));
        }
        let (source, from) = &args[0];
        let (source, _) = coerce(l, *source, from, &Ty::Ptr, &call.args[0])?;
        let (destination, from) = &args[1];
        let (destination, _) = coerce(l, *destination, from, &Ty::Ptr, &call.args[1])?;
        l.b.dcache_line_copy(source, destination);
        return Ok(Val::Unit);
    }
    if name.as_str() == "dcache_clean_line" {
        if args.len() != 1 {
            return Err(err(call, "dcache_clean_line(address) takes 1 argument"));
        }
        let (address, from) = &args[0];
        let (address, _) = coerce(l, *address, from, &Ty::Ptr, &call.args[0])?;
        l.b.dcache_clean_line(address);
        return Ok(Val::Unit);
    }
    if name.as_str() == "dcache_wait" {
        if !args.is_empty() {
            return Err(err(call, "dcache_wait() takes no arguments"));
        }
        l.b.dcache_wait();
        return Ok(Val::Unit);
    }
    if name.as_str() == "icache_invalidate_delayed_and_jump" {
        if args.len() != 2 {
            return Err(err(
                call,
                "icache_invalidate_delayed_and_jump(cseg, target) takes 2 arguments",
            ));
        }
        let (cseg, from) = &args[0];
        let (cseg, _) = coerce(l, *cseg, from, &Ty::U16, &call.args[0])?;
        let (target, from) = &args[1];
        let (target, _) = coerce(l, *target, from, &Ty::U16, &call.args[1])?;
        l.b.icache_invalidate_delayed_and_jump(cseg, target);
        l.dead = true;
        return Ok(Val::Never);
    }
    if name.as_str() == "jseg" {
        if args.len() != 2 {
            return Err(err(call, "jseg(cseg, target) takes 2 arguments"));
        }
        let (cseg, from) = &args[0];
        let (cseg, _) = coerce(l, *cseg, from, &Ty::U16, &call.args[0])?;
        let (target, from) = &args[1];
        let (target, _) = coerce(l, *target, from, &Ty::U16, &call.args[1])?;
        l.b.jseg(cseg, target);
        // control never returns; terminate the block with an unreachable halt
        let zero = l.b.load_imm(0);
        l.b.halt(zero);
        l.dead = true;
        return Ok(Val::Never);
    }
    if name.as_str() == "fdot" {
        if args.len() != 2 {
            return Err(err(call, "fdot(a, b) takes 2 arguments"));
        }
        let (a, at) = &args[0];
        let (b, bt) = &args[1];
        if !at.is_vector() || at != bt {
            return Err(err(
                call,
                "fdot takes two vectors of the same type (vec2, vec3 or vec4)",
            ));
        }
        return Ok(Val::V(l.b.fpu_dot_store(*a, *b), Ty::Fix32));
    }
    if let Some(window) = FpuMulWindow::from_intrinsic(name) {
        if args.len() != 2 {
            return Err(err(call, format!("{name}(a, b) takes 2 arguments")));
        }
        let (a, at) = &args[0];
        let (b, bt) = &args[1];
        let (a, _) = coerce(l, *a, at, &Ty::Fix32, &call.args[0])?;
        let (b, _) = coerce(l, *b, bt, &Ty::Fix32, &call.args[1])?;
        return Ok(Val::V(
            l.b.fpu_bin(FpuScalarBinOp::Mul(window), a, b),
            Ty::Fix32,
        ));
    }
    if matches!(
        name.as_str(),
        "frcp" | "frsqrt" | "fsin" | "fcos" | "fsincos"
    ) {
        if args.len() != 1 {
            return Err(err(call, format!("{name}(x) takes 1 argument")));
        }
        let (v, from) = &args[0];
        let (v, _) = coerce(l, *v, from, &Ty::Fix32, &call.args[0])?;
        let (op, lanes, ty) = match name.as_str() {
            "frcp" => (FpuSpecialOp::Rcp, 1, Ty::Fix32),
            "frsqrt" => (FpuSpecialOp::Rsqrt, 1, Ty::Fix32),
            "fsin" => (FpuSpecialOp::Sin, 1, Ty::Fix32),
            "fcos" => (FpuSpecialOp::Cos, 1, Ty::Fix32),
            _ => (FpuSpecialOp::SinCos, 2, Ty::Vec2),
        };
        return Ok(Val::V(l.b.fpu_special(op, v, lanes), ty));
    }
    if matches!(
        name.as_str(),
        "v3_length2"
            | "v3_normalize"
            | "v3_distance_gt"
            | "v3_length2_checked"
            | "v3_normalize_checked"
            | "v3_distance_gt_checked"
    ) {
        return geometry_call(l, name, call, &args);
    }
    if matches!(name.as_str(), "cnt1" | "log2") {
        if args.len() != 1 {
            return Err(err(call, format!("{name}(x) takes 1 argument")));
        }
        let (v, from) = &args[0];
        let (v, _) = coerce(l, *v, from, &Ty::U16, &call.args[0])?;
        let op = if name == "cnt1" {
            UnOp::Cnt1
        } else {
            UnOp::Log2
        };
        return Ok(Val::V(l.b.un(op, v), Ty::U16));
    }
    if matches!(name.as_str(), "mul8" | "mul16") {
        if args.len() != 2 {
            return Err(err(call, format!("{name}(a, b) takes 2 arguments")));
        }
        let (a, from) = &args[0];
        let (a, _) = coerce(l, *a, from, &Ty::U16, &call.args[0])?;
        let (b, from) = &args[1];
        let (b, _) = coerce(l, *b, from, &Ty::U16, &call.args[1])?;
        let window = if name == "mul8" {
            crate::MulWindow::Shift8
        } else {
            crate::MulWindow::Shift16
        };
        return Ok(Val::V(
            l.b.mul(window, a, crate::IntOperand::Reg(b)),
            Ty::U16,
        ));
    }
    if matches!(name.as_str(), "sextb" | "clz") {
        if args.len() != 1 {
            return Err(err(call, format!("{name}(x) takes 1 argument")));
        }
        let (v, from) = &args[0];
        let (v, _) = coerce(l, *v, from, &Ty::U16, &call.args[0])?;
        return Ok(match name.as_str() {
            "sextb" => Val::V(l.b.un(UnOp::Sextb, v), Ty::I16),
            _ => Val::V(l.b.un(UnOp::Clz, v), Ty::U16),
        });
    }
    if matches!(name.as_str(), "read_cseg" | "read_dseg") {
        if !args.is_empty() {
            return Err(err(call, format!("{name}() takes no arguments")));
        }
        let sr = if name == "read_cseg" {
            crate::SpecialReg::Cseg
        } else {
            crate::SpecialReg::Dseg
        };
        return Ok(Val::V(l.b.mfsr(sr), Ty::U16));
    }

    // direct or indirect call
    let arg_vregs: Vec<VReg> = args.iter().map(|(v, _)| *v).collect();
    let arg_tys: Vec<Ty> = args.iter().map(|(_, t)| t.clone()).collect();
    if let Some(sig) = l.sigs.get(name).cloned() {
        check_unsafe_call(l, call, &sig)?;
        check_call_args(call, &sig.params, &arg_tys, name)?;
        if is_aggregate(&sig.ret) {
            return Err(err(
                call,
                "a function returning an aggregate writes through a hidden destination pointer, so \
                 it must be bound (`let x = f(..)`), assigned, or returned directly (spec §14)",
            ));
        }
        let n_rets = if sig.ret == Ty::Unit { 0 } else { 1 };
        let rets = l.b.call(intern(name), &arg_vregs, n_rets);
        if sig.ret.is_fpu() {
            l.b.set_vreg_class(rets[0], crate::RegClass::Fpu);
            l.b.set_vreg_lanes(rets[0], sig.ret.fpu_lanes());
        }
        return Ok(match n_rets {
            0 => Val::Unit,
            _ => Val::V(rets[0], sig.ret),
        });
    }
    if let Some(info) = l.lookup(name) {
        let Ty::FnPtr { params, ret } = info.ty.clone() else {
            return Err(err(call, format!("`{name}` is not callable")));
        };
        check_call_args(call, &params, &arg_tys, name)?;
        let addr = {
            let kind = info.kind.clone();
            l.read_var(&kind)
        };
        let n_rets = if *ret == Ty::Unit { 0 } else { 1 };
        let rets = l.b.call_ptr(addr, &arg_vregs, n_rets);
        if ret.is_fpu() {
            l.b.set_vreg_class(rets[0], crate::RegClass::Fpu);
            l.b.set_vreg_lanes(rets[0], ret.fpu_lanes());
        }
        return Ok(match n_rets {
            0 => Val::Unit,
            _ => Val::V(rets[0], *ret),
        });
    }
    Err(err(&p, format!("undefined function `{name}`")))
}

fn constant_u8(
    expression: &Expr,
    name: &str,
    consts: &HashMap<String, (u16, Ty)>,
) -> Result<u8, syn::Error> {
    u8::try_from(const_eval(expression, consts)?)
        .map_err(|_| err(expression, format!("{name} must be from 0 through 255")))
}

/// a compile-time constant that must be strictly below `limit`, so an invalid
/// device/channel/type argument is a source diagnostic rather than a lowering
/// panic
fn constant_below(
    expression: &Expr,
    name: &str,
    limit: u8,
    consts: &HashMap<String, (u16, Ty)>,
) -> Result<u8, syn::Error> {
    let value = constant_u8(expression, name, consts)?;
    if value < limit {
        Ok(value)
    } else {
        Err(err(
            expression,
            format!("{name} {value} is outside 0..={}", limit - 1),
        ))
    }
}

// ---------------------------------------------------------------------------
// FPU (fix32/vec2/vec3/vec4) operations
// ---------------------------------------------------------------------------

/// Lowers the v3 geometry library onto the existing FPU v2 scalar/vector
/// instructions (no new opcodes). The release helpers emit no checks at all;
/// the `_checked` variants prepend the small-range preconditions and `halt`
/// with a fixed signal on a violation.
fn geometry_call(
    l: &mut FnLower,
    name: &str,
    call: &syn::ExprCall,
    args: &[(VReg, Ty)],
) -> Result<Val, syn::Error> {
    use crate::dsl_rt::{
        V3_DISTANCE_GT_CHECKED_DIFFERENCE_HALT, V3_DISTANCE_GT_CHECKED_INPUT_HALT,
        V3_GEOMETRY_COMPONENT_LIMIT_Q16, V3_GEOMETRY_DISTANCE_INPUT_MAX_Q16,
        V3_GEOMETRY_DISTANCE_INPUT_MIN_Q16, V3_LENGTH2_CHECKED_HALT, V3_NORMALIZE_CHECKED_HALT,
    };
    match name {
        "v3_length2" | "v3_length2_checked" | "v3_normalize" | "v3_normalize_checked" => {
            if args.len() != 1 {
                return Err(err(call, format!("{name}(v) takes 1 argument")));
            }
            let (v, from) = &args[0];
            let (v, _) = coerce(l, *v, from, &Ty::Vec3, &call.args[0])?;
            if name.ends_with("_checked") {
                let signal = if name == "v3_length2_checked" {
                    V3_LENGTH2_CHECKED_HALT
                } else {
                    V3_NORMALIZE_CHECKED_HALT
                };
                require_vec_range(
                    l,
                    v,
                    -V3_GEOMETRY_COMPONENT_LIMIT_Q16,
                    V3_GEOMETRY_COMPONENT_LIMIT_Q16,
                    signal,
                );
            }
            if name.starts_with("v3_length2") {
                Ok(Val::V(l.b.fpu_dot_store(v, v), Ty::Fix32))
            } else {
                let squared = l.b.fpu_dot_store(v, v);
                // `RSQRT(0) == 0`, so a zero vector normalizes to zero.
                let inverse = l.b.fpu_special(FpuSpecialOp::Rsqrt, squared, 1);
                Ok(Val::V(l.b.fpu_vec_muls(v, inverse, 3), Ty::Vec3))
            }
        }
        "v3_distance_gt" | "v3_distance_gt_checked" => {
            if args.len() != 3 {
                return Err(err(
                    call,
                    "v3_distance_gt(a, b, threshold) takes 3 arguments",
                ));
            }
            let (a, a_from) = &args[0];
            let (a, _) = coerce(l, *a, a_from, &Ty::Vec3, &call.args[0])?;
            let (b, b_from) = &args[1];
            let (b, _) = coerce(l, *b, b_from, &Ty::Vec3, &call.args[1])?;
            let (threshold, t_from) = &args[2];
            let (threshold, _) = coerce(l, *threshold, t_from, &Ty::Fix32, &call.args[2])?;
            if name.ends_with("_checked") {
                // The input bound keeps the raw subtraction from overflowing.
                for vector in [a, b] {
                    require_vec_range(
                        l,
                        vector,
                        V3_GEOMETRY_DISTANCE_INPUT_MIN_Q16,
                        V3_GEOMETRY_DISTANCE_INPUT_MAX_Q16,
                        V3_DISTANCE_GT_CHECKED_INPUT_HALT,
                    );
                }
            }
            let difference = l.b.fpu_vec_bin(FpuBinOp::Sub, a, b, 3);
            if name.ends_with("_checked") {
                require_vec_range(
                    l,
                    difference,
                    -V3_GEOMETRY_COMPONENT_LIMIT_Q16,
                    V3_GEOMETRY_COMPONENT_LIMIT_Q16,
                    V3_DISTANCE_GT_CHECKED_DIFFERENCE_HALT,
                );
            }
            let squared = l.b.fpu_dot_store(difference, difference);
            // Approximate `sqrt(s)` as `s * rsqrt(s)`; `RSQRT(0) == 0`.
            let inverse = l.b.fpu_special(FpuSpecialOp::Rsqrt, squared, 1);
            let distance = l.b.fpu_bin(FpuBinOp::Mul, squared, inverse);
            Ok(Val::Bool(BoolExpr::Cmp(Cmp {
                lhs: distance,
                rhs: CmpRhs::Reg(threshold),
                cond: CompareOp::Greater,
                signed: true,
            })))
        }
        _ => unreachable!("geometry_call only handles the v3 geometry family"),
    }
}

/// Materializes a Q16.16 constant into an F register through the raw-half
/// bridge (`ILO2F`/`IHI2F`), the only way to build a value that does not fit
/// the signed 16-bit `I16TOF` bridge.
fn fpu_const(l: &mut FnLower, value: i32) -> VReg {
    let lo = l.b.load_imm(value as u16);
    let hi = l.b.load_imm((value >> 16) as u16);
    let partial = l.b.fpu_from_lo(lo);
    l.b.fpu_from_hi(partial, hi)
}

/// Emits a range guard: unless every lane of `vector` is inclusively within
/// `[min, max]` (raw Q16.16), the failure path `halt`s with `signal`. The
/// success path continues in a fresh join block. This is the only control flow
/// the `_checked` geometry helpers add; the release helpers never call it.
fn require_vec_range(l: &mut FnLower, vector: VReg, min: i32, max: i32, signal: u16) {
    let min_reg = fpu_const(l, min);
    let max_reg = fpu_const(l, max);
    let mut in_range: Option<BoolExpr> = None;
    for lane in 0..3u8 {
        let component = l.b.fpu_vec_lane(vector, lane);
        let above_min = BoolExpr::Cmp(Cmp {
            lhs: component,
            rhs: CmpRhs::Reg(min_reg),
            cond: CompareOp::GreaterEqual,
            signed: true,
        });
        let below_max = BoolExpr::Cmp(Cmp {
            lhs: component,
            rhs: CmpRhs::Reg(max_reg),
            cond: CompareOp::LessEqual,
            signed: true,
        });
        let lane_ok = BoolExpr::And(Box::new(above_min), Box::new(below_max));
        in_range = Some(match in_range {
            Some(acc) => BoolExpr::And(Box::new(acc), Box::new(lane_ok)),
            None => lane_ok,
        });
    }
    let violation = BoolExpr::Not(Box::new(in_range.expect("three lanes")));
    let signal_reg = l.b.load_imm(signal);
    let join = l.b.begin_if(violation);
    l.b.halt(signal_reg);
    l.b.end_if(join);
}

/// fix32::/vec2::/vec3::/vec4:: associated functions, including vector
/// constructors, zero values, vec4 memory import/export, and scalar special
/// functions. The v3 geometry library lowers through [`geometry_call`].
fn fpu_associated_call(
    l: &mut FnLower,
    ty_name: &str,
    method: &str,
    call: &syn::ExprCall,
) -> Result<Val, syn::Error> {
    let vector = match ty_name {
        "vec2" => Some((2u8, Ty::Vec2)),
        "vec3" => Some((3, Ty::Vec3)),
        "vec4" => Some((4, Ty::Vec4)),
        _ => None,
    };
    match (ty_name, method) {
        ("fix32", "one") => {
            if !call.args.is_empty() {
                return Err(err(call, "fix32::one() takes no arguments"));
            }
            let one = l.b.load_imm(1);
            Ok(Val::V(l.b.fpu_from_int(one), Ty::Fix32))
        }
        ("fix32", "from_ratio") | ("fix32", "degrees") => {
            let required = if method == "degrees" { 1 } else { 2 };
            if call.args.len() != required {
                return Err(err(call, "incorrect fixed-point constant argument count"));
            }
            let argument = |index: usize| {
                const_eval(&call.args[index], l.consts).map_err(|_| {
                    err(
                        &call.args[index],
                        "this fixed-point constructor requires constant arguments",
                    )
                })
            };
            let raw = if method == "degrees" {
                crate::fixed_constants::degrees(argument(0)? as i16)
            } else {
                crate::fixed_constants::ratio(argument(0)? as i16, argument(1)?)
                    .ok_or_else(|| err(call, "fix32 ratio denominator must not be zero"))?
            };
            let lo = l.b.load_imm(raw as u16);
            let hi = l.b.load_imm((raw >> 16) as u16);
            let value = if raw as u16 == 0 {
                l.b.fpu_from_int(hi)
            } else {
                let value = l.b.fpu_from_lo(lo);
                l.b.fpu_from_hi(value, hi)
            };
            Ok(Val::V(value, Ty::Fix32))
        }
        ("fix32", "from_int") => {
            let (v, from) = exactly_args(l, &call.args, call, 1, "fix32::from_int")?[0]
                .clone()
                .reg(l, &call.args[0], "fix32::from_int")?;
            let (v, _) = coerce(l, v, &from, &Ty::I16, &call.args[0])?;
            Ok(Val::V(l.b.fpu_from_int(v), Ty::Fix32))
        }
        ("fix32", "zero") => {
            if !call.args.is_empty() {
                return Err(err(call, "fix32::zero() takes no arguments"));
            }
            let zero = l.b.load_imm(0);
            Ok(Val::V(l.b.fpu_from_int(zero), Ty::Fix32))
        }
        ("fix32", "from_words") => {
            let args = exactly_args(l, &call.args, call, 2, "fix32::from_words")?;
            let (lo, lo_ty) = args[0].clone().reg(l, &call.args[0], "fix32::from_words")?;
            let (lo, _) = coerce(l, lo, &lo_ty, &Ty::U16, &call.args[0])?;
            let (hi, hi_ty) = args[1].clone().reg(l, &call.args[1], "fix32::from_words")?;
            let (hi, _) = coerce(l, hi, &hi_ty, &Ty::U16, &call.args[1])?;
            // A zero low half is exactly a signed integer-to-Q16.16 move.
            // Avoid ILO2F + IHI2F for the common integral raw constructor.
            if const_eval(&call.args[0], l.consts).is_ok_and(|v| v == 0) {
                return Ok(Val::V(l.b.fpu_from_int(hi), Ty::Fix32));
            }
            let low = l.b.fpu_from_lo(lo);
            Ok(Val::V(l.b.fpu_from_hi(low, hi), Ty::Fix32))
        }
        (_, "new") if vector.is_some() => {
            let (lanes, ty) = vector.expect("vector constructor");
            let args = exactly_args(l, &call.args, call, lanes as usize, "vector::new")?;
            let mut lane_values = Vec::with_capacity(lanes as usize);
            for (i, arg) in args.into_iter().enumerate() {
                let (v, from) = arg.reg(l, &call.args[i], "vector::new lane")?;
                let (v, _) = coerce(l, v, &from, &Ty::Fix32, &call.args[i])?;
                lane_values.push(v);
            }
            Ok(Val::V(l.b.fpu_vec_construct(&lane_values), ty))
        }
        (_, "zero") if vector.is_some() => {
            let (lanes, ty) = vector.expect("vector zero");
            if !call.args.is_empty() {
                return Err(err(call, format!("{ty_name}::zero() takes no arguments")));
            }
            let zero = l.b.load_imm(0);
            let lane = l.b.fpu_from_int(zero);
            let lane_values = vec![lane; lanes as usize];
            Ok(Val::V(l.b.fpu_vec_construct(&lane_values), ty))
        }
        ("vec4", "import") => {
            let (ptr, from) = exactly_args(l, &call.args, call, 1, "vec4::import")?[0]
                .clone()
                .reg(l, &call.args[0], "vec4::import")?;
            let (ptr, _) = coerce(l, ptr, &from, &Ty::Ptr, &call.args[0])?;
            Ok(Val::V(l.b.fpu_vec_load(ptr, 0, 4), Ty::Vec4))
        }
        ("vec4", "export") => {
            let args = exactly_args(l, &call.args, call, 2, "vec4::export")?;
            let (v, v_ty) = args[0].clone().reg(l, &call.args[0], "vec4::export")?;
            let (v, _) = coerce(l, v, &v_ty, &Ty::Vec4, &call.args[0])?;
            let (ptr, p_ty) = args[1].clone().reg(l, &call.args[1], "vec4::export")?;
            let (ptr, _) = coerce(l, ptr, &p_ty, &Ty::Ptr, &call.args[1])?;
            l.b.fpu_vec_store(ptr, 0, v);
            Ok(Val::Unit)
        }
        (_, "load_words" | "store_words") => {
            let name = format!("{ty_name}::{method}");
            let store = method == "store_words";
            let args = exactly_args(l, &call.args, call, 2 + usize::from(store), &name)?;
            let (base, base_ty) = args[0].clone().reg(l, &call.args[0], &name)?;
            let words = Ty::ArrayRef(Box::new(Ty::U16));
            let (base, _) = coerce(l, base, &base_ty, &words, &call.args[0])?;
            let (offset, offset_ty) = args[1].clone().reg(l, &call.args[1], &name)?;
            let (offset, _) = coerce(l, offset, &offset_ty, &Ty::U16, &call.args[1])?;
            let address = l.b.bin(BinOp::Add, base, offset);
            let (lanes, ty) = vector.unwrap_or((1, Ty::Fix32));
            if !store {
                let value = if lanes == 1 {
                    l.b.fpu_load(address, 0)
                } else {
                    l.b.fpu_vec_load(address, 0, lanes)
                };
                return Ok(Val::V(value, ty));
            }
            let (v, v_ty) = args[2].clone().reg(l, &call.args[2], &name)?;
            let (v, _) = coerce(l, v, &v_ty, &ty, &call.args[2])?;
            if ty == Ty::Fix32 {
                l.b.fpu_store(address, 0, v);
            } else {
                l.b.fpu_vec_store(address, 0, v);
            }
            Ok(Val::Unit)
        }
        _ => Err(err(
            &call.func,
            format!("unknown `{ty_name}::{method}` associated function"),
        )),
    }
}

/// Methods on fix32/vec2/vec3/vec4 values, including lane-wise min and max.
fn fpu_method(
    l: &mut FnLower,
    base: VReg,
    base_ty: &Ty,
    m: &syn::ExprMethodCall,
) -> Result<Val, syn::Error> {
    let method = m.method.to_string();
    let extremum = match method.as_str() {
        "min" => Some(FpuBinOp::Min),
        "max" => Some(FpuBinOp::Max),
        _ => None,
    };
    if let Some(op) = extremum {
        if m.args.len() != 1 {
            return Err(err(m, format!("{method}() takes one operand")));
        }
        let (rhs, ty) = expr(l, &m.args[0])?.reg(l, &m.args[0], "fixed operand")?;
        if ty != *base_ty {
            return Err(err(m, format!("{method}() requires matching FPU types")));
        }
        let value = if *base_ty == Ty::Fix32 {
            l.b.fpu_bin(op, base, rhs)
        } else {
            l.b.fpu_vec_bin(op, base, rhs, base_ty.fpu_lanes())
        };
        return Ok(Val::V(value, ty));
    }
    if *base_ty == Ty::Fix32
        && matches!(
            method.as_str(),
            "wrapping_add"
                | "wrapping_sub"
                | "wrapping_mul"
                | "less_than"
                | "less_or_equal"
                | "greater_than"
                | "greater_or_equal"
                | "equals"
        )
    {
        if m.args.len() != 1 {
            return Err(err(m, "fix32 binary method takes one operand"));
        }
        let (rhs, ty) = expr(l, &m.args[0])?.reg(l, &m.args[0], "fixed operand")?;
        if ty != Ty::Fix32 {
            return Err(err(m, "fix32 method requires a fix32 operand"));
        }
        let arithmetic = match method.as_str() {
            "wrapping_add" => Some(FpuBinOp::Add),
            "wrapping_sub" => Some(FpuBinOp::Sub),
            "wrapping_mul" => Some(FpuBinOp::Mul),
            _ => None,
        };
        if let Some(op) = arithmetic {
            return Ok(Val::V(l.b.fpu_bin(op, base, rhs), Ty::Fix32));
        }
        let cond = match method.as_str() {
            "less_than" => CompareOp::Less,
            "less_or_equal" => CompareOp::LessEqual,
            "greater_than" => CompareOp::Greater,
            "greater_or_equal" => CompareOp::GreaterEqual,
            _ => CompareOp::Equal,
        };
        return Ok(Val::V(
            l.b.bool_value(Cmp {
                lhs: base,
                rhs: CmpRhs::Reg(rhs),
                cond,
                signed: true,
            }),
            Ty::Bool,
        ));
    }
    if *base_ty != Ty::Fix32 {
        let lanes = base_ty.fpu_lanes();
        let lane = match method.as_str() {
            "x" => Some(0u8),
            "y" => Some(1),
            "z" => Some(2),
            "w" => Some(3),
            _ => None,
        };
        if let Some(lane) = lane {
            if !m.args.is_empty() {
                return Err(err(&m.method, format!("{method}() takes no arguments")));
            }
            if lane >= lanes {
                return Err(err(
                    &m.method,
                    format!("{} has no `{method}` lane", base_ty.display()),
                ));
            }
            return Ok(Val::V(l.b.fpu_vec_lane(base, lane), Ty::Fix32));
        }
        match method.as_str() {
            "abs" => {
                if !m.args.is_empty() {
                    return Err(err(&m.method, "abs() takes no arguments"));
                }
                Ok(Val::V(
                    l.b.fpu_vec_un(FpuVecUnOp::Abs, base, lanes),
                    base_ty.clone(),
                ))
            }
            "floor" | "ceil" | "round" | "trunc" => Err(err(
                &m.method,
                format!(
                    "`{}::{method}` is not supported; apply `{method}()` to individual fix32 lanes",
                    base_ty.display()
                ),
            )),
            "sat01" | "sign" => Err(err(
                &m.method,
                format!(
                    "`{}::{method}` has no FPU v2 subop; it is a host-only helper",
                    base_ty.display()
                ),
            )),
            _ => Err(err(
                &m.method,
                format!("unknown {}.{method}() method", base_ty.display()),
            )),
        }
    } else {
        match method.as_str() {
            "x" => {
                if !m.args.is_empty() {
                    return Err(err(&m.method, "x() takes no arguments"));
                }
                Ok(Val::V(base, Ty::Fix32))
            }
            "lo_bits" => {
                if !m.args.is_empty() {
                    return Err(err(&m.method, "lo_bits() takes no arguments"));
                }
                Ok(Val::V(l.b.fpu_to_lo(base), Ty::U16))
            }
            "hi_bits" => {
                if !m.args.is_empty() {
                    return Err(err(&m.method, "hi_bits() takes no arguments"));
                }
                Ok(Val::V(l.b.fpu_to_hi(base), Ty::U16))
            }
            "to_int" => {
                if !m.args.is_empty() {
                    return Err(err(&m.method, "to_int() takes no arguments"));
                }
                Ok(Val::V(l.b.fpu_to_int(base), Ty::I16))
            }
            "wrapping_neg" => {
                if !m.args.is_empty() {
                    return Err(err(m, "wrapping_neg takes no arguments"));
                }
                Ok(Val::V(l.b.fpu_un(FpuUnOp::Neg, base), Ty::Fix32))
            }
            "to_radians" => {
                if !m.args.is_empty() {
                    return Err(err(m, "to_radians takes no arguments"));
                }
                let factor = fpu_const(l, 1144);
                Ok(Val::V(l.b.fpu_bin(FpuBinOp::Mul, base, factor), Ty::Fix32))
            }
            "abs" | "floor" | "ceil" | "round" | "trunc" => {
                if !m.args.is_empty() {
                    return Err(err(&m.method, format!("{method}() takes no arguments")));
                }
                let op = match method.as_str() {
                    "abs" => FpuUnOp::Abs,
                    "floor" => FpuUnOp::Floor,
                    "ceil" => FpuUnOp::Ceil,
                    "round" => FpuUnOp::Round,
                    _ => FpuUnOp::Trunc,
                };
                Ok(Val::V(l.b.fpu_un(op, base), Ty::Fix32))
            }
            "sat01" | "sign" => Err(err(
                &m.method,
                format!("`fix32::{method}` has no FPU v2 subop; it is a host-only helper"),
            )),
            _ => Err(err(&m.method, format!("unknown fix32 method `{method}`"))),
        }
    }
}

/// Buf methods (spec §10): read/write/as_ptr/as_array/len
fn array_method(
    l: &mut FnLower,
    base: VReg,
    elem: &Ty,
    n: usize,
    mutable: bool,
    m: &syn::ExprMethodCall,
) -> Result<Val, syn::Error> {
    let method = m.method.to_string();
    match method.as_str() {
        "len" => {
            if !m.args.is_empty() {
                return Err(err(&m.method, "len() takes no arguments"));
            }
            Ok(Val::V(l.b.load_imm(n as u16), Ty::U16))
        }
        "as_ptr" => {
            if !m.args.is_empty() {
                return Err(err(&m.method, "as_ptr() takes no arguments"));
            }
            Ok(Val::V(base, Ty::Ptr))
        }
        "as_array" => {
            if !m.args.is_empty() {
                return Err(err(&m.method, "as_array() takes no arguments"));
            }
            Ok(Val::V(base, Ty::ArrayRef(Box::new(elem.clone()))))
        }
        "read" => {
            if matches!(elem, Ty::Struct(_)) {
                return Err(err(
                    &m.method,
                    "read() needs a scalar element; index a struct array instead (`arr[i].field`)",
                ));
            }
            if m.args.len() != 1 {
                return Err(err(&m.method, "read(off) takes 1 argument"));
            }
            let (base2, off) = ptr_with_offset(l, base, &m.args[0])?;
            Ok(Val::V(l.b.load_mem(base2, off), Ty::U16))
        }
        "write" => {
            if matches!(elem, Ty::Struct(_)) {
                return Err(err(
                    &m.method,
                    "write() needs a scalar element; assign a field instead (`arr[i].field = v`)",
                ));
            }
            if !mutable {
                return Err(err(
                    &m.method,
                    "the Buf is not mutable (declare it with `let mut`)",
                ));
            }
            if m.args.len() != 2 {
                return Err(err(&m.method, "write(off, v) takes 2 arguments"));
            }
            let (base2, off) = ptr_with_offset(l, base, &m.args[0])?;
            let (v, _) = expr(l, &m.args[1])?.reg(l, &m.args[1], "write value")?;
            let (v, _) = coerce(l, v, &Ty::U16, &Ty::U16, &m.args[1])?;
            l.b.store_mem(base2, off, v);
            Ok(Val::V(v, Ty::Unit))
        }
        _ => Err(err(&m.method, format!("unknown array method `{method}`"))),
    }
}

fn method_call(l: &mut FnLower, m: &syn::ExprMethodCall) -> Result<Val, syn::Error> {
    if byte_slices::is_value(l, &m.receiver) {
        return byte_slices::length(l, m);
    }
    if let Some(call) = value_methods::call(l, m) {
        return call_expr(l, &call);
    }
    // Buf methods on local buffers / global buffers
    if let Ok(name) = path_ident(&m.receiver) {
        if let Some(info) = l.lookup(&name) {
            if let Ty::Array(elem, n) = &info.ty {
                let (kind, elem, n, mutable) =
                    (info.kind.clone(), elem.as_ref().clone(), *n, info.mutable);
                let VarKind::Local { slot } = kind else {
                    unreachable!("buffers are always memory-resident")
                };
                let base = l.b.addr_of_local(slot);
                return array_method(l, base, &elem, n, mutable, m);
            }
        }
        if let Some((addr, elem, n)) = l.globals.arrays.get(&name).cloned() {
            let base = l.b.load_imm(addr);
            return array_method(l, base, &elem, n, true, m);
        }
        if let Some((Ty::Array(elem, n), addr)) = l
            .globals
            .aggregates
            .get(&name)
            .map(|(addr, ty)| (ty.clone(), *addr))
        {
            let base = l.b.load_imm(addr);
            return array_method(l, base, &elem, n, true, m);
        }
    }
    // ... and on a Buf *place* (`p.flags.as_array()`, a buffer field)
    if let Some(Ty::Array(elem, n)) = peek_type(l, &m.receiver) {
        let (elem, n) = ((*elem).clone(), n);
        let (base, offset, _, mutable) = place_addr_of(l, &m.receiver)?;
        let base = place_addr(l, base, offset);
        return array_method(l, base, &elem, n, mutable, m);
    }

    let (base, base_ty) = expr(l, &m.receiver)?.reg(l, &m.receiver, "method receiver")?;
    let method = m.method.to_string();
    if base_ty.is_fpu() {
        return fpu_method(l, base, &base_ty, m);
    }
    if let Ty::ArrayRef(_) = base_ty {
        return match method.as_str() {
            "as_ptr" => {
                if !m.args.is_empty() {
                    return Err(err(&m.method, "as_ptr() takes no arguments"));
                }
                Ok(Val::V(base, Ty::Ptr))
            }
            _ => Err(err(&m.method, format!("unknown Array method `{method}`"))),
        };
    }
    if base_ty != Ty::Ptr {
        return Err(err(
            &m.receiver,
            format!(
                "methods only exist on Ptr and arrays (got {})",
                base_ty.display()
            ),
        ));
    }
    if matches!(
        method.as_str(),
        "read" | "write" | "as_u16_array" | "as_i16_array" | "as_array"
    ) {
        if l.unsafe_depth == 0 {
            return Err(err(
                &m.method,
                format!("Ptr::{method} requires an unsafe block"),
            ));
        }
        l.unsafe_ops += 1;
    }
    match method.as_str() {
        "addr" => {
            if !m.args.is_empty() {
                return Err(err(&m.method, "addr() takes no arguments"));
            }
            Ok(Val::V(base, Ty::U16))
        }
        "add" => {
            let (off, off_ty) = exactly_args(l, &m.args, m, 1, "add")?[0].clone().reg(
                l,
                &m.args[0],
                "add offset",
            )?;
            if !off_ty.is_int() {
                return Err(err(&m.args[0], "pointer offset must be an integer"));
            }
            Ok(Val::V(l.b.bin(BinOp::Add, base, off), Ty::Ptr))
        }
        "read" => {
            if m.args.len() != 1 {
                return Err(err(&m.method, "read(off) takes 1 argument"));
            }
            let (base2, off) = ptr_with_offset(l, base, &m.args[0])?;
            Ok(Val::V(l.b.load_mem(base2, off), Ty::U16))
        }
        "write" => {
            if m.args.len() != 2 {
                return Err(err(&m.method, "write(off, v) takes 2 arguments"));
            }
            let (base2, off) = ptr_with_offset(l, base, &m.args[0])?;
            let (v, _) = expr(l, &m.args[1])?.reg(l, &m.args[1], "write value")?;
            let (v, _) = coerce(l, v, &Ty::U16, &Ty::U16, &m.args[1])?;
            l.b.store_mem(base2, off, v);
            Ok(Val::V(v, Ty::Unit))
        }
        "as_array" => {
            if !m.args.is_empty() {
                return Err(err(&m.method, "as_array::<T>() takes no arguments"));
            }
            let Some(args) = &m.turbofish else {
                return Err(err(&m.method, "as_array::<T>() needs one element type"));
            };
            if args.args.len() != 1 {
                return Err(err(args, "as_array::<T>() needs one element type"));
            }
            let Some(syn::GenericMethodArgument::Type(elem)) = args.args.first() else {
                return Err(err(args, "as_array::<T>() needs one element type"));
            };
            let array: Type = syn::parse_quote!(Array<#elem>);
            Ok(Val::V(base, ty_of(&array, &l.globals.type_names)?))
        }
        "as_u16_array" | "as_i16_array" => {
            if !m.args.is_empty() {
                return Err(err(&m.method, format!("{method}() takes no arguments")));
            }
            let elem = if method == "as_u16_array" {
                Ty::U16
            } else {
                Ty::I16
            };
            Ok(Val::V(base, Ty::ArrayRef(Box::new(elem))))
        }
        _ => Err(err(&m.method, format!("unknown Ptr method `{method}`"))),
    }
}

/// compute the effective address for a memory access with offset `off`:
/// a literal becomes the ISA addressing offset; an expression is added to the
/// base (offset 0 remains).
fn ptr_with_offset(l: &mut FnLower, base: VReg, off: &Expr) -> Result<(VReg, i16), syn::Error> {
    // literal offset: use the ISA's addressing offset directly
    if let Some(offset) = literal_mem_offset(off)? {
        return Ok((base, offset));
    }
    let (off_v, off_ty) = expr(l, off)?.reg(l, off, "pointer offset")?;
    if !off_ty.is_int() {
        return Err(err(off, "pointer offset must be an integer"));
    }
    Ok((l.b.bin(BinOp::Add, base, off_v), 0))
}

fn literal_mem_offset(off: &Expr) -> Result<Option<i16>, syn::Error> {
    if let Expr::Lit(lit) = off {
        if let Lit::Int(i) = &lit.lit {
            if matches!(i.suffix(), "" | "u16" | "i16") {
                let v = lit_int_value(i)? as i64;
                let max = if i.suffix() == "u16" {
                    u16::MAX as i64
                } else {
                    i16::MAX as i64
                };
                if (0..=max).contains(&v) {
                    return Ok(Some(v as i16));
                }
            }
        }
    }
    if let Expr::Unary(unary) = off {
        if matches!(unary.op, SUnOp::Neg(_)) {
            if let Expr::Lit(lit) = unary.expr.as_ref() {
                if let Lit::Int(i) = &lit.lit {
                    if i.suffix() == "i16" {
                        let magnitude = lit_int_value(i)?;
                        if magnitude <= 32768 {
                            return Ok(Some((-(magnitude as i32)) as i16));
                        }
                    }
                }
            }
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn path_ident(e: &Expr) -> Result<String, syn::Error> {
    if let Expr::Path(p) = e {
        if let Some(seg) = p.path.segments.first() {
            if p.path.segments.len() == 1 {
                return Ok(seg.ident.to_string());
            }
        }
    }
    Err(err(e, "expected a plain identifier"))
}

fn unify_int(a: Ty, b: Ty) -> Option<Ty> {
    match (a, b) {
        (Ty::U8, Ty::U8) => Some(Ty::U8),
        (Ty::U16, Ty::U16) => Some(Ty::U16),
        (Ty::I16, Ty::I16) => Some(Ty::I16),
        (Ty::UntypedInt, t) | (t, Ty::UntypedInt) if t.is_int() => Some(t),
        // identical FPU types unify (if-expression branches, phis)
        (a, b) if a == b && a.is_fpu() => Some(a),
        _ => None,
    }
}

/// implicit conversion at assignment/argument/return positions: only the
/// same type, or an untyped literal adopting the target type. anything else
/// needs an explicit `as` cast (see cast()).
fn coerce(
    _l: &mut FnLower,
    v: VReg,
    from: &Ty,
    to: &Ty,
    at: &Expr,
) -> Result<(VReg, Ty), syn::Error> {
    if from == to
        || references::compatible(from, to)
        || *from == Ty::Never
        || (*from == Ty::UntypedInt && to.is_int())
    {
        Ok((v, to.clone()))
    } else {
        Err(err(
            at,
            format!(
                "type mismatch: expected {}, got {} (cast with `as`)",
                to.display(),
                from.display()
            ),
        ))
    }
}

fn cast(e: &Expr, v: VReg, from: Ty, to: Ty) -> Result<(VReg, Ty), syn::Error> {
    let ok = matches!(
        (&from, &to),
        (Ty::U8, Ty::U16)
            | (Ty::U8, Ty::I16)
            | (Ty::U16, Ty::U8)
            | (Ty::I16, Ty::U8)
            | (Ty::Bool, Ty::U8)
            | (Ty::U16, Ty::I16)
            | (Ty::I16, Ty::U16)
            | (Ty::U16, Ty::Ptr)
            | (Ty::Ptr, Ty::U16)
            | (Ty::Bool, Ty::U16)
            | (Ty::Bool, Ty::I16)
            | (Ty::Enum(_), Ty::U8)
            | (Ty::Enum(_), Ty::U16)
            | (Ty::Enum(_), Ty::I16)
    ) || from == to
        || (from == Ty::UntypedInt && to.is_int());
    if ok {
        Ok((v, to))
    } else {
        Err(err(
            e,
            format!("cannot cast {} to {}", from.display(), to.display()),
        ))
    }
}

/// a plain integer literal (optionally negated) usable directly as an
/// immediate operand; other expressions keep the normal register lowering
fn literal_int(e: &Expr) -> Option<(u16, Ty)> {
    fn plain(i: &syn::LitInt) -> Option<(u16, Ty)> {
        let ty = match i.suffix() {
            "" => Ty::UntypedInt,
            "u8" => Ty::U8,
            "u16" => Ty::U16,
            "i16" => Ty::I16,
            _ => return None,
        };
        // `lit_int_value` understands hex/octal/binary and `_` separators
        u16::try_from(lit_int_value(i).ok()?).ok().map(|v| (v, ty))
    }
    match e {
        Expr::Lit(lit) => match &lit.lit {
            Lit::Int(i) => plain(i),
            _ => None,
        },
        Expr::Unary(u) if matches!(u.op, SUnOp::Neg(_)) => match u.expr.as_ref() {
            Expr::Lit(lit) => match &lit.lit {
                Lit::Int(i) => plain(i).map(|(v, ty)| (v.wrapping_neg(), ty)),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// an integer operand usable directly as an immediate: a literal or a named
/// integer constant, resolved to its value and declared type. Variables,
/// pointers, and aggregate/FPU constants are not eligible.
fn immediate_operand(l: &FnLower, e: &Expr) -> Option<(u16, Ty)> {
    if let Some(value) = literal_int(e) {
        return Some(value);
    }
    if let Expr::Path(_) = e {
        if let Ok(name) = path_ident(e) {
            // a local or parameter shadows a constant of the same name
            if l.lookup(&name).is_none() {
                if let Some((value, ty)) = l.consts.get(&name) {
                    if ty.is_int() {
                        return Some((*value, ty.clone()));
                    }
                }
            }
        }
    }
    None
}

/// Narrow byte counts explicitly; word shifts retain the native low-four-bit rule.
fn narrow_shift_amount(l: &mut FnLower, amount: crate::IntOperand, ty: &Ty) -> crate::IntOperand {
    if *ty != Ty::U8 {
        return amount;
    }
    match amount {
        crate::IntOperand::Imm(value) => crate::IntOperand::Imm(value & 7),
        crate::IntOperand::Reg(value) => {
            crate::IntOperand::Reg(l.b.bin_op(BinOp::And, value, crate::IntOperand::Imm(7)))
        }
    }
}
fn shift_from_value(l: &mut FnLower, e: &Expr, ty: &Ty, value: VReg) -> crate::IntOperand {
    let amount = immediate_operand(l, e).map_or(crate::IntOperand::Reg(value), |(value, _)| {
        crate::IntOperand::Imm(value)
    });
    narrow_shift_amount(l, amount, ty)
}
fn compound_rhs(
    l: &mut FnLower,
    value: VReg,
    from: &Ty,
    to: &Ty,
    op: &SBinOp,
    e: &Expr,
) -> Result<VReg, syn::Error> {
    if matches!(op, SBinOp::ShlEq(_) | SBinOp::ShrEq(_)) {
        if !from.is_int() {
            return Err(err(e, "shift amounts require an integer"));
        }
        Ok(value)
    } else {
        coerce(l, value, from, to, e).map(|(value, _)| value)
    }
}
fn shift_operand(l: &mut FnLower, e: &Expr) -> Result<crate::IntOperand, syn::Error> {
    if let Some((value, _)) = immediate_operand(l, e) {
        if value > 15 {
            return Err(err(e, "shift amount must be a literal constant in 0..=15"));
        }
        return Ok(crate::IntOperand::Imm(value));
    }
    let (v, ty) = expr(l, e)?.reg(l, e, "shift amount")?;
    if !ty.is_int() {
        return Err(err(e, "shift amount must be an integer"));
    }
    Ok(crate::IntOperand::Reg(v))
}

/// How a constant unsigned divisor becomes a multiply plus shifts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MagicDivide {
    /// `q = mulhi(x, m) >> s`, with a magic that fits 16 bits
    High { m: u16, s: u8 },
    /// A 17-bit magic `M = 2^16 + m`: `q = (x + mulhi(x, m)) >> s`. That sum needs
    /// 17 bits, so the sequence averages without overflowing:
    /// `avg = (x & t) + ((x ^ t) >> 1) == (x + t) >> 1`, then `q = avg >> (s - 1)`.
    /// The rounding-up magic only needs its extra bit when `s >= 1`.
    Add { m: u16, s: u8 },
}

impl MagicDivide {
    /// the exact sequence the backend emits, in u16 arithmetic
    fn quotient(self, x: u16) -> u16 {
        match self {
            MagicDivide::High { m, s } => (((u32::from(x) * u32::from(m)) >> 16) as u16) >> s,
            MagicDivide::Add { m, s } => {
                let t = ((u32::from(x) * u32::from(m)) >> 16) as u16;
                let avg = (x & t).wrapping_add((x ^ t) >> 1);
                avg >> (s - 1)
            }
        }
    }
}

/// round-up magic for a constant unsigned divisor: `x / d` as one `MUL16` plus
/// shifts, exact for every 16-bit `x`.
///
/// Returns `None` when no such form exists (`d` is 1 or a power of two, or the shift
/// search runs out); the caller then falls back to the `div_u16` routine. Candidates
/// are checked against **every** 16-bit numerator rather than a closed-form bound: a
/// rejected candidate stops at its first mismatch, an accepted one costs 65 536
/// iterations of a multiply and a shift, and the compiler never has to trust a
/// rounding bound it might have subtly wrong.
fn magic_divide_u16(d: u16) -> Option<MagicDivide> {
    if d < 2 || d.is_power_of_two() {
        return None;
    }
    for s in 0..=16u8 {
        let wide = (1u64 << (16 + u32::from(s))).div_ceil(u64::from(d));
        let candidate = if wide <= u64::from(u16::MAX) && s <= 15 {
            // the shift is the final `>> s`, which must fit the immediate field
            MagicDivide::High { m: wide as u16, s }
        } else if wide <= 0x1_ffff && s >= 1 {
            // here the final shift is `s - 1`, so s may reach 16
            MagicDivide::Add {
                m: (wide - 0x1_0000) as u16,
                s,
            }
        } else {
            continue;
        };
        if (0..=u16::MAX).all(|x| candidate.quotient(x) == x / d) {
            return Some(candidate);
        }
    }
    None
}

fn shift_op(op: &SBinOp, ty: &Ty) -> ShiftOp {
    use SBinOp::*;
    match (op, ty) {
        (Shl(_) | ShlEq(_), _) => ShiftOp::Lsl,
        (Shr(_) | ShrEq(_), Ty::I16) => ShiftOp::Asr,
        (Shr(_) | ShrEq(_), _) => ShiftOp::Lsr,
        _ => unreachable!("shift_op"),
    }
}

fn exactly_args(
    l: &mut FnLower,
    args: &syn::punctuated::Punctuated<Expr, syn::Token![,]>,
    at: &impl syn::spanned::Spanned,
    n: usize,
    what: &str,
) -> Result<Vec<Val>, syn::Error> {
    if args.len() != n {
        return Err(err(
            at,
            format!("{what} takes {n} arguments, got {}", args.len()),
        ));
    }
    args.iter().map(|a| expr(l, a)).collect()
}

fn check_call_args(
    call: &syn::ExprCall,
    params: &[Ty],
    args: &[Ty],
    name: &str,
) -> Result<(), syn::Error> {
    if params.len() != args.len() {
        return Err(err(
            call,
            format!(
                "`{name}` takes {} arguments, got {}",
                params.len(),
                args.len()
            ),
        ));
    }
    for (i, (p, a)) in params.iter().zip(args).enumerate() {
        let ok = p == a || references::compatible(a, p) || (*a == Ty::UntypedInt && p.is_int());
        if !ok {
            return Err(err(
                call,
                format!(
                    "argument {} of `{name}`: expected {}, got {}",
                    i + 1,
                    p.display(),
                    a.display()
                ),
            ));
        }
    }
    Ok(())
}

fn check_fn_sig(
    l: &mut FnLower,
    name: &'static str,
    expected: &Ty,
    at: &impl syn::spanned::Spanned,
) -> Result<(), syn::Error> {
    let sig = l
        .sigs
        .get(name)
        .ok_or_else(|| err(at, format!("undefined function `{name}`")))?;
    let Ty::FnPtr { params, ret } = expected else {
        unreachable!()
    };
    if *params != sig.params || **ret != sig.ret {
        return Err(err(
            at,
            format!(
                "fn pointer type mismatch for `{name}`: expected fn({}) -> {}",
                params
                    .iter()
                    .map(|t| t.display())
                    .collect::<Vec<_>>()
                    .join(", "),
                ret.display()
            ),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #[test]
    fn static_extent_includes_modules_libraries_and_aggregate_padding() {
        let options = crate::RccOptions {
            data_base: 32,
            ..Default::default()
        };
        let source = "mod extra; static A: u16 = 7; #[repr(align(8))] struct S { x: u16 } static B: S = S { x: 0 }; fn main() { halt(0); }";
        let program = super::compile_program_named("extent.rs", source, &options, &mut |name| {
            assert_eq!(name, "extra");
            Ok("static C: Buf<u16, 3> = Buf::new([0; 3]);".into())
        })
        .unwrap();
        // A + C + nine standard-library words + four-word padded S.
        assert_eq!(program.debug.static_data_end, 32 + 1 + 3 + 9 + 4);
        assert_eq!(
            super::parse_source_with("fn main() { halt(0); }", 32)
                .unwrap()
                .debug
                .static_data_end,
            32
        );
        // The exclusive end may be 65536; it must not wrap to zero.
        let full = super::parse_source_with("static A: u16 = 0; fn main() { halt(0); }", u16::MAX)
            .unwrap();
        assert_eq!(full.debug.static_data_end, 65536);
        assert!(super::parse_source_with(
            "static A: Buf<u16, 2> = Buf::new([0; 2]); fn main() { halt(0); }",
            u16::MAX
        )
        .is_err());
    }
    use super::parse_source_with;

    #[test]
    fn fix32_rejects_int_operands_without_conversion() {
        let src = "fn main() { let a = fix32::zero(); let b: u16 = 1; let c = a + b; halt(c.lo_bits()); }";
        assert!(parse_source_with(src, 0).is_err());
    }

    #[test]
    fn division_and_remainder_reject_fpu_binary_operands() {
        // The renderer caller previously compiled this as div_u16 and wrote zeros.
        let probe = "use crate::dsl_rt::*;static TIME:Buf<u16,5>=Buf::new([0,25,50,75,100]);struct Value{a:fix32}static OUTPUT:Buf<Value,5>=Buf::new([Value{a:fix32::zero()};5]);fn main(){let mut i:u16=0;while i<5{OUTPUT[i].a=fix32::from_int(TIME[i] as i16)/fix32::from_int(100)*fix32::from_words(37408,1);i+=1;}halt(0x600d);}";
        let mut sources = vec![probe.to_owned()];
        for ty in ["fix32", "vec2", "vec3", "vec4"] {
            for op in ["/", "%"] {
                for (left, right) in [("v", "v"), ("v", "2u16"), ("2u16", "v")] {
                    sources.push(format!(
                        "fn main() {{ let v = {ty}::zero(); let result = {left} {op} {right}; halt(0); }}"
                    ));
                }
            }
        }
        for source in sources {
            let error = match parse_source_with(&source, 0) {
                Ok(_) => panic!("non-integer division/remainder compiled: {source}"),
                Err(error) => error.to_string(),
            };
            assert!(
                error.contains("division and remainder only work on integers"),
                "{source}: {error}"
            );
        }
    }

    #[test]
    fn division_and_remainder_compound_assignments_check_both_operand_types() {
        for ty in ["fix32", "vec2", "vec3", "vec4"] {
            for op in ["/=", "%="] {
                let mut sources = vec![
                    format!("fn main() {{ let mut v = {ty}::zero(); v {op} v; halt(0); }}"),
                    format!("fn main() {{ let mut v: u16 = 7; v {op} {ty}::zero(); halt(v); }}"),
                    format!("struct S {{ v: u16 }} fn main() {{ let mut s: S = S {{ v: 7 }}; s.v {op} {ty}::zero(); halt(0); }}"),
                    format!("fn bad(mut a: Array<u16>) {{ a[0u16] {op} {ty}::zero(); }}"),
                ];
                // Only fix32 (not vecN) currently supports struct-field storage.
                if ty == "fix32" {
                    sources.push(format!("struct S {{ v: fix32 }} fn main() {{ let mut s: S = S {{ v: fix32::zero() }}; s.v {op} fix32::zero(); halt(0); }}"));
                    sources.push(format!("struct S {{ v: fix32 }} fn bad(mut a: Array<S>) {{ a[0u16].v {op} fix32::zero(); }}"));
                }
                for source in sources {
                    let error = match parse_source_with(&source, 0) {
                        Ok(_) => {
                            panic!("non-integer compound division/remainder compiled: {source}")
                        }
                        Err(error) => error.to_string(),
                    };
                    assert!(
                        error.contains("only work on integers")
                            || error.contains("only works on integers")
                            || error.contains("compound assignment operator")
                            || error.contains("type mismatch"),
                        "{source}: {error}"
                    );
                }
            }
        }
        for op in ["/=", "%="] {
            let source = format!("fn main() {{ let mut v: u16 = 7; v {op} 2i16; halt(v); }}");
            let error = match parse_source_with(&source, 0) {
                Ok(_) => panic!("mixed signedness compiled: {source}"),
                Err(error) => error.to_string(),
            };
            assert!(error.contains("type mismatch"), "{source}: {error}");
        }
    }

    /// The pre-rename spelling is no longer a type or an intrinsic namespace:
    /// both the annotation and the associated-function path must be rejected.
    #[test]
    fn old_fix16_spelling_is_rejected() {
        for src in [
            "fn f(x: fix16) {}",
            "fn main() { let a = fix16::from_int(1); halt(a.to_int() as u16); }",
            "fn main() { let a = fix16::zero(); halt(a.lo_bits()); }",
        ] {
            assert!(
                parse_source_with(src, 0).is_err(),
                "`fix16` must not parse: `{src}`"
            );
        }
    }

    #[test]
    fn vector_rounding_is_rejected_but_scalar_rounding_and_vector_abs_remain() {
        for method in ["floor", "ceil", "round", "trunc"] {
            let scalar = format!(
                "fn main() {{ let v = fix32::from_words(0x8000, 0xfffe); halt(v.{method}().to_int() as u16); }}"
            );
            parse_source_with(&scalar, 0).expect("scalar rounding must remain supported");
            for ty in ["vec2", "vec3", "vec4"] {
                let source = format!(
                    "fn main() {{ let v = {ty}::zero(); let r = v.{method}(); halt(r.x().lo_bits()); }}"
                );
                let error = match parse_source_with(&source, 0) {
                    Ok(_) => panic!("unsupported vector rounding compiled: {source}"),
                    Err(error) => error.to_string(),
                };
                assert!(
                    error.contains("individual fix32 lanes"),
                    "{source}: {error}"
                );
            }
        }
        for ty in ["vec2", "vec3", "vec4"] {
            let source = format!(
                "fn main() {{ let v = {ty}::zero(); let r = (-v).abs(); halt(r.x().lo_bits()); }}"
            );
            parse_source_with(&source, 0).expect("vector negation and abs must remain supported");
        }
    }

    #[test]
    fn vec4_has_no_comparison_operator() {
        let src = "fn main() { let a = vec4::zero(); if a == a { halt(1); } }";
        assert!(parse_source_with(src, 0).is_err());
    }

    /// The complete FPU source surface must parse and build IR, including
    /// scalar operations, contiguous vector forms, special functions, and the
    /// v3 geometry helpers lowered through existing FPU v2 instructions.
    #[test]
    fn lowers_scalar_vectors_specials_and_geometry_helpers() {
        for src in [
            "fn main() { let a = fix32::from_int(1); halt(0); }",
            "fn main() { let a = fix32::from_words(1, 0); halt(a.lo_bits() + a.hi_bits()); }",
            "fn main() { let a = fix32::zero(); let b = a + a; halt(b.to_int() as u16); }",
            "fn main() { let a = fix32::zero(); if a == a { halt(1); } }",
            "fn main() { let a = fix32::from_int(-3); halt(a.abs().trunc().to_int() as u16); }",
            "fn main() { let mut a = fix32::from_int(2); a += fix32::from_int(3); halt(a.to_int() as u16); }",
            "fn main() { let a = vec4::new(fix32::zero(), fix32::zero(), fix32::zero(), fix32::zero()); halt(0); }",
            "fn main() { let a = vec3::zero(); let b = a + a; halt(b.x().to_int() as u16); }",
            "fn main() { let a = fdot(vec4::zero(), vec4::zero()); halt(a.to_int() as u16); }",
            "fn main() { let a = frcp(fix32::from_int(1)); halt(a.to_int() as u16); }",
            "fn main() { let a = frsqrt(fix32::from_int(1)); halt(a.to_int() as u16); }",
            "fn main() { let a = fsin(fix32::from_int(1)); halt(a.to_int() as u16); }",
            "fn main() { let a = fcos(fix32::from_int(1)); halt(a.to_int() as u16); }",
            "fn main() { let a = fsincos(fix32::from_int(1)); halt(a.y().to_int() as u16); }",
            "fn main() { let a = v3_normalize(vec3::zero()); halt(0); }",
            "fn main() { let a = v3_length2(vec3::zero()); halt(a.lo_bits()); }",
            "fn main() { let a = v3_distance_gt(vec3::zero(), vec3::zero(), fix32::zero()); halt(a as u16); }",
            "fn main() { let a = v3_normalize_checked(vec3::zero()); halt(0); }",
            "fn main() { let a = v3_length2_checked(vec3::zero()); halt(a.lo_bits()); }",
            "fn main() { let a = v3_distance_gt_checked(vec3::zero(), vec3::zero(), fix32::zero()); halt(a as u16); }",
        ] {
            parse_source_with(src, 0).unwrap_or_else(|error| {
                panic!("scalar, vector, special and geometry forms must lower now: `{src}`: {error}")
            });
        }
    }

    /// Counts the geometry-relevant IR in every function: comparison branches
    /// (the check/control overhead) plus the FPU operations the contract allows.
    fn geometry_ir_counts(src: &str) -> (usize, usize, usize, usize, usize, usize) {
        use crate::{FpuBinOp, FpuScalarBinOp, FpuSpecialOp, Instr, Terminator};
        let program = parse_source_with(src, 0).expect("geometry helper must lower");
        let mut branches = 0;
        let mut bools = 0;
        let mut dots = 0;
        let mut rsqrt = 0;
        let mut vec_muls = 0;
        let mut sub_or_mul = 0;
        for func in &program.funcs {
            for block in &func.blocks {
                for inst in &block.insts {
                    match inst {
                        Instr::Bool { .. } => bools += 1,
                        Instr::FpuDotStore { .. } => dots += 1,
                        Instr::FpuSpecial {
                            op: FpuSpecialOp::Rsqrt,
                            ..
                        } => rsqrt += 1,
                        Instr::FpuVecMulS { .. } => vec_muls += 1,
                        Instr::FpuVecBin {
                            op: FpuBinOp::Sub, ..
                        } => sub_or_mul += 1,
                        Instr::FpuBin {
                            op: FpuScalarBinOp::Mul(_),
                            ..
                        } => sub_or_mul += 1,
                        _ => {}
                    }
                }
                if matches!(&block.term, Some(Terminator::Br { .. })) {
                    branches += 1;
                }
            }
        }
        (branches, bools, dots, rsqrt, vec_muls, sub_or_mul)
    }

    /// The release helpers emit no checks: no comparison branch, only the
    /// arithmetic the contract names.
    #[test]
    fn unchecked_geometry_helpers_emit_no_check_or_control_overhead() {
        // length2: one DOTSTORE, nothing else.
        assert_eq!(
            geometry_ir_counts(
                "fn main() { let v = vec3::zero(); let s = v3_length2(v); halt(s.lo_bits()); }"
            ),
            (0, 0, 1, 0, 0, 0)
        );
        // normalize: DOTSTORE, RSQRT, VMULS.
        assert_eq!(
            geometry_ir_counts(
                "fn main() { let v = vec3::zero(); let n = v3_normalize(v); halt(n.x().lo_bits()); }"
            ),
            (0, 0, 1, 1, 1, 0)
        );
        // distance: VSUB, DOTSTORE, RSQRT and MUL; no branch. The returned
        // predicate is materialized by the caller (`g as u16`), not by a check.
        let (branches, _bools, dots, rsqrt, vec_muls, sub_or_mul) = geometry_ir_counts(
            "fn main() { let a = vec3::zero(); let b = vec3::zero(); let g = v3_distance_gt(a, b, fix32::zero()); halt(g as u16); }",
        );
        assert_eq!(
            (branches, dots, rsqrt, vec_muls, sub_or_mul),
            (0, 1, 1, 0, 2)
        );
    }

    /// The checked variants do emit range guards: a branchy CFG that the
    /// release helpers never have.
    #[test]
    fn checked_geometry_helpers_emit_the_range_guards() {
        for src in [
            "fn main() { let v = vec3::zero(); let s = v3_length2_checked(v); halt(s.lo_bits()); }",
            "fn main() { let v = vec3::zero(); let n = v3_normalize_checked(v); halt(n.x().lo_bits()); }",
            "fn main() { let a = vec3::zero(); let b = vec3::zero(); let g = v3_distance_gt_checked(a, b, fix32::zero()); halt(g as u16); }",
        ] {
            let (branches, ..) = geometry_ir_counts(src);
            assert!(branches > 0, "checked helper must emit a range guard: `{src}`");
        }
    }

    #[test]
    fn magic_divisor_is_exact_for_every_numerator() {
        // 0/1 and powers of two have no magic form: the caller uses shift/mask there
        for d in [0u16, 1, 2, 4, 4096, 32768] {
            assert!(
                super::magic_divide_u16(d).is_none(),
                "d={d} must not have one"
            );
        }
        for d in [
            3u16, 5, 6, 7, 9, 10, 11, 12, 13, 17, 100, 255, 257, 1000, 1001, 4095, 32767, 65534,
            65535,
        ] {
            let magic =
                super::magic_divide_u16(d).unwrap_or_else(|| panic!("no magic form for d={d}"));
            for x in 0..=u16::MAX {
                assert_eq!(magic.quotient(x), x / d, "d={d} x={x} magic={magic:?}");
            }
        }
    }

    #[test]
    fn struct_layout_pads_fields_to_alignment() {
        let file = syn::parse_file(
            r#"
            struct Inner { a: u16, b: u16 }
            #[repr(align(4))]
            struct Aligned { v: u16 }
            struct Mixed { a: u16, b: Aligned, c: u16 }
            #[repr(C)]
            struct WithArray { head: u16, data: Buf<u16, 3>, tail: u16 }
            "#,
        )
        .unwrap();
        let mut raw: std::collections::BTreeMap<String, (usize, &syn::ItemStruct)> =
            std::collections::BTreeMap::new();
        for item in &file.items {
            if let syn::Item::Struct(s) = item {
                raw.insert(s.ident.to_string(), (0usize, s));
            }
        }
        let names: super::TypeNames = raw
            .keys()
            .map(|name| (name.clone(), super::NominalKind::Struct))
            .collect();
        let consts = std::collections::HashMap::new();
        let mut builder = super::LayoutBuilder {
            raw: &raw,
            consts: &consts,
            names: &names,
            done: super::StructTable::new(),
            visiting: vec![],
        };
        let inner = builder.layout("Inner", raw["Inner"].1).unwrap();
        assert_eq!((inner.size, inner.align), (2, 1));

        // align(4) is two 16-bit words: one field pads the size up to two
        let aligned = builder.layout("Aligned", raw["Aligned"].1).unwrap();
        assert_eq!((aligned.size, aligned.align), (2, 2));

        // `b` is padded to offset 2, `c` follows it, and the total stays unpadded
        let mixed = builder.layout("Mixed", raw["Mixed"].1).unwrap();
        assert_eq!(
            mixed
                .fields
                .iter()
                .map(|f| (f.name.as_str(), f.offset))
                .collect::<Vec<_>>(),
            vec![("a", 0), ("b", 2), ("c", 4)]
        );
        assert_eq!(mixed.size, 5);

        let with_array = builder.layout("WithArray", raw["WithArray"].1).unwrap();
        assert_eq!(with_array.size, 5);
    }

    #[test]
    fn struct_layout_rejects_cycles_and_bad_align() {
        let file = syn::parse_file(
            r#"
            struct Loop { next: Loop }
            #[repr(align(3))]
            struct Odd { v: u16 }
            "#,
        )
        .unwrap();
        let mut raw: std::collections::BTreeMap<String, (usize, &syn::ItemStruct)> =
            std::collections::BTreeMap::new();
        for item in &file.items {
            if let syn::Item::Struct(s) = item {
                raw.insert(s.ident.to_string(), (0usize, s));
            }
        }
        let names: super::TypeNames = raw
            .keys()
            .map(|name| (name.clone(), super::NominalKind::Struct))
            .collect();
        let consts = std::collections::HashMap::new();
        let mut builder = super::LayoutBuilder {
            raw: &raw,
            consts: &consts,
            names: &names,
            done: super::StructTable::new(),
            visiting: vec![],
        };
        let error = builder
            .layout("Loop", raw["Loop"].1)
            .unwrap_err()
            .to_string();
        assert!(error.contains("contains itself"), "{error}");
        let error = builder.layout("Odd", raw["Odd"].1).unwrap_err().to_string();
        assert!(error.contains("align must be"), "{error}");
    }

    #[test]
    fn owned_buffer_layout_cycles_and_frame_indices_do_not_wrap() {
        let error = parse_source_with("struct A { values: Buf<A, 1> } fn main() { halt(0); }", 0)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("contains itself"), "{error}");
        for source in [
            "fn main() { let b: Buf<u16, 256> = Buf::new([0; 256]); halt(0); }",
            "fn main() { let mut b: Buf<u16, 128> = Buf::new([0; 128]); b = Buf::new([1; 128]); halt(0); }",
        ] {
            assert!(parse_source_with(source, 0).is_ok());
        }
    }

    #[test]
    fn view_of_requires_an_explicit_mutable_place() {
        let prefix = "struct P { x: u16 } ";
        let shared = parse_source_with(
            &format!("{prefix} fn main() {{ let p: P = P {{ x: 1 }}; let v = view_of(&p); halt(v[0u16].x); }}"),
            0,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            shared.contains("view_of expects a mutable reference"),
            "{shared}"
        );

        let immutable = parse_source_with(
            &format!("{prefix} fn main() {{ let p: P = P {{ x: 1 }}; let v = view_of(&mut p); halt(v[0u16].x); }}"),
            0,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            immutable.contains("view_of needs a mutable place"),
            "{immutable}"
        );

        assert!(parse_source_with(
            &format!("{prefix} fn main() {{ let mut p: P = P {{ x: 1 }}; let v = view_of(&mut p); halt(v[0u16].x); }}"),
            0,
        )
        .is_ok());
    }

    #[test]
    fn raw_pointer_access_requires_a_narrow_unsafe_block() {
        let outside = parse_source_with(
            "fn main() { let p = Ptr::from_addr(0x100); halt(p.read(0)); }",
            0,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            outside.contains("Ptr::read requires an unsafe block"),
            "{outside}"
        );

        assert!(parse_source_with(
            "fn main() { let p = Ptr::from_addr(0x100); unsafe { p.write(0, 7) }; halt(unsafe { p.read(0) }); }",
            0,
        )
        .is_ok());

        let unused = parse_source_with(
            "fn main() { let p = Ptr::from_addr(0x100); let q = unsafe { p.add(1) }; halt(q.addr()); }",
            0,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            unused.contains("unsafe block contains no raw Ptr"),
            "{unused}"
        );

        let cache_outside = parse_source_with(
            "fn main() { let p = Ptr::from_addr(0x100); dcache_clean_line(p); halt(0); }",
            0,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            cache_outside.contains("dcache_clean_line requires an unsafe block"),
            "{cache_outside}"
        );

        assert!(parse_source_with(
            "fn main() { let p = Ptr::from_addr(0x100); unsafe { dcache_line_copy(p, Ptr::from_addr(0x8000)); dcache_clean_line(p); }; dcache_wait(); halt(0); }",
            0,
        )
        .is_ok());
    }

    #[test]
    fn typed_pointer_views_require_an_explicit_array_element_and_unsafe() {
        for (method, message) in [
            ("as_array()", "needs one element type"),
            ("as_array::<u16, i16>()", "needs one element type"),
            ("as_array::<3>()", "needs one element type"),
            ("as_array::<fix32>()", "Array element type"),
            ("as_array::<u16>(1)", "takes no arguments"),
        ] {
            let source = format!(
                "fn main() {{ let a = unsafe {{ Ptr::from_addr(256).{method} }}; halt(0); }}"
            );
            let error = parse_source_with(&source, 0).err().unwrap().to_string();
            assert!(error.contains(message), "{method}: {error}");
        }
        let error = parse_source_with(
            "fn main() { let a = Ptr::from_addr(256).as_array::<u16>(); halt(0); }",
            0,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(
            error.contains("Ptr::as_array requires an unsafe block"),
            "{error}"
        );
    }
}

#[cfg(test)]
mod legacy_graphics_boundary_tests {
    #[test]
    fn unchecked_entry_keeps_byte_suffix_rejection() {
        let error = super::parse_source("fn f(){let value=1u8;}")
            .err()
            .expect("unchecked byte suffix must reject");
        assert!(error.to_string().contains("unsupported literal suffix"));
    }
}
