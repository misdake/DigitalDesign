//! CpuV3 lowering and symbolic linking with iterative branch relaxation.
//!
//! Control-flow references start in the two-word wide form (PFX12 + relative)
//! and the linker shrinks any branch, jump, or call whose final offset fits
//! the signed 8-bit relative encoding to one word, iterating until the layout
//! is stable.

#[cfg(test)]
mod constant_tests;
#[cfg(test)]
mod enum_method_tests;
mod inline;
mod options;
pub use inline::{
    try_compile_with_inline_report, InlineCompilationReport, InlineFrameCost, InlineOutcome,
    InlineRejection, InlineSourceOrigin,
};
#[cfg(test)]
mod privacy_tests;
#[cfg(test)]
pub(crate) mod resource_tests;
#[cfg(test)]
pub(crate) mod rustc_tests;

pub use options::{CodePadding, CodeReplica, CompilerOptions, FunctionPadding};

use rcc::*;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Compile target-independent RCC IR for the CpuV3 ABI and ISA, panicking on a
/// backend error. Compiler front ends should call [`try_compile`] and report
/// the error instead.
pub fn compile(
    program: rcc::frontend::Program,
    options: &CompilerOptions,
    main: FuncName,
) -> CpuV3Program {
    try_compile(program, options, main).unwrap_or_else(|error| panic!("{error}"))
}

/// Fallible form of [`compile`]: returns a [`BackendError`] for a missing
/// function or an invalid code image so the caller can display it.
pub fn try_compile(
    program: rcc::frontend::Program,
    options: &CompilerOptions,
    main: FuncName,
) -> Result<CpuV3Program, BackendError> {
    try_compile_with_inline_report(program, options, main).map(|(program, _)| program)
}

fn compile_ir(
    functions: HashMap<FuncName, IrFunc>,
    options: &CompilerOptions,
    main: FuncName,
    debug: rcc::frontend::FrontendDebug,
) -> Result<CpuV3Program, BackendError> {
    compile_ir_with_allocations(&functions, options, main, debug).map(|(program, _)| program)
}

#[derive(Clone, Debug)]
struct AllocationCost {
    frame: usize,
    gpr_spill: usize,
    fpu_spill: usize,
}
impl AllocationCost {
    fn compare(&self, function: FuncName, candidate: &Self) -> InlineFrameCost {
        InlineFrameCost {
            function,
            baseline_frame: self.frame,
            candidate_frame: candidate.frame,
            baseline_gpr_spill: self.gpr_spill,
            candidate_gpr_spill: candidate.gpr_spill,
            baseline_fpu_spill: self.fpu_spill,
            candidate_fpu_spill: candidate.fpu_spill,
        }
    }
}
#[derive(Clone, Debug)]
struct FunctionCost {
    allocation: AllocationCost,
    words: usize,
}
struct InlineSelection<'a> {
    originals: &'a HashMap<FuncName, IrFunc>,
    baseline_costs: &'a HashMap<FuncName, FunctionCost>,
    frames: Vec<InlineFrameCost>,
}
impl InlineSelection<'_> {
    fn retain(&mut self, name: FuncName, candidate: &AllocationCost) -> bool {
        let Some(baseline) = self.baseline_costs.get(name) else {
            return true;
        };
        let frame = baseline.allocation.compare(name, candidate);
        let retain = frame.rejection().is_none();
        self.frames.push(frame);
        retain
    }
}
fn allocate_function(
    function: IrFunc,
    options: &CompilerOptions,
    entry: bool,
) -> Result<(IrFunc, Allocation), BackendError> {
    allocate_function_with_call_clobbers(function, options, entry, &HashMap::new())
}

