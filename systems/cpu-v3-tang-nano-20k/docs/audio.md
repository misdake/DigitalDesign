# HDMI audio on Tang Nano 20K

Four mono sources feed a stereo 48 kHz HDMI stream. Display reads PCM from SDRAM,
mixes it and inserts HDMI data islands in horizontal blanking. Software supplies
physical page numbers and left/right gains. A static loop needs no CPU work after
startup. A stream needs one pointer update per voice per 85.33 ms.

The default board, SIM and EMU also support [variable-speed loops](tankracer-rate-audio.md)
on voices 0 and 3. These use a 64 KiB table of signed 8-bit endpoint pairs
aligned to eight pages. PCM16 remains available on all four voices. On a
build without `packed-loop-audio`, leave bit 12 of Display.6 clear.

## Prepare a PCM16 clip

Convert to 48,000 signed little-endian 16-bit samples per second, one channel,
without a file header. Place the bytes in SDRAM on an 8192-byte boundary. Pad the
last page with zero samples. Use separate voices for independent left and right
source material. A mono soundtrack needs only one voice with equal gains.

Each page holds 4096 samples. The page number is the physical SDRAM byte address
shifted right 13, in the range 0 through 1023. A CPU pointer, a GPU resource ID
and a Flash offset are different address spaces. For CPU-produced pages, finish
cache writeback before queuing. Treat current and queued pages as immutable.
A shared page is reusable only after every reader has moved on.

## Program Display, device 3

All commands and return values are 16-bit words. Use a single writer. Set
reserved bits to zero. Voice numbers range from 0 to 3.

| Access | Encoding | Effect |
| --- | --- | --- |
| Write 5 | voice [15:12], right [11:6], left [5:0] | Update one gain pair through a shared mailbox. Busy writes are dropped. |
| Write 5 | 4 or 5 [15:12], step [11:0] | Set Q0.13 step for voice 0 or 3 respectively. Shares the gain mailbox. |
| Write 6 | reserved [15:13], packed [12], voice [11:10], page [9:0] | Set the initial address before start or queue one replacement after start. Full slots ignore writes. |
| Write 7 | 1 by convention | Any write starts the reader. Writing zero also starts it. Only reset restores initial addressing. |
| Read 7 | block [15:8], reserved [7:6], queued [5:2], underrun [1], mailbox busy [0] | Bit 2 corresponds to voice 0. The DMA block counter leads playback. |

The following RCC example assumes the loader has placed music at byte address
0x020000 and a zero page at 0x3f0000. Even muted voices need valid addresses.

```rust
fn gain(voice: u16, left: u16, right: u16) {
    while dev_recv(3, 7) & 1 != 0 {}
    dev_send(3, 5, (voice << 12) | (right << 6) | left);
}

fn start_sound() {
    dev_send(3, 6, 16);
    gain(0, 63, 63);
    let mut voice = 1u16;
    while voice < 4 {
        dev_send(3, 6, (voice << 10) | 504);
        gain(voice, 0, 0);
        voice += 1;
    }
    while dev_recv(3, 7) & 1 != 0 {}
    dev_send(3, 7, 1);
}

fn try_queue(voice: u16, page: u16) -> bool {
    if dev_recv(3, 7) & (4 << voice) != 0 { return false; }
    dev_send(3, 6, (voice << 10) | page);
    true
}
```

Immediately queue page 17 after startup. Poll each frame and advance the stream
cursor only on success. A page spans 2.56 frames at 30 FPS or 1.71 at 20 FPS.
Service longer tasks between frames too. Keep feeding the queue while gameplay
is paused if the music should continue.

Each lane has one active page and one pending slot. All four share one block
counter. The last successful beat of voice 3, block 255 publishes the pending
pages together. An empty slot repeats the active page. A write to a previously
empty slot on this edge waits for the following boundary. A full slot rejects a
simultaneous replacement. A failed final beat never advances the page.

A one-shot needs a silent page queued as soon as the sound takes ownership.
Otherwise it repeats. Gain can change independently and never restarts a voice.
There is no sample-accurate trigger or variable playback rate. Budget up to
85.33 ms from acceptance to the next boundary, plus playback buffering.

For each side the mixer sums four signed products, shifts the sum right by six
with sign extension, then saturates to signed 16-bit. The maximum gain is 63/64.
Keep the sum of gains per side at or below 64 for arbitrary input, or budget the
actual worst-case summed peaks. Audio underrun sends silence and latches bit 1
until pixel reset. A repeating fragment with bit 1 clear suggests late software
refill instead.

## Follow one group through the hardware

1. Display selects video or audio before each 32-byte request and holds that
   decision under backpressure. PCM wins when the staging area is empty.
   The halfword address is (page << 12) | (block << 4). Each voice returns four
   64-bit beats. All voices together read 384,000 bytes/s, including muted ones.
2. Two 512 by 32-bit line-buffer banks store four RGB565 rows at addresses
   0 through 399. Addresses 400 through 415 stage one 128-byte audio group.
   A toggle publishes all four voices to the pixel clock together. A return
   toggle permits refill after 16 samples per voice.
3. At 33.3 MHz and 1056 clocks per line, 704 of every 925 lines carry two
   stereo frames each. During blanking the hardware iterates over four voices
   and six gain bits, reusing one signed 19-bit accumulator for L0, R0, L1, R1.
