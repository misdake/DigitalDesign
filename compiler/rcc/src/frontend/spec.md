# rcc — a minimal Rust-subset language for this CPU

> rcc (retro console compiler) is a **tiny strict subset of Rust syntax**: every valid rcc
> program uses Rust syntax, so rust-analyzer parses, highlights and navigates it.
> The CSEG placement attributes below are explicit RCC metadata; RustcCheck removes
> only that metadata from its checking copy.
> The design uses a low-level C-like address model under Rust syntax. Ordinary storage uses
> `Buf`/`Array`; raw `Ptr` dereference and typed conversion are the explicit `unsafe` boundary.
> The target has no reference values, lifetimes, or dynamic bounds checks.
> Anything outside the subset is a **hard error with a source location**.
>
> Target: a 16-bit Harvard-architecture CPU (separate instruction/data stores, see `isa.html`).

## 1. Type system

Only these types exist; no other primitive types are supported:

| type | meaning | notes |
|---|---|---|
| `u8` | unsigned byte in a word register | checked source; arithmetic/casts retain eight bits, ordinary fields occupy one word |
| `u16` | unsigned 16-bit word | default integer type; literals `123`, `0x1f`, `123u16` |
| `i16` | signed 16-bit word | literals `123i16`, `-5i16`; comparisons/shifts are signed |
| `Ptr` | **data pointer** (into data memory) | the `dsl_rt::Ptr` newtype over a u16 address; no plain arithmetic, only its methods and `as` casts |
| `Array<T>` | **typed array view** | one-word unchecked address, where T is `u16`, `i16` or a struct; supports indexing and converts to/from `Ptr` |
| `Buf<T, N>` | **owned array: N consecutive words** | the array type (spec §10); `T` is `u16`, `i16` or a struct, initialized with `Buf::new([v; N])` / `Buf::new([e0, e1, ...])`, indexed with a `u16`/`i16` index |
| `(A, B, ...)` | **tuple: up to four scalars** | element `i` at word offset `i` (spec §9c); returnable, destructure with `let (a, b) = ...` |
| an `enum` name | **one word: the variant's discriminant** | C-style fieldless variants in declaration order (spec §9d); `E::A` is a constant, `e as u16` and (with `#[derive(PartialEq)]`) `==` |
| `fn(A, B) -> R` | **function pointer** (into instruction memory) | plain Rust fn pointer type; on a Harvard machine this is a *different kind* from `Ptr` and they never convert |
| `bool` | **one word: 0 or 1** | the type of comparisons and `&& \|\| !`; storable in a variable, passed and returned, and usable as a condition again (`if b`); `b as u16` / `b as i16` yields 0/1 (see §1.1) |
| a defined ordinary `struct` name | **struct value: one word address** | fields are 16-bit words in declaration order, total size padded to the struct's alignment; layout and access rules in §9b |
| `#[rcc_resource(...)]` struct | **affine one-word owner** | restricted lexical resource, checked before scalar ABI lowering; see §15 |
| `fix32` | **signed Q16.16 fixed-point scalar** | CPU V3-only; occupies one scalar F register (16 fractional bits) |
| `vec2` / `vec3` / `vec4` | **fix32 vectors** | CPU V3-only; a consecutive range of 2/3/4 scalar F registers (the host type keeps a zero tail) |
| `()` | unit | return type of procedures |

### 1.1 Type rules

- `let` accepts a type annotation: `let x: i16 = -5;`. Without one the type is inferred from
  the initializer; unsuffixed integer literals are flexible and adopt the type of the other
  side (`u16` by default).
- Arithmetic and bitwise operators require both sides to be the same integer type
  (`u16`/`u16` or `i16`/`i16`); mixing is an error — cast explicitly with `as`.
- Unary `-` is allowed only on `i16` (same as Rust); `!x` is bitwise not on integers and
  logical not on bools.
- A `bool` value is one word holding 0 or 1. A comparison or logical expression used where a value
  is needed (`let b = x < y;`, an argument, a return, a field) is **materialized**: one comparison
  becomes the ISA's Boolean-producing instruction (`SEQ`/`SEQI`, `SLT`/`SLTU`/`SLTI`/`SLTUI`), `!`
  flips the low bit, and a compound `&&`/`||` condition becomes a two-block diamond that the
  diamond-conversion pass folds back when it can. A stored bool is a condition again (`if b`,
  `while b`) and can be passed and returned like any other one-word value. It still never mixes
  with integers: use `b as u16` / `b as i16`, or compare (`x != 0`).
- `x as u16` / `x as i16` / `p as u16` / `a as Ptr` (only between `u16`/`i16`/`Ptr`) reinterpret bits.
- `>>` is logical on `u16` and arithmetic on `i16` (matches Rust and the ISA). The shift
  amount may be any integer expression: a literal selects the immediate encoding (SHLI/SHRI/ASRI
  on CpuV3), a variable selects the register-count encoding (SHL/SHR/ASR on CpuV3, masked to the
  low four bits; register-count shifts are rejected for CpuV2, whose ISA has only immediate shifts).
- `*` multiplication works on integers: CpuV3 lowers it to the hardware `MUL0` (or `MULI` for a
  constant operand); CpuV2 calls the rcc_std `mul_16x16` library.
- `/` and `%` work on integers. Both normally call the rcc_std `div` module.
  Constant powers of two on `i16` and `u16` use shifts and simple arithmetic (see §1.2).
- The source-level FPU scalar is **`fix32`**: 32-bit storage holding a signed
  Q16.16 value (16 fractional bits, range `[-32768, +32767.9999847]`), not the
  retired Q8.8 format. Arithmetic wraps; there is no saturation, exception
  flag, NaN, or infinity. The vector names are `vec2`, `vec3`, and `vec4`,
  each holding consecutive `fix32` lanes in the F register file. The compiler
  performs no automatic vectorization: source code must use a `vecN` type to
  request a vector instruction.

| source type | target representation | supported operators | comparison |
|---|---|---|---|
| `fix32` | one signed Q16.16 F register | `+`, `-`, `*`, unary `-`, `+=`, `-=`, `*=` | `== != < <= > >=` (signed scalar `CMP`) |
| `vec2` | two consecutive `fix32` F registers | component-wise `+`, `-`, `*`, unary `-`; `vec2 * fix32` and `fix32 * vec2` | none |
| `vec3` | three consecutive `fix32` F registers | component-wise `+`, `-`, `*`, unary `-`; `vec3 * fix32` and `fix32 * vec3` | none |
| `vec4` | four consecutive `fix32` F registers | component-wise `+`, `-`, `*`, unary `-`; `vec4 * fix32` and `fix32 * vec4` | none |

There are no implicit integer/FPU conversions. Numeric conversion uses
`fix32::from_int` / `.to_int()` (`I16TOF` / `FTOI16`); raw bit movement uses
`fix32::from_words(lo, hi)` / `.lo_bits()` / `.hi_bits()`
(`ILO2F` / `IHI2F` / `FLO2I` / `FHI2I`). These operations are deliberately
distinct. The complete FPU intrinsic surface is in §5.

### 1.2 Division and remainder

`/` and `%` are integer-only and follow C: the quotient truncates toward zero and the remainder
takes the sign of the dividend. Both operands must be integers of the same type, with unsuffixed
literals adopting the other operand's type. `fix32` and vector operands are rejected, including
in `/=` and `%=`; they never fall back to integer division or an implicit conversion.
Neither ISA has a divide, so the frontend lowers the operation to
the rcc_std `div` module: a 16-step shift-subtract core over `u16`, whose signed entry points take
absolute values and restore the sign.

A **constant** `u16` divisor is cheaper and never calls the routine when a round-up magic exists: a
power of two becomes a shift (`/`) or a mask (`%`), and any other constant becomes one `MUL16` plus
shifts — `q = mulhi(x, m) >> s` when the magic fits 16 bits, or the 17-bit form
`q = ((x & t) + ((x ^ t) >> 1)) >> (s - 1)` with `t = mulhi(x, m)`, which averages `x + t` without a
17-bit intermediate. The compiler verifies each candidate magic against **every** 16-bit numerator
before using it and falls back to the routine otherwise. The magic path uses `MUL16`, which CpuV2 lacks, so
a CpuV2 build of a program with a non-power-of-two constant divisor is rejected by the V2 backend
(§12.1).

For a literal or named `i16` divisor of magnitude `2^k`, the compiler adds
`2^k - 1` to negative dividends before the arithmetic right shift. This rounds
toward zero. A negative divisor negates the quotient, with `-32768 / -1`
wrapping to `-32768`. The remainder subtracts the shifted-back positive-divisor
quotient from the dividend. The same rules apply to `/=` and `%=`.
Other signed divisors still use the library.

A zero divisor is **defined**: `x / 0` is `0` and `x % 0` is `x`, on both the target and (through the
`dsl_rt` entry points) the host. `div_u16` / `rem_u16` / `div_i16` / `rem_i16` are real functions in
`rcc_std` that mirror the `dsl_rt` host shims, so a program whose divisor may be zero calls them
explicitly and runs identically both ways. The bare `/` and `%` operators keep rustc's host panic on
a zero divisor — the host executes the real operator, exactly like the array bounds check the target
does not have (§10.3).


`x /= d` and `x %= d` are the compound forms of the same operation and go through the same
lowering, including the constant-divisor specialization (`x /= 4` is a shift, `x %= 4` a mask),
so a compound form never costs more than the two-operand spelling.
## 2. The `Ptr` data pointer

`Ptr` is an address value. Constructing, inspecting and offsetting one is safe; dereferencing
or converting an untyped address into a typed view is the narrow `unsafe` boundary. The compiler
recognizes the methods as intrinsics and rust-analyzer sees the same signatures:

```rust
impl Ptr {
    fn from_addr(addr: u16) -> Ptr;   // build from a word address
    fn addr(self) -> u16;             // extract the word address
    fn add(self, off: i16) -> Ptr;    // address + off (may be negative)
    unsafe fn read(self, off: i16) -> u16;   // mem[self + off]
    unsafe fn write(self, off: i16, v: u16); // mem[self + off] = v
    unsafe fn as_u16_array(self) -> Array<u16>;
    unsafe fn as_i16_array(self) -> Array<i16>;
    unsafe fn as_array<T>(self) -> Array<T>;
}
```

`Ptr` remains the untyped interface at heap/MMIO/device boundaries. A dereference or raw-address
cache-line command must appear in an `unsafe { ... }` block; empty/nested unsafe blocks and unsafe
blocks without a raw operation, cache command or direct unsafe-function call are errors. Ordinary buffers and local values use
`Buf`/`Array`/`view_of` without unsafe. `as_array::<T>()` accepts the same element
types as `Array<T>` and preserves the word address without allocating or copying.
The type argument is explicit; the caller supplies initialized storage with the
target layout and keeps its mapping resident. Struct layouts remain private to
the compiled program rather than defining a host or file ABI.

Checked compilation also accepts nongeneric `unsafe fn` declarations, including
ordinary value constructors. The original unsafe signature reaches rustc before
lowering, so calling one from safe code fails with rustc E0133. Target calls need
an explicit unsafe block, including calls written inside an unsafe function body;
the declaration does not grant implicit target raw-access permission. Unchecked
entries still reject unsafe declarations. Unsafe function items/pointers are not
part of this direct-call subset. Const/async/extern/variadic restrictions remain.

An aggregate initializer, assignment or return may wrap its existing direct sret
call in `unsafe { call(...) }`, with one tail expression and no extra statements.
The call writes through the same destination and evaluates arguments once; scalar
and aggregate calls share the existing scope and required-operation checks. This
does not admit arbitrary aggregate block expressions or add runtime checks/ABI state.

## 3. Function pointers

- Function items can be bound to fn pointer variables or passed as fn pointer arguments:
  ```rust
  fn double(x: u16) -> u16 { x + x }
  fn apply(f: fn(u16) -> u16, x: u16) -> u16 { f(x) }   // indirect call
  fn main() { let g: fn(u16) -> u16 = double; apply(g, 21); }
  ```
- An indirect call `f(x)` must match the declared fn pointer signature
  (up to 6 parameters, up to 1 return value).
- Taking a function's address is a relocation (the linker backfills the absolute address);
  indirect calls go through `call_reg`.

## 4. Control flow

