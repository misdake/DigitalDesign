use super::*;
use crate::rcc_backend::abi::REG_SP;

#[test]
fn leaf_consumes_abi_operands_and_produces_the_return_in_place() {
    let source = r#"
        #[inline(never)] fn diff(a: fix32, b: fix32) -> fix32 { a - b }
        fn main() {
            let a = fix32::from_int(7);
            let b = fix32::from_int(2);
            let d = diff(a, b);
            let e = diff(b, a);
            halt((d - e).to_int() as u16);
        }
    "#;
    let program = compile(source, CompilerOptions::default());
    let body = program.listing.split("diff @").nth(1).unwrap();
    let sub = body.lines().find(|line| line.contains("sub f")).unwrap();
    assert!(sub.contains("sub f0, f4, f5"), "{sub}");
    assert_eq!(execute(program).0, 10);
}

#[test]
fn fpu_arguments_do_not_force_integer_callee_saves() {
    let source = r#"
        #[inline(never)] fn difference(a: vec4, b: vec4) -> vec4 { a - b }
        fn main() {
            let a = fix32::from_int(3);
            let v = vec4::new(a, a, a, a);
            halt(difference(v, v).x().to_int() as u16);
        }
    "#;
    let program = compile(source, CompilerOptions::default());
    let body = program.listing.split("difference @").nth(1).unwrap();
    assert!(
        body.lines().nth(1).unwrap().starts_with("# frame 0 "),
        "{body}"
    );
    assert_eq!(execute(program).0, 0);
}

#[test]
fn fixed_min_max_emit_signed_scalar_and_vector_instructions() {
    let source = r#"
        const EXPECTED: fix32 = fix32::from_words(0, 0x8000).min(fix32::one());
        #[inline(never)]
        fn choose(a: vec3, b: vec3, c: fix32, d: fix32) -> bool {
            let low = a.min(b);
            let high = a.max(b);
            c.min(d) == EXPECTED && d.max(c) == fix32::one()
                && low.x() == fix32::from_int(-9) && high.x() == fix32::one()
                && low.y() == high.y() && low.z() == fix32::from_int(-3)
                && high.z() == fix32::from_int(-2)
        }
        fn main() {
            let a = vec3::new(fix32::from_int(-9), fix32::zero(), fix32::from_int(-2));
            let b = vec3::new(fix32::one(), fix32::zero(), fix32::from_int(-3));
            halt(choose(a, b, fix32::from_words(0, 0x8000), fix32::one()) as u16);
        }
    "#;
    let options = CompilerOptions::default();
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/rcc-rustc-tests/fixed-min-max");
    let ir = rcc::frontend::compile_program_named_checked(
        "min-max.rs",
        source,
        &options,
        &rcc::frontend::rustc_check::RustcCheck::new(directory),
        &mut |name| Err(format!("unexpected module {name}")),
    )
    .unwrap();
    let program = crate::rcc_backend::try_compile(ir, &options, "main").unwrap();
    let mut forms = [false; 4];
    for line in disasm(&program).into_iter().filter(|line| line.wide) {
        let index = usize::from(line.address - program.code_base);
        let [first, second] = [program.words[index], program.words[index + 1]];
        let field = match cpu_v3::decode_fpu_pair(first, second) {
            cpu_v3::Instruction::FpuScalar {
                subop: cpu_v3::FpuScalarSubop::Min,
                ..
            } => (0, 0x30),
            cpu_v3::Instruction::FpuScalar {
                subop: cpu_v3::FpuScalarSubop::Max,
                ..
            } => (1, 0x40),
            cpu_v3::Instruction::FpuVector {
                subop: cpu_v3::FpuVectorSubop::VMin,
                len: cpu_v3::FpuVectorLength::Vec3,
                ..
            } => (2, 0x120),
            cpu_v3::Instruction::FpuVector {
                subop: cpu_v3::FpuVectorSubop::VMax,
                len: cpu_v3::FpuVectorLength::Vec3,
                ..
            } => (3, 0x128),
            _ => continue,
        };
        assert_eq!(second & 0x3ff, field.1);
        forms[field.0] = true;
    }
    assert_eq!(forms, [true; 4], "{}", program.listing);
    assert_no_partial_overlap(&program);
    assert_eq!(execute(program).0, 1);
}

