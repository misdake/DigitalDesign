# CB06 cold-boot image

The system accepts one sequential image at absolute Flash byte 0x100000. It
copies code and resources into final DRAM addresses and materializes zero
regions before enabling Display and releasing the CPU. All integers are little
endian; persisted addresses and lengths are **bytes**.

## Stream encoding

| Bytes | Encoding |
| --- | --- |
| First 4 | ASCII CB06 |
| Each command, bytes 0..3 | u32 physical DRAM byte address |
| Each command, bytes 4..7 | bit31=ZERO, bits30..0=byte length |
| Immediately after COPY | Exactly length bytes of payload |
| END | An all-zero 8-byte command, with no payload |

COPY has bit31=0 and a nonzero even length. ZERO has bit31=1 and a nonzero
even length, without payload bytes. Both require an even destination. There is
no source offset, section table, section count, image-length field, checksum,
compression, relocation, dynamic entry or runtime loader command.

The hardware checks the signature, command shape, even alignment, DRAM capacity
and exclusion of Depth byte [0x480000,0x4c0000). High bits are checked before
narrowing to the 22-bit word address, and the end calculation retains its carry.
The existing SPI reader rejects commands exceeding the 8-MiB Flash capacity.
A malformed stream can fail after partial writes; there is no rollback.

The host packer checks full layout ownership, nonoverlap, required code/static
initialization and the complete Flash image size. Hardware does
not duplicate these checks. A corrupted payload can execute incorrectly, and a
hand-made stream missing required code can reach END: trusted host-generated
input and programmer Verify are the intended workflow.

## Independent instruction and data windows

The fitted cold entry is CSEG7:PC0 with DSEG pages [0,1,2,3]. It is already
an independent-code/data layout; no application prologue needs to move DSEG.
Instruction word addresses are `(CSEG << 16) | PC`, whereas data word addresses
are `(DSEG[address >> 14] << 14) | (address & 0x3fff)`.

| CPU window | Physical DRAM bytes at cold entry | Capacity |
| --- | --- | --- |
| PC [0,0x10000), CSEG7 | [0xe0000,0x100000) | 128 KiB instruction window |
| Data [0,0xc000), DSEG0/1/2 | [0,0x18000) | 96 KiB resident ordinary data |
| Data [0xc000,0x10000), DSEG3 | [0x18000,0x20000) | 32 KiB remappable data window |

All 65536 code words are available regardless of the ordinary data offsets.
The four data pages likewise cover 128 KiB independently of code, but the
default application ABI divides that address space: statics occupy at most words
[0,0x2000), the boundary-tag heap is [0x2000,0x9fff), and the stack grows down
from word 0xc000 toward the heap. The heap length is 0x7fff words; the remaining
0x2001 words below SP form the initial stack budget. These are data-allocation
limits, not instruction-space reservations. In particular, the 16-KiB static
limit does not restrict code capacity, and the 128-KiB data window does not mean
128 KiB of application statics.

GPU/external-memory access temporarily remaps DSEG3, with cache completion and
mapping restoration owned by the access helper. Ordinary statics, heap and
stack stay below 0xc000 and do not depend on that transient page. Moving all
DSEG pages would also require changing static initialization and physical GPU
address publication; it would not enlarge either 16-bit address window.

An application recipe may set `ApplicationSource.heap_begin`, `heap_words` and
`stack_top`. The linker checks static data against the selected heap beginning
and checks the reserved heap against the initial stack.
`heap_words` is a word count; the other two fields are CPU word addresses.
The compiled entry installs the selected stack pointer. Artifact target metadata
records these effective values. CB06 still enters through the fitted cold-boot
state above. A recipe using DSEG2/3
as a 64-KiB working region can put its stack top at 0x8000 and keep statics,
heap boundary tags and the complete live call stack in DSEG0/1. Its owner installs
and restores the working mappings explicitly; external asset helpers continue
to borrow only DSEG3.

`boot_address_spaces` exercises a maximum-size code COPY together with the
maximum static ZERO prefix in both instruction simulation and native CPU
emulation. It executes code at the beginning, middle and last word, writes the
first and last data word of every page, and checks that the complete code and
all unused data retain their expected contents. The host package installation
is functional in these tests; they do not simulate SPI cold-loader timing.

## Host layout and resources

| DRAM byte range | Ownership |
| --- | --- |
| [0,0x4000) | Protected static arena; COPY static data or ZERO only the allocated prefix |
| [0x4000,0x20000) | Protected low heap/stack window |
| [0x20000,0xe0000) | Resource allocations |
| [0xe0000,0x100000) | One code COPY at 0xe0000; unused tail remains reserved |
| [0x100000,0x400000) | Shared low immutable asset bank |
| [0x400000,0x480000) | Reserved framebuffer slots; boot leaves both untouched |
| [0x480000,0x4c0000) | Reserved Depth; never initialized by boot |
| [0x4c0000,0x4e0000) | Driver-owned command/object arena; optional COPY/ZERO resources rejected |
| [0x4e0000,0x7df800) | Shared high immutable asset bank |
| [0x7df800,0x7e0000) | Reserved UI pages; optional resources rejected |
| [0x7e0000,0x800000) | Second driver command/object arena; optional resources rejected |

