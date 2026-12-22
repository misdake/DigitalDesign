//! Multi-CSEG layout and ordinary-ABI far calls. No data-segment state is changed.
use super::{
    abi::{REG_LINK, REG_SP, REG_TMP},
    linker::{
        has_terminal_transfer, link_segment, place_near_calls, relax_branches, trim_interior_guards,
    },
    lowering::{Line, LoweredFunction},
    BackendError, CompilerOptions, CpuV3CodeSegment, CpuV3Program,
};
use crate::{self as cpu, ImmediateOp, SpecialRegister};
use rcc::{frontend::FrontendDebug, FuncName};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const RETURN_WORDS: usize = 4;
// r15 is caller-saved and is outside the argument and return register ranges.
const REG_FAR_PC: u8 = 15;
fn word(word: u16) -> Line {
    Line::Word { word, line: None }
}
// Synthetic blocks have an unconditional continuation: JSEG, tail transfer,
// or a layout-proven fallthrough after removing an adjacent tail jump.
fn synthetic(name: FuncName, lines: Vec<Line>) -> LoweredFunction {
    LoweredFunction {
        name,
        cseg: None,
        lines,
        static_addresses: vec![],
        frame_size: 0,
        local_base: 0,
        gpr_spill_words: 0,
        fpu_spill_words: 0,
        trailing_guard: false,
    }
}
fn header(return_offset: u16) -> LoweredFunction {
    let mut lines = vec![];
    if return_offset != 0 {
        // A far-called default bank must also support cold entry at code_base.
        lines.push(word(cpu::jump_relative(RETURN_WORDS as i16)));
    }
    lines.extend([
        word(cpu::load(REG_TMP, REG_SP, 1)),
        word(cpu::load(REG_FAR_PC, REG_SP, 0)),
        word(cpu::immediate_unsigned(ImmediateOp::Add, REG_SP, 2)),
        word(cpu::jump_segment(REG_TMP, REG_FAR_PC)),
    ]);
    synthetic("<cseg-entry-return>", lines)
}
fn load_constant(lines: &mut Vec<Line>, dst: u8, value: u16) {
    if value < 16 {
        lines.push(word(cpu::immediate_unsigned(
            ImmediateOp::LoadUnsigned,
            dst,
            value as u8,
        )));
    } else {
        lines.extend(cpu::load_immediate16(dst, value).into_iter().map(word));
    }
}
fn save_return(lines: &mut Vec<Line>, return_pc: u16) {
    lines.extend([
        word(cpu::immediate_unsigned(ImmediateOp::Sub, REG_SP, 2)),
        word(cpu::store(REG_LINK, REG_SP, 0)),
        // The original link is safe on the stack; reuse r14 for the caller CSEG.
        // This leaves the destination registers r12/r15 intact for shared entry.
        word(cpu::read_special(REG_LINK, SpecialRegister::CodeSegment)),
        word(cpu::store(REG_LINK, REG_SP, 1)),
    ]);
    load_constant(lines, REG_LINK, return_pc);
}
fn shared_entry(name: FuncName, return_pc: u16) -> LoweredFunction {
    let mut lines = vec![];
    save_return(&mut lines, return_pc);
    lines.push(word(cpu::jump_segment(REG_TMP, REG_FAR_PC)));
    synthetic(name, lines)
}
fn stub(
    name: FuncName,
    target: FuncName,
    cseg: u16,
    return_pc: u16,
    shared: Option<FuncName>,
) -> LoweredFunction {
    let mut lines = vec![];
    if shared.is_none() {
        save_return(&mut lines, return_pc);
    }
    load_constant(&mut lines, REG_TMP, cseg);
    lines.push(Line::LoadFunctionAddress {
        function: target,
        dst: REG_FAR_PC,
        line: None,
        short: false,
    });
    if let Some(function) = shared {
        lines.push(Line::TailCall {
            function,
            line: None,
            short: false,
        });
    } else {
        lines.push(word(cpu::jump_segment(REG_TMP, REG_FAR_PC)));
    }
    synthetic(name, lines)
}
/// Relax absolute offsets together with each bank's local branches. All widths
/// shrink monotonically; a target crossing below 16 can unlock another shrink.
fn relax_banks(
    banks: &mut BTreeMap<u16, Vec<LoweredFunction>>,
    code_base: usize,
) -> HashMap<FuncName, usize> {
    // Function order is now fixed. A terminal tail jump to the very next block
    // has exactly the same control flow as falling through, without an opcode.
    for functions in banks.values_mut() {
        for i in 0..functions.len().saturating_sub(1) {
            let next = functions[i + 1].name;
            let function = &mut functions[i];
            if !function.trailing_guard
                && matches!(function.lines.last(),Some(Line::TailCall{function:target,..}) if *target==next)
            {
                function.lines.pop();
            }
        }
    }
    loop {
        let mut addresses = HashMap::new();
        for functions in banks.values_mut() {
            relax_branches(functions, code_base);
            let mut at = code_base;
            for function in functions {
                addresses.insert(function.name, at);
                at += function.size_words();
            }
        }
        let mut changed = false;
        for functions in banks.values_mut() {
            for function in functions {
                for line in &mut function.lines {
                    if let Line::LoadFunctionAddress {
                        function: target,
                        short,
                        ..
                    } = line
                    {
                        if !*short && addresses[target] < 16 {
                            *short = true;
                            changed = true;
                        }
                    }
                }
            }
        }
        if !changed {
            return addresses;
        }
    }
}