- `if cond { } else if cond { } else { }` (statement form; `else` optional).
- `if cond { a } else { b }` as an **expression** (both branches same type; C's `cond ? a : b`).
- `while cond { }`, `loop { }`, `break;`, `continue;`.
- Lexical `{ ... }` blocks as statements introduce a local scope; they are not general block-valued expressions.
- `for i in a..b { }` and `for i in a..=b { }` (step is always 1; `i` takes the range's type).
- Conditions are `bool` expressions (comparisons, `&&`, `||`, `!`). Loop-carried variables
  become phis automatically.
- `return;` / `return expr;` (must match the signature). A trailing tail-expression
  (no semicolon) in a function body is the return value, as in Rust.

## 5. Intrinsics

Declared for real in `dsl_rt` (so the IDE sees them); the compiler lowers them directly.

### 5.1 Integer, machine, device, and cache intrinsics

| function | meaning |
|---|---|
| `halt(x: u16) -> !` | halt the machine with signal x |
| `assert(cond: bool, sig: u16)` | halt(sig) unless cond holds |
| `cnt1(x: u16) -> u16` | number of set bits in x (`POPCNT`) |
| `log2(x: u16) -> u16` | integer base-2 logarithm; returns 0 when x is 0 |
| `clz(x: u16) -> u16` | count leading zeros (`CLZ`); CpuV3-only |
| `sextb(x: u16) -> i16` | sign-extend the low byte (`SEXTB` on CpuV3, a shift expansion on CpuV2) |
| `mul8(a: u16, b: u16) -> u16` | unsigned product bits [23:8] (`MUL8`); CpuV3-only |
| `mul16(a: u16, b: u16) -> u16` | unsigned product bits [31:16] (`MUL16`); CpuV3-only |
| `signal(ty: u8, value: u16)` | CpuV3 `SIGNAL` event with compile-time constant type 1..=15 (retires as a NOP in hardware; a no-op on hosts) |
| `read_cseg() -> u16` / `read_dseg() -> u16` | CpuV3-only: read the CSEG/DSEG special register (`MFSR`) |
| `dev_recv(dev: u8, ch: u8) -> u16` | read a device register; device and channel are compile-time constant IDs |
| `dev_send(dev: u8, ch: u8, v: u16)` | write a device register; device and channel are compile-time constant IDs |
| `dcache_clean_all() -> u16` | CPU V3-only: blocking full compiler memory/control barrier; write every dirty D-cache line and return final maintenance status |
| `dcache_invalidate_all() -> u16` | CPU V3-only: blocking full compiler memory/control barrier; clean and invalidate the complete D-cache, then return final maintenance status |
| `unsafe dcache_line_copy(source: Ptr, destination: Ptr)` | CPU V3-only: write one aligned source cache line to destination DRAM; both word pointers independently use DSEG and are captured at issue. Dirty source is retained; target aliases are discarded; same-row aliases still write |
| `unsafe dcache_clean_line(address: Ptr)` | CPU V3-only: asynchronously write back one dirty resident line; miss/clean hit is a no-op |
| `dcache_wait()` | CPU V3-only: wait for the asynchronous D-cache command and surface its remembered error |
| `mtsr_dseg(v: u16)` | CPU V3-only: write the DSEG special register (MTSR DSEG) |
| `read_dseg_page(index: u16) -> u16` | CPU V3-only: read exactly one entry; index is a compile-time constant 0..3 |
| `unsafe write_dseg_page(index: u16, page: u16)` | CPU V3-only memory/control barrier; write only the selected entry, never the legacy four-page mapping. Index is constant 0..3; page must fit eight bits (invalid constant pages are rejected). Caller drains older accesses, maintains coherence and restores live mappings. |
| `jseg(cseg: u16, target: u16) -> !` | CPU V3-only: atomically switch CSEG to `cseg` and jump to `target` (JSEG); never returns |
| `icache_invalidate_delayed_and_jump(cseg: u16, target: u16) -> !` | CPU V3-only: terminal barrier lowered to adjacent `ICACHE_INVALIDATE_ALL_DELAYED; JSEG`; never returns |

### 5.2 FPU types, operators, and intrinsics

All entries in this table target CPU V3. `sat01()` and `sign()` exist only in
the Rust host shim and are deliberately rejected by the target frontend, so
they are not part of this surface.

| category | source surface | result / target meaning |
|---|---|---|
| zero | `fix32::zero()`, `vec2::zero()`, `vec3::zero()`, `vec4::zero()` | all lanes are Q16.16 zero |
| numeric conversion | `fix32::from_int(x: i16) -> fix32`, `x.to_int() -> i16` | `I16TOF`; `FTOI16` truncates toward zero and wraps on overflow |
| decimal literal | `fix!(0.125)`, `fix!(-1.25)`, `fix!(1e-3)` | unsuffixed decimal literal, optional trailing comma; exact compile-time decimal-to-Q16.16 quantization, nearest/ties away from zero, range errors in both profiles |
| readable constants | `fix32::one()`, `fix32::from_ratio(n: i16, d: u16)`, `fix32::degrees(value: i16)` | compile-time arguments; nearest Q16.16, ties away from zero; ratio denominator must be nonzero |
| angle conversion | `x.to_radians() -> fix32` | runtime Q16.16 multiply by raw `1144`, materialized with both raw halves initialized; constant evaluation quantizes the conversion once |
| raw construction | `fix32::from_words(lo: u16, hi: u16) -> fix32` | construct the exact 32-bit Q16.16 pattern, low half first (`ILO2F`, `IHI2F`); a compile-time zero low half uses one exact `I16TOF` |
| raw extraction | `x.lo_bits() -> u16`, `x.hi_bits() -> u16` | extract the exact low/high half (`FLO2I`, `FHI2I`) |
| vector construction | `vec2::new(x, y)`, `vec3::new(x, y, z)`, `vec4::new(x, y, z, w)` | build a consecutive F-register range from `fix32` lanes |
| lane extraction | `.x()`, `.y()`, `.z()`, `.w()` as applicable to the type | return one `fix32` lane; no memory access |
| scalar arithmetic | `fix32 + fix32`, `-`, `*`, unary `-`; `+=`, `-=`, `*=` | wrapping scalar ALU/multiply operations |
| raw product low word pair | `fmul_lo32(a: fix32, b: fix32) -> fix32` | `MUL.LO32`, signed product bits `[31:0]` |
| raw product shifted by 8 | `fmul_shr8(a: fix32, b: fix32) -> fix32` | `MUL.SHR8`, signed product bits `[39:8]`, suitable for Q24.8 × Q24.8 |
| raw product shifted by 24 | `fmul_shr24(a: fix32, b: fix32) -> fix32` | `MUL.SHR24`, signed product bits `[55:24]`, suitable for Q8.24 × Q8.24 |
| vector arithmetic | same-width `vecN + vecN`, `-`, `*`, unary `-` | component-wise `VADD`, `VSUB`, `VMUL`, `VNEG` |
| scalar-vector multiply | `vecN * fix32`, `fix32 * vecN` | broadcast scalar multiply (`VMULS`) |
| comparison | `fix32 == != < <= > >= fix32` | signed scalar `CMP`; vectors have no compare/mask operation |
| minimum and maximum | `a.min(b)`, `a.max(b)` on matching `fix32` or `vecN` types | signed scalar `FMIN`/`FMAX` or component-wise `VMIN`/`VMAX` |
| absolute value | `x.abs()` on `fix32` or `vecN` | scalar or component-wise absolute value |
| rounding | `.floor()`, `.ceil()`, `.round()`, `.trunc()` on `fix32` | scalar-only; vector methods are rejected, so apply to individual lanes; `round` is round-half-up and `trunc` is toward zero |
| vec4 memory load | `vec4::import(ptr: Ptr) -> vec4` | `FLDV4`: four adjacent Q16.16 values, each stored as low word then high word |
| vec4 memory store | `vec4::export(v: vec4, ptr: Ptr)` | `FSTV4`: store the same eight-word layout |
| typed word load | `T::load_words(words: Array<u16>, at: u16) -> T` for `fix32`, `vec2`, `vec3`, `vec4` | load exactly two words per lane starting at word offset `at`, low half first (`FLD` or `FLDV`) |
| typed word store | `T::store_words(words: Array<u16>, at: u16, value: T)` | write the same exact span (`FST` or `FSTV`); ordinary word alignment suffices |
| dot product | `fdot(a: vecN, b: vecN) -> fix32` | exact Q32.32 products accumulate in the 64-bit ACC, then one `DOTSTORE` narrowing |
| reciprocal | `frcp(x: fix32) -> fix32` | approximate `RCP`; returns zero for zero input |
| reciprocal square root | `frsqrt(x: fix32) -> fix32` | approximate `RSQRT`; returns zero for `x <= 0` |
| sine | `fsin(x: fix32) -> fix32` | approximate radians input, SINCOS sine-only mode |
| cosine | `fcos(x: fix32) -> fix32` | approximate radians input, SINCOS cosine-only mode |
| sine and cosine | `fsincos(x: fix32) -> vec2` | contiguous `{sin(x), cos(x)}` result |
| squared length | `v3_length2(v: vec3) -> fix32` | one `DOTSTORE(v, v)`; unchecked small-range release helper |
| normalization | `v3_normalize(v: vec3) -> vec3` | `DOTSTORE`, `RSQRT`, `VMULS`; zero stays zero; unchecked release helper |
| distance predicate | `v3_distance_gt(a: vec3, b: vec3, threshold: fix32) -> bool` | approximate ordinary-distance comparison via `VSUB`, `DOTSTORE`, `s * RSQRT(s)`, `CMP` |
| checked squared length | `v3_length2_checked(v: vec3) -> fix32` | require every component in inclusive `[-104,+104]`; otherwise halt signal 1 |
| checked normalization | `v3_normalize_checked(v: vec3) -> vec3` | same component range; otherwise halt signal 2 |
| checked distance | `v3_distance_gt_checked(a: vec3, b: vec3, threshold: fix32) -> bool` | require inputs in `[-16384,+16383]` then differences in `[-104,+104]`; otherwise halt signal 3 or 4 |

The three raw product intrinsics require CPU V3 ISA revision 0.12 and are
available in constant expressions. They multiply the signed bit patterns
and copy the selected 32 bits to the result. Use `fix32::from_words` to
construct raw inputs and `.lo_bits()` / `.hi_bits()` to extract the result.
The caller tracks the binary point. Ordinary `fix32 * fix32` uses bits `[47:16]`.
When a sign-extended 16-bit operand feeds only a raw low or shift-8 product,
RCC can use the integer-to-Q16 conversion and read bits `[47:16]` or `[55:24]`
respectively. The extra 16 fractional bits cancel exactly, including for negative inputs.

RCC-generated functions enter and return with ACC zero. Today each `fdot` lowers
to one `DOTSTORE`, which clears ACC as part of the instruction.

## 6. Design decisions

- **bool is one word, 0 or 1**: the machine has no byte/bool instructions, so a stored bool costs a
  whole word — but materializing a comparison costs only the ISA's Boolean-producing form
  (`SEQ`/`SEQI`, `SLT`/`SLTU`/`SLTI`/`SLTUI`, plus an XOR for negation), so a stored bool is cheap
  enough to keep. Bools still never mix with integers: write `b as u16`, or compare (`x != 0`).
  Comparing two bools, arrays of bool, and `static` bool are not supported yet (§12).
- **u16 vs i16 matters**: signed comparisons (`cmp_s`) and arithmetic shifts are only
  produced when both operands are `i16`; mixed integer arithmetic is an error, because 
  implicit conversions hide too many bugs on a 16-bit machine.
- **Unsupported means error**: these Rust features are rejected with a span — generics,
  traits and general impls/methods (resource methods and checked Drop are described in §15.1–15.2), closures, macros, general references `&`, slices and native `[T; N]` arrays
  (§10), strings, floats, other integer types, unsafe operations other than the narrow `Ptr`
  boundary in §2, `extern`, lifetimes, items declared
  inside a function body, attributes (except the resource marker in §15, the ignored `#[allow(...)]` and the `#[doc]` /
  `#[repr(...)]` / `#[derive(PartialEq)]` that §9b/§9d accept, plus the restricted
  conditional compilation in section 19), and `use` (parsed but ignored; it
  exists for the IDE). Patterns are limited to a plain identifier or a tuple in `let` (§9c) and to
  a constant or `_` in `match` (§9d): struct patterns, bindings, guards, ranges and `|` are errors.
- **Integer `*` is supported** (hardware MUL on CpuV3, `mul_16x16` library call on CpuV2), and so
  are `/` and `%` (the rcc_std `div` module, §1.2); a zero divisor is defined there — `x / 0` is
  `0` and `x % 0` is `x` on the target — while the bare host operator still panics.
  For the low 16 bits, CpuV3 doubles with ADD and scales by larger constant powers of two
  with a left shift. Shifted product windows retain their own multiply instructions.
- **FPU values live in the F register file**: the FPU v2 file is `F0..F63`, one scalar Q16.16
  value per register. A `fix32` value occupies one register; `vec2`/`vec3`/`vec4` occupy a
  consecutive range of 2/3/4 scalar registers. The FPU ABI
  reserves `F0..F3` for returns, places arguments compactly from `F4` (up to `F27` for six `vec4`
  values), allocates ordinary temporaries in `F28..F62`, and keeps `F63` as the parallel-move scratch.
  A scalar or vector copy can stay in its matching ABI range when its live interval fits
  between calls and respects all fixed ranges. The default ABI treats all F registers and
  ACC as caller-clobbered. Instruction selection must avoid the design's
  partial-overlap case (destination range partially overlapping a source range); a shared base
  (in-place) is legal.

## 7. A complete example

```rust
// sum_dsl.rs — sum 1..=10 and halt with the result
use crate::dsl_rt::*;

fn main() {
    let mut sum: u16 = 0;
    for i in 1..=10u16 {
        sum += i;
    }
    halt(sum);
}
```

The output links with cpu_v2's `Compiler` and runs on the `sim` simulator.

## 8. File organization

- CPU V2 subset programs live in `ip/cpu-v2/src/dsl_progs/` with **file names ending in `_dsl.rs`**
  (they are both rcc sources and cargo modules, so rustc/rust-analyzer read them directly).
- The compiler frontend lives in `compiler/rcc/src/frontend/`
  (syn parsing → subset validation → AST→IR lowering).

## 9. Constants and globals (data section)

Three kinds of file-level data items; everything else (`static mut`, `let` at file scope) is an error.

### 9.1 `const` — compile-time constants

```rust
const WIDTH: u16 = 160;
const HALF: i16 = -3;
```

Inlined as immediates at every use; costs no memory. The initializer must be a constant
expression (literals and arithmetic on other consts). Checked sources additionally
support the pure values and constructors in §9.5.

### 9.2 `static NAME: Ty = expr;` — global scalars

```rust
static SCORE: u16 = 0;
static TICK: i16 = -1;
```

One word in data memory at a compiler-assigned address; the compiler normally emits hidden
startup stores at the start of `main` for each non-zero initializer. A loader-owned
data image can replace those stores (§9.5). Scalar bool statics occupy one word.
The target startup must zero the allocated static range first. The frontend
publishes its exclusive end word address as `Program.debug.static_data_end`;
the start is the configured `data_base`. This includes imported-module and
standard-library statics and aggregate padding, before function linking.
It does not require zeroing the unused capacity of the static arena.
- Reading `SCORE` as a value loads the word.
- Writing goes through the address: `addr_of(&SCORE).write(0, v)` (immutable `static` reads
  are safe Rust, so rust-analyzer stays quiet; mutation is intentionally explicit).

### 9.3 `static NAME: Buf<T, N> = Buf::new([e0, e1, ...]);` — global buffers

```rust
static TILE: Buf<u16, 8> = Buf::new([0x3c, 0x66, 0xc3, 0xff, 0xff, 0xc3, 0x66, 0x3c]);
```

N consecutive words in data memory (the sprite/tile/palette data of a game). Same access
rules as local buffers (§10), same `__data_init` emission for non-zero words.

### 9.4 Aggregate statics — `struct`, tuple and buffer-of-struct tables

```rust
struct Sprite { x: u16, w: u16 }

static TABLE: Buf<Sprite, 2> = Buf::new([Sprite { x: 3, w: 5 }, Sprite { x: 7, w: 9 }]);
static TITLE: Sprite = Sprite { x: 1, w: 2 };
static PAIR: (u16, u16) = (10, 20);
```

An aggregate static is a constant image in the data section, laid out by the same rules as a local
one, and its name **is its address** (like a local aggregate): `TABLE.as_array()` indexes it,
`TITLE.x` reads a field, `PAIR.0` a tuple element, and `let p: Sprite = TITLE;` copies it. Writing
one goes through a view (`TABLE.as_array()[0u16].x = 5u16`) — the usual `static` idiom, since rcc
has no `static mut`.

The initializer must be a literal of that type built from constants (`const` values are fine, calls
are not) and every field/element must be present. Aggregate statics are allocated **after** the
scalar and `Buf<u16|i16, N>` statics, so adding one never moves an existing program's data.

### 9.5 Checked constant values and pure functions

After rustc validation, checked sources can use struct, tuple, fieldless-enum,
array and boolean constants. Constants have no unique address; use `static` for
stored values. Pure nongeneric `const fn`, associated constructors and by-value
constant methods support
immutable let bindings, tail values, fields/indexes, lengths, casts, conditions,
short-circuit operators and single-condition `assert!` / `debug_assert!`. Forward constant
references are resolved on demand. Array element context preserves intermediate
integer width; shifts retain their source width and signed right shifts.

Evaluation is bounded to 100,000 steps and 64 dependent calls/constants. Device
operations, heap/pointer access, mutable locals, loops, early return, match and
general references/macros are not part of this subset. Unsafe syntax retains
rustc's gate and cannot enable side effects in constant evaluation. Helpers used
only during compilation need no runtime ABI; runtime calls keep existing target
ABI restrictions. Known pure calls in ordinary code are folded when all inputs
are constant, preserving local shadowing. Static assertions are checked in both profiles. Runtime `debug_assert!`
is removed before dependency analysis unless target `gpu_debug` is set; retained
assertions use the runtime assert intrinsic with halt signal 0xffff. Compile-time sizes may
use usize/u32 and explicit narrowing.

The SDK's `fix!` is a genuine Rust macro backed by a shared const decimal parser.
Checked sources retain the original invocation through rustc validation, then
RCC expands it into `fix32::from_words`. It accepts a signed unsuffixed decimal
integer/fraction/scientific literal, including separators. Expressions, binary/
hex literals and numeric suffixes are rejected. The parser keeps five integer
positions and seventeen fractional decimal positions: every Q16.16 half-step
terminates within seventeen decimal places, so later digits cannot affect
nearest/ties-away rounding. Wide intermediates exist only in the compiler/host
shim. This adds no ordinary floating-point type or runtime parsing ABI.

The full-program frontend expands `include_bytes!` from the trusted file origin
and exposes included-file dependencies and placed assets in `Program.assets`.
System-approved `RccConfig::asset_banks` supply external layout policy.
`Program::take_static_initializers` transfers startup stores to a caller-owned
loader image; callers must load every returned word before entry. Default
compiler callers retain startup stores. See the system's
[static assets](/systems/cpu-v3-tang-nano-20k/docs/static-assets.md) for the
AssetBytes declaration/sector encoding and native GPU consumers.

`#[static_buffer]` marks immutable descriptions whose const evaluation may
request zero-initialized external storage through `StaticBuffer::new`. The
compiler uses the same approved banks and allocator as assets, with independent
per-request alignment and an optional constant `align` minimum. Allocation is
cached by declaration, not by function name or returned type. It follows actual
const evaluation through ordinary helper calls; the frontend does not know
surface/command/UI formats. Original initializer witnesses preserve rustc's
existing checking contract before resolved descriptions enter target lowering.
`Program.assets.buffers` reports placement for the system-owned ZERO/repack path.

Const fixed arithmetic uses the real host shim's named wrapping/comparison
methods; ordinary Rust operator traits remain non-const. RCP/RSQRT/SINCOS have
a shared higher-precision rustc/RCC const model, while dynamic calls retain native
target lowering. `static fix32` uses two words and typed FPU loads. Ordinary
Vec/Mat structs remain the stored vector/matrix value ABI.

## 9b. Structs

```rust
#[repr(C)]
struct Inner { a: u16, b: i16 }

#[repr(align(4))]
struct Point { x: u16, y: u16, inner: Inner, flags: Buf<u16, 2>, valid: bool }
```

- Fields keep declaration order and each occupies whole 16-bit words: a scalar
  (`u16`/`i16`/`Ptr`/`bool`) one word, a `fix32` two words (low half first), a `Buf<T, N>` `N * sizeof(T)` words, a nested struct its own
  size. There is no packing, because the machine has no byte accesses.
- The total size is padded up to the struct's alignment. Alignment is one word by default;
  `#[repr(align(N))]` raises it. As in Rust `N` is in *bytes*, so on this 16-bit-word target
  `align(2)`, `align(4)`, `align(8)` and `align(16)` mean 1, 2, 4 and 8 words. `#[repr(C)]` is
  accepted (declaration order already is the layout); any other attribute except `#[allow]` and
  `#[doc]` is an error. A field is padded up to its own alignment, so a nested `#[repr(align(4))]`
  field starts at an even word offset.
- A struct value **is its word address** in the frame, exactly like a buffer: `let mut p: Point =
  Point { .. };` allocates `sizeof` words through a frame slot; the literal — or another value of
  the same struct type, copied word by word — initializes it; `p.x` loads a field and `p.x = v` /
  `p.x += v` stores one; field chains (`p.inner.a`) and buffer fields (`p.flags[1u16] = v`) work.
  The binding must be `mut` for any field write. Checked compilation can infer
  a struct literal, constructor (including a folded constant result), or copy
  of an existing aggregate place. The
  unchecked legacy frontend requires the annotation for literals/copies.
- A struct *name* is not a value: read a field, copy it with a typed `let`, or take its address.
- **Returning multiword structs**: `fn make(x: u16) -> Point` writes the result through a hidden destination
  pointer the caller supplies (§14), so `let p: Point = make(1u16);` fills `p`'s own frame slot —
  no copy at the call site. `return Point { .. };`, `return other;` and `return shifted(...)` all
  work, and a struct can be assigned wholesale (`p = make(1u16);`).
  Whole-aggregate assignment evaluates the complete right-hand value before the destination
  place, using temporary frame storage before copying it back. Thus `p = swap(view_of(&mut p))`
  reads the old `p` throughout the call. Initialization of a new binding still uses direct sret.
- **Passing structs**: a function takes a struct by pointer, written `Array<Point>` (the one-word
  typed view). Two ways to make one:
  - `view_of(&mut value)` — the address of one mutable struct (or addressable scalar) value;
  - `buf.as_array()` — the first-element address of a buffer, including a buffer of structs.
  Inside the callee, `p[i]` is the element *address* (a struct value), so `p[i].x` reads a field at
  `i * sizeof` words: a shift for word-sized elements, a real multiply otherwise. A `mut view:
  Array<Point>` parameter may write through it, which is how a callee updates the caller's struct.
- Scalar `fix32` fields preserve the full Q16.16 bit pattern through existing FLD/FST
  operations, with one-word alignment. They support runtime literals, field reads and plain
  assignments, nested structs, struct buffers, copies and aggregate returns. Compound field
  assignments remain integer-only. Static fields accept constant `fix32::zero()`,
  `fix32::from_int(integer)` and `fix32::from_words(lo, hi)` constructors, emitted
  as exact low/high data words. Checked constant FPU computations fold to those raw
  constructors. `Buf<fix32, N>` remains unsupported. With optimization enabled, an uninterrupted full-vector lane
  extract/store sequence to adjacent fields with the same base may use one FSTV;
  loads, calls or other writes between fields prevent this combination.
- Out of scope for ordinary structs (§12): `impl` methods, `vecN` fields, and recursive layouts.
  (`static` structs are supported since §9.4.)

## 9c. Tuples

A tuple is a small fixed group of scalars — `(u16, u16)`, `(u16, i16, u16)` — with at most four
elements, each `u16`, `i16`, `Ptr` or `bool`. Element `i` sits at word offset `i`, so a tuple is
laid out exactly like a struct whose fields happen to be unnamed.

```rust
fn divmod_pair(a: u16, b: u16) -> (u16, u16) {
    (a / b, a % b)
}

let t = divmod_pair(47u16, 5u16);   // the type is inferred from the callee
let pair: (u16, u16) = t;           // a typed `let` copies it
let (q, r) = pair;                  // and a tuple pattern destructures it
halt(t.0 + q + r);                  // fields are positional: `.0`, `.1`, ...
```

- A tuple value is memory-resident like a struct: it is its word address, a bare tuple is not a
  value (`let t = (1u16, 2u16);` is fine — the literal is stored into `t`'s slot — but passing a
  tuple *name* around needs one of the forms above).
- Legacy unchecked tuple *parameters* are not supported (checked value parameters are described in §17); pass the elements, or use a struct
  with an `Array<T>` view when a callee must see many of them.
- `_` may ignore an element: `let (lo, _, _) = stats(a, b);`.

## 9d. C-style enums

```rust
#[derive(PartialEq)]
enum Trace { Idle, Run, Halt }
```

A fieldless enum is one word holding the variant's discriminant (`Idle` = 0, `Run` = 1, … in
declaration order). `Trace::Run` is a compile-time constant, so it works anywhere a `u16` works:
a binding, an argument, a return value, a struct field, a `Buf<Trace, N>` element, and `e as u16`.

- Variants must be fieldless and have unique names and discriminants. An explicit
  `u16` integer literal can set the first or any later value: `A = 1, B, C = 8, D`
  means `1, 2, 8, 9`. An omitted first value is zero; other omitted values increment
  the preceding value. Duplicate values, out-of-range literals and implicit overflow
  beyond 65535 are rejected. Arbitrary discriminant expressions are not supported.
  Constant evaluation and runtime lowering share the same discriminant table. Checked source
  requires `#[repr(u16)]`; another representation is rejected. The unchecked legacy entry
  also retains its previous implicit word representation. `Copy`, `Clone`, `PartialEq`
  and `Eq` derive markers, `#[allow]` and `#[doc]` are accepted.
- `==` and `!=` compare two values of the *same* enum, and — like real Rust — only when the enum
  derives `PartialEq`; ordering (`<`, `>=`, …) is not defined. An integer never compares with an
  enum, and arithmetic on enums is a type error.
- `match` is a **statement** (it has no value): `match e { Trace::Idle => { .. } Trace::Run => { .. } _ => { .. } }`.
  Patterns are integer literals, enum variants and `_`; bindings, guards, ranges, `|` and nested
  patterns are errors. The value is tested once and the arms become a chain of branches.
- Exhaustiveness follows Rust: a match on an enum must list every variant or have a `_` arm, and a
  match on integers needs `_` — otherwise the same source would not build on the host.
- `enum_from_u16::<E>(word)` accepts only a fieldless `#[repr(u16)]` enum and a
  `u16`. It checks membership in the actual discriminants, including holes, and
  halts with `0xffe5` on invalid input in both debug and release. Consecutive
  discriminants share range checks; conversion evaluates its argument once.
- `unsafe { enum_from_u16_unchecked::<E>(word) }` reuses the input value with no
  target check or data conversion. The caller must prove it is a declared
  discriminant. A guarded index with a business-specific fallback can use this
  form after its guard; a plain `as E` cast remains invalid Rust.
- The rustc check projection generates host mappings from the actual variants.
  Safe host conversion never constructs an invalid enum through a generic
  transmute; its invalid-input signal matches the target.
- Payload variants and enum statics remain outside this enum subset.
## 10. Arrays: `Buf<T, N>`

C semantics: an array is N consecutive words, addressed by a plain (single-word) pointer,
**no bounds checks** on target. The array type is `Buf<T, N>` with `T` = `u16`, `i16` or a struct.

**Native `[T; N]` is not part of the subset.** Rust arrays implement `Index<usize>` only, and a
crate cannot add `Index<u16>` to them (the orphan rule), so a word-sized index could never
type-check on the host — which is exactly the check that keeps a host run honest. `Buf<T, N>` is a
`dsl_rt` type instead, so `buf[i]` is real Rust *and* one word of addressing on the target.

### 10.1 Local buffers

```rust
let mut buf: Buf<u16, 8> = Buf::new([0; 8]);   // stack, zero-filled (or a full list)
let mut lut: Buf<u16, 3> = Buf::new([3, 5, 7]);
buf[i] = 7;                                    // u16/i16 index, no cast
let x = buf[i] + buf[3u16];
```

A buffer lives in the stack frame (a compile-time sized local area, see §11) and its initializer
is always `Buf::new([v; N])` or `Buf::new([e0, e1, ...])` — the type annotation is required.

### 10.2 Indexing and views

Index expressions must be `u16` or `i16`; give a literal an explicit suffix (`a[3u16]`, `a[-1i16]`)
so the same source also type-checks in Rust. Small literal offsets lower directly to the load/store
i4 address field, a runtime index adds registers, and a struct element scales the index by its size.

`buf.as_array()` produces `Array<T>`, a one-word typed address: the way to hand a buffer to a
function (the length is not carried at run time, and target accesses are unchecked). The same
methods exist on a buffer field, so `p.flags[1u16]` and `p.flags.as_array()` both work.

```rust
let mut storage: Buf<u16, 8> = Buf::new([0; 8]);
let mut words = storage.as_array();
words[i] = 7;
words[3u16] += 1;
let raw: Ptr = words.as_ptr();
```

An array view passed to a function uses one argument register. Declare an `Array<T>`
parameter `mut` only when assigning through its index:

```rust
fn clear_first(mut words: Array<u16>) { words[0u16] = 0; }
clear_first(storage.as_array());
```

Convert a raw pointer with `unsafe { p.as_u16_array() }` or
`unsafe { p.as_i16_array() }`. The explicit method name supplies the element type without
generic-method inference, while the unsafe block marks the point where an untyped address is
asserted to denote live storage.

### 10.3 Buffer methods

`Buf<T, N>` carries the methods below as inherent methods in `dsl_rt` (const generics), so they
resolve cleanly in rust-analyzer; the compiler recognizes them as intrinsics:

| method | meaning |
|---|---|
| `buf.read(i) -> u16` | `buf[i]` (u16/i16 elements only) |
| `buf.write(i, v)` | `buf[i] = v` |
| `buf.as_ptr() -> Ptr` | address of element 0 (the buffer *decays* to a pointer, like C) |
| `buf.as_array() -> Array<T>` | typed address of element 0 |
| `buf.len() -> u16` | N as a compile-time constant |

On the host these index real Rust storage — so **the host run keeps Rust's bounds check for
free**, while the target emits raw unchecked addressing (exactly the C model).

### 10.4 Buffers as parameters

There are no fat slices (`&[u16]` is two words — not supported). Pass typed data as
`Array<T>`, or use `Ptr` when the function intentionally operates on raw words:

```rust
fn blit(tiles: Array<u16>, n: u16) { ... tiles[i] ... }
blit(TILE.as_array(), 8);
```

## 11. Taking addresses: `addr_of`

There is no general `&` operator (except the direct resource-call borrow in §15). The intrinsic
`addr_of(&x) -> Ptr` takes the address of a variable:

- **globals** (`addr_of(&SCORE)`, or `TILE.as_ptr()`): the address is a **compile-time
  constant** (an immediate in the emitted code).
- **locals** (`addr_of(&x)`): the *allocation* is decided at compile time — the variable is
  placed in the function's stack frame instead of a register — but the **address value is
  only known at run time** (`sp + slot`). The compiler emits `mov sp, t; addi t, slot`
  wherever `addr_of(&x)` is evaluated. So: compile-time placement, run-time value.

Any local whose address is taken, and every local buffer, becomes **memory-resident**: all
its reads/writes go through frame slots (the existing `load_sp`/`store_sp` machinery).
The frontend decides residency statically by scanning for `addr_of` uses and buffer-typed
`let`s — no escape analysis. The saved registers come first. The CPU V3 backend
then places the two word-aligned areas for locals and GPR spills in whichever
order needs fewer immediate prefixes for loads, stores and local addresses.
Locals come first on a tie. The FPU spill area follows both, and the debugger
uses the selected locals base.
Within a basic block, register allocation can reuse a local or FPU spill
address when the destination register already holds it.
The entry function has no caller and never returns, so it omits callee-save and return-address
saves; any locals and spills still allocate their normal frame slots.

Struct members (including buffer members) are defined in §9b; the frame layout above applies to
them unchanged (a struct local is just an address plus offsets).

## 12. Out of scope for now

General `&x` references (outside §15), fat slices, native `[T; N]` arrays (use `Buf<T, N>`, §10), `static mut`, heap
allocation of buffers, multi-dimensional buffers (use `arr[i * W + j]`), automatic/forced
function inlining (`#[inline(always)]`), and the limits listed in §9b/§9c/§9d/§14 (aggregate parameters,
aggregate-returning fn pointers, general `impl` (except §15.1), `vecN` fields, arbitrary static FPU expressions, recursive layouts, enum payloads,
and enum statics).

A stored `bool` is one word, and these remain out of scope: buffers of `bool` / `Array<bool>`,
`static` bool, comparing two bools (`b1 == b2`), and an integer cast *to* bool (write `x != 0`).
A stored bool value is CPU V3-only, like the other Boolean-producing paths (§12.1).

## 12.1 Target policy

rcc targets CPU V3 only. The CpuV2 backend is frozen legacy: it still compiles the programs it
compiled before, but CpuV2 compatibility is **not** an acceptance criterion for new work — a new
frontend feature has to be correct (and tested) on CPU V3 only, no new test has to cover CpuV2, and
no effort goes into keeping the two in step. A feature that happens to work on CpuV2 is a free bonus,
not a requirement. The CpuV2 backend keeps rejecting instructions it cannot lower with a clear panic
(e.g. any FPU-class instruction).

## 14. Calling convention: register values and aggregate storage

Scalar arguments (including `Array<T>` views and fn pointers) travel in the six argument registers
(`r2`..`r7`) and scalar results come back in the return registers (`r0`/`r1`), with FPU values in
the F registers. A one-word aggregate also travels in a GPR and returns in a GPR;
the callee gives its parameter an addressable local word. This preserves ordinary
field access and isolated value semantics without retaining a caller snapshot
for each small-value call. It does not relax the legacy signature restrictions.
Larger aggregates — structs (§9b), tuples (§9c) and `Buf<T, N>` (§10) — use storage addresses:

- **Parameters**: the legacy unchecked entry rejects aggregate parameters. Checked value parameters use isolated snapshots (§17). Otherwise pass `Array<T>` (a view of the aggregate, or
  of an array of them) or the fields.
- **Multiword returns (sret)**: the caller supplies a *hidden destination pointer* as the first argument and
  the callee writes the result there, returning nothing in registers:
  - `let p: Point = make(1u16);` allocates `p`'s frame slot and passes its address, so the callee
    fills the variable directly (no copy);
  - `let t = divmod_pair(a, b);` does the same, taking the type from the callee's signature;
  - `return Point { .. };` / `return other;` / a tail expression write into the caller's
    destination — including `return shifted(...)`, which forwards the same pointer;
  - a returned value in any other position (an argument, a field base, an operand) is an error:
    bind it with `let` first.
  Because the destination occupies the first argument register, a function returning a multiword aggregate
  takes at most **five** declared parameters. A fn pointer cannot return an aggregate (there is no
  indirect sret), so such a function must be called directly.
- `return` in a multiword aggregate-returning function ends with a plain `ret`; the caller sees no result
  register at all.

## 13. The toolchain

### 13.1 Compilation pipeline

`frontend::compile_program(src, opts, loader)` compiles a whole program:

1. the main source plus any `mod name;` files resolved through `loader`;
2. the **rcc_std library** (`compiler/rcc/src/rcc_std/`, written in rcc itself) is always appended;
   unused functions are dropped by the linker;
3. **automatic library initialization**: if the program's call graph reaches a heap entry point,
   a single `init_heap(heap_begin, heap_size)` call is inserted at the start of `main`; if it
   reaches `vec_*`, a single `init_vec(vec_init_cap)` call follows. each init runs exactly once
   per program, with parameters from `CompilerOptions`.

### Storage reachability and local values

Checked programs collect conservative storage dependencies from `main` before
layout. Unreferenced ordinary statics, packed byte literals/constants, external
assets and working-buffer requests do not consume runtime storage or produce
initialization records. Dependencies include referenced functions/function
addresses, value methods, resource cleanup and producer-supplied asset pointer
edges. An unresolved receiver conservatively retains all matching method names;
this is not full interprocedural data-flow or constant-branch storage pruning.

All active source still passes rustc, resource validation and target signature/body
checks. Omitted declarations retain validation-only bindings while dead functions
are checked; those bindings are not published as allocated debug globals. Only
the backend's reachable functions are emitted. Declared inputs remain tracked even
when their payload is omitted. Legacy unchecked/single-function inputs keep their
existing storage policy.

Small checked aggregate snapshots of up to four words use ordered scalar
loads/stores, exposing them to forwarding and local-memory elimination. Larger
copies use the ordinary helper. Snapshot evaluation order and by-value isolation
are unchanged. `Opts.local_memory` controls elimination of overwritten local
writes and unread, unescaped local words; unknown aliases, address escape and
observable operations retain the relevant writes. It defaults on.

CPU V3 debug globals, function names and listing headers use source names when
unique, or module-qualified names on collision. Internal linker symbols stay
distinct and do not define the public spelling used by artifact/profile tools.

### 13.1.1 CPU V3 inlining

Ordinary functions and supported value/resource inherent methods accept `#[inline]`
(best-effort hint) and `#[inline(never)]` (do not expand this callee). Unannotated
small functions are selected automatically by default; `never` does not disable eligible calls inside
that function. Malformed, duplicate/conflicting attributes and `#[inline(always)]`
are errors. Attributes on `impl Drop` and its method retain their existing
restrictions. These hints do not change Rust ownership, privacy, library approval,
unsafe checks, argument limits or the target ABI.

The CPU V3 backend expands loaded-source direct calls on typed SSA/CFG, after
frontend checks, Drop/method lowering and automatic initialization, before diamond
conversion, ordinary optimization and ABI shims. It maps all blocks and SSA values
before rewriting loop phis, branches and uses. Unused metadata tail entries
reserved by automatic initialization are trimmed only in the candidate before
fresh SSA allocation; occupied types and the baseline are unchanged. Evaluated arguments and aggregate
snapshots stay in their original order; every normal return joins the continuation
with typed moves or result phis. It preserves nonreturning branches and explicit
cleanup/effect instructions. The function table is retained; target reachability
still owns emission, including entry and function-address roots.

Candidates exclude recursive SCC members, indirect calls/callees containing them,
entry, special terminal transfers, functions without a normal return, entry phis or
backedges, and source frame-local/addressed objects (`local_slots`/local access IR).
Ordinary SSA locals and subsequent allocator-generated spills remain supported.
Default expansion depth is two; depth one restricts callees to leaves. Automatic
selection additionally limits callees to 24 reachable nodes and four blocks and
excludes cyclic CFGs. Short branches and small nonleaf wrappers are eligible;
explicit hints retain the existing bounded loop support. Loaded library functions
use the same policy. No binary LTO, indirect-call devirtualization or new loader
is implied. Cross-module source calls obey the same checks and budgets.

`CompilerOptions.inline` holds the policy: `automatic` defaults to true, with
configurable `maximum_automatic_nodes` and `maximum_automatic_blocks` limits.
`--no-auto-inline` disables automatic selection while retaining explicit hints;
`--no-inline` disables the entire pass. Both flags require `--target cpu-v3`.
`--no-opt` also disables it. `gpu_debug` remains an
independent source-check configuration. A program without eligible calls takes one
normal backend lowering. A program with expansions lowers an independent baseline
and one candidate from the same checked source snapshot; frontend/rustc are not
rerun. Candidate failure with an identified allocation/layout capacity error can
select the baseline. Invalid IR, unknown functions, invalid instructions and
unclassified allocation nonconvergence remain errors. There is no panic catcher or
iterative trial-compilation search.

The default compilation limits are 32 reachable instruction/phi/terminator nodes,
eight blocks and 48 source vregs per callee, and two expansion levels.
The caller growth budget is `max(32, ceil(original caller nodes / 4))`.
A single-block leaf with one to four instructions before its return charges
the body alone. Other expansions charge all introduced clone and glue nodes. Explicitly hinted leaf calls with an FPU argument or result may use
up to 16 additional nodes within that caller. These calls can eliminate the
need to spill live FPU values at the call boundary. Automatic and integer-only
calls retain the regular allowance. There is no default program-wide node
quota: adding expansions in other callers cannot spend this caller's
allowance. `maximum_program_nodes` defaults to
`None`; an explicit `Some(limit)` additionally caps cumulative introduced nodes
as a compilation-work limit for constrained hosts. It is not a target memory or
performance limit. Removed calls, DCE and dead original bodies do not refund
these cumulative costs. Final code is the whole linked application's word
span after relaxation, including retained functions, generated instructions and
internal padding, excluding data, heap and separate boot/Flash applications.
Explicit requests are considered across all callers before automatic selection
uses the remaining budgets, preferring smaller automatic callees across the whole
program. Equal-cost ties use stable function/source order. Pending sites retain
their identity through block splits and their true expansion depth. Sites share
charges only within their caller, unless an explicit program work limit is set.

A changed caller retains its expanded body only when frame growth is at most
16 words and FPU spill-area growth at most eight words (including alignment).
On CPU V3, functions with repeated FPU spill accesses may align their frame
once and use fixed offsets for all spill slots. The frame restores the exact
incoming stack pointer and the compiler charges its maximum alignment slack
against the frame budget.
Allocation costs are measured against that caller's independently lowered
original. A soft rejection restores only that caller's original body; other
callers keep their selections. Callee reachability follows selected bodies, so
restoration revives required calls without retaining callees of discarded bodies.
The normal plan allocates each function once as a candidate and allocates
rejected callers again from their original IR.
Dependencies are collected from the selected body after ordinary optimization
and allocation, including function-address references. Constant-disabled calls
therefore do not retain their original callees.
Final layout keeps the entry first and sorts remaining functions by name.

CPU V3 also tries a size-oriented plan for direct calls to single-use wrappers
that contain one direct call. The trial can exceed the automatic callee limit
while honoring the hard callee, caller and depth limits. Direct calls and
function-address references in the original reachable IR both count as uses.
Each changed caller must emit fewer words before relaxation, including
argument/result moves, frame code and spills. The backend relinks the smaller
caller bodies together and uses them only if the linked image is strictly
smaller. `inline.size_aware_wrappers` controls this trial and defaults to true.
An explicit program-wide node quota keeps the normal plan.

The selected application must still keep whole-program code growth within
`max(64 words, ceil(baseline code words / 10))`.
`max` selects the larger allowance, not simultaneous fixed and percentage caps.
These are soft heuristics, not semantic or hardware guarantees; independent frame,
spill-index and code/data/heap capacity limits always apply. Soft-budget rejection
is normal product selection, not recovery from an arbitrary compiler error.

`try_compile_with_inline_report` returns site decisions and source/callsite origins,
cumulative cost, attempted versus retained expansions, baseline/candidate words,
linked wrapper trial sizes, changed-caller attempted frame/spill costs and caller-local restoration reasons,
target-lowering durations and the whole-program fallback reason/count. IR site
decisions describe attempted expansion; the retained count excludes restored
callers. Sites distinguish automatic selection from explicit requests. The
CLI prints this report for considered sites. It never reports
abandoned candidate expansions as retained. Speed remains workload-dependent.

Debug info remains version 2. Cloned instructions, returns and glue map to the
caller's call-site file/line; a missing call-site line remains absent. Logical
callee/source origins are reported separately. The compiler does not invent inline
stack frames, callee stepping or cloned-local frame locations. `--no-inline` (or
`--no-opt`) keeps the original function boundaries.

With `opt.const_prop`, memory addresses formed by single-definition copies and
constant additions/subtractions fold into word load/store displacements after
frontend type checking. Displacements wrap at sixteen bits before DSEG translation;
mutable bases retain their earlier address snapshots. Named constants therefore
use the same addressing modes as literal indices without bypassing type rules.

With `opt.cse`, word-memory forwarding reuses an exact preceding load or stored
value. Constant-offset accesses through single-definition frame pointers lower
to direct accesses to the matching frame word. A known local value can cross a
control-flow join when all predecessors are available and agree on the same SSA
value. Forwarding ignores unknown incoming values and unvisited loop backedges.
Other pointer loads still forward only within the block. A known frame-word
store preserves the other frame words. Unknown writes, calls, device/cache
operations, DSEG changes and signals invalidate saved values where they may
observe or change memory. Raw-pointer stores clear other raw locations because
independent DSEG windows may alias physical memory. Argument snapshot timing
and the original store order are preserved.

CPU V3 shares a function's callee-save/stack restoration tail between multiple
returns when that tail exceeds the maximum two-word relative jump. The last
return in block layout keeps the tail in place; earlier returns jump to it after
their ABI return-value moves. This reduces code size at a possible extra branch
on those paths, without changing cleanup or saved-register semantics.

Register allocation reconstructs single-definition GPR immediates and fixed
frame addresses at their uses when they spill. Each address refers to its
original local or FPU spill slot. Phi results, multiply-defined values and FPU
data retain ordinary spill homes. Phi spill edges read every old input before
any destination stack home is overwritten. Loop-carried chains and swaps retain
simultaneous phi semantics even when both sides spill.

CPU V3 prefers the caller-saved temporary `r15` before opening a new integer
callee-save slot. GPR and FPU save sets are derived independently.
After allocation, adjacent exact stack store/reloads become register copies, preserving
the load's definition. Within a reachable block, repeated immediates and fixed
frame addresses in an unchanged physical register also become copies (and emit
no word when registers match). Calls, static-initialization scratch use and GPR
definitions invalidate the relevant physical knowledge. These steps do not extend
allocated live intervals or move memory operations across intervening instructions.

Local scalar-word repeat initializers with more than 32 elements use an
eight-word fill loop plus an exact tail; shorter repeats remain unrolled. The
initializer expression is evaluated once, including its side effects. This is
frontend lowering, independent of optional optimization flags; it does not
change array layout, padding or static-data initialization.

### 13.2 `CompilerOptions`

Memory-layout defaults belong to the target backend; the frontend only consumes `RccConfig`.
CpuV3's standalone default keeps code and data in one segment (`code_base=0`, static data at
`0x4000`, heap `0x8000..0xe000`, stack from the exclusive `0x10000` top). A booted application
whose CSEG and DSEG differ uses `CompilerOptions::for_separate_code_and_data_segments`: code starts
at its supplied offset, while the paged data window uses static data at `0x0000..0x1fff`, heap
`0x2000..0x9ffe`, and a downward-growing stack from exclusive top `0xc000`. The first three
32-KiB logical quarters form the ordinary 96-KiB arena; the fourth is a remappable library/device
window. The [CPU V3 ISA specification](../../../../ip/cpu-v3/docs/isa.md) owns the DSEG translation
and page-register contract.

