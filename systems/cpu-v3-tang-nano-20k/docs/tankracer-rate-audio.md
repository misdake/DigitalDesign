# Tank Racer packed-loop audio

Select `--rate-audio engine-sequence` for a live 30 FPS build with a
variable-speed engine and shield, plus the fixed start sequence. The system defaults to
`geometry-control-upload,packed-loop-audio` for RTL, SIM and EMU. An older
PCM-only bitstream will misinterpret paired samples as PCM16. Without a rate profile the game uses PCM16.

## Hardware contract

The four-voice mixer accepts ordinary PCM16 on all voices and packed
loops on voices **0 and 3**.

| Register | Packed-loop meaning |
| --- | --- |
| Display.6 bits 9:0 | Physical 8 KiB base page, a multiple of eight |
| Display.6 bits 11:10 | Voice; only 0 and 3 support rate mode |
| Display.6 bit 12 | Rate mode; ordinary queued replacements still apply every 4096 output samples |
| Display.5 high nibble 4 / 5 | Lane 0 / lane 3 step; low 12 bits are 0..4095 |
| Display.7 bit 0 | Shared gain/step mailbox busy; test before every SEND |

Each table contains 16384 signed 8-bit points in a **65536-byte** DMA format.
Burst `b` holds sixteen endpoint pairs `(p[8b+i], p[8b+i+1])`, with wrap and
the first endpoint in the low byte. It is not a PCM8 stream. A 27-bit phase
accumulates step per 48 kHz output sample; position is bits 26:13 and the
7-bit interpolation fraction is bits 12:6. Integer interpolation rounds down.
The sixteen-sample DMA window remains valid for every step through 4095.

For an original loop of N samples, the intended step is
`round(2^27 * frequency_hz / (48000 * N))`. The converter repeats complete
periods for short loops when necessary, using the repeated N in this formula.
Step zero freezes the sample; gain zero mutes. Step updates preserve phase.
Rate-to-rate table replacement preserves phase; entering through ordinary PCM
resets phase. Never modify an active or pending table.

## Source behavior and event ownership

Development starts with the reference playback decisions and host sink, then
checks spectra, then listening. A similar average spectrum cannot establish
correct sample identity, triggering, phase, stopping or pause behavior.
The preserved reference revision, commands and WAV identities are recorded in
the independent preparation's provenance. No reference source is required at runtime.

The engine uses countdown RPM while not driving through frame 200, then the
powertrain display RPM. Its frequency is
`(12000 + (wrapping_abs(rpm) * 1700 >> 14)) & 65535`, including signed 32-bit
wrapping multiplication. Source sample ID is cup + 1: enloopb2, enloops2,
enloopg3. This staged profile requires cup 0 and rejects another cup.
The complete 28281-sample enloopb2 period is retained. A generated integer
reciprocal replaces division, with at most one hardware-step error. The complete
recorded run's 11609 player requests span 12000..37912 Hz: mean absolute error
2.553 Hz, maximum 5.373 Hz and maximum relative error 0.0393%. The table supports
approximately 41417 Hz; higher requests saturate. The eight recorded opponents
also fit this limit. Ongoing engine updates retain phase and do not requeue pages.

| Priority | Content | Source-derived behavior and selected compromise |
| --- | --- | --- |
| P0 | Player engine | Lane 0, full source loop, continuous hardware step |
| P0 | Cannon / shell explosion | Actual fire / explosion producers; restored source duration and priority protecting strong tails |
| P0 | Start cues | Cues at 0, 992, 1984, 2992 ms; pre-recorded together in the recommended profile |
| P1 | Landing / collision / metal | Existing collision results; maximum same-frame gain; quiet contact cannot truncate a strong explosion |
| P1 | Boost | Original sweep and tail, triggered only by successful use |
| P2 | Nearby engines / weapons | Reuse car updates and successful non-player firing; coarse cached proximity; lane 3 yields to player cues |
| P2 | Stream region | Existing Noisy selection and source identity; three stationary source grains in a fixed irregular page order |
| P3 | Bird takeoff | Grounded-to-flying edge; one 85 ms source peak at its original 808 ms delay, no invented second trigger |
| P1 | Shield | Full rate loop on lane 3 while the visible player has positive spin speed |
| P3 | Other cup engines / skid / water / turret rate tables | Converted and retained as candidates; do not consume the selected bank |

