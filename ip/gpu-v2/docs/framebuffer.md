# Updating and publishing the framebuffer

## Surface layout

The production command GPU materializes disjoint400x240 RGB565 color and
unsigned D16 depth planes. A macro contains16x16 pixels /512 bytes. Macros are
column ordered with a16-macro vertical pitch:25 columns,15 visible macros and
one padding macro per column. Each physical plane contains204800 bytes,
including12800 padding bytes; its reservation is262144 bytes. SET_TARGET installs
64-KiB-aligned plane bases at runtime. Reservations must remain disjoint and fit
actual memory.

```text
macro = (x>>4)*16 + (y>>4)
byte_offset = macro*512 + (y&15)*32 + (x&15)*2
color_address = color_base + byte_offset
depth_address = depth_base + byte_offset
```

The independent parameterized framebuffer components retain their own local
surface contract; see the [reference index](/ip/gpu-v2/docs/references/README.md).
They do not provide another production storage format.

Each plane tile transfers as four ordered 128-byte sectors. The
[memory wrapper](/ip/gpu-v2/docs/memory.md) converts these byte addresses to halfwords. It does
not request an implicit indivisible512-byte controller group. The surface has
no destination alpha or lazy-clear metadata; the stored plane bytes are the
color/depth contents seen by refills and later readers.

## Pixel update