Code is nonempty, even, and at most 128 KiB. A=0x400000 and B=0x440000, with
0x40000 bytes per slot. Depth is cleared by each GPU Pass. Optional resource
COPY/ZERO commands must fit one resource interval and cannot overlap.
Odd-byte files acquire one zero pad byte as part of their allocation.
The low/high bank bounds and framebuffer/depth constants derive from the same
`rcc/gpu_layout.rs` authority. Existing CB06 commands already encode low-bank
addresses; the stream version, boot instructions and physical memory ports
do not change. The host decoder rejects writes anywhere in the current Depth
allocation, including its reserved tail.

The project file retains format 2 and one application, with optional entries:

~~~text
format 2
application rcc/system-display-test.rs
copy MESH 0x100000 assets/mesh.bin
zero 0x4e0000 4096
~~~

A standalone `gpu-api` line selects the checked, host-approved
[Gpu/CommandBuffer compiler](/systems/cpu-v3-tang-nano-20k/docs/gpu-api-storage.md).
It may appear once; default projects remain native. The retired `renderer`
directive rejects. This changes host compilation authority only and adds no
bytes or commands to CB06.

Paths are relative to the project directory. COPY symbols are unique upper
snake case. Application selection, asset generation and compilation policy belong to
`build_support/applications.rs` and `application_compile.rs`. The common
`build.rs` consumes that description, compiles one application and packages its
resources. The build generates boot_resources.rs before compilation; an RCC
application can import mod boot_resources and use NAME_BYTE_ADDRESS_LOW/HIGH
and NAME_WORD_ADDRESS_LOW/HIGH u16 constants. Full addresses are split explicitly
because this RCC frontend has no u32 type; no compiler or far-pointer ISA is added.
The image build loads compiler-provided nonzero static data through COPY; direct compiler callers may retain startup stores. RCC sets SP=0xc000.

Device2 is unassigned. The cold loader has no software-programmable DMA register
bank; it starts after PLL/SDRAM readiness and is controlled by the CB06 stream.

The compiler publishes the exclusive end of its static allocation in words.
With the system's fixed data base of zero, current image builds emit one COPY of
the adjacent application.static-data image, exactly twice that word count. Legacy
inputs without static data emit ZERO and retain compiler startup stores. A zero
count omits the command. The count includes module and
standard-library statics and aggregate padding, including statics whose functions
are later discarded by linking. The unused arena tail is left untouched and
remains protected from resource allocations. The 8192-word capacity is unchanged.

The system module resolver checks `<application-directory>/<name>.rs` first,
then `<system>/rcc/<name>.rs` only when the local read reports NotFound. All
other I/O/UTF-8 errors and all selected-source compile errors remain errors;
there is no fallback after a bad local source. The generated `boot_resources`
module takes precedence over both directories. Transitive modules use the same
lookup policy, allowing independent examples to share `gpu`, `time` and their
dependencies without source copies or a compiler-specific example search path.

Cargo tracks the application/config/resource inputs and each actual module.
When a shared module is selected, it also tracks the existing application
directory so creating a local override invalidates the build. It does not watch
a nonexistent local file on every successful build. The default project and
application selection are unchanged; examples select their own project explicitly.

The build emits application.v3bin, application.static-words, cpu-v3-boot.bin, cpu-v3-boot.map and
boot_resources.rs only in Cargo OUT_DIR. It also retains the same build's
linked debug/listing and source/resource descriptor, as specified in
[application artifacts](/systems/cpu-v3-tang-nano-20k/docs/application-build-artifact.md).
cpu-v3-boot-assets materializes these exact artifacts.
cpu-v3-pack application.v3bin --project boot-applications.conf
reconstructs the package with the same packing implementation, using exported resource files and the
adjacent application.static-words file (a decimal word count followed by a newline),
plus application.static-data when present. Current exports include a complete
application.repack.conf for both fixed and source-declared resources.
For externally compiled binaries, --static-words N supplies that count explicitly.
Missing or malformed metadata is an error; raw instructions do not encode the
static allocation extent. Keep each binary and its generated length file together.
The existing-input packer does not modify CPU instruction bytes. Omitting
--project packs code plus mandatory initialization only. Asset SHA-256
identities can be recorded with the offline image bundle.