fn allocate_function_with_call_clobbers(
    mut function: IrFunc,
    options: &CompilerOptions,
    entry: bool,
    call_clobbers: &HashMap<FuncName, CallClobbers>,
) -> Result<(IrFunc, Allocation), BackendError> {
    // If-conversion precedes constant-arm hoisting, which can dissolve diamonds.
    if !options.opt.is_disabled() {
        convert_diamonds(&mut function);
    }
    optimize(&mut function, &options.opt);
    let mut convention = CPU_V3_REGISTER_CONVENTION;
    if options.preserve_fpu_across_calls {
        convention.fpu.as_mut().unwrap().callee_saved = abi::FPU_PRESERVED_REGISTERS;
    }
    let (function, mut allocation) =
        try_allocate_with_call_clobbers(&function, options.opt.coalesce, convention, call_clobbers)
            .map_err(BackendError::Allocation)?;
    if entry {
        allocation.callee_saved.clear();
    }
    Ok((function, allocation))
}
fn allocation_cost(function: &IrFunc, allocation: &Allocation) -> AllocationCost {
    let frame = lowering::AlignedSpillFrame::for_function(function, allocation)
        .map_or_else(|| allocation.frame_size(), |frame| frame.maximum_words());
    AllocationCost {
        frame,
        gpr_spill: allocation.spill_slots as usize,
        fpu_spill: allocation.fpu_area_words(),
    }
}
fn compile_ir_with_allocations(
    functions: &HashMap<FuncName, IrFunc>,
    options: &CompilerOptions,
    main: FuncName,
    debug: rcc::frontend::FrontendDebug,
) -> Result<(CpuV3Program, HashMap<FuncName, FunctionCost>), BackendError> {
    compile_ir_selected(functions, options, main, debug, None)
}
fn compile_ir_selected(
    functions: &HashMap<FuncName, IrFunc>,
    options: &CompilerOptions,
    main: FuncName,
    debug: rcc::frontend::FrontendDebug,
    mut selection: Option<&mut InlineSelection<'_>>,
) -> Result<(CpuV3Program, HashMap<FuncName, FunctionCost>), BackendError> {
    let mut pending = BTreeSet::from([main]);
    let mut visited = HashSet::new();
    let mut lowered = Vec::new();
    let mut costs = HashMap::new();
    let mut sources = HashMap::new();
    let mut summaries = HashMap::new();
    let use_call_clobbers = options.use_direct_call_clobbers && !options.opt.is_disabled();
    let ordinary_clobbers = ordinary_call_clobbers(options);
    while let Some(name) = pending.pop_first() {
        if !visited.insert(name) {
            continue;
        }
        let mut source = functions
            .get(name)
            .ok_or_else(|| BackendError::UnknownFunction(name.to_string()))?;
        let (mut function, mut allocation) =
            allocate_function(source.clone(), options, name == main)?;
        if let Some(selector) = selection.as_deref_mut() {
            if !selector.retain(name, &allocation_cost(&function, &allocation)) {
                source = selector
                    .originals
                    .get(name)
                    .ok_or_else(|| BackendError::UnknownFunction(name.to_string()))?;
                (function, allocation) = allocate_function(source.clone(), options, name == main)?;
            }
        }
        // Discover calls only after optimizing/allocating the selected body.
        // Restored callees remain live; constant-disabled dependencies do not.
        for callee in function_callees(&function) {
            if !visited.contains(callee) {
                pending.insert(callee);
            }
        }
        if use_call_clobbers {
            sources.insert(name, source);
            summaries.insert(
                name,
                call_summary(&function, &allocation, ordinary_clobbers),
            );
        }
        let body = lower_function(&function, &allocation, name == main, options.stack_init);
        costs.insert(
            name,
            FunctionCost {
                allocation: allocation_cost(&function, &allocation),
                words: body.size_words(),
            },
        );
        lowered.push((name, body));
    }
    if use_call_clobbers {
        optimize_with_call_summaries(
            &mut lowered,
            &mut costs,
            &sources,
            &summaries,
            options,
            main,
        )?;
    }
    // Discovery order does not determine final code layout.
    lowered.sort_by_key(|(name, _)| (*name != main, *name));
    Ok((
        link(
            lowered.into_iter().map(|(_, body)| body).collect(),
            options,
            debug,
        )?,
        costs,
    ))
}
fn ordinary_call_clobbers(options: &CompilerOptions) -> CallClobbers {
    let gpr = CPU_V3_REGISTER_CONVENTION
        .caller_saved
        .iter()
        .fold(0, |mask, register| mask | 1 << register);
    let mut fpu = u64::MAX >> 1;
    if options.preserve_fpu_across_calls {
        for &register in abi::FPU_PRESERVED_REGISTERS {
            fpu &= !(1 << register);
        }
    }
    CallClobbers { gpr, fpu }
}

struct CallSummary {
    own: CallClobbers,
    direct: BTreeSet<FuncName>,
    opaque: bool,
}

fn call_summary(
    function: &IrFunc,
    allocation: &Allocation,
    ordinary_clobbers: CallClobbers,
) -> CallSummary {
    // r15 is also used by the cross-segment call adapter.
    let mut own = CallClobbers {
        gpr: 1 << 15,
        fpu: 0,
    };
    for (&value, &register) in &allocation.reg {
        if function.class_of(value) == RegClass::Gpr {
            own.gpr |= (1 << register) & ordinary_clobbers.gpr;
        } else {
            let lanes = (1u64 << function.lanes(value)) - 1;
            own.fpu |= (lanes << register) & ordinary_clobbers.fpu;
        }
    }
    let mut direct = BTreeSet::new();
    let mut opaque = false;
    for block in function.rpo() {
        for inst in &function.blocks[block].insts {
            match *inst {
                Instr::Call { func, .. } => {
                    direct.insert(func);
                }
                Instr::CallPtr { .. } | Instr::Jseg { .. } => opaque = true,
                _ => {}
            }
        }
    }
    CallSummary {
        own,
        direct,
        opaque,
    }
}

