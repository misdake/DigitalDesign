//! Bounded source-level examples for placement, far ABI and near compatibility.
use super::*;
use crate::{CpuV3Sim, RunOutcome};
use rcc::frontend::{compile_program_named_checked, rustc_check::RustcCheck};
use std::path::Path;
const ROOT: &str = r#"#![link_csegs(default="app", app=7, math=6, nested=5, same=7)]
mod math;use math::*;
static TOTAL:u16=0;
struct Pair{a:u16,b:u16}
#[inline(never)]fn back(n:u16)->u16{n+3}
#[link_cseg="same"]fn same(n:u16)->u16{n+1}
fn main(){
 let before=read_dseg_page(3);
 let n=six(1,2,3,4,5,6);let p=pair(1,2,3,4,5);let f=fixed(fix32::from_int(3));
 if n!=21 || p.a!=15 || p.b!=30 || f.to_int()!=12 || recurse(4)!=11 || same(8)!=9 || TOTAL!=10 || read_dseg_page(3)!=before {halt(0xbad);}
 halt(0x600d);
}
"#;
const MATH: &str = r#"#![link_cseg="math"]
use crate::{Pair,back,TOTAL};
# [inline(never)]pub fn six(a:u16,b:u16,c:u16,d:u16,e:u16,f:u16)->u16{a+b+c+d+e+f}
#[inline(never)]pub fn pair(a:u16,b:u16,c:u16,d:u16,e:u16)->Pair{Pair{a:a+b+c+d+e,b:(a+b+c+d+e)*2}}
#[inline(never)]pub fn fixed(a:fix32)->fix32{a*fix32::from_int(4)}
#[link_cseg="nested"]pub fn recurse(n:u16)->u16{if n==0{return back(0);}unsafe{addr_of(&TOTAL).write(0,TOTAL+n);}recurse(n-1)+2}
"#;
fn checked(
    source: &str,
    label: &str,
    options: &CompilerOptions,
) -> Result<rcc::frontend::Program, rcc::frontend::CompileError> {
    let out = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/sdk-cseg/checks")
        .join(label);
    compile_program_named_checked(label, source, options, &RustcCheck::new(out), &mut |name| {
        if name == "math" {
            Ok(MATH.into())
        } else {
            Err(format!("unknown module {name}"))
        }
    })
}