4. PCM packets begin at horizontal clocks 96 and 128. A third slot at 160
   carries AVI, Audio InfoFrame or clock recovery information as selected by
   the line number. The upper bits of the color tables at addresses 480 through
   511 hold the fixed packet templates. Clock regeneration uses N=6144 and
   CTS=33300. The two clocks exchange gain updates through a separate toggle.

## RCC frame and sound helpers

The [PCM helper](../rcc/pcm.rs) assigns voice 0 to music and voices 1–3 to
independent one-page cues. Use physical page numbers. The
[build helper](../tools/pcm_score.py) places the cue bank, silence and the two
music spans used by Valley and Soldier. Check the application memory map
before adopting those span addresses in another project.

```rust
mod pcm;
mod pacing;
use crate::pcm::{pcm_start, pcm_stream, pcm_play_cue};
use crate::pacing::{pacing_start, wait_30};

// Example for a 422-page soundtrack split after 48 pages.
let mut sound = pcm_start(16, 504);
loop {
    let start = pacing_start();
    pcm_stream(&mut sound, 16, 48, 624, 422);
    pcm_play_cue(&mut sound, cue); // 0 when no button edge occurred
    // Prepare, submit and finish drawing here.
    wait_30(start);
    display.set_next_swap(back);
    display.wait_vblank();
}
```

Service the cues even on a quiet frame. This queues silence behind each
strike. A busy voice never stalls input. A fourth simultaneous strike can be
dropped. The music cursor advances only when the pending slot is available.
For software-decoded music use `pcm_ready` and `pcm_enqueue` instead of
`pcm_stream`, as in [Voyager](../examples/demo_exhibit/rcc/main.rs).

The [pacing helper](../rcc/pacing.rs) reads the display counter after the
previous swap. If rendering finishes inside one refresh, `wait_30` waits for
the counter to change before queuing a swap for the following edge. Rendering
that already crossed an edge needs no extra wait. A late frame remains on
screen for longer. The counter is compared for equality, so wrap is harmless.
For the two fixed board slots `pacing_present` combines the wait, request
and retirement. Stop render timers before the pacing wait.

## Capture a soundtrack or a movie

Put FFmpeg on PATH. In `cpu-v3-display-sim` (instruction or native CPU)
and `cpu-v3-system-emu`, add `--audio-out mix.wav` for PCM16, `mix.m4a`
for AAC in MP4 or `mix.aac` for raw ADTS. Outputs are stereo at 48 kHz.
Choose a new path. A functional sample covers 800 stereo frames per refresh
with no bus contention. Cycle EMU taps the outgoing PCM packets after gain,
clipping and possible underrun. Use cycle EMU to measure performance.

To record a 30 Hz CB06 image from the repository root, run the following
commands. The example rejects a missing or early swap. Its optional last
argument is a text file of input changes, one per line, containing a zero-based
presentation number, active-high button mask in hex and decimal left-stick X.
For example, `100 800 128` followed by `101 0 128` taps R1 for one frame.
The output prefix must have a writable parent directory.

```powershell
cargo run --release -p cpu-v3-tang-nano-20k --features geometry-control-upload --example record_30 -- target/valley/cpu-v3-boot.bin target/flight 1080
ffmpeg -n -f rawvideo -pixel_format rgb24 -video_size 400x240 -framerate 30 -i target/flight.rgb -i target/flight.wav -vf scale=1600:960:flags=neighbor -c:v libx264 -crf 14 -pix_fmt yuv420p -c:a aac -b:a 160k -movflags +faststart target/flight.mp4
```

By default the recorder advances two simulated refreshes per picture and
records 1,600 stereo frames with it. For Soldier or other mixed rates, pass
`--60` after the frame count and before the input file. This samples every
refresh, including held pictures, with 800 stereo frames. Use 60 as the
FFmpeg input frame rate and specify events in refresh units.

With geometry upload enabled, explicit vertex-only programs can run on the GP cycle core inside the
functional renderer. Use full cycle EMU for replaced triangle code, custom
World programs or programs with variable output counts.

## Where to look

- [Valley](../examples/demo_valley/README.md) shows music and one-shot scheduling.
- [Display RTL](../src/hardware/display/display_hdmi.v) owns request selection,
  crossings, gain accumulation, channel status, BCH and HDMI symbol output.
- [Table packing](../src/hardware/display/precode_table.rs) builds both RAM images.
- [Functional model](../src/display_device.rs) advances 50 blocks per 60 Hz
  vblank and accepts gain changes immediately. It can render those blocks before advancing the queue.
- [Cycle model](../src/hardware/display/cycle/audio.rs) models the reader,
  sample ownership, packet timing and digital mixing. It evaluates products
  directly and does not simulate analog output or physical timing.
- [Queue test](../src/hardware/display/display_pcm_tb.v) covers independent
  page IDs, backpressure, replacement, page wrap, reset and malformed returns.

## Tank Racer application scheduling

[Tank Racer](../applications/tankracer/assets/audio/README.md) uses sixteen
pre-rendered engine pitches in the default PCM16 bank. The optional
[packed-loop profile](tankracer-rate-audio.md) uses a continuous rate control
and a separate start table. Both banks occupy 118 physical pages. The game
queues at most one page per voice per update. Its generated page table maps
logical clip IDs to physical storage, allowing quiet tails to share silence.
The application owns event priorities, collision and skid thresholds and
bounded transition draining.
