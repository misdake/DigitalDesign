# Voyager 2 museum exhibit

A moving brass orrery, a continuously tracked spacecraft and a second view from
the scan platform. The same 400 x 240 GPU scene runs in the simulator and on
the Tang Nano 20K system. Both views sample 1,600 positions at 30 Hz per loop
(53.33 s). The physical display scales the image to 800 x 480.

## Build and run

From the repository root, follow the [application quickstart](../../docs/application-quickstart.md).
Install NumPy and SciPy in the Python environment used by the build and put
FFmpeg on PATH. The first command fetches the planet maps into `target/solmaps`
and checks their SHA-256 hashes. It reuses a populated cache offline.

```powershell
$demo = 'systems/cpu-v3-tang-nano-20k/examples/demo_exhibit'
python -B "$demo/tools/fetch_maps.py" .
python -B "$demo/tools/check.py"
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- build demo-exhibit --live 1 --phase 0 --onboard 0 --gpu-debug 0 --out target/exhibit
cargo run --release -p cpu-v3-tang-nano-20k --example demo_exhibit -- target/exhibit/cpu-v3-boot.bin --wrap
```

The last command runs the bounded, manual-clock controller and budget test.
Omit `--wrap` to skip the 1,601-event rollover check. It injects known times,
so it tests accounting rather than measuring board performance. For playback,
use the normal display simulator or assemble the application with matching
system hardware. The application image alone is not a full Flash image.

Both modes hold each pose for at least two refreshes. Playback advances one
sample after each unpaused swap. A missed deadline slows playback without
skipping an animation sample. Use `--live 1` for the information strip and controller.
The default `--live 0` advances one animation sample per present with no HUD or
timing log. Both modes accept `--phase 0..1599` and `--onboard 0|1`.

## Music

[Brass & Ice](tools/music.py) synthesizes the original 16-bar score at build
time. A low-pass filter and square-root companding reduce the full loop to
625 blocks of 1,024 bytes at 12 kHz. While the static pass runs, the CPU
uses a 256-entry inverse table and linear interpolation to reconstruct one
48 kHz PCM page whenever the pending slot opens. Pages 510 and 511 alternate
independently of the odd-length source loop. Music plays continuously when
paused. Camera changes, pause, resume and reset use the three shared effect
voices in live mode. See [audio and recording](../../docs/audio.md).

## Controls and timing

| DualShock 2 | Action |
| --- | --- |
| Cross | Switch chase and onboard cameras at the same time |
| Start | Pause or resume playback |
| Triangle | Toggle the regular date and distance strip |
| Square | Toggle the timing strip, starting at the newest entry |
| D-pad left / right | Previous / next entry, wrapping at both ends |
| Circle | Clear the timing log without moving the playhead |
| Select | Return to sample zero and clear the log |

The two board buttons still switch cameras and pause. Timing is active with
the strip hidden. Each running frame resets the system microsecond timer
before input and animation work, then reads it after GPU completion and before
the pacing wait. This includes both CPU command recording and GPU passes.
It excludes the vertical blank wait. A duration strictly above **33,330 µs**
counts once. Paused
redraws are ignored. The event appears on the next draw.

`OVER` is the number of events since reset, saturating at 65,535. `LOG` is
the selected entry (oldest is 1) and the number retained. `CHASE` or `ONBRD`
identifies the view, `F` is the zero-based animation index, and `US` is
the duration in microseconds, saturating at 65,535. The last 1,600 events
use 6,400 bytes of CPU data. The newest position follows incoming events.
Older selections stay fixed until overwritten. Pause to browse a stationary
list. Looping keeps the history. The diagnostic row replaces the normal row
while open and has its own small rendering cost.

## Scene data

The CPU submits the room, table and case first. It builds the second command
buffer while the GPU is busy, retaining color and depth between submissions.
The fixed cameras permit offline rejection of hidden triangles. Lighting,
texture sampling and blending still run on the GPU. The opaque geometry
must cover the whole image because the first pass only clears depth.

`tools/visibility.z` is specific to the bundled meshes, camera tracks and
transforms. Rebuild it after changing those inputs. In a scratch checkout,
move the table aside, build two reference applications with `--live 0 --phase 0`
and `--onboard 0` and `--onboard 1` respectively. Build the release system
library, then run
`pwsh -File "$demo/tools/pvs/rebuild.ps1" target/full0 target/full1 "$demo/tools/visibility.z"`.
The collector instruments a private copy of the functional model under
`target`. Compare both optimized paths to the unculled references after
rebaking. Changing the timeline also requires regenerating the attitude and
Moon tables with `python -B "$demo/tools/fetch_frames.py" target/kernels`
using spiceypy and the pinned NAIF kernels.

## Sources

- [NASA Voyager model](https://science.nasa.gov/resource/voyager-3d-model/).
  The mesh in `probe.npz` is simplified, with baked vertex colors and rebuilt
  antenna details.
- [JPL Horizons](https://ssd.jpl.nasa.gov/horizons/) supplied geometric state
  vectors. [NAIF](https://naif.jpl.nasa.gov/pub/naif/generic_kernels/) supplied
  the orientation, time and lunar ephemeris kernels. Body sizes, encounter
  distances, interplanetary transitions and camera poses are adapted to the model.
- [Solar System Scope / INOVE](https://www.solarsystemscope.com/textures/),
  [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The build resizes
  and recolors maps, composites clouds, adjusts rings, adds stars and generates
  mipmaps and packed texture formats. See `tools/maps.sha256`.