fn reset_bank_relaxation(banks: &mut BTreeMap<u16, Vec<LoweredFunction>>) {
    for line in banks
        .values_mut()
        .flatten()
        .flat_map(|function| &mut function.lines)
    {
        match line {
            Line::Branch { short, .. }
            | Line::Jump { short, .. }
            | Line::Call { short, .. }
            | Line::TailCall { short, .. }
            | Line::LoadFunctionAddress { short, .. } => *short = false,
            _ => {}
        }
    }
}

fn replica_leaf(function: &LoweredFunction) -> bool {
    if function.size_words() > 64 || !has_terminal_transfer(function) {
        return false;
    }
    let mut lines = function.lines.iter();
    while let Some(line) = lines.next() {
        match line {
            Line::Call { .. } | Line::TailCall { .. } | Line::LoadFunctionAddress { .. } => {
                return false;
            }
            Line::Word { word, .. } => match cpu::decode(*word) {
                cpu::Instruction::FpuWord0 { .. } => {
                    if !matches!(lines.next(), Some(Line::Word { .. })) {
                        return false;
                    }
                }
                cpu::Instruction::ReadSpecial {
                    special: SpecialRegister::CodeSegment,
                    ..
                }
                | cpu::Instruction::JumpSegment { .. }
                | cpu::Instruction::JumpAndLinkRegister { .. }
                | cpu::Instruction::JumpRelative { .. } => return false,
                cpu::Instruction::JumpRegister { target } if target != REG_LINK => return false,
                _ => {}
            },
            _ => {}
        }
    }
    true
}

fn append_code_replicas(
    banks: &mut BTreeMap<u16, Vec<LoweredFunction>>,
    options: &CompilerOptions,
    debug: &mut FrontendDebug,
) -> bool {
    let mut copied = false;
    for request in &options.code_replicas {
        let Some(symbol) = debug
            .funcs
            .iter()
            .find(|symbol| {
                debug
                    .symbol_names
                    .get(&symbol.name)
                    .map(String::as_str)
                    .unwrap_or(&symbol.name)
                    == request.function
                    && debug
                        .files
                        .get(usize::from(symbol.file))
                        .is_some_and(|path| path.ends_with(request.source))
            })
            .cloned()
        else {
            continue;
        };
        let Some(body) = banks
            .values()
            .flatten()
            .find(|function| function.name == symbol.name)
            .filter(|body| replica_leaf(body))
            .cloned()
        else {
            continue;
        };
        for &bank in request.caller_segments {
            let Some(functions) = banks.get_mut(&bank) else {
                continue;
            };
            let adapter = format!("<cseg-{bank}-call-{}>", body.name);
            let calls = functions
                .iter_mut()
                .flat_map(|function| &mut function.lines)
                .filter_map(|line| match line {
                    Line::Call { function, .. } if *function == adapter => Some(function),
                    _ => None,
                });
            let mut target: Option<FuncName> = None;
            for call in calls {
                *call = *target.get_or_insert_with(|| {
                    Box::leak(format!("{}__local_{bank}", body.name).into_boxed_str())
                });
            }
            let Some(target) = target else { continue };
            // Preserve the ordinary functions and far adapters when appending a copy.
            let mut replica = body.clone();
            replica.name = target;
            replica.cseg = Some(bank);
            functions.push(replica);
            let mut replica_debug = symbol.clone();
            replica_debug.name = target.to_owned();
            debug.funcs.push(replica_debug);
            debug.symbol_names.insert(
                target.to_owned(),
                format!("{}[local-CSEG-{bank}]", request.function),
            );
            copied = true;
        }
    }
    copied
}

