# Tank Racer tools

Run the repository commands below from the DigitalDesign checkout root. Each
run or build takes a fresh output directory. The examples write under the
checkout's `target/` directory. Reference checkouts, recordings, snapshots,
and tool directories are supplied by the caller and may live outside the
checkout. The reference exporter reads the original checkout and writes its
instrumented copy to the build output. Generated provenance can record the
resolved paths of those inputs. Keep the exact snapshot with its recording
when reproducing a result.

## Build a live snapshot

Set `$reference` to the reference Tank Racer checkout's `Cargo.toml`.

```powershell
$app = 'systems/cpu-v3-tang-nano-20k/applications/tankracer'
$preset = '30fps'
$snapshot = "target/tankracer-$preset"
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- build bench-tankracer-combined --live-input 1 --scope world --case 4 --steps 1 --reference $reference --static-visibility pvs --preset $preset --out $snapshot
```

The catalog entry in [driving_application.rs](../driving_application.rs) runs
[combined_assets.py](combined_assets.py). The script supplies the runtime data
from [runtime_assets.py](runtime_assets.py) and [driving_assets.py](driving_assets.py),
then packs the map, visibility tables, and render resources with
[static_assets.py](static_assets.py). Use the complete snapshot directory for
play and diagnostics.

Choose `20fps` (default) or `30fps`. Each invocation builds one CB06 image.
[The preset selector](race_preset.py) takes one timing module from
[`presets/`](../presets/) and derives the display target and effect tables
from the same clock. Both builds read the shared ENGLAND assets. The selected
name is recorded in `tankracer-driving-assets/assets.json`. Use a fresh output
directory for each build and keep recordings with the exact image they used.

Live 30 FPS builds include the [base and extension banks](../assets/audio/README.md).
Missing clips share a physical silence page until replacement PCM is supplied.
The asset manifest records its presence in `sound`.

## Play and record with the selected image

[Run20.ps1](Run20.ps1) takes `-Snapshot` and `-Tooling`. Tooling contains
`cpu-v3-display-sim.exe`, plus `artifact/application_artifact.py` and
`artifact/gpu_fault.py` from the system's `tools` directory. The simulator can
be built with `cargo build --release -p cpu-v3-tang-nano-20k --features geometry-control-upload,display-window --bin cpu-v3-display-sim`.
Both resident and shared geometry upload a GP program at startup. A simulator
built without this feature rejects the first program DMA.
Use Python on PATH or place a portable Python in `tooling/python`.
`-Simulator` can point to the executable directly. Set `$tooling` to the tool
directory before running the examples.

```powershell
& "$app/tools/Run20.ps1" -Snapshot $snapshot -Tooling $tooling -Output 'target/tankracer-play'
```

For a standalone package, copy the launcher, the complete snapshot into
`snapshot/`, and the tooling into `tooling/` beside the launcher. These
sibling directories are the defaults. Export a portable snapshot before
sharing it. The exporter rewrites provenance and debug source locations,
validates the new file and manifest hashes, and preserves the boot image
byte for byte. Source locations beginning with `repository/` or `reference/`
name files relative to their respective source trees.

```powershell
python -B "$app/tools/portable_snapshot.py" $snapshot target/tankracer-portable
```

The launcher writes to a new `target/tankracer-runs/` entry relative to the
current directory by default.

F9 bookmarks a submission. Escape closes the session and flushes the
recording. Keep `input.pad` and `input.axes` together. `events.csv` connects
the input stream to GPU submissions and Display events. `frames.csv`
records host time and emulated display intervals. Add `-Presents 4` for a
bounded headless startup and recording check.

## Replay and compare

For a recorded playtest, use its matching image and controller tape. The
optional freeze takes a one-based GPU START ordinal from the event log
and writes `physical-pre-submit.bin` and `pre-submit.json`.