#[test]
fn cseg_code_padding_relaxes_calls_and_skips_stale_profiles() {
    let source = r#"#![link_csegs(default="app", app=7, work=6)]
#[link_cseg="work"]
#[inline(never)]
fn next(n:u16)->u16 { answer(n) }
#[inline(never)]
fn answer(n:u16)->u16 { n+1 }
fn main(){ halt(next(41)); }
"#;
    let build = |options: &CompilerOptions| {
        try_compile(
            checked(source, "cache-padding", options).unwrap(),
            options,
            "main",
        )
        .unwrap()
    };
    let mut options = CompilerOptions::for_separate_code_and_data_segments(0);
    let baseline = build(&options);
    let original = &baseline.code_segments[0];
    let next = original
        .debug
        .functions
        .iter()
        .find(|function| function.name == "next")
        .unwrap();
    assert_eq!(
        original.debug.files[usize::from(next.file)],
        "cache-padding"
    );
    options.code_padding.push(CodePadding {
        segment: 6,
        before: next.addr.0 as u16,
        source: "cache-padding",
        words: 144,
    });

    let padded = build(&options);
    let moved = &padded.code_segments[0];
    assert_eq!(moved.words.len(), original.words.len() + 144);
    let mut cpu = CpuV3Sim::with_initial_code_segment(1 << 22, 7);
    cpu.load_segment(7, padded.code_base, &padded.words)
        .unwrap();
    cpu.load_segment(6, moved.code_base, &moved.words).unwrap();
    assert!(matches!(
        cpu.run(100_000).unwrap(),
        RunOutcome::Halted { signal: 42, .. }
    ));

    let mut named = CompilerOptions::for_separate_code_and_data_segments(0);
    named.function_padding.push(FunctionPadding {
        segment: 6,
        source: "cache-padding",
        function: "next",
        words: 144,
    });
    let by_name = build(&named);
    assert_eq!(by_name.code_segments[0].words, moved.words);

    // Move all code past the old address. Only the named anchor follows.
    let mut shifted = named.clone();
    shifted.code_base = 32;
    let relocated = build(&shifted);
    shifted.function_padding.clear();
    let unpadded = build(&shifted);
    assert!(relocated.code_segments[0].words.len() >= unpadded.code_segments[0].words.len() + 144);
    assert!(relocated.code_segments[0]
        .listing
        .contains("<cseg-6-padding-"));
    options.code_base = 32;
    let stale = build(&options);
    assert_eq!(
        stale.code_segments[0].words,
        unpadded.code_segments[0].words
    );
    options.code_base = 0;

    named.function_padding.push(FunctionPadding {
        segment: 6,
        source: "cache-padding",
        function: "missing",
        words: 16,
    });
    assert_eq!(build(&named).code_segments[0].words, original.words);

    options.code_padding.push(CodePadding {
        segment: 6,
        before: next.addr.0 as u16 + 1,
        source: "cache-padding",
        words: 16,
    });
    let stale = build(&options);
    assert_eq!(stale.words, baseline.words);
    assert_eq!(&stale.code_segments[0].words, &original.words);

    let entry = baseline
        .debug
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    assert!(baseline.listing.contains("<cseg-entry-return>"));
    options.code_padding[1] = CodePadding {
        segment: 7,
        before: entry.addr.0 as u16,
        source: "cache-padding",
        words: 16,
    };
    let at_entry = build(&options);
    assert_eq!(at_entry.words, baseline.words);
    assert_eq!(&at_entry.code_segments[0].words, &original.words);
}
#[test]
fn cseg_replica_shares_state_and_skips_a_segment_observer() {
    let source = r#"#![link_csegs(default="app", app=7, work=6)]
static COUNTER:u16=0;
#[link_cseg="work"]
#[inline(never)]
fn advance(n:u16)->u16 {
 let total=COUNTER+n;
 unsafe{addr_of(&COUNTER).write(0,total);}
 total
}
#[link_cseg="work"]
#[inline(never)]
fn segment()->u16 { read_cseg() }
fn main(){
 if advance(12)!=12 || advance(30)!=42 || COUNTER!=42 || segment()!=6 {halt(0xbad);}
 halt(0x600d);
}
"#;
    let mut options = CompilerOptions::for_separate_code_and_data_segments(0);
    options.code_replicas = ["advance", "segment"]
        .into_iter()
        .map(|function| CodeReplica {
            source: "local-leaf",
            function,
            caller_segments: &[7],
        })
        .collect();
    // read_cseg is a target intrinsic without a host Rust runtime shim.
    let ir = rcc::frontend::compile_program_named("local-leaf", source, &options, &mut |name| {
        Err(format!("unknown module {name}"))
    })
    .unwrap();
    let program = try_compile(ir, &options, "main").unwrap();
    assert_eq!(
        program.listing.matches("advance[local-CSEG-7] @").count(),
        1
    );
    assert!(!program.listing.contains("segment[local-CSEG-7]"));
    let mut cpu = CpuV3Sim::with_initial_code_segment(1 << 22, 7);
    cpu.load_segment(7, program.code_base, &program.words)
        .unwrap();
    for segment in program.code_segments {
        cpu.load_segment(segment.cseg, segment.code_base, &segment.words)
            .unwrap();
    }
    assert!(matches!(
        cpu.run(100_000).unwrap(),
        RunOutcome::Halted { signal: 0x600d, .. }
    ));
}