Player shots use lane 1 and impacts use lane 2. Lane 3 carries the fixed start
sequence. During the race a live shield reserves it ahead of every ordinary
cue, nearby vehicle, water, skid, turret, stream and bird. Pickup, horn and
reverse use a spare PCM lane during shielding. On shield entry an unfinished
local cue can move at the next unsent page without restarting its attack.
If both PCM lanes are busy, a pickup can replace an older impact tail or wait
for an attack to be submitted. Horn and reverse yield to combat.
Outside a shield, these short cues can use lane 3 again.
Near-simultaneous identical shots merge their attack
and gain. Repeated metal impacts may use an idle/quiet impact lane. These are
explicit four-voice compromises; they do not reproduce unlimited source voices.
Source positions use the existing player/camera coordinates and coarse max-axis
attenuation. Stereo panning and the reference's smoothed WebAudio gains/rates
are not reproduced; selected gains are currently equal for left and right.

The recommended profile bakes two interchangeable skid pages from different
parts of the source. They share a short transition at each boundary. A fixed
16-page pattern replaces the two-page loop (1365 ms instead of 171 ms at
48 kHz). This changes the order of two sounds, without extra sample storage
or gameplay RNG. A collision class retriggers after six contact-free updates.
A new, harder class or a landing can interrupt the scrape immediately.

A new loop starts at phase zero in the reference. Because rate-to-rate table
replacement preserves phase, the driver mutes the old table, activates ordinary
silence, settles the new step and then starts the new table. Gain returns only
after page activation. It never retunes an audible old start table. This may
add bounded background-entry latency because queues switch every 85.33 ms.

The fixed start sequence is valid for the current fresh three-second live start.
It includes a quiet guard and leaves lane 3 before looping. Pause retains this
table, mutes it before freezing its step, and restores the step before gain on
resume. Its software timer is retained. Other cues are discarded on pause as
before. Mailbox scheduling can introduce a few-frame pause/resume offset; this
is not sample-accurate transport or the reference's general host-node pause model.
Do not reuse the fixed sequence for arbitrary countdown lengths without adapting
its timeline. The separate non-sequence profiles retain event-driven PCM cues.

## Profiles and storage

| Profile | Packed tables | Base pages | CSEG pages | Total |
| --- | --- | ---: | ---: | ---: |
| Existing PCM16 | None | 80 | 38 | 118 pages / 944 KiB |
| `engine` | Engine | 80 | 38 | 118 pages / 944 KiB |
| `engine-shield` | Engine, shield | 80 | 38 | 118 pages / 944 KiB |
| `engine-sequence` (recommended) | Engine, shield, fixed start sequence | 80 | 42 | 122 pages / 976 KiB |

The engine occupies physical pages 24..31. In the recommended profile,
the shield occupies 56..63 and the start sequence 88..95. The shield-only
variant without the start sequence places the shield at 88..95. Tables are
64 KiB aligned. They share a playback lane in time, never a memory region.
The combined profile uses 9, 2, 9, 6, 9 and 7 pages from the ends of CSEG
1 through 6. The linker checks each contiguous COPY against the actual code.
CSEG 7 and command-buffer storage remain reserved. The PCM base keeps
8 KiB alignment. Always use the generated logical-to-physical page map.