#[test]
fn integer_constants_select_single_words_without_prefixes() {
    let source = r#"
        #[inline(never)]
        fn offset(p: u16, q: u16) -> u16 { (p + 24) ^ (q - 512) }
        #[inline(never)]
        fn seed() -> u16 { 256 }
        fn main() { halt(offset(seed(), 4)); }
    "#;
    let program = compile(source, CompilerOptions::default());
    for (mnemonic, expected) in [("ldc ", 0xa706), ("addc ", 0xab02), ("addc ", 0xab0f)] {
        assert!(
            disasm(&program).iter().any(|line| {
                let index = usize::from(line.address - program.code_base);
                !line.wide
                    && line.text.starts_with(mnemonic)
                    && (program.words[index] & 0xff0f) == expected
            }),
            "missing {expected:04x} in {}",
            program.listing
        );
    }
    assert_eq!(execute(program).0, 280 ^ 4u16.wrapping_sub(512));
}

/// Scalar `fix32` lowers end to end through the two-word v2 ISA:
/// construction, arithmetic, unary operations, and numeric conversion.
#[test]
fn scalar_fix32_arithmetic_unary_and_conversions_run_on_the_machine() {
    let source = r#"
            fn main() {
                let a = fix32::from_int(7);
                let b = fix32::from_int(-2);
                let sum = a + b;             // 5
                let diff = a - b;            // 9
                let prod = a * b;            // -14
                let neg = -b;                // 2
                let fl = fix32::from_words(0x8000, 0x0001); // 1.5
                let down = fl.trunc();       // 1.0
                let up = fl.ceil();          // 2.0
                halt((sum + diff + prod + neg + down + up).to_int() as u16);
            }
        "#;
    // 5 + 9 - 14 + 2 + 1 + 2 = 5
    assert_eq!(run(source), 5);
}

/// The raw-half bridge (`ILO2F`/`IHI2F`/`FLO2I`/`FHI2I`) moves both words
/// without numeric conversion.
#[test]
fn scalar_fix32_raw_half_bridge_round_trips_words() {
    let source = r#"
            fn main() {
                let v = fix32::from_words(0x1234u16, 0xabcdu16);
                halt(v.lo_bits() ^ v.hi_bits());
            }
        "#;
    assert_eq!(run(source), 0x1234u16 ^ 0xabcdu16);
}

