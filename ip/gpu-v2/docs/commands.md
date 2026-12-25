# Explicit 32-bit GPU commands

The `command` factory executes a complete DRAM command stream with the existing
GPU input scratchpad. It contains one decoder, one command/data DMA engine and
the existing texture/framebuffer router. There is no separate control RAM,
Mesh directory walker, pending draw queue or second geometry DMA engine.
The viewport is fixed400x240. SET_TARGET installs independently allocated color
and depth plane addresses at runtime. A single runtime texture descriptor supplies the
aligned base, square size, mip layout and filter to both LOD and Sampling.
There is no texture slot registry or duplicate LOD size configuration in this
profile. A serial CLEAR command fills one complete installed plane through
the existing framebuffer-write master. Vertex and fragment
formats are unchanged.

## Submission and commands

The production control port is the synchronous CPU Device4 bus (16-bit data).
Only one command buffer is active; the driver owns its lifetime and all indirect
resources. There is no pending submission, hardware token, held result or ACK.

| Operation | Data | Meaning |
| --- | --- | --- |
| SEND device4 channel0 | bits13:0 instruction count minus1; bits15:14 zero | Stage length while idle |
| SEND device4 channel1 | byte base/128, u16 | Accept base and launch on this wall-clock edge |
| RECV device4 channel2 | bit0 busy, bit1 sticky transport error; others zero | Pure status query, no read side effects |

Base is128 B aligned, valid length is4 B aligned, nonzero and at most64 KiB.
The allocation includes readable padding through the final128 B sector and
lies below8 MiB. `DeviceSubmission::new` validates these driver contracts.
The driver serializes both SENDs, sends only while idle, and keeps the CB plus
all referenced input/target allocations alive while busy. An idle staged length
is not an accepted CB. A different selected device or channel reads zero.

SEND is independent of GPU CE: a one-cycle CPU write during CE0 is accepted,
and busy is immediately visible on the following RECV. GPU execution may wait
for CE and normal memory readiness. The staged page count occupies the existing
10-bit `fetch_left` and is consumed in place; the launch address directly loads
16-bit `fetch_line`. The hardware instruction cursor is six bits (page, qword,
half). Exact length and full byte PC exist only in passive simulation monitors.

Busy clears only after END and actual render/DMA/router drain. Valid streams
end with WAIT(all), FLUSH, END; flush completion fences dirty framebuffer data.
Fetching END, finishing V/T, or supplying the last write beat is not completion.
The driver may immediately submit the next CB after busy clears, without ACK.
For example, a372 B stream at byte0x40000 submits0x005c on channel0 followed by
0x0800 on channel1. CPU16-bit word addresses must first be converted to bytes.

### Segmented submission

Segmented submission uses the same two SENDs as a single CB. With COUNT
bit15 set, bits4:0 hold the descriptor count minus one and bits14:5 are zero.
START addresses one 128 B table sector. Each little-endian 32-bit descriptor
contains the first sector in bits15:0, the 32-bit instruction slot within that
sector in bits20:16, the inclusive final slot in the last sector in bits25:21,
and the number of sectors minus one in bits31:26. A slice covers at most 64
sectors (8 KiB). Place the 1–32 entries in execution order at the end of the
table sector. `CommandSlice::new` checks an address and length, and
`DeviceSubmission::segment_table` builds the table and its SEND words.

The DMA reads complete sectors. The CP executes only the selected slots and
advances on retirement of the last instruction of each slice. An optional END
at the exact end of an intermediate slice also advances the table. Only the
final slice requires END and the usual drain and flush contract. Slice
transitions preserve live bindings, resident uniforms, pending work and
synchronization state. Any slice that omits earlier commands must inherit or
establish the state and DMA dependencies those commands provided. The driver
retains the table, all referenced sectors and referenced allocations until BUSY
clears.

The command DMA stores the table in scratchpad qwords464..479. The same read
port reads descriptors. The internal command request selects this destination
with an alignment bit that is discarded from the SDRAM address. Each descriptor
reuses the flat stream's fetch address, page count and two alternating command
pages. The CP fetches the next slice after the current slice retires, so
prefetch overlap is available within a slice. The cycle model follows the same
table DMA, scratchpad reads, slice boundaries and retained state for both forms.
Its command events expose the RTL diagnostic PC relative to the current slice's
first sector; flat events remain relative to the CB base. Existing contiguous
command snapshots and linked source attribution cover single-CB submissions.