| option | default | meaning |
|---|---|---|
| `opt` | all on | optimization passes (const-prop/cse/dce/coalesce) |
| `stack_init` | backend | initial sp of the entry fn (0 denotes the exclusive segment top; frames grow downward) |
| `function_table` | `Auto` | `Disabled`, automatically profitable/hot direct callees, all direct callees, or an explicit list of function names |
| `data_base` | backend | static data section base address |
| `heap_begin` | backend | heap region start |
| `heap_size` | backend | heap region size in words |
| `vec_init_cap` | 4 | `vec_new()` initial capacity |

CPU V3 may lower a pure integer if-expression to a conditional move. Its IR
retains both selected values as inputs and defines the result once, so constant
propagation cannot mistake the default arm for the final result. Register
allocation keeps the comparison operands and true value live while the backend
initializes the result from the false value, before the compare/conditional move.
The compare uses the operand's register class, including the FPU comparison for
`fix32` conditions selecting integer values.

### 13.3 Artifacts

- `rcc <input.rs> [-o out.bin] [--lst out.lst] [--no-opt]
  [--function-table auto|none|all|name,...] [--stack-init N] [--data-base N]
  [--heap-begin N] [--heap-size N] [--vec-cap N]` — compiles to a binary image
  (`RCC1` magic + word count + u16-LE words), a disassembly listing with function
  signatures, block roles, call targets, and source line comments (`; line N`), and a
  `.dbg` debug-info file (below).