#[test]
fn signed_word_products_preserve_low_bits_and_arithmetic_rounding() {
    let mut source = String::from(
        r#"
        #[inline(never)]
        fn low(x: i16, y: fix32) -> fix32 {
            fmul_lo32(fix32::from_words(x as u16, (x >> 15) as u16), y)
        }
        #[inline(never)]
        fn shifted(x: i16, y: fix32) -> fix32 {
            fmul_shr8(y, fix32::from_words(x as u16, (x >> 15) as u16))
        }
        fn main() {
            let y = fix32::from_words(1, 32768);
        "#,
    );
    for x in [i16::MIN, -1, 0, i16::MAX] {
        for (name, shift) in [("low", 0), ("shifted", 8)] {
            let value = (i64::from(x) * i64::from(i32::MIN + 1)) >> shift;
            source.push_str(&format!(
                "if {name}({}u16 as i16, y) != fix32::from_words({}, {}) {{ halt(1); }}\n",
                x as u16,
                value as u16,
                (value >> 16) as u16,
            ));
        }
    }
    source.push_str("halt(0x600d); }");
    let program = compile(&source, CompilerOptions::default());
    assert!(
        program.listing.contains("mul.shr24 "),
        "{}",
        program.listing
    );
    assert!(
        !program.listing.contains("mul.lo32 "),
        "{}",
        program.listing
    );
    assert_eq!(execute(program).0, 0x600d);
}

#[test]
fn scalar_multiply_intrinsics_select_exact_product_windows() {
    use rcc::frontend::{compile_program_named_checked, rustc_check::RustcCheck};

    const A: i32 = 0x1234_5678;
    const B: i32 = -0x0123_4567;
    const HOST_WINDOWS: [rcc::dsl_rt::fix32; 3] = {
        use rcc::dsl_rt::*;
        let a = fix32::from_words(A as u16, (A >> 16) as u16);
        let b = fix32::from_words(B as u16, (B >> 16) as u16);
        [fmul_lo32(a, b), fmul_shr8(a, b), fmul_shr24(a, b)]
    };
    for (index, (name, shift)) in [("fmul_lo32", 0), ("fmul_shr8", 8), ("fmul_shr24", 24)]
        .into_iter()
        .enumerate()
    {
        let expected = ((i64::from(A) * i64::from(B)) >> shift) as i32;
        assert_eq!(HOST_WINDOWS[index].0, expected);
        let source = format!(
            "\
            const A: fix32 = fix32::from_words({}, {});
            const B: fix32 = fix32::from_words({}, {});
            const PRODUCT: fix32 = {name}(A, B);
            #[inline(never)]
            fn product(a: fix32, b: fix32) -> fix32 {{ {name}(a, b) }}
            fn main() {{
                let result = product(A, B);
                if result != PRODUCT {{ halt(1); }}
                if result.lo_bits() != {} || result.hi_bits() != {} {{ halt(2); }}
                halt(0x600d);
            }}",
            A as u16,
            (A >> 16) as u16,
            B as u16,
            (B >> 16) as u16,
            expected as u16,
            (expected >> 16) as u16,
        );
        let options = CompilerOptions::default();
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/rcc-rustc-tests")
            .join(name);
        let ir = compile_program_named_checked(
            "product.rs",
            &source,
            &options,
            &RustcCheck::new(directory),
            &mut |name| Err(format!("unexpected module {name}")),
        )
        .unwrap();
        let program = crate::rcc_backend::try_compile(ir, &options, "main").unwrap();
        let modes: Vec<_> = disasm(&program)
            .into_iter()
            .filter_map(|line| {
                let word = usize::from(line.address.wrapping_sub(program.code_base));
                if line.wide && program.words[word] >> 12 == 0xD {
                    let word1 = program.words[word + 1];
                    if word1 & 0x03f0 == 0x0020 {
                        return Some(word1 & 0xf);
                    }
                }
                None
            })
            .collect();
        assert_eq!(modes, [index as u16 + 1], "{}", program.listing);
        assert_eq!(execute(program).0, 0x600d);
    }
}

/// A fix32 value live across a call has no callee-saved F register to live
/// in, so it spills through a frame slot (`AddrOfFpuSpill` + FST/FLD).
#[test]
fn scalar_fix32_values_spill_across_calls() {
    let source = r#"
            fn addfix(a: fix32, b: fix32) -> fix32 { a + b }
            fn main() {
                let a = fix32::from_int(5);
                let b = addfix(a, fix32::from_int(1)); // `a` lives across the call
                halt((a + b).to_int() as u16);
            }
        "#;
    assert_eq!(run(source), 11);
}

#[test]
fn aligned_spill_frame_preserves_each_caller_stack_alignment() {
    let source = r#"
        #[inline(never)]
        fn called(x: fix32) -> fix32 { x * fix32::from_int(4) }
        #[inline(never)]
        fn probe(x: fix32) -> fix32 {
            let a = x + fix32::from_int(1);
            let b = x * fix32::from_int(2);
            let c = x - fix32::from_int(3);
            let d = called(x);
            a + b + c + d
        }
        fn main() { halt(probe(fix32::from_int(5)).to_int() as u16); }
    "#;
    for alignment in 0..4 {
        let initial_stack = 0xfff0 + alignment;
        let options = CompilerOptions {
            stack_init: initial_stack,
            ..CompilerOptions::default()
        };
        let program = compile(source, options);
        assert!(
            program.listing.contains("andi r12, 3"),
            "{}",
            program.listing
        );
        let (result, machine) = execute(program);
        assert_eq!(result, 38);
        assert_eq!(machine.registers()[usize::from(REG_SP)], initial_stack);
    }
}

#[test]
fn heap_initialization_keeps_spill_register_classes_without_inlining() {
    let source = r#"
        fn multiply(x: fix32) -> fix32 { x * fix32::from_int(4) }
        fn main() {
            let block = try_malloc(8);
            let a = fix32::from_int(5);
            let b = multiply(a);
            free(block);
            halt((a + b).to_int() as u16);
        }
    "#;
    let mut options = CompilerOptions::default();
    options.inline.enabled = false;
    let program = compile_with_std_options(source, &options);
    assert!(program.listing.contains("fst"));
    assert_eq!(execute(program).0, 25);
}

/// fix32 comparisons feed the shared pending test; a materialized bool uses
/// a scalar `CMP` plus one conditional move.
#[test]
fn scalar_fix32_comparisons_branch_and_materialize_bools() {
    let source = r#"
            fn main() {
                let a = fix32::from_int(2);
                let b = fix32::from_int(3);
                let lt = a < b;
                let ge = a >= b;
                let eq = a == a;
                let le = a <= b;
                if lt && !ge && eq && le && b != a {
                    halt(1);
                } else {
                    halt(0);
                }
            }
        "#;
    assert_eq!(run(source), 1);
}

/// fix32 variables, loops and if-expressions exercise phis, compound
/// assignment and range-free scalar allocation.
#[test]
fn scalar_fix32_variables_loops_and_if_expressions_run() {
    let source = r#"
            fn main() {
                let mut acc = fix32::zero();
                let mut i = fix32::zero();
                let one = fix32::from_int(1);
                let limit = fix32::from_int(5);
                while i < limit {
                    acc += i;
                    i += one;
                }
                let pick = if acc > limit { acc } else { limit };
                halt((acc + pick).to_int() as u16);
            }
        "#;
    // acc = 0+1+2+3+4 = 10, pick = acc (10), total = 20
    assert_eq!(run(source), 20);
}

/// Vector parameters and returns pack through the frozen ABI: arguments
/// fill F4.. compactly by lane count and the result comes back in F0...
#[test]
fn vector_arguments_and_returns_follow_the_fpu_abi() {
    let source = r#"
            fn add3(a: vec3, b: vec3) -> vec3 { a + b }
            fn scale4(v: vec4, s: fix32) -> vec4 { v * s }
            fn dot3(a: vec3, b: vec3) -> fix32 { fdot(a, b) }
            fn main() {
                let a = vec3::new(fix32::from_int(1), fix32::from_int(2), fix32::from_int(3));
                let b = vec3::new(fix32::from_int(4), fix32::from_int(5), fix32::from_int(6));
                let c = add3(a, b);                 // 5, 7, 9
                let d = scale4(vec4::new(c.x(), c.y(), c.z(), fix32::zero()), fix32::from_int(2));
                let e = vec3::new(d.x(), d.y(), d.z()); // 10, 14, 18
                halt(dot3(e, e).to_int() as u16);   // 100 + 196 + 324 = 620
            }
        "#;
    assert_eq!(run_vector(source), 620);
}

/// `fdot` narrows the wide accumulator once; `vec4::import`/`export`
/// move four consecutive Q16.16 values through FLDV4/FSTV4.
#[test]
fn fdot_and_vec4_memory_import_export_run() {
    let source = r#"
            fn main() {
                let mut buf: Buf<u16, 8> = Buf::new([0; 8]);
                let ptr = buf.as_ptr();
                let v = vec4::new(fix32::from_int(2), fix32::from_int(3),
                                  fix32::from_int(4), fix32::from_int(5));
                vec4::export(v, ptr);
                let back = vec4::import(ptr);
                let d = fdot(back, back);           // 4 + 9 + 16 + 25 = 54
                halt(d.to_int() as u16);
            }
        "#;
    assert_eq!(run_vector(source), 54);
}

#[test]
fn fixed_width_word_transfer_preserves_neighbouring_words() {
    let source = r#"
        fn main() {
            let words: Buf<u16, 6> = Buf::new([0xa55a; 6]);
            let view = words.as_array();
            let value = vec2::new(fix32::from_words(0x1234, 0xfedc), fix32::from_words(0xffff, 0x8000));
            vec2::store_words(view, 1, value);
            let back = vec2::load_words(view, 1);
            if words[0u16] != 0xa55a || words[5u16] != 0xa55a
                || back.x().lo_bits() != 0x1234 || back.x().hi_bits() != 0xfedc
                || back.y().lo_bits() != 0xffff || back.y().hi_bits() != 0x8000
            {
                halt(0xdead);
            }
            halt(0x600d);
        }
    "#;
    assert_eq!(run_vector(source), 0x600d);
}

/// A vector loop accumulator becomes a phi over a contiguous range; the
/// back-edge parallel move must place all lanes consistently.
#[test]
fn vector_loop_accumulator_runs() {
    let source = r#"
            fn main() {
                let one = vec3::new(fix32::from_int(1), fix32::from_int(2), fix32::from_int(3));
                let mut acc = vec3::zero();
                let mut i: u16 = 0;
                while i < 5 {
                    acc += one;
                    i += 1;
                }
                halt((acc.x() + acc.y() + acc.z()).to_int() as u16); // 5*(1+2+3)=30
            }
        "#;
    assert_eq!(run_vector(source), 30);
}

/// A vector live across a call has no callee-saved F register, so it spills
/// through a wide FPU spill slot (FSTV/FLDV) and reloads after the call.
#[test]
fn vector_values_spill_across_calls_with_their_full_width() {
    let source = r#"
            fn keep(a: vec4, b: vec4) -> vec4 { a + b }
            fn main() {
                let v = vec4::new(fix32::from_int(1), fix32::from_int(2),
                                  fix32::from_int(3), fix32::from_int(4));
                let w = keep(v, vec4::new(fix32::from_int(10), fix32::from_int(10),
                                          fix32::from_int(10), fix32::from_int(10)));
                halt((v.x() + v.y() + v.z() + v.w()
                      + w.x() + w.y() + w.z() + w.w()).to_int() as u16);
            }
        "#;
    // v = 10, w = 10 + 40 = 50
    assert_eq!(run_vector(source), 60);
}

#[test]
fn closed_image_preserves_live_fpu_vectors_through_nested_calls() {
    let source = r#"
        #[inline(never)]
        fn leaf(v: vec4) -> vec4 { v + v }
        #[inline(never)]
        fn nested(v: vec4) -> vec4 {
            let saved = v + vec4::new(fix32::from_int(1), fix32::from_int(2), fix32::from_int(3), fix32::from_int(4));
            saved + leaf(v)
        }
        fn main() {
            let v = vec4::new(fix32::from_int(4), fix32::from_int(3), fix32::from_int(2), fix32::from_int(1));
            let result = v + nested(v);
            halt((result.x() * fix32::from_int(100) + result.y() * fix32::from_int(10) + result.z()).to_int() as u16);
        }
    "#;
    let options = CompilerOptions {
        preserve_fpu_across_calls: true,
        ..CompilerOptions::default()
    };
    let program = compile(source, options);
    assert_no_partial_overlap(&program);
    let function = program.listing.split_once("nested @").unwrap().1;
    assert!(function
        .lines()
        .skip(1)
        .take_while(|line| line.starts_with([' ', '#']))
        .any(|line| line.contains("fstv.4")));
    // The four result lanes are 17, 14, 11 and 8.
    assert_eq!(execute(program).0, 1851);
}

/// Lane shuffles lower through cycle-safe parallel moves, so a destination
/// range that overlaps the sources in any way still produces the permuted
/// result.
#[test]
fn vector_lane_shuffle_handles_overlapping_parallel_moves() {
    let source = r#"
            fn main() {
                let v = vec3::new(fix32::from_int(1), fix32::from_int(2), fix32::from_int(3));
                let s = vec3::new(v.z(), v.x(), v.y()); // 3, 1, 2
                halt((s.x() * fix32::from_int(100) + s.y() * fix32::from_int(10) + s.z())
                     .to_int() as u16);
            }
        "#;
    assert_eq!(run_vector(source), 312);
}

/// Range pressure: ten `vec4` pair sums stay live at once (40 lanes, more
/// than the 35-register allocatable area), so the allocator must spill and
/// reload multi-lane values at full width without breaking the overlap rule.
#[test]
fn vector_range_pressure_spills_and_stays_correct() {
    let mut source = String::from("fn main() {\n");
    for i in 0..10 {
        let v = i + 1;
        source.push_str(&format!(
            "let a{i} = vec4::new(fix32::from_int({v}), fix32::from_int({v}), \
                 fix32::from_int({v}), fix32::from_int({v}));\n"
        ));
    }
    for i in 0..10 {
        source.push_str(&format!("let p{i} = a{i} + a{i};\n"));
    }
    source.push_str("let mut s = p0;\n");
    for i in 1..10 {
        source.push_str(&format!("s += p{i};\n"));
    }
    source.push_str("halt((s.x() + s.y() + s.z() + s.w()).to_int() as u16);\n}\n");
    let program = compile(&source, CompilerOptions::default());
    assert_no_partial_overlap(&program);
    // each lane of p_i is 2*(i+1); four lanes per vector; sum over i
    let expected: u16 = (1..=10u16).map(|v| 8 * v).sum();
    assert_eq!(execute(program).0, expected);
}

/// The scalar FPU lowering emits the exact two-word v2 encodings; this
/// hand-built IR function pins the whole image (allocation is deterministic
/// for a straight-line function).
#[test]
fn scalar_fix32_add_emits_exact_two_word_words() {
    use rcc::{FpuBinOp, FuncBuilder, RegClass};
    let (mut b, params) = FuncBuilder::new_typed("main", &[RegClass::Fpu, RegClass::Fpu], 1);
    let a = b.get(params[0]);
    let c = b.get(params[1]);
    let sum = b.fpu_bin(FpuBinOp::Add, a, c);
    b.ret(&[sum]);
    let function = b.finish();
    let functions = std::collections::HashMap::from([("main", function)]);
    let program = compile_ir(
        functions,
        &CompilerOptions::default(),
        "main",
        rcc::frontend::FrontendDebug::default(),
    )
    .unwrap();
    // ADD reads the two ABI inputs and writes the return register directly.
    let mut found = Vec::new();
    let mut index = 0;
    while index + 1 < program.words.len() {
        if let cpu_v3::Instruction::FpuScalar {
            fa,
            fb,
            fd,
            subop: cpu_v3::FpuScalarSubop::Add,
            ..
        } = cpu_v3::decode_fpu_pair(program.words[index], program.words[index + 1])
        {
            found.push((index, fa, fb, fd));
        }
        index += 1;
    }
    assert_eq!(found, vec![(0, 4, 5, 0)], "{}", program.listing);
    assert_eq!(&program.words[..2], &[0xd105, 0x0000]);
}

/// C3 lowers the scalar special functions to the two-word SCALAR special
/// subops: `frcp`/`frsqrt` use subops `0x0C`/`0x0D`, and `fsin`/`fcos`/
/// `fsincos` all reuse `SINCOS` (`0x0E`) with `mode[1:0]` selecting the
/// result. The dual output allocates a contiguous `Fd`/`Fd+1` pair.
#[test]
fn scalar_special_functions_emit_the_exact_subop_and_mode() {
    use rcc::{FpuSpecialOp, FuncBuilder, RegClass};
    for (op, subop, mode, lanes) in [
        (FpuSpecialOp::Rcp, cpu_v3::FpuScalarSubop::Rcp, 0u8, 1u8),
        (FpuSpecialOp::Rsqrt, cpu_v3::FpuScalarSubop::Rsqrt, 0, 1),
        (FpuSpecialOp::Sin, cpu_v3::FpuScalarSubop::SinCos, 1, 1),
        (FpuSpecialOp::Cos, cpu_v3::FpuScalarSubop::SinCos, 2, 1),
        (FpuSpecialOp::SinCos, cpu_v3::FpuScalarSubop::SinCos, 0, 2),
    ] {
        let (mut b, params) = FuncBuilder::new_typed("main", &[RegClass::Fpu], 1);
        let a = b.get(params[0]);
        let r = b.fpu_special(op, a, lanes);
        b.ret(&[r]);
        let function = b.finish();
        let functions = std::collections::HashMap::from([("main", function)]);
        let program = compile_ir(
            functions,
            &CompilerOptions::default(),
            "main",
            rcc::frontend::FrontendDebug::default(),
        )
        .unwrap();
        let mut found = Vec::new();
        let mut index = 0;
        while index + 1 < program.words.len() {
            if let cpu_v3::Instruction::FpuScalar {
                fd,
                subop: found_subop,
                mode: found_mode,
                ..
            } = cpu_v3::decode_fpu_pair(program.words[index], program.words[index + 1])
            {
                if found_subop == subop {
                    found.push((index, fd, found_mode));
                }
            }
            index += 1;
        }
        assert_eq!(
            found.len(),
            1,
            "{op:?} must emit exactly one special subop\n{}",
            program.listing
        );
        let (index, fd, found_mode) = found[0];
        assert_eq!(found_mode, mode, "{op:?}");
        // Check the emitted word1 field packing too: word0 is
        // {D, Fa, Fb=0}, word1 is {Fd, subop<<4 | mode}.
        assert_eq!(
            program.words[index + 1],
            (u16::from(fd) << 10) | (subop as u16) << 4 | u16::from(mode),
            "{op:?} word1"
        );
        // The dual-output form writes fd and fd+1.
        assert!(fd + lanes <= 64, "{op:?} destination range");
    }
}

/// C3 special functions are bit-exact with the architecture reference
/// model. Each result is folded into the halt signal with its own raw
/// halves, so a single register mix-up cannot cancel out.
#[test]
fn compiled_special_functions_match_the_reference_model() {
    let source = r#"
            fn main() {
                let x = fix32::from_words(0x0000u16, 0x0003u16); // 3.0
                let r = frcp(x);
                let s = frsqrt(x);
                let sc = fsincos(x);
                let si = fsin(x);
                let co = fcos(x);
                halt(r.lo_bits() ^ (s.hi_bits() << 1) ^ (sc.x().hi_bits() << 2)
                     ^ (sc.y().hi_bits() << 3) ^ (si.lo_bits() << 4)
                     ^ (co.hi_bits() << 5));
            }
        "#;
    let x = 3 << 16;
    let (sin, cos) = cpu_v3::sincos_q16(x);
    let expected = (cpu_v3::rcp_q16(x) as u16)
        ^ (((cpu_v3::rsqrt_q16(x) as u32 >> 16) as u16) << 1)
        ^ (((sin as u32 >> 16) as u16) << 2)
        ^ (((cos as u32 >> 16) as u16) << 3)
        ^ ((sin as u16) << 4)
        ^ (((cos as u32 >> 16) as u16) << 5);
    assert_eq!(run(source), expected);
}

/// The vector lowering emits the exact two-word VECTOR encoding. A vec3
/// `VADD` packs `Fa`/`Fb` into word 0 and `Fd`/len/subop/mode into word 1;
/// this hand-built IR pins the allocator/codegen contract, including the
/// direct use of the ABI argument and return ranges.
#[test]
fn vector_vadd_emits_exact_two_word_words() {
    use rcc::{FpuBinOp, FuncBuilder, RegClass};
    let (mut b, params) = FuncBuilder::new_typed("main", &[RegClass::Fpu, RegClass::Fpu], 1);
    b.set_vreg_lanes(params[0] as u32, 3);
    b.set_vreg_lanes(params[1] as u32, 3);
    let a = b.get(params[0]);
    let c = b.get(params[1]);
    let sum = b.fpu_vec_bin(FpuBinOp::Add, a, c, 3);
    b.ret(&[sum]);
    let function = b.finish();
    let functions = std::collections::HashMap::from([("main", function)]);
    let program = compile_ir(
        functions,
        &CompilerOptions::default(),
        "main",
        rcc::frontend::FrontendDebug::default(),
    )
    .unwrap();
    let mut found = Vec::new();
    let mut index = 0;
    while index + 1 < program.words.len() {
        if let cpu_v3::Instruction::FpuVector {
            fa,
            fb,
            fd,
            len,
            subop: cpu_v3::FpuVectorSubop::VAdd,
            ..
        } = cpu_v3::decode_fpu_pair(program.words[index], program.words[index + 1])
        {
            found.push((index, fa, fb, fd, len));
        }
        index += 1;
    }
    assert_eq!(
        found,
        vec![(0, 4, 7, 0, cpu_v3::FpuVectorLength::Vec3)],
        "{}",
        program.listing
    );
    // VADD.3 f0..f2 = f4..f6 + f7..f9.
    assert_eq!(&program.words[..2], &[0xc107, 0x0100]);
}

/// `VMULS` pins the broadcast encoding: the scalar source shares word 0
/// with the vector base and the subop sits in word 1.
#[test]
fn vector_vmuls_emits_exact_two_word_words() {
    use rcc::{FuncBuilder, RegClass};
    let (mut b, params) = FuncBuilder::new_typed("main", &[RegClass::Fpu, RegClass::Fpu], 1);
    b.set_vreg_lanes(params[0] as u32, 3);
    let v = b.get(params[0]);
    let s = b.get(params[1]);
    let r = b.fpu_vec_muls(v, s, 3);
    b.ret(&[r]);
    let function = b.finish();
    let functions = std::collections::HashMap::from([("main", function)]);
    let program = compile_ir(
        functions,
        &CompilerOptions::default(),
        "main",
        rcc::frontend::FrontendDebug::default(),
    )
    .unwrap();
    let mut found = Vec::new();
    let mut index = 0;
    while index + 1 < program.words.len() {
        if let cpu_v3::Instruction::FpuVector {
            fa,
            fb,
            fd,
            len,
            subop: cpu_v3::FpuVectorSubop::VMulS,
            ..
        } = cpu_v3::decode_fpu_pair(program.words[index], program.words[index + 1])
        {
            found.push((index, fa, fb, fd, len));
        }
        index += 1;
    }
    assert_eq!(
        found,
        vec![(0, 4, 7, 0, cpu_v3::FpuVectorLength::Vec3)],
        "{}",
        program.listing
    );
    // VMULS.3 f0..f2 = f4..f6 * f7.
    assert_eq!(&program.words[..2], &[0xc107, 0x0118]);
}

/// A vector live across a call spills through wide FLDV/FSTV traffic: the
/// `mode` field is lanes-1, so a vec3 spill uses mode 2 and never a scalar
/// FLD/FST or the wrong width.
#[test]
fn vector_spill_across_a_call_uses_full_width_fldv_fstv() {
    let source = r#"
            #[inline(never)] fn keep(a: vec3, b: vec3) -> vec3 { a + b }
            fn main() {
                let v = vec3::new(fix32::from_int(1), fix32::from_int(2), fix32::from_int(3));
                let w = keep(v, v);
                halt((v.x() + w.x()).to_int() as u16);
            }
        "#;
    let program = compile(source, CompilerOptions::default());
    assert_no_partial_overlap(&program);
    let mut vec_loads = 0;
    let mut vec_stores = 0;
    let mut index = 0;
    while index + 1 < program.words.len() {
        if let cpu_v3::Instruction::FpuAux { subop, mode, .. } =
            cpu_v3::decode_fpu_pair(program.words[index], program.words[index + 1])
        {
            if subop == cpu_v3::FpuAuxSubop::Fld as u8 && mode == 2 {
                vec_loads += 1;
            }
            if subop == cpu_v3::FpuAuxSubop::Fst as u8 && mode == 2 {
                vec_stores += 1;
            }
        }
        index += 1;
    }
    assert!(
        vec_loads > 0 && vec_stores > 0,
        "expected a vec3 spill through FLDV/FSTV mode 2\n{}",
        program.listing
    );
    // v.x() + w.x() = 1 + 2 = 3
    assert_eq!(execute(program).0, 3);
}

/// The compiled program used by the system-level emulator/RTL co-simulation:
/// vec4 construction, a vector call, VMULS, lane extraction and `fdot`
/// together produce a single deterministic halt signal on the emulator.
#[test]
fn compiled_vec4_abi_vmuls_and_fdot_program_runs() {
    let source = r#"
            fn add4(a: vec4, b: vec4) -> vec4 { a + b }
            fn main() {
                let a = vec4::new(fix32::from_int(1), fix32::from_int(2),
                                  fix32::from_int(3), fix32::from_int(4));
                let b = vec4::new(fix32::from_int(10), fix32::from_int(20),
                                  fix32::from_int(30), fix32::from_int(40));
                let c = add4(a, b);
                let d = c * fix32::from_int(2);
                let s = d.x() + d.y() + d.z() + d.w();
                let dot = fdot(c, d);
                halt((s + dot).to_int() as u16);
            }
        "#;
    assert_eq!(run_vector(source), 7480);
}

/// The backend no longer refuses FPU programs: an FPU-typed function
/// pointer plus a scalar body compiles.
#[test]
fn an_fpu_class_program_is_now_lowered_by_the_backend() {
    let source = r#"
            fn identity(v: fix32) -> fix32 { v }
            fn main() {
                let keep: fn(fix32) -> fix32 = identity;
                halt(keep(fix32::from_int(9)).to_int() as u16);
            }
        "#;
    assert_eq!(run(source), 9);
}

/// C0 freezes the Q16.16 contiguous-range ABI even though range-aware
/// allocation lands with C2.
#[test]
fn cpu_v3_fpu_convention_uses_the_frozen_q16_layout() {
    let fpu = CPU_V3_REGISTER_CONVENTION.fpu.unwrap();
    assert_eq!(fpu.return_registers, &[0, 1, 2, 3]);
    assert_eq!(fpu.argument_registers.first(), Some(&4));
    assert_eq!(fpu.argument_registers.last(), Some(&27));
    assert_eq!(fpu.allocatable_registers.first(), Some(&28));
    assert_eq!(fpu.allocatable_registers.last(), Some(&62));
    assert_eq!(fpu.scratch_register, 63);
}