A fragment reaches ROP after [Final RGBA](/ip/gpu-v2/docs/fragment-math.md#final-rgba), with its
interpolated D16. Depth encodings 0..7 are NEVER, LESS, EQUAL, LESS_EQUAL,
GREATER, NOT_EQUAL, GREATER_EQUAL, ALWAYS. A covered passing fragment writes
color and optionally depth. The depth test occurs here, after shading,
independently of alpha. The production command profile additionally qualifies
depth writes with [final alpha](#alpha-qualified-depth-writes).

In the command profile, the producer's depth result RAM stores `{uniform_alpha8,Z16}`
in one36-bit BSRAM row. C acceptance requests that row; its synchronous Q is held
through the paired D acceptance, when ROP consumes both fields. C carries
`{texture_alpha8,RGB24}` in its existing32-bit row. C acceptance holds RGB24
in the source register and texture alpha in the existing9x9 DSP's AREG.
D acceptance multiplies that old AREG by the live uniform alpha and retains
the original DSP output register. A compute pause or an edge without an
accepted C/D holds both DSP registers. The following original edge applies
the fused nearest /255 and Q6 quantization.
RGB attributes and RGB565 supply texture alpha255. This reuses existing ports
and the four-edge ROP calendar without another quad-alpha memory or read edge.

With blending enabled, quantize source alpha to `a=floor((alpha8+2)/4)` in0..64.
The implementation fuses both quantizers: for P=uniform8*texture8,
`a=floor((P+637)/1020)`. With q=P>>10 and r=P&1023 this is
`q+[r+4*q>=383]`; no intermediate normalized A8 needs to be formed.
Without blending use a=64. Expand destination RGB565 to RGB888, then per channel:

```text
blended8 = floor((64*dst8 + (src8-dst8)*a + 32)/64)
R5 = nearest(blended_R*31/255)
G6 = nearest(blended_G*63/255)
B5 = nearest(blended_B*31/255)
```

The packer implements those nearest values using bounded head/low-bit
corrections. The selected source-over rule is Q6 alpha; the generic framebuffer
oracle's ideal alpha/255 is a separate numerical profile.

SrcOver consumes straight RGB and effective alpha: `A*S + (1-A)*D`.
Premultiplied input requires conversion to straight RGB before this operation;
otherwise RGB is multiplied by alpha twice. The production modes are Replace
and SrcOver. The premultiplied equation `S + (1-A)*D` and additive equation
`D + A*S` require separate source/destination coefficients and are not encoded
by the current native state.

## Alpha-qualified depth writes

The production command GPU tests effective final alpha only for writing Z.
Color keeps its normal Replace or SrcOver operation, including filtered
partial-alpha edges. Coverage, the selected depth comparison and fragment
retirement keep their original behavior.

Let `a` be the existing effective Q6 blend weight in 0..64:

| Blend mode | Effective alpha | Color after a passing depth test | Enabled Z write |
| --- | --- | --- | --- |
| Replace | 64 | Replace destination color | Yes |
| SrcOver | 0..63 | Normal blending; zero leaves destination color unchanged | No |
| SrcOver | 64 | Normal blending at full opacity | Yes |

```text
color_written = covered && depth_pass
depth_written = covered && depth_pass && depth_write_enable && (a == 64)
```

For SrcOver, `combined_A8 = floor((uniform_A8 * filtered_texture_A8 + 127)/255)`
and `a = floor((combined_A8 + 2)/4)`. Thus combined A8 values 254 and 255 both
mean final opacity 1 (`a == 64`); 253 gives 63. Uniform alpha participates in
this rule. RGB attributes and RGB565 supply texture alpha 255. Replace uses
effective alpha 64 regardless of uniform alpha, preserving its original behavior.
The existing depth-write enable must still be set; alpha never enables a write
that the application disabled. No new command bit or API switch is required.

The implementation reads bit 6 of the existing registered effective weight
`a2`: its bounded range makes that bit exactly the full-opacity test. The
existing `depth_written` register captures the qualified result on the shared
ROP product edge, alongside the depth payload, and holds through the original
return edge. This reuses the depth-payload phase enable, with no alpha shadow
register, additional DSP, result storage or pipeline edge.

## Resident half-tiles and row ownership

Eight resident 16 × 8 half-tiles hold color/depth in four 1024 × 16
true-dual-port DPB banks. Each line contains 256 bytes per plane, 512 bytes
total. Its key is `{y[7:3],x[8:4]}`. The key's low Y bit selects byte256
within a physical macro; column order does not change this local half split.

The physical bank address is `{plane,0,line3,y[2:1],lane_y,x[3:2]}`. Bit8 is
fixed zero; four banks remain necessary for the independent lane accesses.
The directory covers 4 KiB of live payload. Small lines reduce the transfer
granularity without adding directory ways or changing the physical port count.
Port A serves ROP on enabled edges. Port B refills/writes back on wall edges.
A maintenance-owned line cannot become a ROP owner; a ROP-owned line cannot be
a maintenance victim. At most two distinct ROP lines are owned. After invalid
checking, demand examines three consecutive round-robin candidates.

Each ROP context captures the directory's eight-bit one-hot resident hit on
its first accepted color row, alongside the binary line used for bank
addresses. Both representations stay in FFs. Valid context masks form the
pinned-line set; the returning context's mask selects the dirty bits on actual
depth/color writes. The binding holds through the final color write, when the
context retires. Compute pauses retain it; reset/fault invalidates ownership
without needing to clear the mask payload. This adds no acceptance or return
edge and avoids decoding the binary context line again for ownership updates.

The sink presents a color row C, then its paired depth row D, for each lane.
C acceptance reserves the corresponding cache tail until D acceptance. This
pairing also owns the [result-pool depth Q](/ip/gpu-v2/docs/execution.md#stored-header-and-payload).
The lane LSB selects the bank-group LSB, so A read/write groups are opposite
in each phase. Relative to a lane's actual C acceptance:

| Enabled-edge offset | Action |
| --- | --- |
| 0 | Accept C; capture texture alpha in DSP AREG; read old color if needed |
| 1 | Consume old C; accept D; register uniform×texture alpha; read old depth if needed |
| 2 | Consume old D and compare; quantize alpha; another C may be accepted |
| 3 | Issue the shared ROP product; capture depth-write/full-alpha predicate |
| 4 | Blend, quantize and pack |
| 5 | Capture the fixed arithmetic return |
| 6 | Write passing, enabled D; mark dirty on actual write |
| 7 | Write passing C; mark dirty on actual write |

Compute CE freezes the whole A/shared-arithmetic calendar. B keeps advancing.
Last D acceptance releases source payload; last C write retires the quad's
cache owner. B's held native Q is its one-beat buffer: consume that beat before
reading another. None of these local releases means dirty data reached memory.

## Two ports, exclusive tile owners

```mermaid
flowchart TD
    A["Port A: ROP / compute enabled edges"] --> R["At most two ROP-owned lines"]
    B["Port B: one maintenance context / wall edges"] --> M["Maintenance-owned line"]
    R --> Pool["Eight resident 16x8 slots: color + depth"]
    M --> Pool
    Exclusion["One tile cannot have both owners"] -.-> R
    Exclusion -.-> M
    B --> Victim["Eligible victim, excluding ROP owners"]
    Victim --> Dirty{"Dirty planes?"}
    Dirty -->|Yes| WB["Writeback sectors; wait terminal success"]
    Dirty -->|No| RF["Refill both planes"]
    WB --> RF --> Publish["Publish resident replacement"]
    Publish --> Pool
```

The arrows express physical ownership and a replacement sequence, not simultaneous
access to one tile. Port B keeps its held return/data state during A's compute
pause. The edge table above remains the authoritative local ROP calendar.

## Refill and flush

Each half-plane transfers as two ordered 128-byte sectors. One maintenance
context serializes a victim's dirty writeback and replacement
refill. It reserves a complete return destination before admission. Request and
write data hold through stalls. Both color/depth planes must complete before a
replacement becomes resident. Dirty state clears only after all required sector
terminal-success responses; a last beat alone is insufficient.

A flush stops hint speculation, waits for ROP owners, writes required dirty
tiles and invalidates all coordinate tags after successful terminal writebacks.
It remains active between sectors and transactions. The caller stops
new submissions and waits for `flush_complete` as described in
[submission](/ip/gpu-v2/docs/submission.md#finish-the-render-or-change-configuration). Changing
uniforms alone does not require a full writeback. Dropping the request clears
the held completion and rearms the next flush, as defined by the
[host interface](/ip/gpu-v2/docs/submission.md#finish-the-render-or-change-configuration).
Display/present synchronization
belongs to board integration, not this cache protocol.

Abort or fault clears hints but preserves presented/accepted memory ownership
through the terminal boundary. Partial external writes are not rolled back.

## Optional tile hints

A nonzero geometric-mask event emits a 10-bit raw `{Yhalf[4:0],Xtile[4:0]}` hint
without ready. This occurs at geometry's G14 return; a later numerical rejection
can still make the quad empty. Hints never reserve a result-pool or ROP owner.

A two-entry wall-clock queue can accept during compute CE0. Old-state full drops
a new hint even with a simultaneous dequeue. Queue, resident and active targets
deduplicate; service checks residence again. Demand wins over speculation.

Speculation reuses the demand candidate instead of scanning every victim.
Offered rows, ROP owners and unused prefetched lines are protected. Unsafe hints
drop. Successful replacement or an unsafe nonresident drop advances the
round-robin cursor once. Dirty replacement uses the same maintenance context.
Only B converts the half-tile key into the external linear tile number and
half-plane offset. Neither the source record nor the memory-controller burst
contract changes.

Implementation anchors: [surface validation](/ip/gpu-v2/src/framebuffer/ports.rs),
[ROP](/ip/gpu-v2/src/system/pixel/framebuffer_tdp_leaf.v),
[sink](/ip/gpu-v2/src/system/pixel/framebuffer_tdp.v),
[cache](/ip/gpu-v2/src/system/pixel/framebuffer_tdp_cache.v),
[banks](/ip/gpu-v2/src/system/pixel/framebuffer_tdp_bank.v).