- `rcc-run <input.bin> [max_cycles]` — runs the image on the simulator and prints
  the halt signal (decimal/hex) and cycle count.

Full-program compiler diagnostics include the originating source file, one-based line and
column, the relevant source line, and a caret. This applies to syntax errors, subset/type
errors, module loading errors, and errors produced while lowering a module function. The
playground moves the editor caret to the primary diagnostic location after a failed build.

### 13.6 Debug info (`.dbg`)

Alongside the binary and listing, `rcc` writes `<input>.dbg` for a hypothetical debugger:

- **files**: index of source files (main file, `mod` files, rcc_std files);
- **function table**: table index and function name for each `call_abs` target;
- **initialization sections**: address ranges and details for compiler-generated stack,
  function-table, static-data, heap, and vector initialization code;
- **functions**: name, address range, source file, frame size, and every local variable
  with a location: `rN` (ABI register for params), `frame+N` (frame slot — buffers and
  address-taken locals), `global@0xADDR`, or `ssa` (register/versioned). Local entries
  also carry an inclusive lexical `scope START..END` line range; parameter values are
  captured at call entry because the ABI argument registers are caller-save;
- **globals/consts**: static names with types and data addresses, constants with values;
- **struct layouts**: `type NAME size align` followed by indented `  field offset type` lines
  (spec §9b). A debugger can use these to expand `p.x`; tuples need no table, since element `i`
  always sits at word `i`;
