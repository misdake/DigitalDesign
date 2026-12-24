# Raw SD SPI device and CPU driver

This is an opt-in load-time prototype. `hardware::SdSpiDevice` implements a
Device1 serial register interface and `rcc/sd_raw.rs` implements raw SDSC, SDHC and SDXC
sector access in CPU software. There is no filesystem,
SDRAM DMA, interrupt, streaming scheduler or hardware SD-command state machine.

## Build selection

Enable `sd-spi` on the **board** to include the shifter and route the four
card pins. The default board leaves Device1 unassigned. Only run the driver
on a board built with this feature. Export a project with:

```powershell
cargo run --release -p cpu-v3-tang-nano-20k --features sd-spi --bin cpu-v3-system -- target/sd-board
```

For the full geometry and audio configuration, enable all three features:

```powershell
cargo run --release -p cpu-v3-tang-nano-20k --features sd-spi,geometry-control-upload,packed-loop-audio --bin cpu-v3-system -- target/sd-board-full
```

Recheck timing, rendering, audio and card I/O for each new bitstream. A green rendering marker alone does not test packed audio.

## Register and timing contract

| Channel | SEND | RECV |
| ---: | --- | --- |
| 0 | Start transfer if idle | Stable last completed result |
| 1 | bit0 assert CS, bit1 fast, bit2 eight-bit transfer | bit0 busy, bit1 done |
| 2 | bit0 abort, clear state and release CS | Configuration bits |

Read data is zero when Device1/read enable is not selected. Reads have no side
effects; repeated reads and status watches do not consume data or advance time.
The next accepted SEND0 consumes the previous result, clears done and starts a
new transfer. Configuration writes while busy are ignored. SEND2 abort works
while busy and does not require a CPU/global reset. Normal board cold-start
initialization remains the owning binding's responsibility.

One register holds TX, then RX, then the result. Eight-bit mode shifts TX
out of the low byte, shifting zeros in, and receives into the high byte.
A common byte swap then returns a zero-extended byte. Sixteen-bit mode sends the
high byte first and returns the first received byte in bits7:0, suitable for CPU little-endian
stores. The result retains its original width interpretation even if the next
transfer's configuration changes. SCK rests low between transfers. Slow and fast
half-periods are 128 and two logic cycles, respectively. At the system's 54 MHz
logic clock these give 210.9375 kHz and 13.5 MHz. No extra PLL, BSRAM, SSRAM or
DSP is required by the peripheral. The divider drives a separate half-period
phase bit. The forwarded SCK output has no internal consumers, so the
serial clock never drives the CPU state machine.

## CPU API

Construct `sd_raw::Card::new()` and call `init(init_attempts)`. The caller must
already have stable card power. Initialization supplies idle clocks at slow
speed. CMD8 distinguishes legacy cards before ACMD41. The OCR voltage window
must support 3.3 V. CMD58 selects sector versus byte addressing; SDSC uses
CMD16 to select 512-byte blocks. CMD59 enables CRC. CMD9 reads and verifies
the CSD. Both formats yield an inclusive last logical sector, so even the
last sector of a 2 TiB device can be checked without wrapping a 32-bit count.

After initialization, `capacity_kib()` returns the card capacity as an unsigned
32-bit count of KiB in the raw bits of a `fix32`. Zero means uninitialized.
For example, 1,048,576 KiB is 1 GiB or 2,097,152 sectors. Both driver APIs
use 512-byte logical sector numbers, including on byte-addressed cards.

`read_sector(lba, output, capacity, offset, token_polls)` reads 512 bytes into
256 consecutive u16 values. `lba` is an opaque raw u32 represented by
`fix32::from_words(low16, high16)`; do not apply fixed-point arithmetic to it.
`capacity` and `offset` count u16 words. `Array` is a raw target view, so the
caller must supply its true CPU-visible capacity and retain the backing storage.
`read_sectors(lba, blocks, output, capacity, token_polls)` reads consecutive
sectors starting at output word zero. It rejects an overflowing LBA range before
issuing I/O and handles low-word carry. These calls never remap DSEG.

`write_sector(lba, input, capacity, offset, busy_polls)` and
`write_sectors(lba, blocks, input, capacity, busy_polls)` use the same word
layout and range checks. All writes are raw and overwrite existing data.
CMD24 sends one sector and its CRC16. The driver checks the data response,
waits for the card to release busy and checks the two-byte CMD13 status.
`busy_polls` bounds that wait in byte transfers per sector. An error can leave
previous sectors written and the current sector uncertain. Reinitialize and
read back before deciding whether to retry. Multi-sector calls are not atomic.

