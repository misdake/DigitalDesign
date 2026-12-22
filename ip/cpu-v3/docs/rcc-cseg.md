---
id: cpu-v3-rcc-cseg
status: active
last-verified: 2026-11-19
---

# RCC code segment linking

The CPU V3 backend links a whole program into independently addressed 64-Kword
(128-KiB) instruction windows. Source placement syntax belongs to the
[RCC language specification](/compiler/rcc/src/frontend/spec.md#code-placement-on-cpu-v3).
Data/static allocation and the ordinary register ABI are shared across windows.

RCC builds that set `CompilerOptions::preserve_fpu_across_calls` preserve
`F44..F62` across calls. The compiler allocates values that survive a call to
that window and saves the register groups a function uses in its aligned
stack frame. All code segments and indirect call targets in the image must
use the same option. Argument, return and scratch registers follow the
ordinary ABI. The Tang Nano 20K TankRacer driving image enables this option.

`CompilerOptions::use_direct_call_clobbers` allows a caller to reuse GPRs and
FPU lanes that its final direct callees preserve. The backend computes the
masks from the allocated callee bodies and processes those bodies before
their callers. Recursive dependencies without a completed summary, indirect
calls and unresolved calls use the ordinary ABI clobbers. Every direct summary
accounts for the far adapter's use of r15. TankRacer enables this option.
No ISA or RTL change is required; transfers use existing JSEG.

Backward liveness applies call clobbers to values that actually survive
the call on its control-flow path. Allocation with call summaries also
tracks separate GPR live ranges through branches. Integer values with
disjoint live ranges can share a register. ABI pins remain reserved.
When a register is unavailable, the scanner uses access counts weighted by
loop nesting to estimate GPR spill traffic. An allocation error triggers a
retry with the ordinary end-of-range priority.

After register allocation, RCC reuses a GPR in place of an integer stack
reload when it still holds that frame word. At a control-flow join this
requires the same physical register on every incoming edge after its phi
moves. Calls, unknown writes and DSEG changes discard the tracked values.

## Layout and calls

The entry must belong to the registry's default physical CSEG. Only a bank
with an incoming far call needs a four-word return island. If the default bank
is far-called, it also needs a cold-entry jump before that island; all return
islands then start at `code_base+1`. Otherwise the default bank has no header
and every far-called bank's island starts at `code_base`. There are no padding
words. A program using logical aliases of one physical bank needs no adapters.

All functions and generated stubs participate in per-bank branch relaxation
and capacity checks. Known constant loads use the short unsigned form for 0..15.
Function-offset loads and local branches converge together across banks:
shrinking a block can move another bank's target below 16 and unlock another
short load. Widths only shrink; final emission uses the converged addresses.
A program may exceed 128 KiB in total; no individual bank may exceed its 16-bit
code offset window. Bank overflow is a compilation error.

| Transfer | Implementation |
| --- | --- |
| Same physical CSEG | Existing relaxed JALREL, ordinary r14 return |
| Other physical CSEG | JALREL to one caller-bank target stub per destination function |
| Two or more far targets in one caller bank | Target stubs prepare r12/r15 and tail-jump to one shared entry |
| One far target in a caller bank | The target stub contains its entry directly |
| Far return | Ordinary callee returns to the bank-local common return island |

The target stub loads the destination CSEG/offset into r12/r15. A shared entry
subtracts two words from SP and stores `{caller return PC, caller CSEG}`. After
saving the original r14, it reuses r14 to read and store the actual caller CSEG;
this keeps r12/r15 intact. It sets r14 to the common return offset and executes
JSEG. The target stub's tail transfer does not overwrite r14 or add a stack
frame. Sharing adds at most one local jump per far call; the single-target case avoids
that extra transfer.

The island loads the saved segment/PC into r12/r15, restores SP and executes
JSEG back. Ordinary callees keep their existing prologue/epilogue, including
r14 preservation for nested calls. Recursion and nested far calls therefore
stack ordinary two-word return records without global scratch state.

Synthetic islands, target stubs and shared entries have an unconditional
continuation, so they have no trailing HALT guard. Once block order is fixed,
a tail jump to the immediately following block is removed as proven fallthrough.
Optimized images omit an interior ordinary function's guard when the final
instruction unconditionally transfers control or halts. The last ordinary
function keeps its guard. The linker can group functions whose late calls can
reach the next body with a short relative offset. Entry, return islands and
stubs keep their roles. The original order is retained if branch relaxation
finds no gain or absolute stub-width changes enlarge a bank.

An application can request a `CodeReplica` by source file and function name
for specific caller banks. The linker appends one copy per bank that has a
matching direct call. It keeps the original function, adapters and data
addresses. The caller uses the ordinary near-call ABI and the copy carries
the original source metadata. The linker accepts bodies up to 64 words with
local branches and ordinary returns. Functions that read CSEG, take function
addresses, or use nonlocal transfers keep their original call path.

The Bloxorz closed shadow-math placement uses one 8-byte
return island in CSEG6, a 12-byte shared entry in CSEG7, and three target stubs
of 6/8/6 bytes. CSEG7 has no incoming far calls and needs no header. Its total
adapter overhead is 40 bytes; the source call sites remain ordinary JALREL.

Only r12, r14 and caller-saved r15 are used by the adapter. Integer arguments
r2..r7, returns r0/r1, callee-saved registers, FPU arguments/results and all DSEG
mappings are preserved as required by the ordinary ABI. Return records consume
two additional stack words per active far call. This includes hidden aggregate
return pointers; the existing six-GPR-argument limit remains unchanged.

Function-address relocations are 16-bit near values. Address-taking is rejected
when more than one physical CSEG remains live; direct calls are supported.
CSEG placement and inlining are independent. A retained out-of-line body stays
in its declared CSEG; inline copies execute in the final caller's CSEG and keep
references to the original globals/statics. Unexpanded nested calls retain the
target body's placement and use near/far adaptation as needed. Normal dead-code
removal can discard a fully inlined body. No extra purity restriction applies.

The existing inline hints, `#[inline(never)]`, recursive/special-transfer guards,
code growth, frame and spill checks still apply. Copied code consumes the
caller's bank capacity. Use `#[inline(never)]` for functions whose behavior
requires execution in their declared bank, including placement-sensitive code.
There is no automatic partitioning or migration when a bank is full.

### Instruction-cache layout

For explicit CSEGs, `CompilerOptions::function_order` accepts a captured
instruction stream via `FunctionOrder::Train`. Each little-endian u32 is
`(CSEG << 16) | PC` at instruction start in the ordinary unpadded build.
The linker scores swaps of adjacent function groups against a two-way
FIFO instruction cache. It approximates sequential fetch with a three-word
lookahead. The score ranks candidates. Use the cycle emulator for timing.

`CpuV3Program::function_order` returns the accepted swaps for
`FunctionOrder::Replay`. Each [bank, first, middle, end] row exchanges
[first, middle) and [middle, end) in word addresses **at that step**.
The first and last ordinary bodies, headers, stubs and replicas stay in
place. A cut cannot split a short call from its target or break a
fallthrough. The linker relaxes all banks again and rejects the whole
plan if any cut fails or any bank grows. No data or padding is inserted.

Legacy explicit padding disables reordering. Each padding entry specifies
a bank, source file, word count and one of two ways to identify a function
boundary.

- `CompilerOptions::function_padding` uses the function name printed in the
  assembly listing. The name must be unique within that file and bank.
- `CompilerOptions::code_padding` uses the unpadded word address.

The linker resolves both lists together after placing local copies and
relaxing calls. Every boundary must follow a terminal transfer. The linker
recomputes branch and stub widths after inserting the padding and verifies
each bank's capacity. If any check fails, the entire image keeps its
unpadded layout. Listing labels of the form `<cseg-N-padding-ADDR>` record
the original address and segment for each applied entry.

## Products and system boundary

`CpuV3Program.words/listing/debug` describe the default bank. `cseg` identifies
its explicit entry bank; `code_segments` holds each additional bank's CSEG,
base, words, listing and debug map. PC offsets in each debug map are local to
that bank. `total_code_words()` includes all bank headers and stubs; inline
cost selection uses this total. Unannotated programs have no added header or
segments and retain the original single-window linker path.

The Tang Nano 20K application loader starts CSEG7 at offset zero. Its application
compiler accepts additional CSEGs1..6 in Main memory, rejects CSEG0/data and GPU
or asset windows, and includes their code as normal CB06 COPY resources. Resource
packing rejects overlap. Exported `application.csegN.v3bin/.asm/.dbg` files and
`code_segments` metadata retain physical identities; ordinary repack recipes
include those exact code resources. No separate boot image array is maintained.

The package sim/emu runners execute all COPY segments. Current interactive
debugger sessions require an implicit single-CSEG program and reject explicit
placement. Root symbol/near-call inspection remains rooted in `application.dbg`;
additional bank debug/listing files carry their own CSEG identity. Far stack
unwinding is not provided by the root-only diagnostic helper.

## Qualification

Bounded checked examples cover six scalar arguments, aggregate return pointers,
fixed-point returns, nested far calls, recursion, physical aliases, file/function
precedence, stack restoration and placement errors. Nonzero code bases put
function offsets and return immediates on the 15/16 boundary; high CSEG numbers
also exercise wide constant loads. Cross-CSEG inline examples cover multiple
caller banks, shared global side effects, retained/dead out-of-line bodies and
`inline(never)` boundaries. A synthetic linked image
covers aggregate code above 128 KiB and per-bank overflow. Bloxorz fits within
the default CSEG7 and does not request additional code banks. Multi-bank linking
is exercised by the dedicated compiler examples. Functional instruction simulation
and native CPU/cache/SDRAM emulation use the same packaged program and functional GPU.

## Loop layout within a segment

After register allocation, the backend prefers to place the successor that
continues a loop immediately after its conditional branch. This is a layout
hint only. Both edges still target their original blocks.

For a loop with an empty test block and an unconditional entry, the backend
can also move the test next to the exit. It resolves the test operands on
the entry edge only, using 16-bit integer constants and the comparison's
signedness. If the first iteration is guaranteed, the preheader performs
the original phi moves and falls into the body. The latch falls through to
the relocated test, which branches back to the body or falls out. A
`continue` still reaches the test. Unknown entry values, zero-trip loops,
FPU comparisons and headers with instructions retain their entry check.