- **line table**: `line 0xADDR <file> <line>` per instruction that maps to a source line.
  Supporting instructions introduced for a source operation (call slots, branch
  legalization, ABI moves, and address legalization) retain that operation's line;
  function prologues and other source-independent instructions have no entry.

The mapping is statement-granular and best-effort through optimization (folded/eliminated
code simply has no entries). With all optimization passes disabled, ordinary scalar locals
are materialized in stable frame slots so their values remain inspectable during their
lexical lifetime; optimized builds may report such SSA locals as unavailable.

### 13.4 Library parameters and runtime cells

`init_heap` stores the heap bounds in static cells (`HEAP_BEGIN`/`HEAP_END` in the data
section) which the allocator reads at run time — no compile-time patching of library code.
`init_vec` does the same for `VEC_INIT_CAP`.

The heap uses boundary tags plus four segregated intrusive free lists. Allocation chooses the
smallest fitting block in the first usable size class; `free` coalesces both neighbours, and
`heap_realloc` first tries to resize in place. Invalid frees, exhaustion, and invalid heap
configuration halt with `0xffe2`, `0xffe1`, and `0xffe0` respectively.
`try_malloc` returns a null pointer when a valid allocation request cannot fit.

The `u16` vector API provides `vec_new`/`vec_with_capacity`, checked `vec_get`/`vec_set`,
`vec_push`/`vec_pop`, `vec_reserve`, `vec_clear`, `vec_shrink_to_fit`, and `vec_free`. Growth is
approximately 1.5x to balance copying against memory use; bounds and capacity failures halt with
`0xffe3` and `0xffe4`.