#[test]
fn cseg_far_calls_preserve_arguments_returns_recursion_and_mapping() {
    // code_base 10/11 puts the first math entry at 15/16; base15 also
    // widens the return offset. High banks exercise wide CSEG constants.
    for (automatic, base, math, nested) in [
        (false, 0, 6, 5),
        (true, 0, 6, 5),
        (true, 10, 6, 5),
        (true, 11, 6, 5),
        (true, 15, 16, 17),
    ] {
        let source = ROOT
            .replace("math=6", &format!("math={math}"))
            .replace("nested=5", &format!("nested={nested}"));
        let mut options = CompilerOptions::for_separate_code_and_data_segments(base);
        options.inline.automatic = automatic;
        let p = try_compile(
            checked(&source, &format!("abi-{automatic}-{base}-{math}"), &options).unwrap(),
            &options,
            "main",
        )
        .unwrap();
        assert_eq!(p.cseg, Some(7));
        assert_eq!(p.code_segments.len(), 2);
        let mut cpu = CpuV3Sim::with_initial_code_segment(1 << 22, 7);
        cpu.load_segment(7, p.code_base, &p.words).unwrap();
        cpu.set_pc(base);
        for s in &p.code_segments {
            cpu.load_segment(s.cseg, s.code_base, &s.words).unwrap();
        }
        assert!(
            matches!(
                cpu.run(100_000).unwrap(),
                RunOutcome::Halted { signal: 0x600d, .. }
            ),
            "{}",
            p.listing
        );
        assert_eq!(cpu.code_segment(), 7);
        let frame = p
            .debug
            .functions
            .iter()
            .find(|f| f.name == "main")
            .unwrap()
            .frame_size;
        assert_eq!(cpu.registers()[13], options.stack_init - frame as u16);
        assert!(p
            .code_segments
            .iter()
            .find(|s| s.cseg == math)
            .unwrap()
            .debug
            .functions
            .iter()
            .any(|f| f.name == "six"));
    }
}
#[test]
fn cseg_validation_and_unannotated_bytes() {
    let options = CompilerOptions::for_separate_code_and_data_segments(0);
    for (source, message) in [
        ("#![link_csegs(app=7)] fn main(){}", "requires a default"),
        (
            "#![link_csegs(default=\"app\", app=7)] #[link_cseg=\"missing\"]fn main(){}",
            "undeclared CSEG",
        ),
        ("#[link_cseg=\"math\"]fn main(){}", "undeclared CSEG"),
        (
            "#![link_csegs(default=\"app\", app=7)] #[link_cseg=\"app\"]static X:u16=0;fn main(){}",
            "metadata belongs",
        ),
    ] {
        let error = checked(source, "invalid", &options)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(message), "{error}");
    }
    let source = "fn add(a:u16)->u16{a+1}fn main(){halt(add(41));}";
    let a = try_compile(
        checked(source, "plain-a", &options).unwrap(),
        &options,
        "main",
    )
    .unwrap();
    let b = try_compile(
        checked(source, "plain-b", &options).unwrap(),
        &options,
        "main",
    )
    .unwrap();
    assert_eq!(a.words, b.words);
    assert!(a.code_segments.is_empty());
    assert_eq!(a.cseg, None);
    let ptr = ROOT[..ROOT.find("fn main()").unwrap()].to_owned()
        + "fn main(){let p:fn(u16)->u16=back;halt(recurse(p(0)));}";
    let ir = checked(&ptr, "pointer", &options).unwrap();
    assert!(try_compile(ir, &options, "main")
        .unwrap_err()
        .to_string()
        .contains("near function pointer"));
}
#[test]
fn cseg_capacity_is_per_window() {
    use super::lowering::{Line, LoweredFunction};
    let function = |name, cseg, count| LoweredFunction {
        trailing_guard: true,
        name,
        cseg: Some(cseg),
        lines: vec![
            Line::Word {
                word: crate::halt(),
                line: None
            };
            count
        ],
        static_addresses: vec![],
        frame_size: 0,
        local_base: 0,
        gpr_spill_words: 0,
        fpu_spill_words: 0,
    };
    let options = CompilerOptions::for_separate_code_and_data_segments(0);
    let debug = rcc::frontend::FrontendDebug {
        default_cseg: Some(7),
        ..Default::default()
    };
    let p = super::cseg::link(
        vec![function("main", 7, 40000), function("other", 6, 40000)],
        &options,
        debug.clone(),
    )
    .unwrap();
    assert!(p.total_code_words() > 65536);
    assert!(p.words.len() < 65536);
    assert!(p.code_segments[0].words.len() < 65536);
    let error = super::cseg::link(vec![function("main", 7, 65536)], &options, debug).unwrap_err();
    assert!(matches!(
        error,
        BackendError::Resource(BackendResourceError {
            kind: BackendResourceKind::CodeWindow,
            ..
        })
    ));
}

