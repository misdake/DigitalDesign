//! optimization passes on IrFunc (run before register allocation).
//! all passes are individually switchable via `Opts`.

use crate::compiler::builder::remove_trivial_phis;
use crate::compiler::ir::*;
use crate::CompareOp;
use std::collections::{HashMap, HashSet};
mod local_memory;

#[derive(Clone, Debug)]
pub struct Opts {
    pub const_prop: bool,
    pub cse: bool,
    pub dce: bool,
    pub local_memory: bool,
    /// register coalescing hints (used by the allocator, not a pass here)
    pub coalesce: bool,
}
impl Default for Opts {
    fn default() -> Self {
        Self {
            const_prop: true,
            cse: true,
            dce: true,
            local_memory: true,
            coalesce: true,
        }
    }
}
impl Opts {
    pub fn disabled() -> Self {
        Self {
            const_prop: false,
            cse: false,
            dce: false,
            local_memory: false,
            coalesce: false,
        }
    }

    pub fn is_disabled(&self) -> bool {
        !self.const_prop && !self.cse && !self.dce && !self.local_memory && !self.coalesce
    }
}

pub fn optimize(f: &mut IrFunc, opts: &Opts) {
    let mut hoisted_return_joins = HashSet::new();
    for _ in 0..4 {
        let mut changed = false;
        if opts.const_prop {
            changed |= const_prop(f);
            changed |= fold_memory_addresses(f);
            changed |= fold_signed_products(f);
        }
        if opts.cse {
            changed |= cse(f);
            changed |= forward_memory_values(f);
            changed |= combine_vector_lane_stores(f);
        }
        if opts.local_memory {
            changed |= local_memory::eliminate(f);
        }
        if opts.dce {
            changed |= dce(f);
        }
        changed |= remove_trivial_phis(f);
        if !opts.is_disabled() {
            changed |= hoist_constant_return_arm(f, &mut hoisted_return_joins);
        }
        if !changed {
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// substitution helper (uses only, never defs)
// ---------------------------------------------------------------------------

pub(crate) fn subst_uses(f: &mut IrFunc, replace: &HashMap<VReg, VReg>) {
    let mut subst = |v: &mut VReg| {
        while let Some(&r) = replace.get(v) {
            *v = r;
        }
    };
    for b in &mut f.blocks {
        for phi in &mut b.phis {
            for (_, v) in &mut phi.args {
                subst(v);
            }
        }
        for inst in &mut b.insts {
            inst.for_each_use_mut(&mut subst);
        }
        if let Some(term) = &mut b.term {
            match term {
                Terminator::Jmp { .. } => {}
                Terminator::Br { cmp, .. } => {
                    subst(&mut cmp.lhs);
                    if let CmpRhs::Reg(r) = &mut cmp.rhs {
                        subst(r);
                    }
                }
                Terminator::Ret { values } => values.iter_mut().for_each(&subst),
                Terminator::Halt { signal } => subst(signal),
                Terminator::IcacheInvalidateDelayedAndJump { cseg, target } => {
                    subst(cseg);
                    subst(target);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// constant propagation / folding (+ branch resolution)
// ---------------------------------------------------------------------------

fn fold_bin(op: BinOp, a: u16, b: u16) -> u16 {
    match op {
        BinOp::Add => a.wrapping_add(b),
        BinOp::Sub => a.wrapping_sub(b),
        BinOp::And => a & b,
        BinOp::Or => a | b,
        BinOp::Xor => a ^ b,
    }
}
fn fold_mul(window: MulWindow, a: u16, b: u16) -> u16 {
    let product = u32::from(a) * u32::from(b);
    let shift = match window {
        MulWindow::Low => 0,
        MulWindow::Shift8 => 8,
        MulWindow::Shift16 => 16,
    };
    (product >> shift) as u16
}
fn fold_un(op: UnOp, a: u16) -> Option<u16> {
    Some(match op {
        UnOp::Inv => !a,
        UnOp::Neg => (a as i16).wrapping_neg() as u16,
        UnOp::Not0 => (a != 0) as u16,
        UnOp::Cnt1 => a.count_ones() as u16,
        UnOp::Log2 => {
            if a == 0 {
                0
            } else {
                a.ilog2() as u16
            }
        }
        UnOp::Sextb => (((a << 8) as i16) >> 8) as u16,
        UnOp::Clz => a.leading_zeros() as u16,
    })
}
fn fold_shift(op: ShiftOp, a: u16, amount: u8) -> u16 {
    let amount = u32::from(amount & 15);
    match op {
        ShiftOp::Lsl => a.wrapping_shl(amount),
        ShiftOp::Lsr => a.wrapping_shr(amount),
        ShiftOp::Asr => ((a as i16) >> amount) as u16,
    }
}

/// the constant value of an operand, if known
fn operand_konst(operand: &IntOperand, konst: &[Option<u16>]) -> Option<u16> {
    match operand {
        IntOperand::Imm(value) => Some(*value),
        IntOperand::Reg(v) => konst[*v as usize],
    }
}

fn const_prop(f: &mut IrFunc) -> bool {
    // ----- sparse constant analysis (monotone fixpoint) -----
    fn learn(konst: &mut [Option<u16>], v: VReg, x: u16, changed: &mut bool) {
        if konst[v as usize].is_none() {
            konst[v as usize] = Some(x);
            *changed = true;
        }
    }
    let mut konst: Vec<Option<u16>> = vec![None; f.vreg_count as usize];
    loop {
        let mut changed = false;
        for b in &f.blocks {
            for phi in &b.phis {
                let mut vals = phi.args.iter().map(|&(_, v)| konst[v as usize]);
                if let Some(Some(x)) = vals.next().filter(|first| vals.all(|v| v == *first)) {
                    learn(&mut konst, phi.dst, x, &mut changed);
                }
            }
            for inst in &b.insts {
                match inst {
                    Instr::LoadImm { dst, value } => learn(&mut konst, *dst, *value, &mut changed),
                    Instr::Mov { dst, src } => {
                        if let Some(x) = konst[*src as usize] {
                            learn(&mut konst, *dst, x, &mut changed)
                        }
                    }
                    Instr::Bin { dst, op, lhs, rhs } => {
                        if let (Some(a), Some(b)) =
                            (konst[*lhs as usize], operand_konst(rhs, &konst))
                        {
                            learn(&mut konst, *dst, fold_bin(*op, a, b), &mut changed);
                        }
                    }
                    Instr::Mul {
                        dst,
                        window,
                        lhs,
                        rhs,
                    } => {
                        if let (Some(a), Some(b)) =
                            (konst[*lhs as usize], operand_konst(rhs, &konst))
                        {
                            learn(&mut konst, *dst, fold_mul(*window, a, b), &mut changed);
                        }
                    }
                    Instr::Un { dst, op, src } => {
                        if let Some(a) = konst[*src as usize] {
                            if let Some(x) = fold_un(*op, a) {
                                learn(&mut konst, *dst, x, &mut changed);
                            }
                        }
                    }
                    Instr::Shift {
                        dst,
                        op,
                        src,
                        amount,
                    } => {
                        if let (Some(a), Some(n)) =
                            (konst[*src as usize], operand_konst(amount, &konst))
                        {
                            learn(&mut konst, *dst, fold_shift(*op, a, n as u8), &mut changed);
                        }
                    }
                    _ => {}
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut changed = false;

    // ----- rewrite folded defs into LoadImm -----
    for b in &mut f.blocks {
        for inst in &mut b.insts {
            let (dst, value) = match inst {
                Instr::Bin { dst, .. }
                | Instr::Mul { dst, .. }
                | Instr::Un { dst, .. }
                | Instr::Shift { dst, .. }
                | Instr::Mov { dst, .. } => (*dst, konst[*dst as usize]),
                _ => continue,
            };
            if let Some(value) = value {
                *inst = Instr::LoadImm { dst, value };
                changed = true;
            }
        }
    }

    // Keep encodable constants as immediates at their use sites. Larger
    // constants stay in vregs so loop-invariant loads remain outside loops;
    // otherwise codegen would materialize them into REG_TMP at every compare.
    for block in &mut f.blocks {
        let Some(Terminator::Br { cmp, .. }) = &mut block.term else {
            continue;
        };
        let CmpRhs::Reg(rhs) = cmp.rhs else {
            continue;
        };
        let Some(value) = konst[rhs as usize] else {
            continue;
        };
        let encodable = if cmp.signed {
            (-8..=7).contains(&(value as i16))
        } else {
            value <= 15
        };
        if encodable {
            cmp.rhs = CmpRhs::Imm(value);
            changed = true;
        }
    }

    changed |= use_unsigned_cmp_after_nonnegative_guard(f, &konst);

    // ----- resolve constant branches -----
    for b in 0..f.blocks.len() {
        let (cmp, if_true, if_false) = match &f.blocks[b].term {
            Some(Terminator::Br {
                cmp,
                if_true,
                if_false,
            }) => (*cmp, *if_true, *if_false),
            _ => continue,
        };
        let Some(lhs) = konst[cmp.lhs as usize] else {
            continue;
        };
        let rhs = match cmp.rhs {
            CmpRhs::Imm(v) => v,
            CmpRhs::Reg(r) => match konst[r as usize] {
                Some(v) => v,
                None => continue,
            },
        };
        let ordering = if cmp.signed {
            (lhs as i16).cmp(&(rhs as i16))
        } else {
            lhs.cmp(&rhs)
        };
        let taken = match cmp.cond {
            CompareOp::Never => false,
            CompareOp::Greater => ordering.is_gt(),
            CompareOp::Equal => ordering.is_eq(),
            CompareOp::Less => ordering.is_lt(),
            CompareOp::GreaterEqual => !ordering.is_lt(),
            CompareOp::NotEqual => !ordering.is_eq(),
            CompareOp::LessEqual => !ordering.is_gt(),
            CompareOp::Always => true,
        };
        let (target, dead) = if taken {
            (if_true, if_false)
        } else {
            (if_false, if_true)
        };
        f.blocks[b].term = Some(Terminator::Jmp { target });
        // remove the dead CFG edge
        f.blocks[dead].preds.retain(|&p| p != b);
        for phi in &mut f.blocks[dead].phis {
            phi.args.retain(|&(p, _)| p != b);
        }
        changed = true;
    }

    changed
}

/// A signed lower-bound guard can make a following small positive comparison
/// eligible for the unsigned cmp_i instruction. Restrict this to a block with
/// one predecessor, so the range fact is guaranteed on every path.
fn use_unsigned_cmp_after_nonnegative_guard(f: &mut IrFunc, konst: &[Option<u16>]) -> bool {
    let mut rewrites = vec![];
    for block in 0..f.blocks.len() {
        let [pred] = f.blocks[block].preds.as_slice() else {
            continue;
        };
        let Some(Terminator::Br {
            cmp: guard,
            if_true,
            if_false,
        }) = &f.blocks[*pred].term
        else {
            continue;
        };
        if !guard.signed || if_true == if_false {
            continue;
        }
        let CmpRhs::Imm(raw_bound) = guard.rhs else {
            continue;
        };
        let relation = if *if_true == block {
            guard.cond
        } else if *if_false == block {
            guard.cond.invert()
        } else {
            continue;
        };
        let bound = raw_bound as i16;
        let proves_nonnegative = match relation {
            CompareOp::GreaterEqual | CompareOp::Equal => bound >= 0,
            CompareOp::Greater => bound >= -1,
            _ => false,
        };
        if !proves_nonnegative {
            continue;
        }
        let Some(Terminator::Br { cmp, .. }) = &f.blocks[block].term else {
            continue;
        };
        let rhs = match cmp.rhs {
            CmpRhs::Imm(rhs) => rhs,
            CmpRhs::Reg(rhs) => match konst[rhs as usize] {
                Some(value) => value,
                None => continue,
            },
        };
        if cmp.signed && cmp.lhs == guard.lhs && rhs <= 15 && (rhs as i16) >= 0 {
            rewrites.push((block, rhs));
        }
    }
    for &(block, rhs) in &rewrites {
        let Some(Terminator::Br { cmp, .. }) = &mut f.blocks[block].term else {
            unreachable!();
        };
        cmp.rhs = CmpRhs::Imm(rhs);
        cmp.signed = false;
    }
    !rewrites.is_empty()
}

fn compute_dominators(f: &IrFunc, rpo: &[BlockId]) -> Vec<HashSet<BlockId>> {
    let mut doms: Vec<HashSet<BlockId>> = vec![HashSet::new(); f.blocks.len()];
    doms[f.entry].insert(f.entry);
    loop {
        let mut changed = false;
        for &block in rpo {
            if block == f.entry {
                continue;
            }
            let mut intersection: Option<HashSet<BlockId>> = None;
            for &pred in &f.blocks[block].preds {
                if doms[pred].is_empty() {
                    continue;
                }
                intersection = Some(match intersection {
                    None => doms[pred].clone(),
                    Some(current) => current.intersection(&doms[pred]).copied().collect(),
                });
            }
            let mut next = intersection.unwrap_or_default();
            next.insert(block);
            if next != doms[block] {
                doms[block] = next;
                changed = true;
            }
        }
        if !changed {
            return doms;
        }
    }
}

/// Turn a constant arm of a return diamond into a default value established
/// before the condition. All branches for that arm can then target the common
/// return block directly, allowing the successful arm to fall through after
/// overwriting the return register.
fn hoist_constant_return_arm(f: &mut IrFunc, transformed: &mut HashSet<BlockId>) -> bool {
    let rpo = f.rpo();
    let doms = compute_dominators(f, &rpo);

    for join in rpo {
        // Hoisting both constant arms would make the later default overwrite
        // the earlier one before the condition executes.
        if transformed.contains(&join) {
            continue;
        }
        let return_value = match &f.blocks[join].term {
            Some(Terminator::Ret { values }) if values.len() == 1 => values[0],
            _ => continue,
        };
        if !f.blocks[join].insts.is_empty() || f.blocks[join].phis.len() != 1 {
            continue;
        }
        let phi = &f.blocks[join].phis[0];
        if phi.dst != return_value {
            continue;
        }
        for &(constant_block, incoming) in &phi.args {
            let constant = &f.blocks[constant_block];
            let value = match constant.insts.as_slice() {
                [Instr::LoadImm { dst, value }] if *dst == incoming => *value,
                _ => continue,
            };
            if !constant.phis.is_empty()
                || !matches!(constant.term, Some(Terminator::Jmp { target }) if target == join)
                || constant.preds.is_empty()
            {
                continue;
            }
            let Some(hoist) = doms[constant_block]
                .iter()
                .filter(|&&block| block != constant_block)
                .max_by_key(|&&block| doms[block].len())
                .copied()
            else {
                continue;
            };
            let old_preds = f.blocks[constant_block].preds.clone();

            f.blocks[hoist].insts.push(Instr::LoadImm {
                dst: incoming,
                value,
            });
            // This is scheduled initialization of the result, not execution
            // of the source-level else arm.
            let scheduled_line = f.blocks[hoist].term_line.or(f.block_lines[hoist]);
            f.blocks[hoist].lines.push(scheduled_line);

            for &pred in &old_preds {
                match &mut f.blocks[pred].term {
                    Some(Terminator::Jmp { target }) => {
                        if *target == constant_block {
                            *target = join;
                        }
                    }
                    Some(Terminator::Br {
                        if_true, if_false, ..
                    }) => {
                        if *if_true == constant_block {
                            *if_true = join;
                        }
                        if *if_false == constant_block {
                            *if_false = join;
                        }
                    }
                    _ => {}
                }
            }
            f.blocks[constant_block].insts.clear();
            f.blocks[constant_block].lines.clear();
            f.blocks[constant_block].preds.clear();

            f.blocks[join].preds.retain(|&pred| pred != constant_block);
            f.blocks[join].preds.extend(old_preds.iter().copied());
            let phi = &mut f.blocks[join].phis[0];
            phi.args.retain(|&(pred, _)| pred != constant_block);
            phi.args
                .extend(old_preds.into_iter().map(|pred| (pred, incoming)));
            transformed.insert(join);
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// CSE / GVN (dominator-scoped) + copy propagation
// ---------------------------------------------------------------------------

#[derive(Hash, Eq, PartialEq, Clone, Debug)]
enum Key {
    Bin(BinOp, VReg, IntOperand),
    Mul(MulWindow, VReg, IntOperand),
    Un(UnOp, VReg),
    Shift(ShiftOp, VReg, IntOperand),
    Imm(u16),
    FpuFromInt(VReg),
    FpuBin(FpuScalarBinOp, VReg, VReg),
    FpuUn(FpuUnOp, VReg),
    FpuToInt(VReg),
    FpuToLo(VReg),
    FpuToHi(VReg),
}

fn canon_operand(replace: &HashMap<VReg, VReg>, operand: IntOperand) -> IntOperand {
    match operand {
        IntOperand::Imm(value) => IntOperand::Imm(value),
        IntOperand::Reg(v) => {
            let mut v = v;
            while let Some(&r) = replace.get(&v) {
                v = r;
            }
            IntOperand::Reg(v)
        }
    }
}

fn cse(f: &mut IrFunc) -> bool {
    // dominators (simple iterative)
    let rpo = f.rpo();
    let doms = compute_dominators(f, &rpo);
    // dom tree children (idom = strict dominator with the largest dom set)
    let mut children: Vec<Vec<BlockId>> = vec![vec![]; f.blocks.len()];
    for &b in &rpo {
        if b == f.entry {
            continue;
        }
        if let Some(idom) = doms[b]
            .iter()
            .filter(|&&d| d != b)
            .max_by_key(|&&d| doms[d].len())
            .copied()
        {
            children[idom].push(b);
        }
    }

    // Copy/CSE aliasing is only sound for a vreg with a single definition.
    let multi_def = mutable_values(f);

    fn canon(replace: &HashMap<VReg, VReg>, mut v: VReg) -> VReg {
        while let Some(&r) = replace.get(&v) {
            v = r;
        }
        v
    }
    fn pure_key(inst: &Instr, replace: &HashMap<VReg, VReg>) -> Option<(Key, VReg)> {
        match inst {
            Instr::Bin { dst, op, lhs, rhs } => {
                let (mut a, mut b) = (canon(replace, *lhs), canon_operand(replace, *rhs));
                if matches!(op, BinOp::Add | BinOp::And | BinOp::Or | BinOp::Xor) {
                    if let IntOperand::Reg(rb) = b {
                        if a > rb {
                            b = IntOperand::Reg(a);
                            a = rb;
                        }
                    }
                }
                Some((Key::Bin(*op, a, b), *dst))
            }
            Instr::Mul {
                dst,
                window,
                lhs,
                rhs,
            } => {
                // every multiply window is commutative
                let (mut a, mut b) = (canon(replace, *lhs), canon_operand(replace, *rhs));
                if let IntOperand::Reg(rb) = b {
                    if a > rb {
                        b = IntOperand::Reg(a);
                        a = rb;
                    }
                }
                Some((Key::Mul(*window, a, b), *dst))
            }
            Instr::Un { dst, op, src } => Some((Key::Un(*op, canon(replace, *src)), *dst)),
            Instr::Shift {
                dst,
                op,
                src,
                amount,
            } => Some((
                Key::Shift(*op, canon(replace, *src), canon_operand(replace, *amount)),
                *dst,
            )),
            Instr::LoadImm { dst, value } => Some((Key::Imm(*value), *dst)),
            Instr::FpuFromInt { dst, src_gpr } => {
                Some((Key::FpuFromInt(canon(replace, *src_gpr)), *dst))
            }
            Instr::FpuBin { dst, op, lhs, rhs } => Some((
                Key::FpuBin(*op, canon(replace, *lhs), canon(replace, *rhs)),
                *dst,
            )),
            Instr::FpuUn { dst, op, src } => Some((Key::FpuUn(*op, canon(replace, *src)), *dst)),
            Instr::FpuToInt { dst_gpr, src } => {
                Some((Key::FpuToInt(canon(replace, *src)), *dst_gpr))
            }
            Instr::FpuToLo { dst_gpr, src } => Some((Key::FpuToLo(canon(replace, *src)), *dst_gpr)),
            Instr::FpuToHi { dst_gpr, src } => Some((Key::FpuToHi(canon(replace, *src)), *dst_gpr)),
            _ => None,
        }
    }

    let mut replace: HashMap<VReg, VReg> = HashMap::new();
    let mut changed = false;
    fn walk(
        b: BlockId,
        f: &IrFunc,
        children: &[Vec<BlockId>],
        multi_def: &HashSet<VReg>,
        scope: &mut HashMap<Key, VReg>,
        replace: &mut HashMap<VReg, VReg>,
        changed: &mut bool,
    ) {
        let mut added = vec![];
        for inst in &f.blocks[b].insts {
            if !multi_def.is_empty() {
                let mut unstable = false;
                inst.for_each_use(&mut |v| unstable |= multi_def.contains(&v));
                if unstable {
                    continue;
                }
            }
            match inst {
                Instr::Mov { dst, src } | Instr::FpuMov { dst, src } => {
                    if !multi_def.contains(dst) {
                        replace.insert(*dst, canon(replace, *src));
                        *changed = true;
                    }
                }
                _ => {
                    if let Some((key, dst)) = pure_key(inst, replace) {
                        if multi_def.contains(&dst) {
                            continue;
                        }
                        if let Some(&found) = scope.get(&key) {
                            replace.insert(dst, found);
                            *changed = true;
                        } else {
                            scope.insert(key.clone(), dst);
                            added.push(key);
                        }
                    }
                }
            }
        }
        for &c in &children[b] {
            walk(c, f, children, multi_def, scope, replace, changed);
        }
        for k in added {
            scope.remove(&k);
        }
    }
    {
        let mut scope = HashMap::new();
        walk(
            f.entry,
            f,
            &children,
            &multi_def,
            &mut scope,
            &mut replace,
            &mut changed,
        );
    }

    if changed {
        subst_uses(f, &replace);
    }
    changed
}

fn mutable_values(f: &IrFunc) -> HashSet<VReg> {
    let mut definitions: HashSet<VReg> = f.params.iter().copied().collect();
    let mut mutable = HashSet::new();
    for block in &f.blocks {
        for def in block.phis.iter().map(|p| p.dst).chain(
            block
                .insts
                .iter()
                .flat_map(crate::compiler::regalloc::inst_defs),
        ) {
            if !definitions.insert(def) {
                mutable.insert(def);
            }
        }
    }
    mutable
}

fn use_counts(f: &IrFunc) -> Vec<u32> {
    let mut uses = vec![0u32; f.vreg_count as usize];
    let mut note = |v: VReg| uses[v as usize] += 1;
    for block in &f.blocks {
        for phi in &block.phis {
            for &(_, v) in &phi.args {
                note(v);
            }
        }
        for inst in &block.insts {
            inst.for_each_use(&mut note);
        }
        if let Some(term) = &block.term {
            for v in crate::compiler::regalloc::term_uses(term) {
                note(v);
            }
        }
    }
    uses
}

// An exact signed word shifted left by 16 can use the hardware Q16
// conversion. Move the matching right shift into its only product.
fn fold_signed_products(f: &mut IrFunc) -> bool {
    use crate::compiler::regalloc::inst_defs;
    if !f.blocks.iter().any(|b| {
        b.insts.iter().any(|i| {
            matches!(
                i,
                Instr::FpuBin {
                    op: FpuScalarBinOp::Mul(FpuMulWindow::Low32 | FpuMulWindow::Shift8),
                    ..
                }
            )
        })
    }) {
        return false;
    }
    let mutable = mutable_values(f);
    let mut defs = vec![None; f.vreg_count as usize];
    let uses = use_counts(f);
    for (bid, b) in f.blocks.iter().enumerate() {
        for (i, inst) in b.insts.iter().enumerate() {
            for v in inst_defs(inst) {
                if !mutable.contains(&v) {
                    defs[v as usize] = Some((bid, i));
                }
            }
        }
    }
    let mut changed = false;
    for bid in 0..f.blocks.len() {
        for i in 0..f.blocks[bid].insts.len() {
            let Instr::FpuBin {
                op: FpuScalarBinOp::Mul(window),
                lhs,
                rhs,
                ..
            } = f.blocks[bid].insts[i]
            else {
                continue;
            };
            let target = match window {
                FpuMulWindow::Low32 => FpuMulWindow::Shift16,
                FpuMulWindow::Shift8 => FpuMulWindow::Shift24,
                _ => continue,
            };
            let def = |v: VReg| defs[v as usize].map(|(b, j)| &f.blocks[b].insts[j]);
            let source = [lhs, rhs].into_iter().find_map(|v| {
                if uses[v as usize] != 1 {
                    return None;
                }
                let Instr::FpuFromHi {
                    src, src_gpr: hi, ..
                } = *def(v)?
                else {
                    return None;
                };
                let Instr::FpuFromLo { src_gpr: lo, .. } = *def(src)? else {
                    return None;
                };
                if mutable.contains(&lo) {
                    return None;
                }
                let signed = match *def(hi)? {
                    Instr::Shift {
                        op: ShiftOp::Asr,
                        src,
                        amount: IntOperand::Imm(15),
                        ..
                    } => src == lo,
                    Instr::LoadImm { value: high, .. } => {
                        let Instr::LoadImm { value: low, .. } = *def(lo)? else {
                            return None;
                        };
                        ((low as i16) >> 15) as u16 == high
                    }
                    _ => false,
                };
                signed.then_some((defs[v as usize]?, v, lo))
            });
            if let Some(((b, j), dst, src_gpr)) = source {
                f.blocks[b].insts[j] = Instr::FpuFromInt { dst, src_gpr };
                if let Instr::FpuBin { op, .. } = &mut f.blocks[bid].insts[i] {
                    *op = FpuScalarBinOp::Mul(target);
                }
                changed = true;
            }
        }
    }
    changed
}

// Address arithmetic and memory displacements both wrap at sixteen bits before
// DSEG translation. Fold after type checking, so named constants and constant
// expressions get the same addressing mode without bypassing frontend rules.
fn fold_memory_addresses(f: &mut IrFunc) -> bool {
    let mutable = mutable_values(f);
    let definitions: HashMap<_, _> = f
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter_map(|inst| match inst {
            Instr::LoadImm { dst, .. } | Instr::Mov { dst, .. } | Instr::Bin { dst, .. }
                if !mutable.contains(dst) =>
            {
                Some((*dst, inst))
            }
            _ => None,
        })
        .collect();
    let constant = |operand| match operand {
        IntOperand::Imm(value) => Some(value),
        IntOperand::Reg(value) => match definitions.get(&value) {
            Some(Instr::LoadImm { value, .. }) => Some(*value),
            _ => None,
        },
    };
    let uses = use_counts(f);
    // base + (index + field) can reuse the address of base[index]. Only
    // rewrite single-use sums, and keep snapshots of mutable indices intact.
    let indexed_field = |base: VReg, offset: u16| {
        if uses[base as usize] != 1 {
            return None;
        }
        let Instr::Bin {
            op: BinOp::Add,
            lhs,
            rhs: IntOperand::Reg(rhs),
            ..
        } = **definitions.get(&base)?
        else {
            return None;
        };
        for (index, ptr) in [(rhs, lhs), (lhs, rhs)] {
            let Some(Instr::Bin {
                op: BinOp::Add,
                lhs: raw,
                rhs: field,
                ..
            }) = definitions.get(&index)
            else {
                continue;
            };
            if mutable.contains(raw) || uses[index as usize] != 1 {
                continue;
            }
            if let Some(add) = constant(*field) {
                let displacement = offset.wrapping_add(add);
                if add != 0 && displacement <= 15 {
                    return Some((ptr, *raw, displacement));
                }
            }
        }
        None
    };
    let mut indexed = HashMap::new();
    let mut replacements = HashMap::new();
    for block in &f.blocks {
        for inst in &block.insts {
            let (original, displacement) = match *inst {
                Instr::LoadMem { base, offset, .. } | Instr::StoreMem { base, offset, .. } => {
                    (base, offset)
                }
                _ => continue,
            };
            if mutable.contains(&original) {
                continue;
            }
            let (mut base, mut offset) = (original, displacement as u16);
            for _ in 0..f.vreg_count {
                let next = match definitions.get(&base) {
                    Some(Instr::Mov { src, .. }) => Some((*src, 0)),
                    Some(Instr::Bin {
                        op: BinOp::Add,
                        lhs,
                        rhs,
                        ..
                    }) => constant(*rhs).map(|value| (*lhs, value)).or_else(|| {
                        let IntOperand::Reg(rhs) = rhs else {
                            return None;
                        };
                        constant(IntOperand::Reg(*lhs)).map(|value| (*rhs, value))
                    }),
                    Some(Instr::Bin {
                        op: BinOp::Sub,
                        lhs,
                        rhs,
                        ..
                    }) => constant(*rhs).map(|value| (*lhs, value.wrapping_neg())),
                    _ => None,
                };
                let Some((next, add)) = next.filter(|(base, _)| !mutable.contains(base)) else {
                    break;
                };
                base = next;
                offset = offset.wrapping_add(add);
            }
            if base == original {
                if let Some((ptr, index, field)) = indexed_field(base, offset) {
                    indexed.insert(base, (ptr, index));
                    offset = field;
                }
            }
            if (base, offset as i16) != (original, displacement) {
                replacements.insert((original, displacement), (base, offset as i16));
            }
        }
    }
    for inst in f.blocks.iter_mut().flat_map(|b| &mut b.insts) {
        if let Instr::Bin { dst, lhs, rhs, .. } = inst {
            if let Some(&(ptr, raw)) = indexed.get(dst) {
                *lhs = ptr;
                *rhs = IntOperand::Reg(raw);
            }
        }
        if let Instr::LoadMem { base, offset, .. } | Instr::StoreMem { base, offset, .. } = inst {
            if let Some(&(new_base, new_offset)) = replacements.get(&(*base, *offset)) {
                (*base, *offset) = (new_base, new_offset);
            }
        }
    }
    !replacements.is_empty()
}

// Observable operations are also memory-value barriers: calls can write through
// escaped pointers, and device/cache/segment operations can change visible data.
pub(super) fn has_observable_effect(inst: &Instr) -> bool {
    matches!(
        inst,
        Instr::StoreMem { .. }
            | Instr::StoreStatic { .. }
            | Instr::StoreSp { .. }
            | Instr::StoreLocal { .. }
            | Instr::FpuStore { .. }
            | Instr::FpuVecStore { .. }
            | Instr::Call { .. }
            | Instr::CallPtr { .. }
            | Instr::DevSend { .. }
            | Instr::DevRecv { .. }
            | Instr::DcacheInvalidateAll
            | Instr::DcacheLineCopy { .. }
            | Instr::DcacheCleanLine { .. }
            | Instr::DcacheWait
            | Instr::MtsrDseg { .. }
            | Instr::Jseg { .. }
            | Instr::Signal { .. }
    )
}

// Resolve frame-relative addresses without keeping a pointer live: this tracks
// identities, not machine-register reuse. Only single-definition values qualify.
fn frame_addresses(f: &IrFunc, mutable: &HashSet<VReg>) -> HashMap<VReg, u16> {
    let mut addresses = HashMap::new();
    let mut constants = HashMap::new();
    for block in f.rpo() {
        for inst in &f.blocks[block].insts {
            let known = match *inst {
                Instr::AddrOfLocal { dst, slot } => Some((dst, slot)),
                Instr::Mov { dst, src } => addresses.get(&src).map(|&slot| (dst, slot)),
                Instr::Bin {
                    dst,
                    op: BinOp::Add | BinOp::Sub,
                    lhs,
                    rhs,
                } => {
                    let offset = match rhs {
                        IntOperand::Imm(value) => Some(value),
                        IntOperand::Reg(reg) => constants.get(&reg).copied(),
                    };
                    addresses.get(&lhs).zip(offset).map(|(&slot, offset)| {
                        let slot = if matches!(inst, Instr::Bin { op: BinOp::Sub, .. }) {
                            slot.wrapping_sub(offset)
                        } else {
                            slot.wrapping_add(offset)
                        };
                        (dst, slot)
                    })
                }
                Instr::LoadImm { dst, value } if !mutable.contains(&dst) => {
                    constants.insert(dst, value);
                    None
                }
                _ => None,
            };
            if let Some((dst, slot)) = known.filter(|(dst, _)| !mutable.contains(dst)) {
                addresses.insert(dst, slot);
            }
        }
    }
    addresses
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ReadWidth {
    Word,
    FpuLanes(u8),
}

#[derive(Clone, Default)]
struct ForwardedWords {
    locals: HashMap<u16, VReg>,
    memory: HashMap<(VReg, i16, ReadWidth), VReg>,
}

// Resolve scalar fields of local aggregates to their exact frame words. Carry
// either kind of word across a join only when every predecessor has supplied
// the same SSA value. Unknown writes can alias both kinds, including via
// different DSEG windows.
fn forward_memory_values(f: &mut IrFunc) -> bool {
    let mutable = mutable_values(f);
    let addresses = frame_addresses(f, &mutable);
    let lanes = &f.vreg_lanes;
    let local = |base, offset: i16| {
        addresses
            .get(&base)
            .map(|slot| slot.wrapping_add(offset as u16))
            .filter(|slot| *slot < f.local_slots)
    };
    let mut changed = false;
    let mut outgoing: Vec<Option<ForwardedWords>> = vec![None; f.blocks.len()];
    for id in f.rpo() {
        let block = &mut f.blocks[id];
        let mut words = ForwardedWords::default();
        if let Some((first, rest)) = block.preds.split_first() {
            if id != f.entry && rest.iter().all(|&pred| outgoing[pred].is_some()) {
                if let Some(values) = &outgoing[*first] {
                    words.clone_from(values);
                    for &pred in rest {
                        let incoming = outgoing[pred].as_ref().unwrap();
                        words
                            .locals
                            .retain(|slot, value| incoming.locals.get(slot) == Some(value));
                        words
                            .memory
                            .retain(|address, value| incoming.memory.get(address) == Some(value));
                    }
                }
            }
        }
        let ForwardedWords {
            ref mut locals,
            ref mut memory,
        } = words;
        for inst in &mut block.insts {
            match *inst {
                Instr::LoadLocal { dst, slot } => {
                    if let Some(&src) = locals.get(&slot) {
                        *inst = Instr::Mov { dst, src };
                        changed = true;
                    } else if !mutable.contains(&dst) {
                        locals.insert(slot, dst);
                    }
                }
                Instr::LoadMem { dst, base, offset } if !mutable.contains(&base) => {
                    if let Some(slot) = local(base, offset) {
                        if let Some(&src) = locals.get(&slot) {
                            *inst = Instr::Mov { dst, src };
                            changed = true;
                        } else {
                            *inst = Instr::LoadLocal { dst, slot };
                            changed = true;
                            if !mutable.contains(&dst) {
                                locals.insert(slot, dst);
                            }
                        }
                        continue;
                    }
                    if let Some(&src) = memory.get(&(base, offset, ReadWidth::Word)) {
                        *inst = Instr::Mov { dst, src };
                        changed = true;
                    } else if !mutable.contains(&dst) {
                        memory.insert((base, offset, ReadWidth::Word), dst);
                    }
                }
                Instr::FpuLoad {
                    dst,
                    base_gpr,
                    offset,
                }
                | Instr::FpuVecLoad {
                    dst,
                    base_gpr,
                    offset,
                } if !mutable.contains(&base_gpr) => {
                    let width = lanes[dst as usize];
                    let address = (base_gpr, offset, ReadWidth::FpuLanes(width));
                    if let Some(&src) = memory.get(&address) {
                        *inst = if width == 1 {
                            Instr::FpuMov { dst, src }
                        } else {
                            Instr::FpuVecMove { dst, src }
                        };
                        changed = true;
                    } else if !mutable.contains(&dst) {
                        memory.insert(address, dst);
                    }
                }
                Instr::FpuStore {
                    base_gpr,
                    offset,
                    src,
                }
                | Instr::FpuVecStore {
                    base_gpr,
                    offset,
                    src,
                } => {
                    locals.clear();
                    memory.clear();
                    if !mutable.contains(&base_gpr) && !mutable.contains(&src) {
                        let width = ReadWidth::FpuLanes(lanes[src as usize]);
                        memory.insert((base_gpr, offset, width), src);
                    }
                }
                Instr::StoreLocal { slot, src } => {
                    memory.clear();
                    locals.remove(&slot);
                    if !mutable.contains(&src) {
                        locals.insert(slot, src);
                    }
                }
                Instr::StoreMem { base, offset, src } => {
                    memory.clear();
                    if let Some(slot) = local(base, offset) {
                        *inst = Instr::StoreLocal { slot, src };
                        changed = true;
                        locals.remove(&slot);
                        if !mutable.contains(&src) {
                            locals.insert(slot, src);
                        }
                    } else {
                        locals.clear();
                    }
                    if local(base, offset).is_none()
                        && !mutable.contains(&base)
                        && !mutable.contains(&src)
                    {
                        memory.insert((base, offset, ReadWidth::Word), src);
                    }
                }
                _ if has_observable_effect(inst) => {
                    locals.clear();
                    memory.clear();
                }
                _ => {}
            }
        }
        outgoing[id] = Some(words);
    }
    changed
}

// Fold a full vector's adjacent lane-extract/store pairs into one FSTV.
// Match only an uninterrupted sequence with the same base and increasing offsets:
// no load/call/other store may move across this transformation. Keep lane defs for
// any later users; ordinary DCE removes them when the scalar stores were the only use.
fn combine_vector_lane_stores(f: &mut IrFunc) -> bool {
    let mut changed = false;
    let lanes = &f.vreg_lanes;
    for block in &mut f.blocks {
        let old = std::mem::take(&mut block.insts);
        let lines = std::mem::take(&mut block.lines);
        let mut at = 0;
        while at < old.len() {
            let matched = match old.get(at..at + 2) {
                Some(
                    [Instr::FpuVecLane { dst, src, lane: 0 }, Instr::FpuStore {
                        base_gpr,
                        offset,
                        src: value,
                    }],
                ) if dst == value => {
                    let count = usize::from(lanes[*src as usize]);
                    ((2..=4).contains(&count)
                        && (0..count).all(|i| {
                            matches!(old.get(at + i*2..at + i*2 + 2),
                            Some([Instr::FpuVecLane { dst: d, src: s, lane },
                                  Instr::FpuStore { base_gpr: b, offset: o, src: v }])
                            if s == src && usize::from(*lane) == i && d == v &&
                               b == base_gpr && i32::from(*o) == i32::from(*offset) + (i as i32)*2)
                        }))
                    .then_some((count, *base_gpr, *offset, *src))
                }
                _ => None,
            };
            if let Some((count, base_gpr, offset, src)) = matched {
                for i in 0..count {
                    block.insts.push(old[at + i * 2].clone());
                    block.lines.push(lines[at + i * 2]);
                }
                block.insts.push(Instr::FpuVecStore {
                    base_gpr,
                    offset,
                    src,
                });
                block.lines.push(lines[at + 1]);
                at += count * 2;
                changed = true;
            } else {
                block.insts.push(old[at].clone());
                block.lines.push(lines[at]);
                at += 1;
            }
        }
    }
    changed
}

// ---------------------------------------------------------------------------
// dead code elimination
// ---------------------------------------------------------------------------

fn dce(f: &mut IrFunc) -> bool {
    let mut useful: HashSet<VReg> = HashSet::new();
    // seed: side-effecting instructions and terminators
    loop {
        let mut changed = false;
        let mark = |v: VReg, useful: &mut HashSet<VReg>, changed: &mut bool| {
            if useful.insert(v) {
                *changed = true;
            }
        };
        for b in &f.blocks {
            for phi in &b.phis {
                if useful.contains(&phi.dst) {
                    for &(_, v) in &phi.args {
                        mark(v, &mut useful, &mut changed);
                    }
                }
            }
            for inst in &b.insts {
                // SIGNAL is an observable compiler barrier and never dies
                let root = has_observable_effect(inst);
                let defs = crate::compiler::regalloc::inst_defs(inst);
                if root || defs.iter().any(|d| useful.contains(d)) {
                    for u in crate::compiler::regalloc::inst_uses(inst) {
                        mark(u, &mut useful, &mut changed);
                    }
                }
            }
            if let Some(term) = &b.term {
                for u in match term {
                    Terminator::Jmp { .. } => vec![],
                    Terminator::Br { cmp, .. } => match &cmp.rhs {
                        CmpRhs::Reg(r) => vec![cmp.lhs, *r],
                        CmpRhs::Imm(_) => vec![cmp.lhs],
                    },
                    Terminator::Ret { values } => values.clone(),
                    Terminator::Halt { signal } => vec![*signal],
                    Terminator::IcacheInvalidateDelayedAndJump { cseg, target } => {
                        vec![*cseg, *target]
                    }
                } {
                    mark(u, &mut useful, &mut changed);
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut changed = false;
    for b in &mut f.blocks {
        let before = b.insts.len() + b.phis.len();
        b.phis.retain(|p| useful.contains(&p.dst));
        let keep = |inst: &Instr| {
            let defs = crate::compiler::regalloc::inst_defs(inst);
            // removable instructions are those without side effects
            let removable = matches!(
                inst,
                Instr::Bin { .. }
                    | Instr::Mul { .. }
                    | Instr::Un { .. }
                    | Instr::Shift { .. }
                    | Instr::Mov { .. }
                    | Instr::LoadImm { .. }
                    | Instr::LoadMem { .. }
                    | Instr::LoadSp { .. }
                    | Instr::LoadLocal { .. }
                    | Instr::AddrOfLocal { .. }
                    | Instr::Mfsr { .. }
                    | Instr::Bool { .. }
                    | Instr::CMov { .. }
                    | Instr::FpuBin { .. }
                    | Instr::FpuUn { .. }
                    | Instr::FpuSpecial { .. }
                    | Instr::FpuMov { .. }
                    | Instr::FpuFromInt { .. }
                    | Instr::FpuFromLo { .. }
                    | Instr::FpuFromHi { .. }
                    | Instr::FpuToInt { .. }
                    | Instr::FpuToLo { .. }
                    | Instr::FpuToHi { .. }
                    | Instr::FpuLoad { .. }
                    | Instr::AddrOfFpuSpill { .. }
                    | Instr::FpuVecBin { .. }
                    | Instr::FpuVecMulS { .. }
                    | Instr::FpuVecUn { .. }
                    | Instr::FpuVecMove { .. }
                    | Instr::FpuVecConstruct { .. }
                    | Instr::FpuVecLane { .. }
                    | Instr::FpuDotStore { .. }
                    | Instr::FpuVecLoad { .. }
            );
            !removable || defs.iter().any(|d| useful.contains(d))
        };
        let insts = std::mem::take(&mut b.insts);
        let lines = std::mem::take(&mut b.lines);
        for (inst, line) in insts.into_iter().zip(lines) {
            if keep(&inst) {
                b.insts.push(inst);
                b.lines.push(line);
            }
        }
        changed |= before != b.insts.len() + b.phis.len();
    }
    changed
}

// ---------------------------------------------------------------------------
// safe if-conversion (CpuV3): simple one-instruction diamonds become a
// Boolean-producing comparison or a conditional move
// ---------------------------------------------------------------------------

/// One arm of a convertible diamond, seen from its phi argument: the arm is
/// empty (the phi uses an earlier value directly), a single LoadImm, a single
/// Mov, or a single pure value instruction; it has exactly one predecessor and
/// ends in a plain jump.
#[derive(Clone)]
enum ArmValue {
    /// value vreg used as-is
    Reg(VReg),
    /// constant produced by the arm's own LoadImm
    Imm(u16),
    /// value produced by a single pure instruction, which is hoisted into the
    /// branch block (the instruction defines the phi argument)
    Expr(Instr),
}

/// the vreg an instruction defines, if it is one of the value-producing forms
/// this pass can hoist
fn hoistable_def(inst: &Instr) -> Option<VReg> {
    match inst {
        Instr::Bin { dst, .. }
        | Instr::Mul { dst, .. }
        | Instr::Shift { dst, .. }
        | Instr::Un { dst, .. } => Some(*dst),
        _ => None,
    }
}

/// whether an instruction is side-effect-free, non-faulting, and lowers
/// without an internal branch (so it can run unconditionally before the
/// compare). `Log2` is excluded because it expands to a branch.
fn hoistable_value(inst: &Instr) -> bool {
    match inst {
        Instr::Bin { .. } | Instr::Mul { .. } | Instr::Shift { .. } => true,
        Instr::Un { op, .. } => !matches!(op, UnOp::Log2),
        _ => false,
    }
}

fn diamond_arm(
    f: &IrFunc,
    block: BlockId,
    pred: BlockId,
    phi_arg: VReg,
) -> Option<(ArmValue, BlockId)> {
    let arm = &f.blocks[block];
    if !arm.phis.is_empty() || arm.preds.as_slice() != [pred] {
        return None;
    }
    let Some(Terminator::Jmp { target }) = arm.term else {
        return None;
    };
    match arm.insts.as_slice() {
        [] => Some((ArmValue::Reg(phi_arg), target)),
        [Instr::LoadImm { dst, value }] if *dst == phi_arg => Some((ArmValue::Imm(*value), target)),
        [Instr::Mov { dst, src }] if *dst == phi_arg => Some((ArmValue::Reg(*src), target)),
        [inst] if hoistable_def(inst) == Some(phi_arg) && hoistable_value(inst) => {
            Some((ArmValue::Expr(inst.clone()), target))
        }
        _ => None,
    }
}

/// Convert simple if-expression diamonds to `Bool`/`CMov` instructions.
///
/// Eligible shape (each arm is empty, a single LoadImm, a single Mov, or a
/// single pure value instruction, so there are no side effects, no faults, and
/// no nested control flow):
///
/// ```text
/// B: br cmp, T, F
/// T: ...; jmp J
/// F: ...; jmp J
/// J: dst = phi [(T, vT), (F, vF)]   (J's preds are exactly T and F)
/// ```
///
/// The converted form (compare + move + conditional move, or one Boolean
/// comparison) never exceeds the branchy form (compare + branch + jump + arm
/// words) in static word count. Only the CpuV3 backend runs this pass, and
/// only with optimizations enabled; CpuV2 keeps the branchy expansion.
/// Resolve a `CmpRhs::Reg` back to `CmpRhs::Imm` when the register is defined
/// by a single LoadImm, so constant comparisons in converted diamonds select
/// the immediate encodings.
fn resolve_cmp_imm(f: &IrFunc, cmp: &Cmp) -> Cmp {
    let mut cmp = *cmp;
    if let CmpRhs::Reg(v) = cmp.rhs {
        let value = f.blocks.iter().flat_map(|b| &b.insts).find_map(|inst| {
            if let Instr::LoadImm { dst, value } = inst {
                (*dst == v).then_some(*value)
            } else {
                None
            }
        });
        if let Some(value) = value {
            cmp.rhs = CmpRhs::Imm(value);
        }
    }
    cmp
}

pub fn convert_diamonds(f: &mut IrFunc) -> bool {
    let mut changed = false;
    for b in 0..f.blocks.len() {
        let Some(Terminator::Br {
            cmp,
            if_true,
            if_false,
        }) = f.blocks[b].term.clone()
        else {
            continue;
        };
        if if_true == if_false || if_true == b || if_false == b {
            continue;
        }
        // only the six real predicates map to hardware conditions
        if matches!(cmp.cond, CompareOp::Never | CompareOp::Always) {
            continue;
        }
        // find the join: one block with exactly these two preds and one phi
        // selecting between the two arm values
        let mut converted = None;
        for join in 0..f.blocks.len() {
            if join == b || join == if_true || join == if_false {
                continue;
            }
            if f.blocks[join].preds.as_slice() != [if_true, if_false]
                && f.blocks[join].preds.as_slice() != [if_false, if_true]
            {
                continue;
            }
            if f.blocks[join].phis.len() != 1 {
                continue;
            }
            let phi = &f.blocks[join].phis[0];
            let v_true = phi
                .args
                .iter()
                .find(|&&(p, _)| p == if_true)
                .map(|&(_, v)| v);
            let v_false = phi
                .args
                .iter()
                .find(|&&(p, _)| p == if_false)
                .map(|&(_, v)| v);
            let (Some(v_true), Some(v_false)) = (v_true, v_false) else {
                continue;
            };
            let (Some((true_value, _)), Some((false_value, _))) = (
                diamond_arm(f, if_true, b, v_true),
                diamond_arm(f, if_false, b, v_false),
            ) else {
                continue;
            };
            // Only GPR diamonds are converted: the Boolean/CMov lowering is a
            // GPR form, and an FPU phi would otherwise be rewritten to a plain
            // `Mov` between F registers.
            if f.class_of(phi.dst) != RegClass::Gpr {
                continue;
            }
            converted = Some((join, phi.dst, true_value, false_value));
            break;
        }
        let Some((join, dst, true_value, false_value)) = converted else {
            continue;
        };
        let cmp = resolve_cmp_imm(f, &cmp);
        let line = f.blocks[b].term_line;

        // Boolean materialization: arms are exactly 1 and 0 (in any order)
        let bool_cmp = match (&true_value, &false_value) {
            (ArmValue::Imm(1), ArmValue::Imm(0)) => Some(cmp),
            (ArmValue::Imm(0), ArmValue::Imm(1)) => {
                let mut inverted = cmp;
                inverted.cond = inverted.cond.invert();
                Some(inverted)
            }
            _ => None,
        };
        let mut insts = vec![];
        if let Some(bool_cmp) = bool_cmp {
            insts.push(Instr::Bool { dst, cmp: bool_cmp });
        } else {
            // Hoist any arm that computes its value: a pure single instruction
            // can run unconditionally before the compare. Arms are independent
            // in SSA, so the order between them is irrelevant.
            let mut arm_def = |arm: &ArmValue| -> Option<VReg> {
                if let ArmValue::Expr(inst) = arm {
                    insts.push(inst.clone());
                    hoistable_def(inst)
                } else {
                    None
                }
            };
            let true_def = arm_def(&true_value);
            let false_def = arm_def(&false_value);
            // Keep both arms as SSA inputs. Initializing dst here would give
            // it two definitions and incorrectly expose the false constant to
            // constant propagation even when the condition selects the true arm.
            let fallback = f.fresh_vreg(crate::RegClass::Gpr);
            match &false_value {
                ArmValue::Imm(value) => insts.push(Instr::LoadImm {
                    dst: fallback,
                    value: *value,
                }),
                ArmValue::Reg(src) => insts.push(Instr::Mov {
                    dst: fallback,
                    src: *src,
                }),
                ArmValue::Expr(_) => insts.push(Instr::Mov {
                    dst: fallback,
                    src: false_def.expect("computed arm has a defined value"),
                }),
            }
            let src = match true_value {
                ArmValue::Imm(value) => {
                    let tmp = f.fresh_vreg(crate::RegClass::Gpr);
                    insts.push(Instr::LoadImm { dst: tmp, value });
                    tmp
                }
                ArmValue::Reg(src) => src,
                ArmValue::Expr(_) => true_def.expect("computed arm has a defined value"),
            };
            insts.push(Instr::CMov {
                dst,
                cmp,
                src,
                fallback,
            });
        }

        let block = &mut f.blocks[b];
        for inst in insts {
            block.insts.push(inst);
            block.lines.push(line);
        }
        block.term = Some(Terminator::Jmp { target: join });
        for dead in [if_true, if_false] {
            // The arm blocks become unreachable: drop their terminator too so no
            // later pass can rediscover an edge from them to the join.
            let arm = &mut f.blocks[dead];
            arm.insts.clear();
            arm.lines.clear();
            arm.phis.clear();
            arm.preds.clear();
            arm.term = None;
            arm.term_line = None;
        }
        f.blocks[join].phis.clear();
        f.blocks[join].preds = vec![b];
        changed = true;
    }
    changed
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::builder::FuncBuilder;
    use crate::CompareOp;

    fn opt(f: &mut IrFunc) {
        optimize(f, &Opts::default());
    }

    #[test]
    fn test_const_prop() {
        let (mut b, _) = FuncBuilder::new("f", 0, 1);
        let x = b.load_imm(2);
        let y = b.load_imm(3);
        let z = b.bin(BinOp::Add, x, y);
        b.ret(&[z]);
        let mut f = b.finish();
        opt(&mut f);
        let text = f.to_string();
        assert!(text.contains("imm 5"), "{text}");
        assert!(!text.contains("add "), "{text}");
    }

    #[test]
    fn conditional_value_remains_single_definition_before_constant_propagation() {
        let (mut b, params) = FuncBuilder::new("selection", 1, 1);
        let x = b.get(params[0]);
        let zero = b.load_imm(0);
        let result = b.new_var();
        let cmp = b.cmp(x, CmpRhs::Reg(zero), CompareOp::Equal);
        b.if_else(
            cmp,
            |b| {
                let two = b.load_imm(2);
                b.set(result, two);
            },
            |b| {
                let one = b.load_imm(1);
                b.set(result, one);
            },
        );
        let selected = b.get(result);
        let one = b.load_imm(1);
        let output = b.bin(BinOp::Add, selected, one);
        b.ret(&[output]);
        let mut f = b.finish();
        assert!(convert_diamonds(&mut f));
        let mut definitions = HashSet::new();
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            for def in crate::compiler::regalloc::inst_defs(inst) {
                assert!(definitions.insert(def), "redefined v{def}");
            }
        }
        opt(&mut f);
        assert!(
            f.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .any(|i| matches!(i, Instr::CMov { .. })),
            "{f}"
        );
        let returned = f
            .blocks
            .iter()
            .find_map(|b| match &b.term {
                Some(Terminator::Ret { values }) => Some(values[0]),
                _ => None,
            })
            .unwrap();
        assert!(
            !f.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .any(|i| matches!(i,Instr::LoadImm{dst,..}if *dst==returned)),
            "conditional result was folded to one arm: {f}"
        );
    }

    #[test]
    fn test_branch_fold() {
        let (mut b, _) = FuncBuilder::new("f", 0, 1);
        let x = b.load_imm(2);
        let y = b.load_imm(3);
        let cmp = b.cmp(x, CmpRhs::Reg(y), CompareOp::Less);
        let r = b.new_var();
        b.if_else(
            cmp,
            |b| {
                let v = b.load_imm(10);
                b.set(r, v);
            },
            |b| {
                let v = b.load_imm(20);
                b.set(r, v);
            },
        );
        let v = b.get(r);
        b.ret(&[v]);
        let mut f = b.finish();
        opt(&mut f);
        let text = f.to_string();
        // 2 < 3 is always true: no conditional branch remains
        assert!(!text.contains("br "), "{text}");
        assert!(text.contains("imm 10"), "{text}");
    }

    #[test]
    fn test_cse() {
        let (mut b, params) = FuncBuilder::new("f", 2, 1);
        let (x, y) = (b.get(params[0]), b.get(params[1]));
        let s1 = b.bin(BinOp::Add, x, y);
        let s2 = b.bin(BinOp::Add, x, y);
        let z = b.bin(BinOp::Add, s1, s2);
        b.ret(&[z]);
        let mut f = b.finish();
        opt(&mut f);
        // s2 is replaced by s1; only two adds remain (s1's and z = s1 + s1)
        let adds = f.blocks[0]
            .insts
            .iter()
            .filter(|i| matches!(i, Instr::Bin { .. }))
            .count();
        assert_eq!(adds, 2, "{}", f);
    }

    #[test]
    fn constant_memory_addresses_fold_with_word_wrapping() {
        let (mut b, args) = FuncBuilder::new("addresses", 1, 1);
        let base = b.get(args[0]);
        let minus_one = b.load_imm(65535);
        let a = b.bin(BinOp::Add, minus_one, base);
        let c = b.bin_imm(BinOp::Sub, a, 2);
        let value = b.load_mem(c, 4);
        b.store_mem(c, -7, value);
        b.ret(&[value]);
        let mut f = b.finish();
        assert!(fold_memory_addresses(&mut f));
        assert!(f.blocks[0]
            .insts
            .iter()
            .any(|i| matches!(i, Instr::LoadMem { base: p, offset: 1, .. } if *p == base)));
        assert!(f.blocks[0]
            .insts
            .iter()
            .any(|i| matches!(i, Instr::StoreMem { base: p, offset: -10, .. } if *p == base)));
    }

    #[test]
    fn indexed_fields_fold_into_short_load_and_store_displacements() {
        let (mut b, args) = FuncBuilder::new("fields", 2, 1);
        let ptr = b.get(args[0]);
        let index = b.get(args[1]);
        let x = b.bin_imm(BinOp::Add, index, 3);
        let a = b.bin(BinOp::Add, ptr, x);
        let value = b.load_mem(a, 1);
        let y = b.bin_imm(BinOp::Add, index, 15);
        let c = b.bin(BinOp::Add, y, ptr);
        b.store_mem(c, 0, value);
        b.ret(&[value]);
        let mut f = b.finish();
        assert!(fold_memory_addresses(&mut f));
        let body = &f.blocks[0].insts;
        for addr in [a, c] {
            assert!(body.iter().any(|i| matches!(i,
                Instr::Bin {op: BinOp::Add, dst, lhs, rhs: IntOperand::Reg(rhs)}
                if (*dst, *lhs, *rhs) == (addr, ptr, index))));
        }
        assert!(body.iter().any(|i| matches!(i,
            Instr::LoadMem {base, offset: 4, ..} if *base == a)));
        assert!(body.iter().any(|i| matches!(i,
            Instr::StoreMem {base, offset: 15, ..} if *base == c)));
    }

    #[test]
    fn indexed_fields_preserve_escaping_addresses_and_mutable_indices() {
        for shared in [false, true] {
            let (mut b, args) = FuncBuilder::new("preserve", 2, 1);
            let ptr = b.get(args[0]);
            let index = b.get(args[1]);
            let x = b.bin_imm(BinOp::Add, index, 3);
            let a = b.bin(BinOp::Add, ptr, x);
            let value = b.load_mem(a, 0);
            b.ret(&[if shared { a } else { value }]);
            let mut f = b.finish();
            if !shared {
                f.blocks[0].insts.insert(
                    1,
                    Instr::LoadImm {
                        dst: index,
                        value: 77,
                    },
                );
            }
            assert!(!fold_memory_addresses(&mut f));
        }
    }

    #[test]
    fn address_folding_keeps_a_snapshot_of_a_redefined_base() {
        let (mut b, args) = FuncBuilder::new("addresses", 1, 1);
        let base = b.get(args[0]);
        let address = b.bin_imm(BinOp::Add, base, 3);
        let value = b.load_mem(address, 0);
        b.ret(&[value]);
        let mut f = b.finish();
        f.blocks[0].insts.insert(
            1,
            Instr::LoadImm {
                dst: base,
                value: 123,
            },
        );
        assert!(!fold_memory_addresses(&mut f));
        assert!(
            matches!(f.blocks[0].insts[2], Instr::LoadMem { base, offset: 0, .. } if base == address)
        );
    }

    #[test]
    fn frame_word_forwarding_unifies_separate_addresses_and_preserves_other_slots() {
        let (mut b, args) = FuncBuilder::new("f", 1, 4);
        let value = b.get(args[0]);
        let slots = b.alloc_local_slots(3);
        b.store_local(slots + 1, value);
        let first = b.addr_of_local(slots);
        let field = b.bin_imm(BinOp::Add, first, 1);
        let a = b.load_mem(field, 0);
        let second = b.addr_of_local(slots);
        b.store_mem(second, 2, value);
        let c = b.load_mem(second, 1);
        let d = b.load_local(slots + 2);
        b.call("opaque", &[second], 0);
        let e = b.load_mem(second, 1);
        b.ret(&[a, c, d, e]);
        let mut f = b.finish();
        assert!(forward_memory_values(&mut f));
        let moves = f.blocks[0]
            .insts
            .iter()
            .filter_map(|inst| match inst {
                Instr::Mov { dst, src } => Some((*dst, *src)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(moves, vec![(a, value), (c, value), (d, value)]);
        assert!(f.blocks[0].insts.iter().any(
            |inst| matches!(inst, Instr::LoadLocal { dst, slot } if *dst == e && *slot == slots + 1)
        ));
    }

    #[test]
    fn frame_word_forwarding_requires_agreement_at_a_join() {
        for overwrite in [false, true] {
            let (mut b, args) = FuncBuilder::new("join", 1, 1);
            let value = b.get(args[0]);
            let slot = b.alloc_local_slots(1);
            b.store_local(slot, value);
            let test = b.cmp(value, CmpRhs::Imm(0), CompareOp::Equal);
            b.if_then(test, |b| {
                if overwrite {
                    let other = b.load_imm(42);
                    b.store_local(slot, other);
                }
            });
            let result = b.load_local(slot);
            b.ret(&[result]);
            let mut function = b.finish();
            forward_memory_values(&mut function);
            let forwarded = function.blocks.iter().flat_map(|block| &block.insts).any(
                |inst| matches!(inst, Instr::Mov { dst, src } if *dst == result && *src == value),
            );
            assert_eq!(forwarded, !overwrite);
        }
    }

    #[test]
    fn indirect_memory_forwarding_respects_writes_on_one_predecessor() {
        for write in [false, true] {
            let (mut b, args) = FuncBuilder::new("indirect_join", 2, 1);
            let address = b.get(args[0]);
            let condition = b.get(args[1]);
            let before = b.load_mem(address, 3);
            let test = b.cmp(condition, CmpRhs::Imm(0), CompareOp::Equal);
            b.if_then(test, |b| {
                if write {
                    // A different address operand can still alias the first load.
                    b.store_mem(condition, 3, before);
                }
            });
            let after = b.load_mem(address, 3);
            b.ret(&[after]);
            let mut f = b.finish();
            forward_memory_values(&mut f);
            let forwarded = f.blocks.iter().flat_map(|block| &block.insts).any(
                |inst| matches!(inst, Instr::Mov { dst, src } if *dst == after && *src == before),
            );
            assert_eq!(forwarded, !write);
        }
    }

    #[test]
    fn fpu_store_forwards_only_the_exact_width_and_address() {
        let (mut b, args) = FuncBuilder::new("roundtrip", 2, 1);
        let base = b.get(args[0]);
        let n = b.get(args[1]);
        let src = b.fpu_from_int(n);
        b.fpu_store(base, 2, src);
        let dst = b.fpu_load(base, 2);
        let other = b.fpu_load(base, 4);
        let vec = b.fpu_vec_load(base, 2, 2);
        let result = b.fpu_to_int(dst);
        b.ret(&[result]);
        let mut f = b.finish();
        assert!(forward_memory_values(&mut f));
        let insts = &f.blocks[0].insts;
        assert!(insts
            .iter()
            .any(|i| matches!(i, Instr::FpuMov { dst: d, src: s } if (*d, *s) == (dst, src))));
        assert!(insts
            .iter()
            .any(|i| matches!(i, Instr::FpuLoad { dst, .. } if *dst == other)));
        assert!(insts
            .iter()
            .any(|i| matches!(i, Instr::FpuVecLoad { dst, .. } if *dst == vec)));
    }

    #[test]
    fn fpu_memory_forwarding_keeps_widths_distinct_and_obeys_join_barriers() {
        for write in [false, true] {
            let (mut b, args) = FuncBuilder::new("float_join", 2, 2);
            let base = b.get(args[0]);
            let condition = b.get(args[1]);
            b.load_mem(base, 0);
            let scalar = b.fpu_load(base, 0);
            let vector = b.fpu_vec_load(base, 0, 2);
            let test = b.cmp(condition, CmpRhs::Imm(0), CompareOp::Equal);
            b.if_then(test, |b| {
                if write {
                    // The store can alias either read without sharing its base SSA value.
                    b.fpu_store(condition, 0, scalar);
                }
            });
            let scalar_after = b.fpu_load(base, 0);
            let vector_after = b.fpu_vec_load(base, 0, 2);
            b.ret(&[scalar_after, vector_after]);
            let mut f = b.finish();
            forward_memory_values(&mut f);
            let instructions = || f.blocks.iter().flat_map(|block| &block.insts);
            assert!(instructions()
                .any(|inst| matches!(inst, Instr::FpuLoad { dst, .. } if *dst == scalar)));
            assert!(instructions()
                .any(|inst| matches!(inst, Instr::FpuVecLoad { dst, .. } if *dst == vector)));
            assert_eq!(instructions().any(|inst| matches!(inst, Instr::FpuMov { dst, src } if (*dst, *src) == (scalar_after, scalar))), !write);
            assert_eq!(instructions().any(|inst| matches!(inst, Instr::FpuVecMove { dst, src } if (*dst, *src) == (vector_after, vector))), !write);
        }
    }

    #[test]
    fn memory_values_forward_only_exact_locations_and_stable_definitions() {
        let (mut b, args) = FuncBuilder::new("f", 2, 3);
        let ptr = b.get(args[0]);
        let value = b.get(args[1]);
        let local = b.alloc_local_slots(1);
        b.store_local(local, value);
        let a = b.load_local(local);
        b.store_mem(ptr, 0, a);
        let c = b.load_mem(ptr, 0);
        let d = b.load_mem(ptr, 1);
        let e = b.load_mem(ptr, 1);
        b.ret(&[c, d, e]);
        let mut f = b.finish();
        assert!(forward_memory_values(&mut f));
        assert!(matches!(f.blocks[0].insts[1], Instr::Mov { dst, src }
            if dst == a && src == value));
        assert!(matches!(f.blocks[0].insts[3], Instr::Mov { dst, src }
            if dst == c && src == a));
        assert!(matches!(f.blocks[0].insts[4], Instr::LoadMem { .. }));
        assert!(matches!(f.blocks[0].insts[5], Instr::Mov { dst, src }
            if dst == e && src == d));

        // Return-arm hoisting can introduce non-SSA values. A store snapshots
        // its current value, so a later definition must not change the load.
        f.blocks[0].insts.push(Instr::LoadImm {
            dst: value,
            value: 7,
        });
        f.blocks[0].insts.push(Instr::LoadImm {
            dst: value,
            value: 8,
        });
        f.blocks[0].insts[1] = Instr::LoadLocal {
            dst: a,
            slot: local,
        };
        assert!(!forward_memory_values(&mut f));
        assert!(matches!(f.blocks[0].insts[1], Instr::LoadLocal { .. }));
    }

    #[test]
    fn memory_forwarding_respects_aliases_and_external_barriers() {
        let (mut b, args) = FuncBuilder::new("f", 2, 0);
        let ptr = b.get(args[0]);
        let value = b.get(args[1]);
        let local = b.alloc_local_slots(1);
        let barriers = [
            Instr::StoreMem {
                base: ptr,
                offset: 16384,
                src: value,
            },
            Instr::StoreLocal {
                slot: local,
                src: value,
            },
            Instr::FpuStore {
                base_gpr: ptr,
                offset: 0,
                src: value,
            },
            Instr::FpuVecStore {
                base_gpr: ptr,
                offset: 0,
                src: value,
            },
            Instr::Call {
                func: "opaque",
                args: vec![ptr],
                rets: vec![],
            },
            Instr::CallPtr {
                addr: ptr,
                args: vec![],
                rets: vec![],
            },
            Instr::DevRecv {
                dst: value,
                device: 0,
                channel: 0,
            },
            Instr::DevSend {
                device: 0,
                channel: 0,
                src: value,
            },
            Instr::DcacheInvalidateAll,
            Instr::DcacheLineCopy {
                source: ptr,
                destination: ptr,
            },
            Instr::DcacheCleanLine { address: ptr },
            Instr::DcacheWait,
            Instr::MtsrDseg {
                src: value,
                index: Some(3),
            },
            Instr::Signal {
                signal_type: 0,
                value,
            },
        ];
        let before = b.load_mem(ptr, 0);
        let after = b.load_mem(ptr, 0);
        let after_local = b.load_local(local);
        b.ret(&[]);
        let template = b.finish();
        for barrier in barriers {
            let mut f = template.clone();
            f.blocks[0].insts = vec![
                Instr::StoreLocal {
                    slot: local,
                    src: value,
                },
                Instr::LoadMem {
                    dst: before,
                    base: ptr,
                    offset: 0,
                },
                barrier.clone(),
                Instr::LoadMem {
                    dst: after,
                    base: ptr,
                    offset: 0,
                },
                Instr::LoadLocal {
                    dst: after_local,
                    slot: local,
                },
            ];
            forward_memory_values(&mut f);
            assert!(
                matches!(f.blocks[0].insts[3], Instr::LoadMem { .. }),
                "{barrier:?}"
            );
            // A direct store to this local may forward its new value; every
            // other barrier invalidates the saved local value as well.
            assert_eq!(
                matches!(f.blocks[0].insts[4], Instr::LoadLocal { .. }),
                !matches!(barrier, Instr::StoreLocal { .. }),
                "{barrier:?}"
            );
        }
    }

    #[test]
    fn signed_word_product_changes_one_window_only_for_private_operands() {
        use FpuMulWindow::*;
        for (window, expected, shared, shift) in [
            (Low32, Shift16, false, 15),
            (Shift8, Shift24, false, 15),
            (Low32, Low32, true, 15),
            (Low32, Low32, false, 14),
            (Shift16, Shift16, false, 15),
        ] {
            let (mut b, args) = FuncBuilder::new("product", 2, 2);
            let lo = b.get(args[0]);
            let other = b.get(args[1]);
            let hi = b.shift(ShiftOp::Asr, lo, shift);
            let low = b.fpu_from_lo(lo);
            let word = b.fpu_from_hi(low, hi);
            let rhs = b.fpu_from_int(other);
            let product = b.fpu_bin(FpuScalarBinOp::Mul(window), rhs, word);
            let a = b.fpu_to_lo(product);
            let z = b.fpu_to_hi(if shared { word } else { product });
            b.ret(&[a, z]);
            let mut f = b.finish();
            opt(&mut f);
            let expected_op = FpuScalarBinOp::Mul(expected);
            assert!(f.blocks[0]
                .insts
                .iter()
                .any(|i| { matches!(i, Instr::FpuBin { op, .. } if *op == expected_op) }));
        }
    }

    #[test]
    fn repeated_scalar_math_shares_only_identical_expressions() {
        let (mut b, args) = FuncBuilder::new("f", 2, 2);
        let lhs = b.get(args[0]);
        let rhs = b.get(args[1]);
        let a = b.fpu_from_int(lhs);
        let c = b.fpu_from_int(rhs);
        let x = b.fpu_bin(FpuBinOp::Sub, a, c);
        let y = b.fpu_bin(FpuBinOp::Sub, a, c);
        let z = b.fpu_bin(FpuBinOp::Sub, c, a);
        let first = b.fpu_to_int(x);
        let second = b.fpu_to_int(y);
        let third = b.fpu_to_int(z);
        let sum = b.bin(BinOp::Add, first, second);
        b.ret(&[sum, third]);
        let mut f = b.finish();
        opt(&mut f);
        let insts = &f.blocks[0].insts;
        assert_eq!(
            insts
                .iter()
                .filter(|i| matches!(i, Instr::FpuBin { .. }))
                .count(),
            2
        );
        assert_eq!(
            insts
                .iter()
                .filter(|i| matches!(i, Instr::FpuToInt { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn repeated_fpu_integer_conversions_share_the_same_value() {
        let (mut b, args) = FuncBuilder::new("f", 1, 1);
        let input = b.get(args[0]);
        let a = b.fpu_from_int(input);
        let c = b.fpu_from_int(input);
        let sum = b.fpu_bin(FpuBinOp::Add, a, c);
        let result = b.fpu_to_int(sum);
        b.ret(&[result]);
        let mut f = b.finish();
        opt(&mut f);
        assert_eq!(
            f.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .filter(|i| matches!(i, Instr::FpuFromInt { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn vector_field_stores_batch_only_uninterrupted_full_lane_sequences() {
        let (mut b, args) = FuncBuilder::new("f", 1, 0);
        let ptr = b.get(args[0]);
        let zero = b.load_imm(0);
        let scalar = b.fpu_from_int(zero);
        let v = b.fpu_vec_construct(&[scalar, scalar]);
        let x = b.fpu_vec_lane(v, 0);
        b.fpu_store(ptr, 1, x);
        let y = b.fpu_vec_lane(v, 1);
        b.fpu_store(ptr, 3, y);
        // A memory access between the two stores prevents their combination.
        let a = b.fpu_vec_lane(v, 0);
        b.fpu_store(ptr, 5, a);
        b.store_mem(ptr, 0, zero);
        let c = b.fpu_vec_lane(v, 1);
        b.fpu_store(ptr, 7, c);
        b.ret(&[]);
        let mut f = b.finish();
        opt(&mut f);
        let instrs = f.blocks.iter().flat_map(|b| &b.insts).collect::<Vec<_>>();
        assert_eq!(
            instrs
                .iter()
                .filter(|i| matches!(i, Instr::FpuVecStore { offset: 1, .. }))
                .count(),
            1
        );
        assert_eq!(
            instrs
                .iter()
                .filter(|i| matches!(i, Instr::FpuStore { .. }))
                .count(),
            2
        );
        assert!(instrs
            .iter()
            .any(|i| matches!(i, Instr::StoreMem { offset: 0, .. })));
    }

    #[test]
    fn test_dce() {
        let (mut b, _) = FuncBuilder::new("f", 0, 1);
        let _dead = b.load_imm(42);
        let x = b.load_imm(7);
        b.ret(&[x]);
        let mut f = b.finish();
        opt(&mut f);
        let text = f.to_string();
        assert!(!text.contains("42"), "{text}");
    }

    #[test]
    fn test_const_prop_in_loop() {
        // loop-invariant computation is folded; the loop's own phis stay
        let (mut b, params) = FuncBuilder::new("sum", 1, 1);
        let n = params[0];
        let sum = b.new_var();
        let zero = b.load_imm(0);
        b.set(sum, zero);
        let factor = {
            let two = b.load_imm(2);
            let three = b.load_imm(3);
            b.bin(BinOp::Add, two, three) // 5, loop-invariant
        };
        b.while_loop(
            |b| {
                let s = b.get(sum);
                let n = b.get(n);
                b.cmp(s, CmpRhs::Reg(n), CompareOp::Less)
            },
            |b| {
                let s = b.get(sum);
                let s = b.bin(BinOp::Add, s, factor);
                b.set(sum, s);
            },
        );
        let s = b.get(sum);
        b.ret(&[s]);
        let mut f = b.finish();
        opt(&mut f);
        let text = f.to_string();
        assert!(text.contains("imm 5"), "{text}");
    }

    #[test]
    fn test_unencodable_compare_constant_stays_in_a_register() {
        let (mut b, params) = FuncBuilder::new("f", 1, 1);
        let x = b.get(params[0]);
        let limit = b.load_imm(16);
        let result = b.new_var();
        let cmp = b.cmp(x, CmpRhs::Reg(limit), CompareOp::Less);
        b.if_else(
            cmp,
            |b| {
                let value = b.load_imm(1);
                b.set(result, value);
            },
            |b| {
                let value = b.load_imm(0);
                b.set(result, value);
            },
        );
        let value = b.get(result);
        b.ret(&[value]);
        let mut f = b.finish();
        opt(&mut f);

        assert!(f.blocks.iter().any(|block| block
            .insts
            .iter()
            .any(|inst| matches!(inst, Instr::LoadImm { dst, value: 16 } if *dst == limit))));
        assert!(f.blocks.iter().any(|block| matches!(
            block.term,
            Some(Terminator::Br {
                cmp: Cmp {
                    rhs: CmpRhs::Reg(rhs),
                    ..
                },
                ..
            }) if rhs == limit
        )));
    }
}