### 13.5 Host/IDE side

`dsl_rt` keeps the subset programs valid Rust: `Ptr` methods, typed `Array<T>` indexing,
`Buf<T, N>` (const-generic word storage with `u16`/`i16` indexing), `addr_of`, and other
intrinsics. `rcc_std` is a real module tree for the same reason.

`rcc-dbg [input.bin] [--port N]` opens an existing binary in the web debugger. With no
input file (or with `--playground`) it serves a single-file playground: source is compiled
to an in-memory debugger session, then the page can either switch between its editor and
debugger views or open the debugger in a separate window. Playground recompilation replaces
the active session without writing temporary `.bin`, `.lst`, or `.dbg` files. External
`mod` files are intentionally unavailable in this mode; the embedded standard library is
still included normally. The editor's `Optimize` toggle controls the compiler passes; turning
it off also enables the debug-friendly scalar-local frame-slot behavior described above.
The playground's `Calls` selector exposes the automatic, disabled, and all-target function
table modes.

### 13.7 Direct calls and the function table

The compiler can lower selected direct calls to the single-word `call_abs` instruction.
At program entry it sets `sp` to `0xff00` before creating the main frame and initializes the
selected function addresses with `store_sp` offsets `0..255`. This avoids a separate table-base
register and provides direct access to the full table without base-increment instructions.
The default `Auto` mode first performs whole-program call relaxation, then considers only
direct call sites that remain out of `call_rel` range. Repeated or statically hot far calls
(recursion or calls in loops) enter the table when their estimated runtime saving pays for
table initialization. `All` selects every directly called reachable function; `Functions`
accepts an explicit name list. Indirect function-pointer calls still use `call_reg`.

Direct calls not selected for the table have variable-width encodings. The linker repeatedly
lays out all functions and lowers every reachable target to a single `call_rel`; it reruns
intra-function branch relaxation until both call and branch sizes are stable. Calls that remain
out of range use `load_lo` + `load_hi` + `call_reg`. Near calls have no reserved padding, so
returning from `call_rel` immediately executes the next real instruction.

The function table reserves data addresses `0xff00..=0xffff`, so static allocation may not
enter that range. When a non-empty table is used with the default `stack_init = 0`, the entry
stack pointer is initialized to `0xff00` so downward-growing frames cannot overwrite the
table. An explicit stack address above `0xff00` is rejected.

Compiler-generated startup code is represented separately from source code. The listing starts
with a `global initialization` summary and marks the instruction ranges for stack setup,
function-table writes, static data, and any heap/vector runtime setup. The same ranges are stored
in `.dbg`; the generated instructions have no user-source line ownership, while instruction
stepping and the disassembly panel keep them visible as compiler-generated initialization sections.
Static data initialization groups non-zero words by 256-word address page, temporarily uses `sp`
as the page base, and writes each value with `store_sp`'s full u8 offset. After the section it
restores the main frame's stack pointer before any user or runtime code executes.

Aggregate destinations also accept lazy `if`/`else` and scoped block values.
Each selected branch initializes the caller-owned destination; block-local
statements execute in their lexical scope before the tail value. No scalar phi
or intermediate aggregate address escapes the branch. This covers explicitly
typed bindings, arguments and aggregate returns; scalar if-expression rules are
unchanged.

## 15. Lexical affine resources

This opt-in target-language subset provides deterministic lexical cleanup without
general traits, closures, references or a full Rust borrow checker. The legacy
entry uses explicit cleanup functions; the rustc-checked entry additionally
accepts the restricted `Drop` spelling in §15.2:

```rust
#[rcc_resource(cleanup = renderer_cleanup)]
pub struct Renderer { word: u16 }
#[rcc_resource(cleanup = frame_cleanup, parent = Renderer)]
pub struct Frame { word: u16 }
#[rcc_resource(cleanup = pass_cleanup, parent = Frame)]
pub struct Pass { word: u16 }

// Resource definitions, factories, private raw operations and cleanup functions
// are defined in the same loaded source file. Function bodies are omitted here.
// renderer_open() -> Renderer
// frame_open(renderer: &mut Renderer) -> Frame
// pass_open(frame: &mut Frame) -> Pass
// pass_draw(pass: &mut Pass, ...) -> ()
// pass_end(pass: Pass) -> ()
// frame_complete(frame: Frame) -> ()
```

A resource declaration has one private `u16` field, no generics/derive and one
`rcc_resource` attribute (`doc`/`allow` are also accepted). The attribute names
`cleanup`, or binds a same-file checked `Drop` as described in §15.2. The field is its scalar
ABI representation, not an address to an ordinary struct. Only its definition
file may construct the resource or read that field. The resource identity cannot
be reassigned. `pub` permits other loaded files to name the resource.

An owner is a simple initialized local or by-value function parameter. `let b=a`
moves ownership; passing a resource by value moves it into the callee. Any later
use of the old binding is rejected. Owned call arguments must name bound locals;
bind factory results before passing them onward. This deliberately excludes
untracked temporary siblings in nested calls. The checked entry supports named
owning structs (§18); otherwise resources cannot be embedded in another
struct/tuple/array/static, converted to an ordinary type, address-taken, stored
through `Ptr`/`Array`, or passed to a resource-signature function pointer. Such
functions require direct calls. An ordinary value cannot initialize a resource.

`&mut Resource` is supported only as a function parameter and a direct call
argument naming a mutable owner (or a reborrowed resource parameter). It does
not create a storable reference. Repeated arguments cannot alias an owner or
borrow a parent while passing its child. Arguments are checked together, so a
later argument cannot consume an earlier borrowed owner.
Mutable owned resource parameters and `mut name: &mut Resource` parameters may be reborrowed with `&mut name`;
their binding mutability is checked before erasing the reference to the existing
scalar identity ABI. This does not enable ordinary stored references.
The checked entry additionally supports `&Resource`, `&self`, local resource-reference
aliases and matching-type conditional reference selection. Repeated shared arguments
are legal, including shared reborrows of a mutable parameter. Rustc checks their original
types and lifetimes before ABI erasure; local references carry the same word identity
and no cleanup. A shared reference cannot be upgraded to mutable or moved into an owner.
These resource-reference locals do not enable arbitrary references, reference returns
or references embedded in other target data structures.
An already evaluated owned argument retains its child/parent lock until all
arguments have been evaluated and ownership is handed to the callee. Nested
argument calls cannot borrow or destroy that parent. Return/break/continue
through pending resource arguments are conservatively rejected; compute such
values before moving the owner. A terminal fail-stop still retains the resources.

A child-producing call must have exactly one borrowed parameter of its declared
parent type. Its result locks the **actual parent argument's identity**, not all
instances of that type. A live child prevents access, reborrowing, moving or
closing its parent. Moving a child preserves that association. A factory may
return a child tied to a borrowed parameter; returning a child of a local owned
parent is rejected. A consumed child parameter has no proved borrowed-parent
origin in the callee and cannot be returned/reparented by merely adding another
parent argument. General resource-valued block/conditional expressions,
Legacy unchecked resource reassignment and shadowing are outside this subset.
Checked move assignment and structured joins are described in section 18.

Live owners are cleaned in reverse binding order on normal block/function exit,
`return`, `break` and `continue`. A return value is evaluated before cleanup.
By-value parameters are cleaned by the callee if it has not moved/disarmed them;
borrowed parameters are not cleaned. Cleanup is a private same-file function
with one by-value parameter of the matching resource and unit return. That
parameter itself is exempt from automatic cleanup, preventing recursive drop.

`resource_disarm(owner)` consumes without cleanup and is callable only inside
the resource's definition file. Trusted completion code uses it **after**
transferring ownership or freezing a failed operation. A successful transfer
must not be auto-cancelled when the callee returns; a failure before transfer
still follows the ordinary exactly-once cleanup path. Applications cannot use
this intrinsic as a public `forget` operation. No new target opcode is needed:
checking and cleanup insertion precede existing u16/ordinary-call lowering.

Branch merges and loop backedges/exits require consistent outer ownership;
inconsistent states are rejected rather than represented by runtime drop flags.
Resource control flow supports `if`, unlabeled `while`/`loop` and their exits.
In the legacy unchecked subset, `match`/`for` while resource bindings are in scope
are rejected. Labeled exits, break values
and short-circuit expressions that change ownership are rejected. A fail-stop
halt is not stack unwinding and need not execute cleanup.

For files defining resources, the frontend enforces cross-file visibility of
private functions and static/const storage, including flattened names and
function-value access, module-level initializers and constant expressions in
type lengths, independently of module load order. Ordinary lexical locals and
parameters take precedence over global function/storage names. An ignored/renamed
`use` cannot grant access. Resource
fields and constructors retain their defining-file restriction. This is a
safe-subset ownership guarantee, not protection against arbitrary unsafe memory,
forged code pointers, device writes or an incorrectly implemented trusted owner.
Explicit host-authorized libraries extend the private implementation boundary
as described in section 16; identity operations remain definition-local.

Cleanup scheduling does not itself define GPU completion: GPU resource cleanup
must release/cancel only untransferred CPU recording rights and must not hide
GPU/vblank waits. Explicit completion hands asynchronous resources to their
scheduler; only an explicit close may drain. Those device contracts belong to
the owning driver rather than to the language's resource representation.

### 15.1 Restricted inherent resource methods

A lexical resource may have nongeneric inherent `impl` blocks in its exact
definition file. Methods accept `self`, `mut self`, `&mut self` and, in checked source, `&self`:

```rust
impl Pass {
    pub fn draw(&mut self, code: u16) { device_write(self.word, code); }
    pub fn finish(self) { pass_end(self); }
}
// Given a mutable bound owner:
// pass.draw(7);
// pass.finish();
```

The receiver at a call must be a simple unqualified local owner or resource
parameter. Borrowed receiver calls insert the matching shared/mutable borrow; `self` calls move
the owner. Receiver arguments are checked before the remaining arguments under
the same pending-call locks as free functions. A borrowed receiver may be
reborrowed but cannot be consumed. A borrowed parameter or receiver may be
passed directly to another `&mut Resource` parameter: this is an implicit
reborrow, retaining the same pending-call alias/parent locks. An owned local
still needs explicit `&mut owner`. The target ABI passes the same one-word
identity; it neither copies an owner nor drops a borrowed parameter.
Methods may return resources, including a
child tied to the actual borrowed receiver's identity; bind returned resources
before using them. By-value receivers retain ordinary exactly-once cleanup
unless moved/disarmed. `mut self` permits reborrowing, not identity reassignment.

Canonical library origins are validated before methods are lowered. Each method
body becomes an internal function in its original source file before resource
signature/ownership checking and scalar erasure. Method visibility and all
definition-file restrictions on fields, construction and disarm remain in force.
No forwarding wrapper grants library or owner permissions. The internal
`__rcc_method_` namespace is reserved in source, including attributes and aliases.

