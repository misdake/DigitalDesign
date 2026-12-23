# Soldier on the Tang Nano 20K

The GPU skins a character at 400 x 240 with two indexed vertex programs.
It opens with a one-shot 36-second sequence. **Select** replays it from
the first pose. Any manual control immediately takes over. The opening
run turns into the light, followed by a walk, a five-second light sweep on Idle, 13 seconds of
Trio and a return to the opening angle. The [shot table](tools/assets.py)
uses the display clock so the cuts survive a missed refresh. Replay resets
the patrols, light and camera but leaves the music loop running.

**Start** switches modes. In Solo, turn with the left stick and use L1/R1
or D-pad left/right for Idle, Walk and Run. In Trio, three actors share
the mesh and independently wander, turn and change gait. Switching pauses
the hidden mode. In either mode the **right stick** steers the light.
Horizontal motion wraps through 360 degrees. Vertical motion changes
elevation between -80 and +80 degrees. Release to hold the direction.
Triangle restores the light and, in Solo, the camera.

The amber pointer in the upper left points **towards the source** in
screen space. A central dot indicates light close to the viewing axis.
FRONT means the light is on the camera side, BACK means the opposite
hemisphere. The ball shows diffuse shading using the same light direction
as the character. It is independent of the actor's pose and heading.

Both modes request a swap as soon as rendering finishes. The display flips
on the next VBlank. Animation and patrols advance once per elapsed 60 Hz
refresh, up to four steps after a long stall. There is no extra pacing wait.
The HUD times the previous frame from input through the last GPU completion
and movement update, excluding display wait. Instruction SIM shows dashes.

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
wraparound, yaw, fixed distance, HUD digits and submission addresses.
With geometry uploads enabled, SIM executes the custom vertex stage. Use the cycle renderer
to check each emitted position, normal slot and UV against an independent
fixed-point calculation. Test snapshots show dashes.
The console reports the actual cycle count, including the static pass.

```powershell
$emu = @('run', '--release', '-p', 'cpu-v3-tang-nano-20k', '--features', 'geometry-control-upload', '--example', 'demo_soldier', '--')
cargo @emu check target/soldier/app/cpu-v3-boot.bin
python -B "$demo/tools/assets.py" --output target/soldier/frames --tests
foreach ($clip in 'Idle', 'Walk', 'Run', 'Trio') {
    cargo @emu render "target/soldier/frames/$clip.bin"
}
```

The renderer writes packed RGB24 beside the input. For two display requests
with CPU, GPU and display sharing SDRAM, run
`cargo @emu timeline target/soldier/app/cpu-v3-boot.bin`. This is a longer
cycle-level check with neutral input. Use `timeline-trio` to hold Start
through both frames. The standalone `Trio.bin` fixture puts all actors at
the near edge with no overlap. It checks every emitted vertex without CPU
or scanout contention. The controller check covers 900 Trio frames, including
position bounds, per-step speed, separation and mode switching.

To record both modes, pass `--60` after the frame count to `record_30`
and encode at 60 FPS. Input lines `30 8 128` and `34 0 128` hold Start
for four refreshes. Instruction SIM advances at the simulated display rate.
Only real hardware or a cycle timeline accounts for rendering overruns.

## Geometry and data flow

The input has 7,434 vertex records and 11,376 triangles across two meshes.
Both skins reference the same 49-joint skeleton. The table counts vertex
records **after** reduction and meshlet partitioning, including repetition
across meshlet boundaries. The loading bay is a static image. Each actor adds one
depth-tested contact shadow with a shared RGBA4444 texture and no depth
writes. Six triangles cover an octagon 0.6875 m across at the feet. The
512 x 512 RGB565 texture stores diffuse colour.

The vertex program rotates a signed 10:10:10 normal by the dominant
joint and then by the actor heading. It excludes translation, packs
the result as N36 and feeds the [pixel lighting stage](../../../../ip/gpu-v2/src/system/functional/lighting.rs).
That stage normalizes the interpolated normal before the diffuse dot product.
The CPU uses the same yaw table for light azimuth and elevation. It updates
the three Q2.14 direction words in the shared Global64 before the
static pass. All actors share that direction. Idle holds the heading still
while the light travels left to right, rises, and eases back to the key.
Only positions blend two or four joints. Using one joint for the normal
saves palette reads but can cause shading seams around bent joints.
The static backdrop and contact shadow do not follow the light.