### Instruction encoding

Each instruction is one little-endian u32. Unlisted/reserved bits are zero.
The DRAM stream starts directly with its first instruction: it has no file
header, magic or in-band ABI version. Submission base/count are supplied through
Device4, not prefixed to the stream. CB06 is the system boot-image format and is
not a GPU command-buffer header. Tool/snapshot envelopes must identify their GPU
ABI separately and must not insert their metadata into executable command bytes.

| Opcode31:28 | Command | Payload |
| --- | --- | --- |
| 0 | NOP | Zero |
| 1 | DMA_LOCAL | 27:10 source byte address/32; 9:3 destination byte address/32; 2:1 size code; bit0 zero |
| 2 | DMA_MESHLET | 27:12 record byte address/128; 11:4 zero; 3:1 payload sectors minus1; bit0 input slot |
| 3 | DRAW_MESHLET | Bit0 input slot; bit1 World/View preparation; bit2 reserved; 8:3 vertex entry; bit9 World reuse; 27:10 zero |
| 4 | WAIT | Bit0 data DMA; bit1 complete rendering; 27:2 zero |
| 5 | SET_GLOBAL | 6:0 source local byte address/32; bit7 Scene16 format; 27:8 zero |
| 6 | SET_RENDER | Same slot encoding; bit7 selects Material24 |
| 7 | FLUSH | Zero |
| 8 | CLEAR | 16 selects depth (1) or color (0); 15:0 repeated value; 27:17 zero |
| 9 | TEX_INVALIDATE | Zero; explicit WAIT(all) required |
| 10 | SET_TARGET | 6:0 source local byte address/32; 27:7 zero |
| 11 | UI_GRID | 6:0 descriptor slot; bit27=0: full grid and26:7 zero; bit27=1: first cell16:7, inclusive last26:17; serial range, described in [UI](/ip/gpu-v2/docs/ui.md) |
| 12 | MEMCPY | 6:0 descriptor slot66..115; 27:7 zero; serial512-byte-aligned raw copy, described in [memcpy](/ip/gpu-v2/docs/memcpy.md) |
| 13 | DMA_STORE | 22:9 destination byte address bits 22:9; 8:6 scratch block 0..6; all other payload bits zero |
| 15 | END | Zero; final instruction of a submission, optional at the end of an intermediate slice |