Receiverless associated factories use the same lowering and ownership checks:

```rust
impl Gpu {
    pub fn init() -> Self { Self { word: 0 } }
}
impl View {
    pub fn from_memory(gpu: &mut Gpu) -> Self { Self { word: gpu.word } }
}
// View is a resource with parent=Gpu, defined in the same file.
// let mut gpu = Gpu::init();
// let view = View::from_memory(&mut gpu);
```

These factories return their defining resource, spelled explicitly or as `Self`.
Within a factory, `Self` also names that resource in construction, parameter types
and calls to another associated factory. Calls use plain `Type::factory(args)`;
they do not accept type arguments, qualified paths, method-call syntax or function
pointers. A child result retains the existing sole borrowed-parent rule; the
checked projection gives `Self` child results the same parent lifetime as explicit
type results. Moving/returning an owner still transfers its one cleanup, and every
factory retains its exact defining-file visibility and construction permissions.
No extra runtime wrapper, identity, drop flag or target opcode is introduced.
Factory result signatures are available before ownership-container inference;
unannotated owners from either explicit or `Self` factories compose with the same
supported `Some(owner)` and affine-pair forms as free factories. Annotations do
not change ownership or cleanup behavior.

This resource sugar excludes traits, generics/where clauses, overloading
(duplicate names on one resource), `Deref`, explicit receiver types, lifetimes,
associated constants/types, nonfactory associated functions and method type
arguments. Receiver methods still use explicit resource types rather than `Self`.
Ordinary value impls have their own checked lowering described in section 18.
Fields, parenthesized expressions, temporaries and chained resource receivers
are diagnosed; they are never implicitly copied or evaluated twice. Existing
native `Ptr`, buffer, array and FPU methods retain their existing lowering.
The ordinary function restrictions (including the six-parameter limit with the
receiver counted) still apply. This is restricted resource syntax, not general
Rust method resolution.

### File modules in checked compilation

Ordinary modules form a source graph. File `mod name;` declarations load logical
`name` or `parent/name` keys; the system loader accepts `name.rs` and `name/mod.rs`
and rejects ambiguous forms. Paths support `crate`, `self`, `super`, explicit
imports, groups, aliases, glob imports and re-exports. Modules and values have
separate namespaces. Duplicate definitions, ambiguous imports, private item access
and visibility-widening re-exports fail before target lowering. Ordinary modules
receive distinct internal symbols, so functions/types/constants may share names
across files. Inline modules remain outside the subset.

An import takes its visibility from the declaration or alias selected by its
path. Distinct declarations of a shared compatibility module retain separate
visibility. An explicit re-export cannot widen the selected binding. A glob
imports visible entries and caps each entry's export visibility at its source
scope. Legacy compatibility symbol definitions retain their export rules.

`ModuleSource.namespace` defaults to `ModuleNamespace::Scoped` in the plain checked
loader adapter. The host may explicitly select `Flat` for existing SDK or generated
constant exports. That flag controls naming only: actual canonical origins and
approved library roots still determine resource authority. Unchecked compilation
retains its legacy flat loading behavior. A loader must not hide invalid source or
I/O errors behind a legacy fallback; the system falls back only after relative
candidates are genuinely absent. Ordinary application directories require no
resource approval or repeated recipe registration.

External assets and static-buffer metadata retain a unique declared name. When
separate modules declare the same storage name, metadata uses its qualified source
name. Internal symbol mangling does not change the producer's unique relocation
labels, asset bytes or allocation policy.

### 15.2 Rustc ownership gate and restricted Drop

Checked compilation also supports ordinary sized-value references with elided
lifetimes. `&T` and `&mut T` occupy one address word and borrow the original
memory-resident value; they never copy the referenced struct. An ordinary field
of a resource aggregate can be borrowed as an ordinary value. Locals, parameters,
fields and array elements can be borrowed, dereferenced, forwarded, returned under
rustc's lifetime rules, and selected by conditionals. Fields and inherent value
methods automatically dereference ordinary borrows. Mutable borrows coerce to
shared borrows at assignment, call and return boundaries. Nonchecked compilation
does not enable this facility. Existing FPU-register addressability limits remain:
an FPU field in a struct is addressable, a standalone FPU register/vector is not.
Explicit reference lifetimes, general slices and reference-containing generic
types are outside this subset; immutable byte slices retain their own two-word ABI.

Ordinary value methods that borrow or return resource bodies are resolved before
resource ownership erasure, so their calls retain the same move, pending-borrow
and cleanup checks as free functions. Checked borrowed resource locals may be
reselected without moving or destroying either owner. The original Rust source
must pass rustc before any reference or ownership adaptation.

Checked scalar value blocks may contain statements followed by a tail value;
unit blocks and `else if` are supported. Branch-local bindings retain their lexical
scope. Aggregate value blocks continue to write into caller-owned destinations.

The explicit `frontend::compile_program_named_checked(name, source, options,
check, loader)` entry calls rustc before resource/method erasure. The equivalent
`compile_program_named_with_libraries_checked` entry also takes the normal
approved roots and source-aware loader; approvals and private-domain checks
remain mandatory. The old entries retain their lexical checks and do not
silently enable an external compiler.

`frontend::rustc_check::RustcCheck::new(directory)` selects `RUSTC` or `rustc`;
its public `executable` field permits an explicit tool path. Use the project's
nightly toolchain and a separate persistent audit directory per compilation.
The generated `ownership.rs`, source/file mapping, verbose rustc version and
JSON diagnostics are retained there. Only metadata is emitted; no host resource
program executes. Missing rustc, tool errors and type/borrow errors reject
compilation. Primary rustc spans map back to the original RCC source and retain
the rustc error code.

The check projection preserves actual function bodies, calls, methods and control
flow. Ordinary file modules resolve paths/imports and receive distinct internal
symbols before projection. It removes RCC-only markers and resolved module/use
declarations, includes the real `dsl_rt` type signatures
(using standard `LazyLock` for its host-only `Lazy`), and supplies type signatures
for target-only intrinsics. Every resource remains a non-Copy Rust type with a
Drop boundary. Each child gets a check-only lifetime/`PhantomData<&mut ()>`;
a factory's result is tied to its sole matching borrowed parent or receiver.
These fields and lifetimes never enter the target ABI. Rustc checks mutable
aliasing, moves, parent borrows held through child destruction and local-parent
escape. This is checking of the projection, not a general Rust memory-safety
claim for unsafe `Ptr`/`Array`, DSEG windows, device protocols or trusted factories.
For checked input, each protected resource/library domain is a separate
check-only Rust module. The root and its explicitly approved helpers share that
module, preserving their legitimate cross-file construction and field access.
Ordinary value fields retain their declared visibility: an application or another
domain cannot construct, read, write, borrow, update or destructure private fields.
Normal rustc privacy diagnostics retain their original source mapping. Ordinary
file modules retain their parent/child hierarchy in the check projection, so
private fields and inherent methods obey Rust module privacy. Check-only imports
connect resolved internal symbols without making those members public. Explicit
`ModuleNamespace::Flat` SDK sources retain their compatibility scope; namespace
selection does not grant resource or library authority.
Resource identity fields, callable visibility and exact definition-file rules
remain enforced by RCC's existing resource pass; the projection does not change
target fields, instructions or runtime checks.

Native source still has to satisfy RCC's existing restricted signatures,
visibility, control-flow and ownership rules. In particular, passing rustc does
not enable general stored references, explicit lifetimes, generics, runtime drop flags
or arbitrary Rust syntax. The projection additionally represents target-native
operations used by the actual graphics library: ordinary copyable aggregates
derive Copy/Clone, target static storage is mutable, and only expressions that
access that storage receive an unsafe block. Functions are not blanket unsafe.
Native Array/Buf views retain target mutability, integer-to-Ptr casts use the
real Ptr representation, and device/channel operands narrow to the host
intrinsic's u8 signature. Original source still undergoes the target's index,
type, domain, ownership and cleanup checks. Resource types, and aggregates
containing them, never acquire Copy through this projection. Raw pointer calls
outside a source unsafe block still fail rustc. No projected body executes as
the graphics runtime; actual target execution uses the original checked source.

A checked resource may use standard destructor spelling:

```rust
#[rcc_resource]
pub struct Owner { word: u16 }
impl Drop for Owner {
    fn drop(&mut self) { release_word(self.word); }
}
```

The declaration still has exactly one private `u16` field. A child uses
`#[rcc_resource(parent = Owner)]` with a matching Drop. The impl must be in the
definition file, nongeneric, and contain only `fn drop(&mut self)`. Only `doc`
and `allow` attributes are accepted on the impl and method. Other attributes,
including `cfg` and `cfg_attr`, are rejected before rustc checking, even when
their condition is constant or inactive. RCC does not perform conditional
compilation: a destructor excluded from the checked source must not become an
unconditional target cleanup. The body still
cannot reassign the resource identity. Ordinary struct destructors and other trait impls are not supported. Combining Drop with
`cleanup = ...`, multiple Drop impls, or using Drop through an unchecked entry
is rejected. The internal `__rcc_drop_` namespace is reserved, including uses in
attributes.

RCC lowers the original Drop body to a private borrowed helper, called by a
private owned cleanup bridge. That bridge's parameter is exempt from automatic
cleanup, just like a legacy cleanup parameter, preventing recursive destruction.
All existing lexical cleanup insertion then applies: reverse binding order;
return values evaluated first; cleanup on normal exit, return, break and
continue; no cleanup for borrowed parameters or already moved/disarmed owners.
Unqualified `drop(owner)` consumes a bound resource and invokes its cleanup once
(unless a source function named `drop` shadows that name). Explicit completion
may still use definition-local `resource_disarm` after ownership transfer.
Fail-stop `halt` does not unwind. Branch/loop ownership must still agree; this
implementation does not lower general rustc MIR drop flags or unwind paths.

CPU V3 tests compile the actual checked method/resource source and execute its
lowered instructions with a step bound. They cover nested Drop ordering,
return evaluation, loop exits, consumption, halt and legacy instruction identity;
negative inputs require real rustc E0499/E0505/E0382/E0515 diagnostics. These are
compiler/CPU functional checks, not new hardware timing or device qualification.

## 16. Host-authorized resource libraries

A resource-defining module may declare one file inner attribute containing an
explicit, flat implementation list:

```rust
#![rcc_resource_library(device, commands)]
mod device;
mod commands;
```

Each listed name must also appear as a direct root-level `mod name;`. Merely
loading a dependency, sharing a directory or adding a `use` does not make a
module a member. Helpers cannot define another resource root, and a source or
member cannot be claimed by multiple libraries. Misplaced or duplicate markers
are rejected. A root must define at least one resource.

The host opts in through
`frontend::compile_program_named_with_libraries(main_name, source, options,
approved_roots, loader)`. The approval list contains actual root-file paths.
The loader returns `ModuleSource { source: String, origin: Option<PathBuf> }`.
For every root and helper, origin must identify the absolute existing file that
the trusted loader actually read. A local-first override must report its own
path; labeling override text with an approved shared path violates the loader
contract. Application source cannot supply approvals or origins. The main
source has no trusted origin and cannot authorize itself. Synthetic non-library
modules may omit origin and acquire no library privilege.
Every approved root must be explicitly loaded with its library marker. Missing
roots reject the whole compilation, including a helper-only program with no
resource declaration; deleting the application's root `mod` cannot disable
protection. Hosts use an empty approval list or the old String entry for
ordinary unmarked native diagnostics.

Origins and approvals are canonicalized, including symlink/junction resolution.
The root must match a host-approved canonical path. Each helper's canonical
origin must equal `<resolved root directory>/<loaded name>.rs`; a helper link
resolving outside that directory is rejected. Windows comparisons normalize
case and long DOS/UNC path prefixes. The older String-loader entry points
provide no approval or origin and reject a library marker. They continue to
compile ordinary unmarked native modules.

Inside a domain, root and listed helpers may call each other's private native
functions and access private static/const storage. Outside the domain, only
the root's `pub` facade is accessible; helper functions and storage remain
internal even when declared `pub`. Checks cover direct calls, function values,
module initializers and type-length expressions regardless of load order.
An extra application `mod`, `use`, resource declaration or forwarding module
cannot join an existing domain. Ordinary module resolution uses distinct internal
symbols; it does not widen the protected domain's facade or helper visibility.