The recommended profile restores cannon to 14 logical pages, shell explosion
12, clang 7, landing 7, boost 14. The final clang page (peak 13/32768)
uses the silent page without changing its duration. Quiet cannon/boost tail pages alias the silent
page after retaining more than 99.95% / 99.97% of source energy. Landing retains
98.6% of energy in its 597 ms prefix. The stream and bird use 3 and 1 pages.
The start sequence is 4192 ms resampled to 16384 signed-byte points at step 667:
it loses high-frequency detail, but preserves cue order, timing and overlap.
The three count beeps additionally receive an offline 1 kHz sixth-order
Butterworth forward/backward low-pass. This suppresses the 1.32 kHz harmonic
that the hardware's linear interpolation images near 2.59 kHz. The 440 Hz
fundamental is preserved. GO points and the quiet guard remain bit-identical
from a switch inside the original silent gap. This changes only the packed
start table and adds no runtime operations or storage.
The shield starts at 22050 Hz, changes by
50 Hz per native 16 ms, clamps to 15000..30000 and carries a remainder at 30 fps.

`rate_control.rs` coalesces four gains and two steps in 28 bytes, sends at most
one shared control word per game update and rotates fairly across dirty slots.
Each lane submits at most one page per frame. Stable rate loops submit once.
Gameplay does no CPU mixing, resampling, decoding, RNG, additional car traversal
or busy waits. Startup drains controls before enabling audio; transition stop
retains its existing bounded frame count. Candidate conversion is entirely offline.

## Build and verification

Use a fresh output with the public builder option
`--rate-audio engine|engine-shield|engine-sequence`, or set
`TANKRACER_RATE_AUDIO` for the generator. The mode requires the live 30 fps
profile and invalid combinations fail closed. Empty mode retains the existing
bank. Cargo watches the environment setting and conversion dependencies.
Generated `RACE_RATE_AUDIO`, `RACE_RATE_SHIELD` and `RACE_RATE_START` identify
the ABI/profile. Keep them consistent with the exported snapshot and model.

`tools/rate_audio.py OUTPUT` prepares seven full-loop candidates. Originals,
SHA256 hashes, converter hash, NumPy/SciPy versions, repeat counts, coefficients,
gain, timing, excerpt offsets, retained energy and output hashes are preserved.
Short loops repeat whole source periods offline to fit the maximum step.
The original library remains sufficient to replace the converter later.

`tools/check_rate_audio.py` checks every endpoint pair, DMA window bounds,
all 65536 frequency inputs, all three profiles' physical placement, preserved
unaffected PCM bytes, quiet-tail energy and incompatible-mode rejection.
The independent harness compiles the real RCC mixer/driver to CPU V3 and checks
mailbox pressure/fairness, full queues, cue preemption, pitch saturation, stop,
contact priority, start pause/resume and phase-reset transitions with fixed bounds.
Pinned RTL consumes actual packed engine/shield/start bytes under step changes,
wrap, step zero, backpressure, gain/clipping and ordinary mode transitions.

The `packed-loop-audio` feature selects the two rate lanes in the exported RTL
and adds decoding and persistent phase to the
functional Display used by SIM and EMU. Audio peeks are pure; `advance_frame`
advances phase. Unit tests retain legacy PCM behavior and verify independent
rate lanes and reset/preserve rules. The ignored host parity test accepts
`TANKRACER_RATE_REPLAY`, replays the actual RCC control recording for exactly
1200 refreshes / 960000 stereo samples and compares every sample against the
independent integer hardware renderer. It writes `simulator.wav` only on success.

The [cycle model](../src/hardware/display/cycle/audio.rs) requests one
16-pair window per packed voice for each group of 16 output samples. It
latches the format before a pending page takes over, tracks both phases
independently and schedules the reads on the shared Display memory port.
The cycle test checks independent steps across refills and the functional
replay checks the mixed samples against a recorded control stream.

For full-game timing use the [matching function order](application-workflow.md#profile-guided-instruction-layout)
and the same controller tape on both builds. Warm one submission interval
before each sample. Measure from GPU START to GPU START, including Display
traffic and the wait for the swap. The CPU prepares the next submission
while the GPU renders the previous one. A standalone audio replay measures
neither shared-memory contention nor the refresh deadline.