fn apply_code_padding(
    banks: &mut BTreeMap<u16, Vec<LoweredFunction>>,
    addresses: &HashMap<FuncName, usize>,
    options: &CompilerOptions,
    debug: &FrontendDebug,
) -> Option<HashMap<FuncName, usize>> {
    if options.code_padding.is_empty() && options.function_padding.is_empty() {
        return None;
    }
    // Resolve names in the unpadded image. A partial or ambiguous match
    // would change the relative placement of every subsequent cache line.
    let mut pads = options.code_padding.clone();
    for anchor in &options.function_padding {
        let bank = banks.get(&anchor.segment)?;
        let mut matches = debug.funcs.iter().filter(|symbol| {
            debug
                .files
                .get(usize::from(symbol.file))
                .map(String::as_str)
                == Some(anchor.source)
                && debug.symbol_names.get(&symbol.name).unwrap_or(&symbol.name) == anchor.function
                && bank.iter().any(|body| body.name == symbol.name)
        });
        let symbol = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        pads.push(super::CodePadding {
            segment: anchor.segment,
            source: anchor.source,
            before: u16::try_from(*addresses.get(symbol.name.as_str())?).ok()?,
            words: anchor.words,
        });
    }
    let mut padded = banks.clone();
    for padding in &pads {
        let functions = padded.get_mut(&padding.segment)?;
        let at = functions.iter().position(|function| {
            addresses.get(function.name).copied() == Some(usize::from(padding.before))
        })?;
        let previous = functions.get(at.checked_sub(1)?)?;
        // Some tail transfers have already become fallthroughs. Leave the
        // whole profile inactive if a boundary would execute its padding.
        let default_entry =
            debug.default_cseg == Some(padding.segment) && previous.name == "<cseg-entry-return>";
        if padding.words == 0 || default_entry || !has_terminal_transfer(previous) {
            return None;
        }
        let function = debug.funcs.iter().find(|f| f.name == functions[at].name)?;
        if debug.files.get(usize::from(function.file))? != padding.source {
            return None;
        }
        let name = Box::leak(
            format!("<cseg-{}-padding-{:04x}>", padding.segment, padding.before).into_boxed_str(),
        );
        functions.insert(
            at,
            synthetic(name, vec![word(cpu::nop()); usize::from(padding.words)]),
        );
    }
    // Padding can take an existing short call out of range. Re-evaluate every
    // relative branch and absolute stub constant from its wide form.
    reset_bank_relaxation(&mut padded);
    let code_base = usize::from(options.code_base);
    let padded_addresses = relax_banks(&mut padded, code_base);
    if padded.values().any(|functions| {
        code_base
            + functions
                .iter()
                .map(LoweredFunction::size_words)
                .sum::<usize>()
            > 65536
    }) {
        return None;
    }
    *banks = padded;
    Some(padded_addresses)
}
pub(super) fn link(
    mut functions: Vec<LoweredFunction>,
    options: &CompilerOptions,
    mut debug: FrontendDebug,
) -> Result<CpuV3Program, BackendError> {
    let Some(default) = debug.default_cseg else {
        if !options.opt.is_disabled() {
            trim_interior_guards(&mut functions);
            let bodies = 0..functions.len();
            place_near_calls(&mut functions, bodies, usize::from(options.code_base));
        }
        return link_segment(functions, options, debug, &HashMap::new());
    };
    if !options.separate_code_data_segments {
        return Err(BackendError::Cseg(
            "link_csegs requires separate code/data segments".into(),
        ));
    }
    if functions.first().and_then(|f| f.cseg) != Some(default) {
        return Err(BackendError::Cseg(
            "the entry function must use the default CSEG".into(),
        ));
    }
    let placement: HashMap<_, _> = functions
        .iter()
        .map(|f| (f.name, f.cseg.unwrap_or(default)))
        .collect();
    let mut incoming = BTreeSet::new();
    for function in &functions {
        for line in &function.lines {
            if let Line::Call {
                function: target, ..
            } = line
            {
                if placement[function.name] != placement[target] {
                    incoming.insert(placement[target]);
                }
            }
        }
    }
    // Only far-called banks need a return island. If default is never far-called,
    // it keeps its normal entry at code_base and other islands start at offset0.
    let return_offset = u16::from(incoming.contains(&default));
    if !incoming.is_empty()
        && usize::from(options.code_base) + RETURN_WORDS + usize::from(return_offset) > 65536
    {
        return Err(BackendError::Cseg(
            "code_base leaves no room for the CSEG entry/return header".into(),
        ));
    }
    let mut banks: BTreeMap<u16, Vec<LoweredFunction>> = BTreeMap::new();
    for function in functions {
        banks
            .entry(placement[function.name])
            .or_default()
            .push(function);
    }
    let multiple = banks.len() > 1;
    let mut body_ranges = Vec::new();
    for (&bank, functions) in &mut banks {
        if !options.opt.is_disabled() {
            trim_interior_guards(functions);
        }
        let mut targets = BTreeSet::new();
        for function in functions.iter() {
            for line in &function.lines {
                match line {
                    Line::Call {
                        function: target, ..
                    } if placement[target] != bank => {
                        targets.insert(*target);
                    }
                    Line::LoadFunctionAddress {
                        function: target, ..
                    } if multiple => {
                        return Err(BackendError::Cseg(format!(
                            "near function pointer `{target}` is unsupported in a multi-CSEG program; use direct calls"
                        )));
                    }
                    _ => {}
                }
            }
        }
        let stubs: HashMap<_, _> = targets
            .iter()
            .map(|target| {
                (
                    *target,
                    Box::leak(format!("<cseg-{bank}-call-{target}>").into_boxed_str()) as FuncName,
                )
            })
            .collect();
        for function in functions.iter_mut() {
            for line in &mut function.lines {
                if let Line::Call {
                    function: target, ..
                } = line
                {
                    if let Some(stub) = stubs.get(target) {
                        *target = *stub;
                    }
                }
            }
        }
        let ordinary_bodies = functions.len();
        let start = usize::from(incoming.contains(&bank));
        if start != 0 {
            functions.insert(0, header(return_offset));
        }
        let shared = (targets.len() > 1)
            .then(|| Box::leak(format!("<cseg-{bank}-enter>").into_boxed_str()) as FuncName);
        for target in targets {
            functions.push(stub(
                stubs[target],
                target,
                placement[target],
                options.code_base + return_offset,
                shared,
            ));
        }
        if let Some(name) = shared {
            functions.push(shared_entry(name, options.code_base + return_offset));
        }
        body_ranges.push((bank, start..start + ordinary_bodies));
    }
    let layout_enabled = !options.opt.is_disabled()
        && !options.gpu_debug
        && !matches!(options.function_order, super::FunctionOrder::Default)
        && options.code_padding.is_empty()
        && options.function_padding.is_empty();
    // Relaxation can delete a tail jump. Never split that fallthrough,
    // regardless of what the preceding instruction word decodes to.
    let original_lengths = layout_enabled.then(|| {
        banks
            .values()
            .flatten()
            .map(|f| (f.name, f.lines.len()))
            .collect()
    });
    let code_base = usize::from(options.code_base);
    // A smaller relative layout can still widen another bank's absolute stub
    // loads. Compare the fully relaxed banks before accepting the new order.
    let baseline = (multiple && !options.opt.is_disabled()).then(|| {
        let mut original = banks.clone();
        let addresses = relax_banks(&mut original, code_base);
        (original, addresses)
    });
    if !options.opt.is_disabled() {
        for (bank, range) in &body_ranges {
            place_near_calls(banks.get_mut(bank).unwrap(), range.clone(), code_base);
        }
    }
    let mut addresses = relax_banks(&mut banks, code_base);
    if let Some((original, original_addresses)) = baseline {
        let words = |functions: &[LoweredFunction]| {
            functions
                .iter()
                .map(LoweredFunction::size_words)
                .sum::<usize>()
        };
        if banks
            .iter()
            .any(|(bank, functions)| words(functions) > words(&original[bank]))
        {
            banks = original;
            addresses = original_addresses;
        }
    }
    if append_code_replicas(&mut banks, options, &mut debug) {
        reset_bank_relaxation(&mut banks);
        addresses = relax_banks(&mut banks, code_base);
    }
    let mut order = Vec::new();
    if let Some(lengths) = original_lengths {
        let mut candidate = banks.clone();
        if let Some(steps) = super::cache_layout::reorder(
            &mut candidate,
            &body_ranges,
            &lengths,
            code_base,
            &options.function_order,
        ) {
            reset_bank_relaxation(&mut candidate);
            let relocated = relax_banks(&mut candidate, code_base);
            let words =
                |fs: &[LoweredFunction]| fs.iter().map(LoweredFunction::size_words).sum::<usize>();
            if candidate
                .iter()
                .all(|(id, fs)| words(fs) <= words(&banks[id]))
            {
                order = steps;
                banks = candidate;
                addresses = relocated;
            }
        }
    }
    if let Some(padded) = apply_code_padding(&mut banks, &addresses, options, &debug) {
        addresses = padded;
    }
    let mut root = None;
    let mut segments = Vec::new();
    for (bank, functions) in banks {
        let mut linked = link_segment(functions, options, debug.clone(), &addresses)?;
        if bank == default {
            linked.cseg = Some(default);
            root = Some(linked);
        } else {
            segments.push(CpuV3CodeSegment {
                cseg: bank,
                code_base: linked.code_base,
                words: linked.words,
                listing: linked.listing,
                debug: linked.debug,
            });
        }
    }
    let mut root = root.expect("default CSEG contains entry");
    root.function_order = order;
    root.code_segments = segments;
    Ok(root)
}