fn optimize_with_call_summaries(
    lowered: &mut [(FuncName, lowering::LoweredFunction)],
    costs: &mut HashMap<FuncName, FunctionCost>,
    sources: &HashMap<FuncName, &IrFunc>,
    summaries: &HashMap<FuncName, CallSummary>,
    options: &CompilerOptions,
    main: FuncName,
) -> Result<(), BackendError> {
    let ordinary_clobbers = ordinary_call_clobbers(options);
    let mut clobbers = HashMap::from([(main, ordinary_clobbers)]);
    let mut pending: BTreeSet<usize> = (0..lowered.len()).collect();
    while !pending.is_empty() {
        let before = pending.len();
        for index in pending.clone() {
            let (name, body) = &mut lowered[index];
            let summary = &summaries[name];
            // Other bodies may call the entry, but they may only assume the
            // ordinary clobbers. Refine the entry after all summaries settle.
            if *name == main {
                continue;
            }
            if !summary.opaque
                && !summary
                    .direct
                    .iter()
                    .all(|callee| clobbers.contains_key(callee))
            {
                continue;
            }
            let own = try_refine_caller(
                name,
                body,
                costs,
                sources[name],
                summary,
                &clobbers,
                options,
                main,
            )?;
            let mask = if summary.opaque {
                ordinary_clobbers
            } else {
                summary
                    .direct
                    .iter()
                    .fold(own, |mask, callee| mask.union(clobbers[callee]))
            };
            clobbers.insert(*name, mask);
            pending.remove(&index);
        }
        if pending.len() == before {
            // Recursive and unresolved calls use the ordinary ABI. A root can
            // still benefit from other callees whose masks already converged.
            for index in pending {
                let (name, body) = &mut lowered[index];
                try_refine_caller(
                    name,
                    body,
                    costs,
                    sources[name],
                    &summaries[name],
                    &clobbers,
                    options,
                    main,
                )?;
            }
            break;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn try_refine_caller(
    name: FuncName,
    body: &mut lowering::LoweredFunction,
    costs: &mut HashMap<FuncName, FunctionCost>,
    source: &IrFunc,
    summary: &CallSummary,
    clobbers: &HashMap<FuncName, CallClobbers>,
    options: &CompilerOptions,
    main: FuncName,
) -> Result<CallClobbers, BackendError> {
    let ordinary_clobbers = ordinary_call_clobbers(options);
    if !summary.direct.iter().any(|callee| {
        clobbers
            .get(callee)
            .is_some_and(|&mask| mask != ordinary_clobbers)
    }) {
        return Ok(summary.own);
    }
    let (function, allocation) =
        match allocate_function_with_call_clobbers(source.clone(), options, name == main, clobbers)
        {
            Ok(result) => result,
            Err(error) if error.is_resource_limit() => return Ok(summary.own),
            Err(error) => return Err(error),
        };
    let cost = allocation_cost(&function, &allocation);
    let original = &costs[&name].allocation;
    if cost.gpr_spill > original.gpr_spill || cost.frame > original.frame {
        return Ok(summary.own);
    }
    let candidate = lower_function(&function, &allocation, name == main, options.stack_init);
    if candidate.size_words() > body.size_words() + 16 {
        return Ok(summary.own);
    }
    costs.insert(
        name,
        FunctionCost {
            allocation: cost,
            words: candidate.size_words(),
        },
    );
    *body = candidate;
    Ok(call_summary(&function, &allocation, ordinary_clobbers).own)
}

fn function_callees(function: &IrFunc) -> impl Iterator<Item = FuncName> + '_ {
    function
        .rpo()
        .into_iter()
        .flat_map(|block| function.blocks[block].insts.iter())
        .filter_map(|instruction| match instruction {
            Instr::Call { func, .. } | Instr::LoadFuncAddr { func, .. } => Some(*func),
            _ => None,
        })
}

fn reachable_functions(
    functions: &HashMap<FuncName, IrFunc>,
    main: FuncName,
) -> Result<HashSet<FuncName>, BackendError> {
    let mut reachable = HashSet::from([main]);
    let mut work = vec![main];
    while let Some(name) = work.pop() {
        let function = functions
            .get(name)
            .ok_or_else(|| BackendError::UnknownFunction(name.to_string()))?;
        for callee in function_callees(function) {
            if !functions.contains_key(callee) {
                return Err(BackendError::UnknownFunction(callee.to_string()));
            }
            if reachable.insert(callee) {
                work.push(callee);
            }
        }
    }
    Ok(reachable)
}

mod abi;
mod cache_layout;
pub use cache_layout::{FunctionOrder, Rotation};
mod cseg;
mod linker;
mod loop_layout;
mod lowering;
mod program;
use abi::CPU_V3_REGISTER_CONVENTION;
use cseg::link;
pub use linker::{validate_program, ProgramValidationError};
use lowering::lower_function;
pub use program::{
    BackendError, BackendResourceError, BackendResourceKind, CpuV3CodeSegment, CpuV3Program,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cseg_tests;