All transfer, response, initialization and token waits have finite budgets.
Initialization attempts and token-byte polls are explicit caller policy. A
poll budget is not a card-latency measurement. Select sufficiently generous
limits for physical cards and the intended clock. Every command has CRC7 and
every read block checks CRC16. Each 16-bit word is folded into the CRC
low byte first using shifts and XORs for polynomial 0x1021, without a lookup
table. The driver launches the following serial word before checking
and storing the previous word, overlapping CRC work with shifting.

Return zero means success. Named nonzero errors cover transfer/response/init/
token and write-busy timeouts, unsupported cards, bad responses, data tokens, invalid buffers,
not-ready state, CRC errors and LBA overflow. Errors after a transfer starts may
leave a modified prefix or a full untrusted sector; only publish data after
success. Protocol/CRC failures abort the peripheral, release CS and invalidate
the driver's initialized state. Invalid buffer/range requests issue no card
command. Reinitialize explicitly after protocol failure.

The CPU writes through its normal D-cache. Clean the destination before GPU,
audio or another SDRAM client consumes it; loading code also requires the
existing instruction-cache/entry rules. Keep stack/Card storage mapped while
using another DSEG window for the destination. This driver assumes CPU ownership
of the destination and no concurrent use of the card interface.

## Small read example

This RCC fragment reads sector 7 into a CPU-owned buffer. Both limits are
example budgets. Choose them for the card and the loader's timeout policy.

```rust
use crate::dsl_rt::*;
mod sd_raw;

fn main() {
    let mut card = sd_raw::Card::new();
    let sector: Buf<u16, 256> = Buf::new([0; 256]);
    let status = card.init(1024);
    if status != sd_raw::OK {
        halt(status);
    }
    let status = card.read_sector(
        fix32::from_words(7, 0), sector.as_array(), 256, 0, 65535,
    );
    halt(status);
}
```

## Validation and model boundary

The board implementation does not supply a default storage image in the
instruction simulator or cycle emulator. CPU simulations need an attached
Device1 peer. Model token delays do not predict physical-card latency.

Run the bounded serial and board-level tests with Icarus:

```powershell
cargo test --release -p cpu-v3-tang-nano-20k --features sd-spi --lib hardware::sd_spi:: -- --ignored --nocapture
cargo test --release -p cpu-v3-tang-nano-20k --features sd-spi --example cpu_v3_system sd_device_board_queries -- --ignored --nocapture
```

The board routes CLK83, MOSI82, MISO84 and CS81 as LVCMOS33, with pullups
on MOSI/MISO/CS. The existing cold-ready gate resets the peripheral until PLL and
SDRAM initialization are ready. CPU queries and status watches share the same
read mux; writes remain disabled during a watch. Unselected reads contribute
zero to the OR bus. No new runtime reset tree is introduced. The Flash loader
and selected application remain unchanged; software opts into SD reads.

The bounded `extended_sd_raw_read_write_with_native_sdram_in_verilog` board test uses
the actual driver after Flash boot, cache maintenance, a separate SPI card model
with a 20 ns MISO return delay, and the native SDRAM pin model. It checks every
sector word and buffer guards. The target's SD timing assumptions and clock
enable exceptions are documented in the vendor's
[clock contract](/hardware/vendor/gowin/doc/tang-nano-20k-clock-constraints.md).

### Disposable-card test

The standalone RCC input [sd_rw_probe.rs](../board/sd_rw_probe.rs) is never
included in a game. Only run it on a disposable card larger than 32 MiB.
It saves LBAs 65535 and 65536, writes two distinct patterns across the low-word
carry, and restores the saved sectors on success. Each pass reinitializes the
card, rechecks capacity, reads back through a separate buffer and compares all
512 words after cache maintenance. An interruption can leave the patterns on
the card. Resetting the FPGA reruns the test while this application is installed.

UART repeats `TFRW` followed by six little-endian u16 words: status, stage,
capacity low and high (KiB), report sequence and XOR of those five words
with `0x5aa5`. Status 0 at stage 8 means both patterns and restoration passed.
The sequence counts reports, not write cycles.
