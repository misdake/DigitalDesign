//! Choose fall-through edges after allocation. Never edit the SSA graph or
//! change the edge that supplies phi values.
use rcc::{BlockId, Cmp, CmpRhs, CompareOp, Instr, IrFunc, RegClass, Terminator, VReg};

pub(super) struct Layout {
    pub blocks: Vec<BlockId>,
    /// An unconditional preheader still performs the header's edge moves,
    /// but can fall straight into the body on its first iteration.
    pub enter_body: Vec<bool>,
}

pub(super) fn layout(f: &IrFunc) -> Layout {
    let mut blocks = loop_order(f);
    let mut enter_body = vec![false; f.blocks.len()];
    let mut constants = vec![None; f.vreg_count as usize];
    for &id in &blocks {
        for op in &f.blocks[id].insts {
            match *op {
                Instr::LoadImm { dst, value } => constants[dst as usize] = Some(value),
                Instr::Mov { dst, src } => constants[dst as usize] = constants[src as usize],
                _ => {}
            }
        }
    }
    // [pre, test, body, ..., latch, exit] -> [pre, body, ..., latch, test, exit].
    // Only 'pre' skips a test. Every other incoming edge, including continue,
    // targets the original test label. Inner rotations leave the outer latch fixed.
    let mut position = positions(f, &blocks);
    for i in 1..blocks.len().saturating_sub(2) {
        let (pre, head, body) = (blocks[i - 1], blocks[i], blocks[i + 1]);
        let test = &f.blocks[head];
        if test.preds.len() < 2 || !test.insts.is_empty() || !jumps_to(f, pre, head) {
            continue;
        }
        let Some(Terminator::Br {
            cmp,
            if_true,
            if_false,
        }) = test.term.as_ref()
        else {
            continue;
        };
        let exit = if *if_true == body {
            *if_false
        } else if *if_false == body {
            *if_true
        } else {
            continue;
        };
        let end = position[exit];
        if end < i + 2
            || !jumps_to(f, blocks[end - 1], head)
            || f.class_of(cmp.lhs) != RegClass::Gpr
        {
            continue;
        }
        // Substitute only the ordinary incoming edge. Following a recurrence
        // here would incorrectly assume later iterations have the initial value.
        let incoming = |v: VReg| {
            let src = match test.phis.iter().find(|p| p.dst == v) {
                Some(p) => p.args.iter().find(|(from, _)| *from == pre)?.1,
                None => v,
            };
            constants[src as usize]
        };
        if first_branch(cmp, incoming) != Some(*if_true == body) {
            continue;
        }
        enter_body[pre] = true;
        blocks[i..end].rotate_left(1);
        for (j, &id) in blocks[i..end].iter().enumerate() {
            position[id] = i + j;
        }
    }
    Layout { blocks, enter_body }
}

fn first_branch(cmp: &Cmp, value: impl Fn(VReg) -> Option<u16>) -> Option<bool> {
    let lhs = value(cmp.lhs)?;
    let rhs = match cmp.rhs {
        CmpRhs::Imm(i) => i,
        CmpRhs::Reg(v) => value(v)?,
    };
    let order = if cmp.signed {
        (lhs as i16).cmp(&(rhs as i16))
    } else {
        lhs.cmp(&rhs)
    };
    Some(match cmp.cond {
        CompareOp::Never => false,
        CompareOp::Always => true,
        CompareOp::Greater => order.is_gt(),
        CompareOp::GreaterEqual => !order.is_lt(),
        CompareOp::Less => order.is_lt(),
        CompareOp::LessEqual => !order.is_gt(),
        CompareOp::Equal => order.is_eq(),
        CompareOp::NotEqual => !order.is_eq(),
    })
}

fn jumps_to(f: &IrFunc, from: BlockId, to: BlockId) -> bool {
    matches!(f.blocks[from].term, Some(Terminator::Jmp { target }) if target == to)
}

fn positions(f: &IrFunc, order: &[BlockId]) -> Vec<usize> {
    let mut pos = vec![usize::MAX; f.blocks.len()];
    for (i, &b) in order.iter().enumerate() {
        pos[b] = i;
    }
    pos
}