#[cfg(test)]
mod cache_layout_tests {
    use super::*;
    use crate::rcc_backend::FunctionOrder;

    fn body(name: FuncName, words: usize) -> LoweredFunction {
        let mut f = synthetic(name, vec![word(cpu::halt()); words]);
        f.cseg = Some(7);
        f
    }

    fn image(function_order: FunctionOrder) -> CpuV3Program {
        let mut opts = CompilerOptions::for_separate_code_and_data_segments(0);
        opts.function_order = function_order;
        // Hot starts at 16, 1040 and 2064 alias in the same two-way set.
        let mut functions = vec![
            body("entry", 16),
            body("a", 16),
            body("cold", 1008),
            body("b", 1024),
            body("c", 16),
            body("guard", 1),
        ];
        for (i, f) in functions.iter_mut().enumerate() {
            f.lines[0] = word(cpu::immediate_unsigned(
                ImmediateOp::LoadUnsigned,
                1,
                i as u8,
            ));
        }
        link(
            functions,
            &opts,
            FrontendDebug {
                default_cseg: Some(7),
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn train_and_replay_whole_functions_without_padding() {
        let pcs = [16, 1040, 2064]
            .repeat(8)
            .into_iter()
            .map(|pc| (7 << 16) | pc)
            .collect();
        let baseline = image(FunctionOrder::Default);
        let trained = image(FunctionOrder::Train(pcs));
        assert!(!trained.function_order.is_empty());
        assert_ne!(baseline.words, trained.words);
        assert_eq!(baseline.words.len(), trained.words.len());
        assert_eq!(baseline.words[..16], trained.words[..16]);
        let mut steps = trained.function_order;
        let replay = image(FunctionOrder::Replay(steps.clone()));
        assert_eq!(replay.words, trained.words);
        steps.push([7, 17, 18, 19]);
        let stale = image(FunctionOrder::Replay(steps));
        assert!(stale.function_order.is_empty());
        assert_eq!(stale.words, baseline.words);
    }

    #[test]
    fn replay_long_layout_or_reject_the_entire_manifest() {
        // Alternate two unequal runs. Each inverse uses the updated cut.
        let mut steps = [[7, 16, 32, 1040], [7, 16, 1024, 1040]].repeat(20);
        let baseline = image(FunctionOrder::Default);
        let replay = image(FunctionOrder::Replay(steps.clone()));
        assert_eq!(replay.function_order, steps);
        assert_eq!(replay.words, baseline.words);
        steps.push([7, 16, 32, 1040]);
        let oversized = image(FunctionOrder::Replay(steps));
        assert!(oversized.function_order.is_empty());
        assert_eq!(oversized.words, baseline.words);
    }

    #[test]
    fn reject_cuts_through_short_calls_and_elided_tail_jumps() {
        for tail in [true, false] {
            let mut functions = vec![
                body("entry", 16),
                body("a", 16),
                body("b", 16),
                body("c", 16),
                body("last", 1),
            ];
            if tail {
                functions[1].lines.push(Line::TailCall {
                    function: "b",
                    short: false,
                    line: None,
                });
            } else {
                functions[1].lines[0] = Line::Call {
                    function: "b",
                    short: false,
                    line: None,
                };
            }
            let mut opts = CompilerOptions::for_separate_code_and_data_segments(0);
            opts.function_order = FunctionOrder::Replay(vec![[7, 16, 32, 48]]);
            let output = link(
                functions,
                &opts,
                FrontendDebug {
                    default_cseg: Some(7),
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(output.function_order.is_empty());
        }
    }
}
