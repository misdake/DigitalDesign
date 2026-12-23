# Soldier on the Tang Nano 20K

The GPU skins a character at 400 x 240 with two indexed vertex programs.
The left stick orbits at a fixed distance. Triangle restores the starting view.
L1/R1 or D-pad left/right cycle through Idle, Walk and Run. Playback starts on
Run and targets 30 Hz. The HUD measures the previous frame from input through
both GPU completions, excluding the subsequent display wait. A missing
timer sample in instruction SIM is shown as dashes.

[The score](tools/music.py) renders a 36-second sequence of bass, percussion,
pads and keys into mono PCM during the build. Voice 0 loops this sequence.
Changing clips uses a separate cue voice. See the [audio and recording
guide](../../docs/audio.md) for the shared scheduler and a movie command.

## Build

Use the [application toolchain](../../docs/application-quickstart.md), Python
with NumPy, SciPy and Pillow, and Node.js with npm. Provide your own copy of
the Soldier.glb used in the three.js skinning and blending example. The script
checks the source hash because the exporter depends on this rig, clip layout,
UVs and material ordering. Neither the model nor derived assets are in Git.

From the repository root, set SOLDIER to the input file and run the following
PowerShell commands. Use a fresh snapshot directory for each build.

```powershell
$demo = 'systems/cpu-v3-tang-nano-20k/examples/demo_soldier'
New-Item -ItemType Directory -Force target/soldier | Out-Null
Copy-Item -LiteralPath $env:SOLDIER -Destination target/soldier/Soldier.glb
npm install --prefix "$demo/tools" --no-package-lock --ignore-scripts
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- build demo-soldier --out target/soldier/app
```

The CB06 output requires FPGA logic with geometry control upload and ACC-indexed
scratch reads. Program only the application region at 0x100000 using the
[board workflow](../../docs/flash-layout.md). A logic image loaded into SRAM
is lost on a power cycle.

## Check playback and rendering

The controller check injects completions and VBlank to verify action changes,
wraparound, yaw, fixed distance, HUD digits and the two command addresses.
With geometry uploads enabled, SIM executes the custom vertex stage. Use the cycle renderer
to check each emitted position, normal slot and UV against an independent
fixed-point calculation. The generated test snapshots use a fixed HUD value.
The console reports the actual cycle count, including the static pass.

```powershell
$emu = @('run', '--release', '-p', 'cpu-v3-tang-nano-20k', '--features', 'geometry-control-upload', '--example', 'demo_soldier', '--')
cargo @emu check target/soldier/app/cpu-v3-boot.bin
python -B "$demo/tools/assets.py" --output target/soldier/frames --tests
foreach ($clip in 'Idle', 'Walk', 'Run') {
    cargo @emu render "target/soldier/frames/$clip.bin"
}
```

The renderer writes packed RGB24 beside the input. For two display requests
with CPU, GPU and display sharing SDRAM, run
`cargo @emu timeline target/soldier/app/cpu-v3-boot.bin`. This is a longer
cycle-level check with neutral input.

## Geometry and data flow

The input has 7,434 vertex records and 11,376 triangles across two meshes.
Both skins reference the same 49-joint skeleton. The table counts vertex
records **after** reduction and meshlet partitioning, including repetition
across meshlet boundaries. The loading bay and contact shadow are a static
image. Directional lighting is baked into a 512 x 512 RGB565 texture.

| Path | Bytes per vertex | Vertices | Triangles | Meshlets | Entry PC | Instructions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Two weights | 32 | 2,614 | 2,741 | 95 | 320 | 91 |
| Four weights | 48 | 357 | 258 | 18 | 256 | 171 |
| Total | | 2,971 | 2,999 | 113 | | 262 |

1. [Motion fitting](tools/motion.py) searches joint pairs across all poses.
   A worst-case displacement above one pixel at a reference height of 180
   pixels keeps four influences. [Mesh reduction](tools/optimize.mjs) uses
   UVs, normals and two deformed poses. Each triangle takes the widest path
   required by any corner. Both paths share the same quantized weights at seams.
2. [Palette packing](tools/pack.py) groups opaque draws by shared joints.
   Rows 336 through 463 hold up to 21 matrices of six 64-bit rows each.
   Three groups of 17, 21 and 20 matrices cover 6, 34 and 73 meshlets.
   Matrices can repeat between groups. Each pose uploads 2,944 bytes including
   padding. Idle, Walk and Run store 59, 31 and 21 poses respectively.
3. [The vertex programs](tools/program.py) use the accumulator to address
   each matrix row, blend in fixed point and apply interactive yaw once.
   The four-weight program jumps from PC 319 to PC 0 to leave triangle code
   in place. Together both programs upload 17 pages of 128 bytes per frame.
4. [The producer](tools/assets.py) pre-records both framebuffer variants.
   [The application](rcc/main.rs) updates only yaw and timer digits. The
   18-word static buffer copies the background, label and digits and clears
   depth. The 392-word dynamic buffer uploads the program and palettes and
   issues 113 draws. [The encoder](tools/scene.py) starts the next meshlet
   DMA in the opposite slot before drawing the current one. Both materials
   use triangle backface culling. There is no meshlet cone test.