// The default DFS visits true first, so false usually falls through in RPO.
// Prefer true when it stays inside the loop and false exits. This is only a
// layout hint; even irreducible edges retain their explicit destinations.
fn loop_order(f: &IrFunc) -> Vec<BlockId> {
    let order = f.rpo();
    let pos = positions(f, &order);
    let mut prefer_true = vec![false; f.blocks.len()];
    let mut member = vec![usize::MAX; f.blocks.len()];
    for &head in &order {
        let mut stack: Vec<_> = f.blocks[head]
            .preds
            .iter()
            .copied()
            .filter(|&p| pos[p] != usize::MAX && pos[p] > pos[head])
            .collect();
        if stack.is_empty() {
            continue;
        }
        member[head] = head;
        let mut body = vec![head];
        while let Some(b) = stack.pop() {
            if member[b] == head || pos[b] <= pos[head] || pos[b] == usize::MAX {
                continue;
            }
            member[b] = head;
            body.push(b);
            stack.extend(f.blocks[b].preds.iter().copied());
        }
        for b in body {
            if let Some(Terminator::Br {
                if_true: t,
                if_false: e,
                ..
            }) = f.blocks[b].term.as_ref()
            {
                if member[*t] == head && member[*e] != head && pos[*t] > pos[b] {
                    prefer_true[b] = true;
                }
            }
        }
    }
    if !prefer_true.contains(&true) {
        return order;
    }
    fn visit(f: &IrFunc, b: BlockId, hot: &[bool], seen: &mut [bool], out: &mut Vec<BlockId>) {
        if std::mem::replace(&mut seen[b], true) {
            return;
        }
        let mut edges = f.successors(b);
        if hot[b] {
            edges.reverse();
        }
        for s in edges {
            visit(f, s, hot, seen, out);
        }
        out.push(b);
    }
    let mut out = Vec::with_capacity(order.len());
    visit(
        f,
        f.entry,
        &prefer_true,
        &mut vec![false; f.blocks.len()],
        &mut out,
    );
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcc::{Block, InlineHint, Phi};
    fn sample(
        start: Option<u16>,
        end: u16,
        signed: bool,
        cond: CompareOp,
        reverse: bool,
        extra: bool,
    ) -> bool {
        let mut f = IrFunc {
            cseg: None,
            inline_hint: InlineHint::Default,
            name: "sample",
            params: vec![],
            n_rets: 0,
            blocks: vec![Block::default(); 4],
            entry: 0,
            vreg_count: 4,
            param_names: vec![],
            ret_names: vec![],
            block_notes: vec![],
            block_lines: vec![],
            local_slots: 0,
            vreg_class: vec![RegClass::Gpr; 4],
            vreg_lanes: vec![1; 4],
        };
        if let Some(value) = start {
            f.blocks[0].insts.push(Instr::LoadImm { dst: 0, value });
        } else {
            f.params.push(0);
        }
        f.blocks[0].term = Some(Terminator::Jmp { target: 1 });
        f.blocks[1].preds = vec![2, 0];
        f.blocks[1].phis.push(Phi {
            dst: 1,
            args: vec![(2, 2), (0, 0)],
        });
        if extra {
            f.blocks[1].insts.push(Instr::LoadMem {
                dst: 3,
                base: 1,
                offset: 0,
            });
        }
        let cmp = Cmp {
            lhs: 1,
            rhs: CmpRhs::Imm(end),
            cond,
            signed,
        };
        let (if_true, if_false) = if reverse { (3, 2) } else { (2, 3) };
        f.blocks[1].term = Some(Terminator::Br {
            cmp,
            if_true,
            if_false,
        });
        f.blocks[2].insts.push(Instr::LoadImm { dst: 2, value: 0 });
        f.blocks[2].term = Some(Terminator::Jmp { target: 1 });
        f.blocks[3].term = Some(Terminator::Ret { values: vec![] });

        f.blocks[2].preds = vec![1];
        f.blocks[3].preds = vec![1];
        let result = layout(&f);
        let rotated = result.enter_body[0];
        assert_eq!(
            result.blocks,
            if rotated { [0, 2, 1, 3] } else { [0, 1, 2, 3] }
        );
        rotated
    }
    #[test]
    fn proof_matrix() {
        use CompareOp::*;
        for i in [0u16, 1, 3, 32767, 32768, 65535] {
            for n in [0u16, 1, 3, 32767, 32768, 65535] {
                for signed in [false, true] {
                    for reverse in [false, true] {
                        let x = if signed { i as i16 as i32 } else { i as i32 };
                        let y = if signed { n as i16 as i32 } else { n as i32 };
                        for (op, truth) in [
                            (Greater, x > y),
                            (Less, x < y),
                            (Equal, x == y),
                            (NotEqual, x != y),
                            (GreaterEqual, x >= y),
                            (LessEqual, x <= y),
                        ] {
                            assert_eq!(
                                sample(Some(i), n, signed, op, reverse, false),
                                truth != reverse
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn no_skip_for_unknown_or_effect() {
        assert!(!sample(None, 3, false, CompareOp::Less, false, false));
        assert!(!sample(Some(0), 3, false, CompareOp::Less, false, true));
    }
}