#[test]
fn cseg_inline_copies_follow_callers_and_preserve_shared_state() {
    use rcc::{inline_calls, InlineDecision};
    let source = r#"#![link_csegs(default="app",app=7,helpers=6,work=5)]
static COUNT:Buf<u16,1>=Buf::new([0;1]);
#[link_cseg="helpers"]#[inline(never)]fn read_count()->u16{COUNT[0u16]}
#[link_cseg="helpers"]#[inline]fn bump(n:u16)->u16{COUNT[0u16]+=1;n+read_count()}
#[link_cseg="work"]#[inline(never)]fn worker()->u16{bump(20)}
#[link_cseg="helpers"]#[inline(never)]fn retained()->u16{bump(30)}
fn main(){let a=bump(10);let b=worker();let c=retained();if a!=11||b!=22||c!=33||COUNT[0u16]!=3{halt(0xbad);}halt(0x600d);}
"#;
    let mut options = CompilerOptions::for_separate_code_and_data_segments(0);
    options.inline.automatic = false;
    options.inline.maximum_depth = 2;
    for keep_body in [true, false] {
        let ir = checked(source, &format!("inline-placement-{keep_body}"), &options).unwrap();
        let program = if keep_body {
            // Select two callers to exercise partial inlining. The original body
            // remains needed by `retained`, whose call is deliberately untouched.
            let mut functions: HashMap<_, _> =
                ir.funcs.iter().cloned().map(|f| (f.name, f)).collect();
            let report = inline_calls(
                &mut functions,
                &HashSet::from(["main", "worker"]),
                &HashSet::from(["main"]),
                &options.inline,
            )
            .unwrap();
            assert_eq!(
                report
                    .sites
                    .iter()
                    .filter(|s| s.callee == "bump" && s.decision == InlineDecision::Expanded)
                    .count(),
                2
            );
            for (name, bank) in [("main", 7), ("worker", 5), ("bump", 6), ("retained", 6)] {
                assert_eq!(functions[name].cseg, Some(bank));
            }
            assert!(function_callees(&functions["retained"]).any(|name| name == "bump"));
            let mut ir = ir;
            for f in &mut ir.funcs {
                *f = functions.remove(f.name).unwrap();
            }
            let mut no_more_inline = options.clone();
            no_more_inline.inline.enabled = false;
            try_compile(ir, &no_more_inline, "main").unwrap()
        } else {
            let (program, report) = try_compile_with_inline_report(ir, &options, "main").unwrap();
            assert_eq!(report.retained_sites, 3);
            program
        };
        assert_eq!(program.cseg, Some(7));
        let helper = program.code_segments.iter().find(|s| s.cseg == 6).unwrap();
        assert_eq!(
            helper.debug.functions.iter().any(|f| f.name == "bump"),
            keep_body
        );
        assert!(helper.debug.functions.iter().any(|f| f.name == "retained"));
        assert!(helper
            .debug
            .functions
            .iter()
            .any(|f| f.name == "read_count"));
        assert!(program
            .code_segments
            .iter()
            .find(|s| s.cseg == 5)
            .unwrap()
            .debug
            .functions
            .iter()
            .any(|f| f.name == "worker"));
        let mut cpu = CpuV3Sim::with_initial_code_segment(1 << 22, 7);
        cpu.load_segment(7, program.code_base, &program.words)
            .unwrap();
        for s in &program.code_segments {
            cpu.load_segment(s.cseg, s.code_base, &s.words).unwrap();
        }
        assert!(matches!(
            cpu.run(100_000).unwrap(),
            RunOutcome::Halted { signal: 0x600d, .. }
        ));
        assert_eq!(cpu.code_segment(), 7);
    }
}

#[test]
fn precise_call_clobbers_reduce_the_far_caller_frame() {
    let source = r#"#![link_csegs(default="app", app=7, leaf=6)]
#[link_cseg="leaf"] #[inline(never)]
fn tag(x:u16)->u16{x^0x0059}
#[inline(never)]
fn append(y:u16)->u16{y+7}
#[inline(never)]
fn capture(words:Array<u16>)->u16{
    let a=words[0u16]; let b=words[1u16]; let c=words[2u16]; let d=words[3u16];
    let e=words[4u16]; let f=words[5u16]; let g=words[6u16]; let h=words[7u16];
    let i=words[8u16]; let j=words[9u16]; let k=words[10u16]; let l=words[11u16];
    let key=tag(words[12u16]);
    let local=a+b+c+d+e+f+g+h+i+j+k+l+key;
    append(words[13u16])+local
}
fn main(){
    let input:Buf<u16,14>=Buf::new([1,2,3,4,5,6,7,8,9,10,11,12,13,14]);
    halt(capture(input.as_array()));
}
"#;
    let mut options = CompilerOptions::for_separate_code_and_data_segments(0);
    options.inline.enabled = false;
    let mut frames = Vec::new();
    for enabled in [false, true] {
        options.use_direct_call_clobbers = enabled;
        let label = format!("precise-call-clobbers-{enabled}");
        let program =
            try_compile(checked(source, &label, &options).unwrap(), &options, "main").unwrap();
        let caller = program
            .debug
            .functions
            .iter()
            .find(|f| f.name == "capture")
            .unwrap();
        frames.push(caller.frame_size);
        let mut cpu = CpuV3Sim::with_initial_code_segment(1 << 22, 7);
        cpu.load_segment(7, program.code_base, &program.words)
            .unwrap();
        for segment in &program.code_segments {
            cpu.load_segment(segment.cseg, segment.code_base, &segment.words)
                .unwrap();
        }
        assert!(
            matches!(
                cpu.run(100_000).unwrap(),
                RunOutcome::Halted { signal: 183, .. }
            ),
            "{}",
            program.listing,
        );
        assert_eq!(cpu.code_segment(), 7);
    }
    assert!(frames[1] < frames[0], "caller frames: {frames:?}");
}