```powershell
& "$app/tools/Run20.ps1" -Mode Replay -Snapshot $snapshot -Tooling $tooling -Tape 'target/tankracer-play/input.pad' -FreezeSubmit 4 -Output 'target/tankracer-freeze'
cargo run --release -p cpu-v3-tang-nano-20k --bin tankracer-game-flow -- --ordinary-gpu-ab $snapshot target/tankracer-play/input.pad 120 8 target/tankracer-ab
```

The A/B command compares serial and parallel GPU execution with the same
controller inputs, including the RGB565 and D16 planes, physics banks,
Display ownership, and submission counts. Use a tape with enough samples
for the requested frame count.

For comparison against the reference game, set `$recording` to an ENGLAND
TRR2 recording. [check_game_flow.py](check_game_flow.py) builds and runs a
short combined replay. [compare_frames.py](compare_frames.py) compares
captured planes and can enforce a color and depth budget in a selected region.
[check_runtime_state.py](check_runtime_state.py) compares captured game state.

```powershell
python -B "$app/tools/check_game_flow.py" --reference $reference --recording $recording --start 897 --count 4 --host-replay --capture --capture-planes --output target/tankracer-reference
python -B "$app/tools/compare_frames.py" $before $after --live-frame 0 --reference-live-frame 0 --near 8 --out target/tankracer-frame-diff.json
```

For the image command, set `$before` and `$after` to the game-flow capture
directories. Select equal updates and equal views. Inspect `--help` for
regional gates and for comparisons against older workload captures.

## Sample CPU and GPU performance

Use `frames.csv` and the A/B report to measure host simulator throughput.
For board-cycle estimates on the recorded renderer, build the map snapshot
and sample it with the timing binaries.

```powershell
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- build bench-tankracer-static --recording prepared --out target/tankracer-map
cargo run --release -p cpu-v3-tang-nano-20k --bin tankracer-cpu-timing -- target/tankracer-map/cpu-v3-boot.bin 12 35000000 600 target/tankracer-cpu-time
python -B "$app/tools/profile_cpu.py" target/tankracer-map target/tankracer-cpu-time/frame-002.cpu-execute64 --output target/tankracer-cpu-profile.json
cargo run --release -p cpu-v3-tang-nano-20k --bin tankracer-static-workload -- target/tankracer-map/cpu-v3-boot.bin 12 60000000 target/tankracer-captures
cargo run --release -p cpu-v3-tang-nano-20k --bin tankracer-gpu-timing -- target/tankracer-captures/frame-003.json 4000000 180 idle target/tankracer-gpu-frame-003
```