The joint transforms in this asset are nearly orthogonal. With nonuniform
scale or shear, use the inverse transpose for the linear normal transform.
Keep each component in [-2, 2) before vertex packing. Raw 18-bit truncation
can wrap before the final S12F10 rounding and clamp. The [interpolator](../../../../ip/gpu-v2/docs/geometry.md)
uses a convex combination of the three signed components. Very short normals
can lose their direction to rounding, even when each input has unit length.

| Path | Bytes per vertex | Vertices | Triangles | Meshlets | Entry PC | Stored words |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Two weights | 40 | 2,740 | 2,741 | 126 | 336 | 67 |
| Four weights | 56 | 348 | 258 | 23 | 256 | 194 |
| Total | | 3,088 | 2,999 | 149 | | 261 |

1. [Motion fitting](tools/motion.py) searches joint pairs across the source poses.
   A worst-case displacement above one pixel at a reference height of 180
   pixels keeps four influences. [Mesh reduction](tools/optimize.mjs) uses
   UVs, normals and two deformed poses. Each triangle takes the widest path
   required by any corner. Both paths share the same quantized weights at seams.
2. [Palette packing](tools/pack.py) groups opaque draws by shared joints.
   Rows 336 through 463 hold up to 21 matrices of six 64-bit rows each.
   Three groups of 17, 21 and 21 matrices cover all 149 meshlets.
   Matrices can repeat between groups. Each pose uploads 2,944 bytes including
   padding. Idle, Walk and Run store 118, 62 and 42 poses, respectively.
   Interpolate local translation, scale and shortest-arc rotation halfway
   between 30 Hz keys before composing the skeleton. The final key closes
   the loop. Both modes share the same pose bank.
3. [The vertex programs](tools/program.py) use the accumulator to address
   each matrix row, blend in fixed point and apply yaw and X/Z translation.
   The four-weight program jumps from PC 319 to PC 0 to leave triangle code
   in place. Both programs share the final position, normal and UV sequence.
   The two-weight path jumps into this sequence in the four-weight program.
   Together they upload 18 pages of 128 bytes per actor.
   A palette key stores the starting scratch row plus 1/256 in Q16.16.
   Multiplying by 1, 513 or 1025 yields that row plus 0, 2 or 4 in ACC
   bits 24:16. This folds the axis offset into the address multiply.
   Normal reads overlap position output and omit the translation product.
4. [The producer](tools/assets.py) records one 512-word command buffer per pose.
   Both framebuffers share these immutable streams (222 slots of 2,048 bytes).
   After the previous frame drains, [the application](rcc/main.rs) writes the
   new colour sector and light to the shared descriptor at 0x100000. The
   target-specific 24-word static pass copies the background, light indicator
   and digits and clears depth once. For each actor the CPU waits for the
   previous submission, updates the transform and submits the selected pose.
   The GPU loads its programs and palettes and draws 149 meshlets plus one
   contact shadow. All actors share depth.
   [The encoder](tools/scene.py) starts the next meshlet
   DMA in the opposite slot before drawing the current one. Both materials
   use triangle backface culling. There is no meshlet cone test.

## Light indicator

The CPU redraws a 32 x 32 tiled ball only on a direction change. Page 123
holds its normal map, a diffuse ramp and sparse arrow masks. Round the
screen projection of the Q2.14 light to a 33 x 33 lookup grid to choose
one of 32 arrow bearings or the central dot. Wait for cache writeback
before switching back to page 32. The four copy descriptors for each
target at 0x101A00 and 0x101A80 read the same ball and select one of two
hemisphere labels. This costs four 1024-byte copies per presentation.
The frame timer includes all indicator updates.

## Locomotion

The [asset reader](tools/motion.py) skins vertices dominated by each foot or
toe bone. It measures longitudinal displacement between adjacent source keys
when the vertex stays within 45 mm of the lowest sole point on both keys.
The two foot medians must agree within 0.1 m/s. Their average gives about
1.715 m/s walking and 4.461 m/s running. The source faces -Z, so the world
step cancels positive Z drift during stance. This estimates stride speed
without solving inverse kinematics.

The baker rotates these steps into 360 headings with the same 52 degree
offset used in the palettes. The CPU reads a Q4.12 X/Z pair per moving
actor per tick. Positions are bounded to a 6.31 by 3.14 metre yard. Each
actor tries a seeded heading, turns up to five degrees per tick and advances
only if the new centre clears the other two actors and the walls. This local
avoidance rule does not track individual hands, boots or weapons.
