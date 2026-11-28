# Tank Racer camera playback

`bench-tankracer-static` defaults to the synchronized Rust replay in
`applications/tankracer/assets/england/cameras-replay.json.gz`. It accepts three
forms of `--camera` JSON, either ordinary UTF-8 or gzip. A list of views
advances one entry per submitted frame, preserving the measurement workflow.
Each view contains `eye`, `target` and optional `up` in source-world coordinates.

## Reference replay

`tankracer.camera-replay.v1` contains `start_ms`, `duration_ms`,
`frames_per_second`, `frame_count`, provenance and `samples`. Each sample holds
its original operation `sequence`, `simulation_ms`, integer `position` and nine
Q12 `basis` components. At each uniform presentation time, export selects the
last fully completed original update. All input ticks still run at their recorded
dt, preserving physics, update order and RNG. Export compares the initial state
and every replayed update against every recorded diagnostic field.

Positions use 1024 simulation units per source-world unit. The loader applies
the ChaseCamera's integer publication step `(position >> 3) / 128`. Forward and
up are basis rows 2 and 1, divided by 4096. The camera uses the static map's Y-up,
Z-unreflected coordinates; render scaling remains owned by the scene packer.
These samples retain the recorded movement and roll. Their time and orientation
are not adjusted to close the clip seam.

The default export selects simulation time 0–60 seconds at 30 Hz: 1800 samples,
with exact comparison through update 3750, including 600,160 diagnostic values.
It occupies 86,400 immutable native view bytes after packing. Only the current
48-byte view is read into CPU memory. Its compressed camera input is about 61 KB.

The accompanying `dynamic-replay.jsonl.gz` is an offline reference capture,
including the same camera samples, vehicle parts and poses, changing meshes,
scene-object states, actors, projectiles, mines, explosions, smoke, quads,
lines and ability state. It retains material names and logical resource IDs;
texture resources are supplied by the resource converter. The static application
loads only the camera file. `replay.json` records source identities, counts,
compressed file hashes and the reconstructed visual-state hash.

The dynamic stream begins with `tankracer.dynamic-replay.v1`, followed by one
row per selected frame. Each row records `frame`, original `sequence`,
`simulation_ms`, recording `wall_ms`, a `state` patch and `meshes` updates.
State patches are recursive arrays: `[0, value]` replaces a value,
`[1, changes, deleted_keys]` modifies an object, `[2, [[index, patch], ...]]`
modifies array slots, and `null` retains the previous value. New or recycled
entity slots replace their previous state; removed keys are explicit. Mesh IDs
retain their latest geometry until a revision update replaces it. Faces keep
source UV, material, alpha flags, sidedness and billboard data. Mesh coordinates
and published pool coordinates use 128 units/world; poses and sprites use 1024;
bases use Q12. The offline decoder round-trips every selected state and then
independently decompresses and verifies the complete stream.

To regenerate into a new directory, provide the original reference checkout and
recording. Compilation and temporary outputs stay under this repository's
`target/`; the reference checkout is read only. The export defaults to 60 seconds
and 30 Hz. `--start-ms`, `--seconds` and `--fps` select a smaller clip within the
camera asset-window limit.

```powershell
$reference = Read-Host "TankRacerCUP checkout directory"
$recording = Read-Host "TRR2 recording path"
python -B systems/cpu-v3-tang-nano-20k/applications/tankracer/tools/export_replay.py --reference "$reference" --recording "$recording" --output target/tankracer-replay
python -B systems/cpu-v3-tang-nano-20k/applications/tankracer/tools/check_replay.py
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- build bench-tankracer-static --recording prepared --out target/tankracer-replay-map
```

## Interpolated loop

A `tankracer.camera-loop.v1` object provides `views` as closed path knots,
`duration_seconds` (1–60) and `frames_per_second` (1–60). The build expands the
path into equally spaced samples by cumulative eye-position distance. It linearly
interpolates position and normalized forward direction, rebuilds each view basis
and fixes `up` to world Y. The last knot connects to the first without duplicating
the endpoint. At most 2730 expanded views fit the u16 camera asset-window offset.

`assets/england/cameras-loop.json` selects one complete recorded lap, with a
shared seam pose, 30 samples/s and a 60-second period. Its 1800 views occupy
86,400 immutable asset bytes; only the current 48-byte view is read by the CPU.
The public GPU recording and Prepared ring paths are unchanged.

```powershell
python -B systems/cpu-v3-tang-nano-20k/applications/tankracer/tools/camera_path.py systems/cpu-v3-tang-nano-20k/applications/tankracer/assets/england/cameras.json systems/cpu-v3-tang-nano-20k/applications/tankracer/assets/england/route.json systems/cpu-v3-tang-nano-20k/applications/tankracer/assets/england/cameras-loop.json
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- build bench-tankracer-static --camera systems/cpu-v3-tang-nano-20k/applications/tankracer/assets/england/cameras-loop.json --recording prepared --out target/tankracer-loop
python -B systems/cpu-v3-tang-nano-20k/applications/tankracer/tools/check_camera_path.py
```

`Playback` starts after scene/Prepared initialization. It maps elapsed system
milliseconds to a camera sample, repeating or skipping samples as rendering
speed changes. It rebases the loop epoch before the independent 16-bit timer
wrap; calls must remain less than 65,536 ms apart. This applies to ordinary
recording, Prepared submission and the large-tail fallback. The nominal loop
period is independent of frame rate; visible presentation includes pipeline
latency and vblank quantization. Functional previews need host time advancement
to move a timed camera; ordinary lists remain suitable for indexed probes.