CPU timing covers the core and memory system up to submission with a functional
GPU peer. GPU timing replays a captured submission through the GPU and SDRAM
models. These samples describe separate workloads. The
[application guide](../README.md#camera-input-and-workload) describes the
counters, bounds, and shared-bandwidth modes in detail.

## Auxiliary checks and fixture ownership

| Work | Entry points | Inputs |
| --- | --- | --- |
| Pack assets or build the game | [Application catalog](../driving_application.rs) and [combined_assets.py](combined_assets.py) | The reference checkout and project assets |
| Play, record, freeze and share | [Run20.ps1](Run20.ps1) and [portable_snapshot.py](portable_snapshot.py) | A built snapshot and, for replay, a controller tape |
| Check a frame, state or measurement | [check_game_flow.py](check_game_flow.py), [compare_frames.py](compare_frames.py), [check_runtime_state.py](check_runtime_state.py), and [profile_cpu.py](profile_cpu.py) | A recording, capture or timing run |
| Qualify one subsystem or its checker | The fixture builder and corresponding checker documented in the application guides | A fresh fixture or a matching simulator artifact |

Run the lightweight regressions from this directory. They cover generated
modules, billboard precision, cutouts, frame and state comparisons, rendering
storage, route bounds and route hint encoding.

```powershell
python -B -m unittest check_billboard_precision check_cutouts check_driving_modules check_frame_comparison check_render_stage check_route_runtime check_runtime_state_tests check_static_assets route_hint_pack_check
```

The specialist `*_checker_check.py` tools deliberately change inputs or
expected answers to check that the underlying comparison catches errors.
Build the matching scope before running them. For cases and fixture commands,
see [driving and vehicle updates](../driving.md), [scene construction and
retirement](../scene.md), [terrain](../terrain.md), and [weapons](../weapons.md).
[finish_drive_assets.py](finish_drive_assets.py) and
[reference_finish.py](reference_finish.py) form one fixture generator.
[prefix_assets.py](prefix_assets.py), [shatter_assets.py](shatter_assets.py), and
[spin_assets.py](spin_assets.py) produce separate reference fixtures consumed by
`tankracer-physics-check`.

Keep build intermediates and qualification outputs under the selected build or
test directory. Share the portable snapshot for replay and diagnostics. The
launcher uses the provided simulator executable as-is.

## Race audio import and SIM recording

The isolated opt-in [rate preparation](../../../docs/tankracer-rate-audio.md)
adds `rate_audio.py` and `check_rate_audio.py`. Set `TANKRACER_RATE_AUDIO` to
`engine`, `engine-shield` or `engine-sequence` only with matching packed-loop
gateware and the functional model feature `packed-loop-audio`. The public builder
also accepts `--rate-audio MODE` for the live 30 fps profile.
Empty retains the existing PCM16 bank. Candidate conversion is offline and
keeps original hashes, period repetition and alignment in its manifest.

The [complete candidate library](../assets/audio/library/README.md) preserves all
85 CUP samples and 99 converted candidates independently of the selected bank.
Use [import_audio_library.py](import_audio_library.py) to rebuild it and
[check_audio_library.py](check_audio_library.py) to verify reproducibility,
original protection and the boundary that keeps unselected candidates out of the game:

```powershell
python -B "$app/tools/import_audio_library.py"
python -B "$app/tools/import_audio_library.py" --verify
python -B "$app/tools/check_audio_library.py"
```

The [original archive](../assets/audio/library/README.md) keeps every used CUP WAV
unchanged. The [importer](import_race_audio.py) rebuilds all 39 selected renderings
from that archive. Install its recorded dependencies with
`python -m pip install -r "$app/tools/requirements-audio.txt"` when needed.

```powershell
python -B "$app/tools/import_race_audio.py"
python -B "$app/tools/import_race_audio.py" --verify
python -B "$app/tools/check_import_race_audio.py"
python -B "$app/tools/check_race_audio.py"
cargo test --release -p cpu-v3-tang-nano-20k --test host tankracer_audio:: -- --nocapture --test-threads=1
```

Capture the complete archive with `import_audio_library.py --capture-source`
pointing to the resource audio directory containing `audio.json` and `samples/`.
Normal rebuilding needs only archived files. `library/originals/manifest.json`
identifies original bytes; `import.json`
records conversion versions, parameters and derived-file hashes. The packer
includes this provenance in the exported application snapshot.

Rebuild the live snapshot after conversion. Record it with the instruction SIM,
which installs CB06 directly into RAM and starts after loading, without running
SPI boot. The bounded recorder writes raw RGB, stereo PCM and active page IDs.
It discards scene initialization through the first displayed frame before capture.
Its optional input file contains `frame buttons-hex left-x`, one change per line.

```powershell
cargo run --release -p cpu-v3-tang-nano-20k --features geometry-control-upload --example record_30 -- "$snapshot/cpu-v3-boot.bin" target/race-audio 600 target/race-audio-input.txt
ffmpeg -n -f rawvideo -pixel_format rgb24 -video_size 400x240 -framerate 30 -i target/race-audio.rgb -i target/race-audio.wav -c:v libx264 -crf 18 -pix_fmt yuv420p -c:a aac -b:a 160k -movflags +faststart target/race-audio.mp4
```

The WAV and `audio-pages.csv` are simulator outputs, not an offline sound montage.
They qualify functional mixing and page scheduling; physical HDMI and real timing
remain separate checks. Keep the recording with the exact snapshot and input file.