The [handheld application](/systems/cpu-v3-tang-nano-20k/examples/demo_box_rabbit/README.md#build-and-run)
is one example of the ordinary application build. The materializer exports its
resources, manifest and a resource-only repack project. Generated resources are
tracked by producer inputs.

## Transfers and completion

The fitted board sends one SPI READ (03h) at byte `0x100000`. CS remains
asserted until END or failure. The loader requests the four signature bytes,
each eight-byte command and each COPY payload in order. Before reading a record
the reader deducts its entire length from the 7 MiB Flash budget, in 16-bit
words. Odd lengths and requests beyond the budget fail before the first byte.
ZERO needs only its command and writes constant zero words.

The loader accepts one byte on each valid/ready handshake. SCK pauses low
between bytes while the loader processes a command or waits for memory.
No speculative Flash read crosses a record boundary.

Both operations use the existing arbiter DMA narrow write client. The loader
holds one 16-bit word, never issues a successor before the current response,
and advances its target and remaining count only on a successful response.
Counter contents after entering FAILED are unspecified; an error response never
authorizes a subsequent write, command or completion publication.
No additional arbiter owner, phase mux, FIFO, 32-byte buffer or burst writer
is added. On the board, accepting a byte completes its serial transfer.
The loader counts bytes and waits for the final memory response before
reading the next command. Its standalone test also covers delayed completion
from a transaction-oriented Flash peer.

~~~mermaid
flowchart LR
  F[Flash: command and inline data] --> R[SPI byte reader]
  R --> W[One-word COPY/ZERO writer]
  W --> A[Existing DMA arbiter client]
  A --> M[StreamingSdramPort / gear / MC]
  M -->|write response| W
  W --> E[END read completed / load_done]
  E --> D[Display prime / frame-start acknowledgement]
  D --> C[boot_done / CPU release]
~~~

load_done means END was read successfully, all previous writes completed, and
no boot transaction remains. It is not an integrity result. The loader then
permanently stops issuing memory requests and enables Display prefetch.
The normal arbiter remains connected throughout.

Display starts scanout from A at a full frame boundary after both complete
initial black row-group markers have crossed into the pixel domain. Those
markers use the normal publication/release handshake without DRAM reads or
line-buffer data writes. Its sticky started_ack
returns through two logic-domain synchronizer stages. CPU release additionally
requires cache metadata cold-ready and no startup error. The fixed entry is
CSEG7:PC0, DSEG0/1/2/3. Generic CPU IP still starts in CSEG0.

The acknowledged initial ownership is A=Front (virtual black), B=Free and no
Pending. Neither framebuffer nor Depth is initialized by boot. The first
NEXT_SWAP consumed at a normal frame boundary activates real DRAM fetches,
including a same-address present of A. Real content remains black until two
complete real groups are available at a frame origin; incomplete groups are
retained rather than consumed as black. Software must fully initialize the
first target and wait for completed GPU writes before presenting it. GPU DRAM masters wait for boot_done;
GPU table/binding readiness independently gates GPU submission. Boot does not
initialize GPU internal memory or wait for gpu_ready.

## Failure and clock settings

Errors are sticky and stop new requests without releasing the CPU. An already
accepted memory request retains response ownership; a missing terminal cannot
be reported as drained. There is no automatic retry, software reset, error
UART packet or runtime boot restart. Later Display errors use its normal health
path rather than rolling back boot.

LEDs show 000001 while booting and 11xxxx on failure: 1=signature/command,
2=address/length, 3=Flash, 4=memory/Display, 5=no-progress timeout. Coincident
Flash error precedes memory error, then command/range, Display and timeout.
One 24-bit progress watchdog is shared across active phases, including Display
startup; at 54 MHz this is about 311 ms without progress. Initial ready waiting
has no timer, and there is no separate total-boot deadline.

The default fitted SPI divider remains 2: nominal 13.5-MHz active SCK from the
54-MHz logic clock. CPU_V3_SPI_HALF_PERIOD=1 selects the optional nominal
27-MHz single-line 03h candidate at build time; only 1 and 2 are accepted.
SCK and byte transfer pause under backpressure. This does not imply a factor
of two improvement in whole-boot latency.

A seven-bit counter times the 32 command/address bits and reuses its low
bits for each data byte. The faster setting advances twice as far per cycle.

Protocol simulation uses a 6.5-ns Flash output-delay reference without board
or FPGA I/O delay. It is not physical timing qualification for an unidentified
part. The reader cannot exceed nominal 27-MHz SCK using this 54-MHz single-edge
structure. Quad/QE, a faster clock domain and new buffering are absent.

## RCC check-profile identity

The application build accepts `RCC_GPU_DEBUG=0|1`, defaulting to 0. It passes the
explicit boolean through the normal RCC loader and ownership-checking entry
points. This is independent of optimization and host test/debug configuration;
invalid values fail rather than silently selecting a profile.

The generated `cpu-v3-boot.map` records `rcc_gpu_debug=true|false` alongside the
application identity. `cpu-v3-boot-assets` materializes this exact map from Cargo
OUT_DIR, and its asset manifest hashes it with the other generated assets. The
flag does not alter CB06 encoding, the boot-stage ISA or the GPU native ABI.