Resource construction, private identity fields, cleanup definitions and
`resource_disarm` retain their exact defining-file rules from section 15.
Library authorization adds no runtime state, instructions or memory fences;
the checked program lowers through the existing scalar ABI. It is a safe-subset
interface boundary with a trusted loader and library implementation, not a
sandbox against arbitrary unsafe addresses, forged code pointers or device I/O.

The compatibility function/constant/static value namespace rejects duplicate
module-level names when either declaration belongs to a resource domain, including collisions
between different declaration kinds and either loading order. An application
constant cannot replace a private static's access decision while address lowering
still selects that static. Ordinary lexical local/parameter shadowing remains
supported; it does not replace a module-level declaration.


## 17. Checked values and packed byte data

The checked entry accepts nongeneric inherent constructors and methods on
ordinary structs and the existing fieldless `repr(u16)` enums (§9d). `Self`
names the defining nominal type; enum methods may be declared in another loaded
file. Value receivers and ordinary struct/tuple
parameters use isolated values evaluated in argument order, before later
arguments can modify their sources. Borrowed receivers use the original place,
including static structs and their fields; they do not snapshot a static into
the stack. Calls involving resource arguments retain the same receiver place
when ownership lowering runs before value-method lowering. Borrows work
through an internal view; shared and mutable receiver legality is checked by rustc
before lowering. One-word aggregates use registers; larger arguments use
caller-owned snapshots and larger returns use the hidden destination ABI (§14).
The snapshots are scratch with a call lifetime: all arguments remain isolated
through evaluation of later arguments and nested calls, then their storage is
available to subsequent calls. Whole-aggregate assignment similarly retains its
scratch until the RHS is complete and copied into the destination. A fresh
borrowed value receiver lives through its enclosing method, rather than only
through the internal view construction. This allocation rule also applies with
the optional optimization passes disabled.

The builder returns completed scratch ranges to a first-fit free list, merges
adjacent ranges and can grow a free tail in place. `local_slots` remains the
physical frame high water mark. Frame-slot indices are 16-bit; CPU V3 accepts
at most 32,767 words per function, including saved registers, locals, GPR spills
and FPU spill alignment. This is an addressing bound, not a proof that an
application's full call stack fits between the heap and stack boundaries.
The backend rejects oversized frames before instruction selection. Small frames
keep the same layout and instruction encodings. Named/addressable
locals and sret output places are not reclaimed. If a call result contains Ptr,
Array or packed-byte addresses, including nested aggregate fields, its call
storage is conservatively retained for the function. This is not general escape
analysis or stack-slot coloring; manually stored/cast raw addresses still obey
the caller's storage-lifetime contract. There is no new runtime allocator,
instruction, clearing pass or optional optimization flag.

The unchecked legacy signature restrictions remain. Ordinary value structs may
carry `Copy`/`Clone` markers; lexical owning resources remain noncopyable.
Generated value entry names are reserved in every source entry path.

Enums retain their one-word discriminant ABI in fields, arguments and returns;
methods add no object header or hidden return pointer. Enum locals and parameters
used as method receivers have a one-word frame place, so shared/mutable receivers
borrow the original storage. Single-word enum rvalues (variants and enum-returning
direct calls) are evaluated once into a temporary before later arguments. This uses the
same internal view lowering. Checked struct value receivers likewise materialize
a constructor result once in bounded local storage, supporting dynamic builder
chains; public `view_of` still requires an existing place. General reference
support does not change. Rustc still checks mutability,
aliasing, moves and unsafe calls before rewriting. Trait/generic impls and
non-function impl members remain unsupported. The restrictions on enum payloads,
representations, constants and tuples are unchanged. Explicit discriminants and
integer conversion follow §9d.

`u8` arithmetic, bitwise operations, writes and casts retain the low eight bits;
registers and ordinary fields still occupy sixteen-bit words. Packed bytes are a
separate immutable format, not the layout of an ordinary struct with u8 fields.
Constant evaluation also retains narrow intermediate values, including shifts
before widening casts. Byte shift counts use their low three bits, compared
with four bits for a word; compound shift operands are evaluated once. There is
no new byte-store instruction.

A restricted `&[u8]` value is a two-word descriptor: payload word address, then byte
length. Literals and whole const byte arrays are packed low byte first, with a
zero high byte for an odd final word. That padding is excluded from the length.
Equal immutable literal data share one static payload/descriptor. Descriptors
pass by value through the aggregate ABI; payload bytes are not copied at calls.
They can be held in local bindings and forwarded as whole values. Slice fields
inside structs, mutable slices, individual byte references and arbitrary
subslice construction are rejected.

Use `text.len() as u16` for a byte count. Read indexing accepts literals or an
unsigned word index; `text[index as usize]` is the host-compatible spelling, and
`usize` is accepted only as that index cast, not as a general target type. Word
addressing uses `index >> 1`, then extracts the low/high byte. As with existing
unchecked Array accesses, the caller must keep dynamic indices within length;
there is no new runtime bounds or UTF-8 machinery. UI byte writes explicitly
read-modify-write a u16 word, preserving its other byte.

## 18. Checked ownership containers and structured handoff

The checked frontend supports exactly `Option<CommandMemory>` and
`Option<CommandBuffer>`. The former is a normal copyable value; the latter is
an affine owner. Both use an explicit presence word followed by their payload,
so `Some(0)` is distinct from `None`. None does not construct a command-buffer
owner. A held Some cleans its buffer once; taking it transfers that owner and
removes the container's cleanup obligation. `Some`/`None` returns, simple
identifier `if let Some(value)` patterns and two-arm Some/None matches use the
same internal carrier layout. Bind owning call arguments to locals first, as
with other resource calls. General payload enums and reference patterns are
not supported. A context-free None can require an explicit type annotation.
Constructor recognition is limited to unshadowed `Some`/`None` and
`Option::Some`/`Option::None`; unrelated qualified variants and ordinary
functions or constants with these names keep their normal meaning.

An affine pair of command buffers supports whole construction, return,
destructuring and exchange. A held pair cleans both buffers in field order;
whole destructuring transfers both without cleanup. Partial owner-field moves
are rejected. Compiler-generated carrier, constructor and bridge names are
reserved in every source entry path. They remain private to resource lowering;
applications cannot use them to forge or copy an owner. Generated container
cleanup binds the resource cleanup hook directly, independently of a source
function named `drop`. Explicit source calls keep normal name lookup.

Checked move assignment evaluates the new value before replacing its binding.
If that evaluation moved the old owner, no old cleanup remains; otherwise the
old live value is cleaned exactly once before replacement. Structured branch
and loop joins compare each binding's live/type/parent shape, allowing a new
identity in an initialized binding while retaining parent-borrow locks. Bounded
range loops and whole pair exchange are supported. Divergent loops do not need
a fictitious return value. This does not add general per-variable runtime Drop
flags, conditional live-owner joins, labeled exits or arbitrary partial moves.
Rustc checks the original ownership source before the internal representation
is generated; the affine pass then checks the selected target flow.

Ordinary nongeneric named structs can own resource fields, including nested
owning structs alongside ordinary value fields. They retain their native layout;
resource leaves retain the existing identity ABI. Ordinary inherent constructors,
shared/mutable methods, owned parameters and whole-value returns are supported.
Borrowed aggregates use a typed view of the original place, so field writes
update that storage rather than a detached copy. Whole moves, partial field
moves, field/whole replacement and early exits transfer or clean the live
resource leaves exactly once. Struct fields drop in declaration order; ordinary
local bindings still drop in reverse binding order. Replacement evaluates the
new value before cleaning the old live fields.

Rustc checks the original struct, field visibility, moves and borrows first.
The target checker additionally preserves resource-leaf privacy and parent
locks. Borrowed child resources cannot be stored in a nongeneric owning struct.
Generic/tuple owning aggregates, struct-update syntax and user-defined ordinary
aggregate Drop are outside this subset. Copyable nonowning pointers and
descriptions are ordinary values, not affine resources; they do not inherit
the referent's cleanup obligation or extend its lifetime.

CPU V3 compiler fixtures exercise a single active submission, explicit handoff,
zero-valued identities, `wait`/`try_wait`, scoped Pass borrows and double-buffer
exchange. Their device executor is a bounded test model, not a new production
GPU ABI or driver. Fault fixtures preserve active ownership, latch the first
snapshot, send a readable report through the system-control UART channel and
wait for completion of its final byte before halting. Device faults do not
become None, and reporting never waits for GPU completion or unwinds owners.
The protocol model and the real UART component's stop-bit test have separate
qualification boundaries; these tests do not claim physical GPU execution.

## 19. Explicit GPU check profile

`RccConfig::gpu_debug()` defaults to false. `RccOptions` and CPU V3
`CompilerOptions` expose that boolean explicitly; it is independent of
optimization, debug symbols and the host's `cfg(test)`. All program loaders,
including checked and approved-library entry points, pass the same option to
the common frontend. `parse_source`/`parse_source_with` use false;
`parse_source_with_config` selects it explicitly without loading modules or
adding program auto-init. Frontend debug metadata and `CpuV3Program.gpu_debug`
record the profile of the source actually selected by the frontend.

Only `#[cfg(gpu_debug)]` and `#[cfg(not(gpu_debug))]` are accepted. They select
ordinary function, const, static, value struct and enum items, or a standalone
statement block. Supported conditions on one declaration are conjunctive.
Conditions on files, modules, fields, variants, parameters, impl declarations,
methods or general expressions are rejected. Macros, `cfg_attr`, Cargo features,
`cfg(test)` and compound predicates are not part of this vocabulary. Raw
`r#cfg` and `r#cfg_attr` spellings are rejected before profile selection,
including inside inactive source.

The frontend validates the complete original AST, including inactive subtrees,
before deleting inactive items/statements. Unknown or unsupported conditions
are errors rather than implicit false. Conditional resource declarations,
resource markers, library membership and Drop/explicit-cleanup bodies are
forbidden. Module loading and approved origins therefore do not change with
the profile. Compiler bridge namespaces, including attribute tokens and raw
identifiers, are reserved before pruning; `resource_disarm` cannot be hidden
in conditional source. Ordinary selected ownership still follows rustc and
affine checks; an invalid active move is not repaired by the profile.

Pruning preserves source spans and runs before rustc projection, resource
lowering, literal interning and static layout. Rustc and target lowering consume
the same effective AST with cfg attributes removed. An excluded check does not
evaluate its predicates or arguments, allocate its dedicated statics, generate
its marked helpers or retain their initializers. Unmarked unreachable helpers
remain subject to the normal linker and static-allocation rules; mark dedicated
debug-only items as well as their call blocks.

For generated system boot applications, `RCC_GPU_DEBUG=0|1` selects the boolean
(default 0); other values fail the build. Cargo tracks this environment input,
and `cpu-v3-boot.map` records `rcc_gpu_debug=true|false`. This adds no runtime
flag, target instructions or GPU command ABI field. It does not classify or
rewrite checks in the production graphics driver.


## Code placement on CPU V3

An application may declare its logical code segments once in the root file:

```rust
#![link_csegs(default = "app", app = 7, shadow_math = 6)]
```

`#[link_cseg = "shadow_math"]` places one ordinary function or inherent method.
`#![link_cseg = "shadow_math"]` sets the current definition file's default,
including generated methods/cleanup functions. Precedence is function, file,
then application default. A file default does not propagate through `mod` or
`use` into another file. The root registry must include a declared default;
names are unique and values are u16 CSEG numbers. Multiple names may map to the
same physical CSEG. Unknown names, duplicates and metadata on other syntax
positions are errors. Explicit placement on a `Drop` method remains unsupported;
its generated functions follow the definition file.

Only retained runtime bodies need code placement. Globals, statics, assets and
static buffers are allocated once for the complete program, independently of
code placement. Const evaluation does not acquire a code segment. RustcCheck
checks the same bodies, types and ownership after removing only CSEG metadata.
`link_cseg` places only the independently emitted function body. Inline copies
belong to the final caller's CSEG, including nested expansion; global/static
references still name the same data. Unexpanded calls target the original body
in its declared CSEG. A body that is no longer referenced is removed normally.
Ordinary inline hints, `#[inline(never)]`, eligibility and target-cost limits
apply across CSEGs too. Use `#[inline(never)]` when execution must remain in the
declared bank; observing the current CSEG after inlining observes the caller's
actual execution bank. Multi-CSEG programs currently reject near function
addresses,
including local address-taking that could escape to another CSEG. Use direct
calls. Unannotated programs retain the existing single-window path.

The [CPU V3 CSEG linker](/ip/cpu-v3/docs/rcc-cseg.md) defines the call ABI and
per-window capacity. A fitted system separately defines allowed physical banks.