DMA_LOCAL size codes 0/1/2 transfer 32/64/128 B. Code 3 selects program
memory only on the writable profile. For data, align the source to the
transfer length and the destination to 32 B. The entire destination must
fit slots 66..115 (64-bit rows 264..463). An aligned 128 B constant block
may be assembled from smaller writes. No command assigns a permanent purpose
to any of these slots. DMA_MESHLET reads 32 B of metadata followed by
1–8 complete 128 B payload sectors from a
[prefixed record](/ip/gpu-v2/docs/formats.md#command-meshlet-record).
An embedded constant block must fit in **this** DMA payload. For example,
selector 10 needs at least three sectors even if a longer meshlet previously
occupied the page.

Both copies are asynchronous after their descriptor is installed. A second
data copy waits at its command until the single descriptor becomes free.
WAIT bit0 waits for completion, independently of command prefetch. Only a
final write publishes a meshlet page; abort cannot publish partial data.
Simulation tracks which 32 B slots have retired since submission. Transport errors
and malformed input are simulation contract violations, not hardware recovery paths.

### Experimental geometry control upload

The `geometry-control-upload` system feature enables a writable control
store in command RTL and the cycle EMU. Normal builds and the
high-level functional renderer reserve this encoding. Use the compact
profile and a matching program image.

```powershell
cargo run --release -p cpu-v3-tang-nano-20k --features geometry-control-upload --bin cpu-v3-system -- target/control-board
```

`DMA_LOCAL` size 3 writes one aligned 128 B block. Each little-endian
64-bit beat replaces one whole instruction in two 512 × 32 BSRAM banks.
The existing nine-bit DMA cursor is the PC. Both write strobes fire on
the same edge. There is no read-modify-write.

| Bits | Meaning |
| --- | --- |
| 31:28 | 1 (DMA_LOCAL) |
| 27:10 | Source byte address / 32, aligned to 128 B |
| 9:5 | First PC bits 8:4 |
| 4:3 | Zero |
| 2:1 | 3 |
| 0 | Zero |

Issue `WAIT(3)`, one or more uploads, then `WAIT(1)` before drawing.
A complete image is 32 blocks or 4 KiB. CP prefetches and scratch writes
retain their own destinations. An upload does not publish a meshlet or
uniform. Do not overlap programming with geometry execution.

Vertex and triangle programs share the store. Preserve all other words
of a partial block. Writes persist across submissions and soft reset.
To recover from an interrupted upload, re-upload every affected block
before restarting geometry. No rollback is provided.

#### Indexed vertex reads

With `geometry-control-upload`, `vertex(pc, INDEXED, INDEXED)` reads one
64-bit row. L receives bits 31:0 and R receives bits 63:32. Either port can
be used alone. Set the row with `vertex(pc, address=rf, high=False, offset=0)`.
PACK 5 takes RF[8:0], PACK 7 takes RF[24:16]. Both use the RF pack port
and add unsigned bits 58:55 modulo 512. A work access shares these offset
bits. ADDR can overlap a MAC, RF write, read or store. Reads and stores use
the previous address. Read data becomes available on the next enabled step.
Always issue ADDR before the first indirect access of a draw. Rebuild legacy
ACC-addressed programs and their palette inputs together.

`store="L"` or `store="R"` writes the prior ACC[47:16] into one 32-bit
bank. The other bank may be read on the same row. Do not read and write
the same bank and row on one edge. DMA writes take priority and stall the
entire GP step. Store only into owned payload or data rows. Headers,
command tables and the inactive mesh page are not writable program memory.

`Command::dma_store(row, byte_address)` transfers 64 consecutive physical
rows into one aligned 512-byte SDRAM block. For example, preload rows
384..447 with four 128-byte local DMAs, wait for data, issue the draw,
then WAIT(all), FLUSH, DMA_STORE(384, 0x80000) and END. Initialize the
whole block, including padding. CP borrows the UI line for 64 read/write
pairs and issues four 128-byte writes through the copy engine. The command
retires on write completion. No color conversion or alpha gating applies.
Invalidate stale CPU or texture cache lines before reusing the result.

| Logical row | Physical row | Owner |
| --- | --- | --- |
| 128..255 | `128 * DRAW.slot + (row & 127)` | Current meshlet including any inline tables |
| 256..263 | unchanged | A/B metadata |
| 264..463 | unchanged | Driver and program |
| 464..511 | unchanged | CP, volatile, never allocate here |

Use a single canonical 3 KiB window. Rows 0..127 alias 128..255 for old
mesh-relative programs. The inactive page is never exposed through this
alias. Old programs relying on modulo-128 overflow must now bound the
index before it reaches 256. There is no per-read bounds check.

Example: load a 128 B table with `dma_local(src, 448, 128)`. After
`WAIT(data)`, read `448 + i` for either mesh page. For a table at byte
offset 128 in the mesh payload instead, read `144 + i`. Include that
sector in DMA_MESHLET and keep it clear of live vertex/index data.

Bit 62 redirects **all** CFG sources (selector 3) in that vertex word.
It cannot combine a fixed CFG read with an indexed read. The assembler
rejects an indexed R paired with a work RAM **read** because both use the
right operand. A work RAM write can issue with either indexed port.
All non-triangle PCs, including 192–255 and 448–511, have the same
encoding. A slot in the World schedule can issue an indexed read or STORE.
Raw uploads bypass assembler checks.

#### Vertex entry in the CB

In this profile, `DRAW_MESHLET` bit 8 enables a per-draw vertex PC.
Bits 7:3 supply PC[8:4]. Bit 9 requests World reuse. Bits 27:10 stay zero. Clear bits 8:3 for the
normal bounds entry. An explicit PC 0 is valid. Bit 1 still
runs World preparation first, then returns to the selected PC. It starts
at 192 normally or 448 for reuse. Reuse requires bit 1 and a compatible
uploaded program. The power-on program does not provide this shortcut.
Triangle setup still starts at 128. No entry state survives a draw.

```python
# CommandBuffer in examples/vliw_integration/replay_command.py
cb.emit("WAIT", a=3)
cb.upload_program(336, 0x6000)             # 0x100c02a6
cb.emit("WAIT", a=1)
cb.emit("DRAW_MESHLET", 0, entry=336)      # 0x300001a8
cb.emit("DRAW_MESHLET", 0)                 # 0x30000000
```

The resident image assembled by `resident_program.py` has a separate ABI.
Install all 512 words before use. Partial page replacement can overwrite
other entries, including their shared epilogues.

| Draw | Encoded word (slot 0) | Dispatch |
| --- | --- | --- |
| Lit World | `0x30000002` | 192, then 256 |
| Billboard World | `0x300001a2` | 192, then explicit 320 |
| Next compatible Lit World | `0x30000202` | 448 sets U22 and returns immediately |
| Unlit World | `0x3000019a` | 192, then 304 |
| Next compatible Unlit World | `0x3000039a` | 448, then 304 |
| RawVertex World (shared + tail) | `0x300001aa` | 192, then 336 |
| Particle quads | `0x300001b0` | 352 with U20 directly |

Reuse requires a completed nonempty preparation. A homogeneous mesh run
or a linked tint run may keep it. A complete re-upload of the same World
slot can change raster words 26–31 if words 0–25 remain identical. The
command processor samples tint from World word 30 on each draw.
A bounds rejection after preparation is safe. An empty first meshlet does
not establish U22. Never carry this fact across a command buffer boundary,
a program change, a write to the prepared data, a changed view, transform,
response, or billboard mode. U22 is scratch, not a legacy uniform upload.

In the shared schedule, vertex flow 5 selects the target when the latched
entry PC has bit 4 set, otherwise it falls through. At PC 7 this shares
the 38-step bounds check between Lit and Unlit. With tail folding enabled,
PC 247 also branches to the existing finish at 448 for Unlit. The 57-step
preparation writes only the position matrix and homogeneous one. Do not
reuse it for Lit or Billboard. Full Lit preparation takes 97 steps, and
both paths can reuse a compatible result in one step. Matrix finish
and triangle setup retain priority. Other PCs do not implicitly
branch on entry parity. Tail folding reads two additional 32-bit words.
Supply at least one initialized 64-bit row after the vertex data, including
any alignment half-row. Normal indexed meshes already have that row.

RawVertex takes 1–63 vertices of four 32-bit words each. XYZ are signed
Q16.16 local positions. The fourth word is packed UV or RGB. Header word
2 tags these layouts as `0xffc0` or `0xffd0` in the functional model.
Set the index offset to 2N rows. Initialize two rows after the last vertex
for lookahead, which can overlap the index list. Entry 336 uses the short
World preparation, skips bounds testing, and publishes zero normals.
The vertex program takes 12 + 12N steps, excluding preparation and stalls.

A particle batch stores N records (1 to 16), 2N triangles and an index
offset of 5N rows. The header vertex count is N, the published count is
4N. Header word 2 is `0xffe0` for the functional model. Each record holds
`size, k, width, x, height, y, cos, sin, uv0, depth` as ten 32-bit words.
The size factor multiplies width and height independently of the center
factor k. Smoke and trails use size = 8k. Radial streaks use unit factors
and a pivot at the edge of the quad.
The final speculative read needs ten initialized words after the records.
Index rows may overlap this lookahead. Submit compatible adjacent items in
sorted order. The transform uses the material-specific constants in U20
and does not run World preparation.

The example assumes a bound scene and loaded meshlet. Use an entry in a
vertex region. Reserve PCs 128–191 for triangles. A World draw must not
use its own prelude as its return address.

#### Physical encoding

The assembler retains 72-bit logical words. The original two 36-bit banks
both use their highest four bits. The writable profile packs fields used by
different stages into the same physical bits. Existing stage enables select
the consumers. No phase-dependent unpacking mux is needed on the fetch path.

| Physical bits | Vertex, bounds and World | Triangle |
| --- | --- | --- |
| 0–42 | Common fields, bit 34 selects STORE bank | Original T fields |
| 43–49 | Target low or absolute uniform block in 47–43 | Logical 63–69 (row, enable, normalization, alignment) |
| 50 | Unpack high bit | Unpack high bit |
| 51–52 | Target high, bit 51 also enables range checks on fall-through | Bit 51 is the literal sign on immediate writes |
| 53–54 | Work read/write | Work read/write |
| 55–58 | Work address or ADDR offset | Work read address |
| 59 | STORE | Position read |
| 60 | Logical 71, support corner on unpack or light publication on STORE | Work write address bit 0 |
| 61–62 | Absolute uniform and [indexed read](#indexed-vertex-reads) | Work write address bits 1–2 |
| 63 | Logical 70, support minimum or final keep | MAC alignment |

RF write source 3 loads a signed 11-bit integer. Physical bits
`{51,16:15,58:55,46:43}` encode the value from sign to LSB. For example,
`vertex(192, 'u12', write='I7', literal=352)` loads the U22 row pointer
and requests a uniform on the same edge. The MAC remains available.
The literal owns the target, CFG selector and address offset. It cannot
also select a work row, initiate ADDR or specify an absolute uniform.
Triangle setup loads −399, −239 and 512 through the same RF write port.

Flow 6 loads the uniform base from target bits 4–0 and returns to the
vertex entry selected by DRAW. Flow 7 still performs guarded early
rejection and epoch handoff. Both work at any V address.

For a conditional branch use `vertex(pc, compare=0, target=dest)`.
Flow 5 with physical bit 60 set tests the **previous** ACC, independently of
the bounds eligibility flag. Selectors 0, 1 and 2 mean signed ACC[47:16] ≤ 0,
signed ACC < −2³² and signed ACC > 2³² respectively. With bit 60 clear,
flow 5 retains its entry-parity test. A conditional branch cannot also unpack
a corner or publish a light coefficient.
Rebuild uploaded programs and the hardware together when changing this
encoding. Run `control64.py --check` after regenerating the logical ROM
to verify the bank image and the round trip of all 512 control words.

#### Compact control store

| PC (inclusive) | Scheduled rows | Owner |
| --- | ---: | --- |
| 0–91 | 92 | Vertex, including the seven bootstrap words at the direct entry |
| 128–189 | 62 | Triangle setup |
| 192–255, 448–480 | 97 | World/View preparation |
| 256–293 | 38 | Bounds and handoff to PC 7 |
| 320–329, 384–440 | 67 | Billboard bootstrap and vertex loop |

The schedule occupies 356 of 512 rows. PC 327 is a scheduled zero word.
Repeated stops at 92–127 are padding. Complete spare 16-word blocks span
96–127, 304–319, 336–383 and 496–511. These addresses refer to the
reset image. A resident upload has its own allocation, including reuse at 448.

The upload test moves the first bounds instruction from 256 to 336,
clears 256 and uses DRAW to enter at 336 and jump to 257. It then restores
the two blocks at 256 and 336 before two draws with default entries.
It checks the write address and data on every beat, the fetch path, the
rendered colors and the untouched target.


```powershell
cargo run --release -p gpu-v2 --bin gpu-v2-vliw-export -- target/command.v command
python ip/gpu-v2/tests/current_state_command.py --export target/command.v --native --control-upload --output target/control-upload
```

## Execution and lifecycle

DRAW requires complete global/render bindings, a loaded uniform selected by
the page metadata, and a completely loaded input page. It may start while the
other page is loading. The decoder waits for the existing meshlet_done before
advancing past DRAW: all V/T computation has completed and surviving T records
have entered the result queue. Indexed export, preparation, R/I and the backend
can continue. A later DRAW can still wait for an attribute epoch or queue room.

An input page is reusable after its V/T completion. Retained N36/attributes and
T slots keep their separate epoch/item15 release rules. Uniform copies between
DRAW commands reach their final storage directly; there is no instance staging
copy or SET_INSTANCE command.

WAIT bit1 observes compute/backend drain, including their transactions, but
excludes the CP submission owner and its command/data DMA. It never substitutes
for bit0. SET_GLOBAL/SET_RENDER require a preceding successful render wait,
current rendering idle and completed data DMA. They copy native
objects into the sole live CP FF binding. Consumers borrow those stable fields
directly; there is no separate Lighting context-load handshake or rebind state.
A state instruction retires after its final object row is consumed.
DRAW clears that permission. Different material/global state therefore has an
explicit full-render boundary; compatible meshlets do not.

DRAW reads the selected precomposed Instance's words22/23, or World's
words30/31, through the existing synchronous CP port before launch. World mode
comes from DRAW bit1, independently of matrix data. World requires20/21 and a
fully loaded View23. The header chooses the World uniform. The entry selects the
vertex program. The World preparation invalidates externally supplied block22.

SET_GLOBAL bit7=0 reads NativeGlobal64 from two adjacent slots. Bit7=1 reads
only Scene16 and preserves installed material/response FFs. SET_RENDER
bit7=0 reads NativeRender32. Bit7=1 reads Material24 from qwords 1..3
of a 32-byte slot. The default driver uses 95 for Scene16 and 83 for
Material24. These are packing choices. Material24 skips qword 0,
which may contain the last World normal coefficient. Material response products
arrive later from geometry's existing MAC; no multiplier is added to the CP.
Both formats retain the explicit WAIT(all) and completed-data-DMA prerequisites.

Texture fields are driver-validated data, not a hardware validation protocol.
Their [native encoding](/ip/gpu-v2/docs/formats.md#native-command-objects) has one
size exponent and mip flag. Both LOD axes derive from them; a full chain allows
LOD distance0..n, and a base-only texture uses0. Bias is applied once upstream.

TEX_INVALIDATE requires the same successful render wait, current rendering idle
and completed data DMA as SET_RENDER. Its execution edge clears the existing
texture cache set-valid masks and tag-read valid. It has no new queue, RAM or
maintenance state and does not clear data RAM. It never
flushes the framebuffer. SET_RENDER performs no implicit texture invalidation.
The driver explicitly invalidates after completing an in-place texture update
and external coherence. Immutable resources remain cached across descriptor,
filter/bias and Lighting changes. A descriptor replacement still requires the
explicit full-render wait; it does not invalidate cache contents.

Packet production forms the physical256B line before queue storage. Its
first enabled edge preadds base/prefix and captures member fields. The second
derives the pitch from the held level and current shape, shifts the macro column, adds the row and base, and
publishes the final group. The initiation interval remains one.
The ordered35-bit group occupies one36-bit BSRAM word: physical line14:0,
local-X18:15, local-Y21:19, owner29:22 (lane2, quad4, last1, first1),
weight-bank parity30 and texture-tap mask34:31. Parity belongs to the mip level,
not the physical address; it selects the fine/coarse weight bank.

The 8 KiB texture cache holds 32 physical 256 B lines in eight four-way sets.
For the current and lookahead 15-bit line keys H, the set is
`H[2:0] ^ H[6:4] ^ H[8:6]` and the tag is `H[14:3]`. Folding higher bits
spreads power-of-two column strides across sets. Each tag fixes the fold,
so the set still distinguishes all eight low-bit patterns. Both 128 B
children must succeed before the parent line becomes Ready. A failed or aborted
child cannot publish partial data. Tag comparison, return and queue retirement
perform no texture pitch or base arithmetic. Four data banks and the existing
two native tag banks are retained. In-place external writes require explicit
invalidation after producer writeback completion. SET_RENDER does not invalidate.

FLUSH requires the explicit drain and completed data DMA, then writes back and
invalidates framebuffer tags. END requires that completed flush, stops new
prefetch and waits for every accepted DMA/router transaction before publishing
success. Dirty target residency alone does not require flushing between meshes.

### Runtime target

SET_TARGET reads one32-byte staging object. Qword0 bits13:0 are color base/512,
bits27:14 depth base/512, and bits63:28 are zero; the other24 bytes are padding.
Both complete204,800-byte physical column planes must be disjoint,64-KiB aligned
and end at or below8 MiB. Each plane contains192,000 visible bytes and12,800 bytes
of layout padding. The low7 bits of each base/512 field are zero. Four64-KiB
blocks cover one plane, leaving57,344 bytes of trailing allocation padding
outside its physical span. `target_params` checks this command-specific physical
extent and plane disjointness; the generic `MaterializedSurface` retains its
independent layout and address-domain semantics.

The driver explicitly orders WAIT(data+render), FLUSH, then SET_TARGET. The
command performs no implicit flush or clear. Coordinate cache tags require the
old cache to be invalidated before replacing either base. SET_TARGET clears the
completed-flush permission for END, and DRAW requires a target in this submission.
Refill, prefetch, eviction, flush and CLEAR all derive their addresses from
the installed plane bases. Each target register has
only7 variable bits. The existing read/write preparation edge captures the final
sector before request publication, adding no transaction cycle. There is no
target-ID table or hardwired A/B allocation.

### Serial CLEAR

CLEAR carries its repeated16-bit value and one plane bit in the32-bit
instruction. `Command::clear(depth, value)` selects the installed target's
color or depth base. It always writes204800 bytes, including the physical column
layout padding: exactly1600 consecutive128-byte sectors. It has no descriptor, arbitrary start
address or programmable length. SET_TARGET's64 KiB alignment remains unchanged.

CLEAR requires an installed target, explicit render wait and completed data DMA.
It contains no flush, invalidate or dirty-discard operation. Before clearing a
plane that might be resident, the driver explicitly orders WAIT and FLUSH so
dirty cached data cannot later overwrite the clear. Only FLUSH grants the
stored permission required by END.

The decoder enters CLEAR_REQUEST directly from EXEC. Its instruction register
retains the plane/value and reuses bits27:17 as the sole11-bit sector index,
0..1599. The low nine sector bits concatenate with the installed base; only
sector bits10:9 are added to the selected seven-bit64 KiB page. No separate
remaining-length register, full16-bit address increment or staging read remains.
CLEAR bypasses the cache router's single-write lifecycle and drives the existing
framebuffer-write master while rendering is drained. Acceptance advances the
sector cursor; a two-bit count retains up to two accepted writes until their
real terminal responses. The plane and repeated value remain unchanged until
both are retired. The shared memory endpoint counts data beats. Each sector
still has its own arbitration and completion boundary, allowing Display and
command prefetch to interleave. No payload buffer, BSRAM or DSP is added.

Physical request retention, constant writes and terminal handling run at wall
speed during CE0. The final successful terminal is held in CLEAR_DONE until CE
permits the next command. Abort preserves an already presented request and its
value through retirement. Abort stops building new offers, drains the held offer
and all accepted writes, then cancels.
Recovery uses the existing coordinated-reset contract.

```text
WAIT(data + render)
FLUSH                         // explicit driver cache-coherence operation
CLEAR(color, rgb565_value)
CLEAR(depth, d16_value)
...
WAIT(data + render)
FLUSH
END
```

## Storage, ports and schedule

| Local qwords | Owner |
| --- | --- |
| 0..127 / 128..255 | Two existing1 KiB input payload pages |
| 256..259 / 260..263 | Corresponding metadata |
| 264..463 | 1,600 B shared data, 50 slots of 32 B |
| 464..479 | Segment descriptor table |
| 480..495 / 496..511 | Two 128 B command pages |

The triangle work file is separate RAM. It consumes no data rows.
The stock driver stages objects in 264..319 and uses 320..383 for
instance and World preparation, leaving rows 384..463 (640 B) together.
The stock World path reads View23 and writes block 22. Preserve these
ranges only while using that path. Data DMA and the indexed reader have
no knowledge of these layouts. Other programs can allocate the full
1,600 B across time, respecting live values such as the CP color read.
A draw can source its constants from the same payload as the geometry
using the [header selector](/ip/gpu-v2/docs/formats.md#command-meshlet-record).

DMA normally owns both input-RAM write lanes. Resident World/View preparation
may write one lane of uniform22, yielding to every DMA return and holding a
colliding store without backpressuring memory. Starting that draw invalidates
block22's external Instance binding; precomposed reuse requires a new DMA load.
See the [matrix calendar](/ip/gpu-v2/docs/execution.md#resident-matrix-preparation).
The decoder owns the read ports between
DRAWs, and yields them to the meshlet controller/V/T through meshlet_done. CP
source reads use the raw input Q, bypassing the unrelated private T-work mux.
Normal V/T operand reads retain their existing path. Commands use a32-bit
instruction register after the synchronous Q return; ordinary commands pay
read, latch and execute edges. State
objects use separate read/consume edges. These short fixed delays avoid a
RAM-Q-to-command-decode-to-V/T-control path. CE0 holds decoder work while DMA
and accepted memory returns continue at wall speed.

The held instruction supplies WAIT's mask and SET's object address/type until
that instruction retires. Legacy SET_GLOBAL consumes three64-bit qwords, SET_RENDER
two, and SET_TARGET one. The allocated Global64/Render32/Target32 object formats
are unchanged; their remaining padding is not read by the decoder. The qword
address concatenates the instruction's32-byte block address and a two-bit row
index, with no saved object-base register or address adder.

Two ordered logical data jobs may be accepted. Their source/destination progress
is distinct from retirement: issuing a final request does not release the job.
A command refill can be inserted at an unoffered burst boundary and has priority
there. Refill and data share two physical return contexts. Requests already
presented remain immutable through acceptance, including cancellation.

The two return contexts keep command/data and end-of-job flags. The active
qword destination already lives in the write cursor; only one successor base is
stored, as7 bits in32-byte units. Its two low qword bits are always zero by the
producer's destination-alignment contract. A successful LAST loads that pending
base, or a simultaneously accepted new request's base. Command-page bank identity
comes from the active cursor before its final increment. No active destination
is copied back into a return table and no payload FIFO or burst shift buffer is
present. Return data writes directly to RAM. The RO router keeps its own two
ordered owner/length tags, independently of its held request; texture and DMA
responses do not interleave within a burst.

Source progress and saved work destinations use32-byte blocks. A meshlet header
advances source by the full128-byte prefix even though only32 metadata bytes
are read. The payload address does not depend on header return, so it can be
issued early. Work, uniform, command-page and meshlet validity is published only
at the appropriate successful final return. Meshlet begin and done carry
separate slot identities because different jobs may generate them concurrently.
DRAW retains conservative exclusion while a local DMA is pending; it can overlap
pending meshlet writes only when all such writes target the other input page.

The shared memory router owns return counting. DMA does not duplicate the beat
counter or recompute a base-plus-beat write address. Simulation assertions check
alignment, beat count, LAST and peer errors. Those checks do not gate a write,
ready, CE or publication in either simulation or synthesis. Valid peers supply
the exact declared burst; malformed transport has no hardware recovery contract.

```text
DMA_MESHLET(M0, slot0)
WAIT(data)
DMA_MESHLET(M1, slot1)
DRAW_MESHLET(slot0)
WAIT(data)
DMA_MESHLET(M2, slot0)
DRAW_MESHLET(slot1)
...
WAIT(data)
DRAW_MESHLET(last_slot)
WAIT(render)
FLUSH
END
```

The host expands this sequence; hardware has no Mesh count/loop. Native state
and uniform copies can occur while old R/I/backend tails run, with the required
explicit wait before replacing live global/render state. The command writer
and replay tools emit both the binary stream and its readable disassembly.

## Diagnostics, cancellation and scope

The command factory emits one production datapath. Independent simulation-only
monitors check submission and instruction encoding, source/destination ranges,
bindings, explicit waits, state objects, V/T/R/I scheduling, queue ownership,
static port calendars and memory framing. A violation calls `$fatal`; it does
not first stop a stage, suppress a write, change ready or repair state. Defining
`SYNTHESIS` removes these monitors without selecting a different datapath.
Malformed driver data and internal protocol violations have no hardware
recovery guarantee. The host command/data encoders retain their software checks.

Normal capacity backpressure, pipeline ownership, explicit WAIT, request
retention and transaction completion remain hardware functionality. External
abort remains a debug operation: it stops future work and drains presented/
accepted memory transactions. It does not produce a completion result or clear
busy, and requires coordinated reset. The system Device4 binding ties abort low.

RECV bit1 is a reset-only sticky OR of the three existing valid memory-error
inputs. It observes transport failures without controlling writes, advance,
ready or retirement. It is not command validation, ECC, a checksum, or proof of
pixel correctness. The driver checks it while polling and before presenting a
completed frame. On error it stops new submissions and retains the current CB
and resources; a timeout cannot manufacture completion or return ownership.
The stream MC likewise never replaces a missing physical terminal with a timed
error/LAST. Its timeout is a passive simulation assertion.

For offline diagnosis retain a pre-submission DRAM image, the exact CB and all
indirect assets, non-DRAM initialization and configuration, source/export hashes
and memory-client stimulus. An error-time memory dump alone cannot reconstruct
registers, dirty caches, BSRAM or in-flight transactions. Replay from the known
initial boundary with the same release datapath and passive assertions; CPU/
Display contention requires its recorded stimulus. GPU completion and Display
presentation are separate ownership boundaries. CPU cache clean/pinning,
Display handoff and physical board qualification are not supplied by this port.

Bounded interface checks use `tests/vliw_command.py --export <command.v>
--output <new-dir> --native`; `--system-leaf` also inserts the actual tracked
`CpuV3Gpu` pin binding. They cover two consecutive CBs without ACK, command page
wrap, meshlet overlap, CE0 submission, passive error detection and reset-only
RECV error retention in the monitor-free production datapath.
With the same `command` export, add `--segmented` to compare a
wrapped selection of three draws from one four-draw command ring against a
flat reference. Add `--one-draw` to select just one draw from the same ring.
The shared fitter's `--system-binding` selects the real system constants
(CE=1, abort=0, output_ready=1) and excludes debug observations in both trials.
Its CE input gates the measurement boundary only. The default fit preserves
the independently pausable, fully observed component boundary. Neither scope
includes CPU/Display engines or qualifies a complete board image.

The production command top is `system/vliw_command.v`. Its compute, three-port
backend and sampling parents are the complete sources under `system/command/`.
Their command descriptor, RTT and transport wiring are owned by those modules;
the standalone checked wrappers remain available through their separate
factories. Numerical child factories are shared without changing command bits,
module identities or transaction ownership.
