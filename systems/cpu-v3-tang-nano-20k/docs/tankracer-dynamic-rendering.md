# Tank Racer dynamic rendering

The dynamic example uses the existing 20K mesh, texture and Replace/SrcOver
interfaces. Models, light tiles and sampled presentation state are finished
resources. The application build validates and links them. Authoring and
conversion run outside the project.

## Examples

| Option | Camera | Presentation |
| --- | --- | --- |
| `--dynamic none` | `cameras-replay.json.gz` | Existing 60-second static-map route |
| `--dynamic vehicles` | `cameras-replay.json.gz` | Eight vehicles and their sampled parts over the same 60 seconds |
| `--dynamic scene` | `cameras-effects.json.gz` | Five recorded two-second clips, including vehicles, moving scenery and light effects |

The scene defaults to `--effects all`. Use `--effects none` with the same
scene and sample index to measure model and map rendering. The option omits the
light atlas and mesh streams from the package. Camera, poses and model resources
use the same recorded samples in both configurations.

The scene defaults to the core presentation with `--ambient 0`. Set bit `1`
for birds, bit `2` for the train or bit `4` for aircraft. Sum the bits to enable
multiple features. The linker keeps the selected poses in their recorded frame
order and records the setting in the asset manifest. Vehicles, pickups and
projectiles belong to the core stream. Legacy packages without instance
identities keep their authored pose stream when loaded with default options.

For a CPU-constrained build, use `--prepared-selection unit-pvs` with the scene.
The camera PVS selects immutable static command ranges. The unit layout can
submit extra static geometry when it shares a unit or fills a range gap.
See the [range plans](tankracer-range-plans.md#direct-unit-pvs) and
[PVS storage](tankracer-pvs-storage.md) for selection details.

All examples run at 30 presentation samples/s. The scene example loops after
300 samples, or ten seconds. Its cuts select actual recorded states; source
update IDs and source times remain in the camera resource. The static map
retains its complete geometry. Game physics, fixed updates and RNG remain in
the reference simulation.

| Scene clip | Samples | Representative sample | Source update |
| --- | --- | --- | --- |
| Explosion and smoke | 0–59 | 8 | 500 |
| Boost cross and flame | 60–119 | 76 | 1200 |
| Pickup and animated shield | 120–179 | 130 | 1337 |
| Shockwave and battle smoke | 180–239 | 196 | 2850 |
| Large explosion | 240–299 | 248 | 2975 |

These are temporary rendering examples. The live presentation publisher can
replace their pose and geometry input. Recorded lights already contain the
camera expansion for their selected view.

## Finished model resources

`vehicles.zip` and `dynamic-scene.zip` use `tankracer.native-scene.v1`.
`native.json` lists payload symbols, byte lengths, SHA256, texture layouts,
meshlet directories and link-time sector relocations. Binary entries contain
native meshlets, RGB565/RGBA4444 textures, draw tables and pose blocks.
`tools/dynamic_assets.py` loads this layout through the ordinary asset linker.

Vehicle parts retain captured track UV phases, recoil, damage geometry and
world transforms. Placed models include pickup bodies and parachutes, flock,
the active train and ordinary-alpha scenery smoke. The source's membership and
visibility gates determine their publication.

Each pose is sixteen words: a model token, nine signed Q12 basis components and
three Q16.16 world coordinates. Bit 15 applies the original half-color shading;
the low fourteen bits identify the model. Bit 14 is reserved in the pose format.
The frame directory stores a word offset and record count; blocks cover up to
32 samples. The linker groups each model's draws by opaque, cutout and blended
phase, retaining the source order within each phase. The linked model row
contains a draw-table word start and batch count for each phase, followed by
radius and display distance. Each linked batch contains the mesh range,
texture ID and two tint words.

Once per frame, the runtime checks the full pose extent and reads the rows from
the mapped asset pages. Rows are aligned to 16 words, so a row fits entirely in
one page. Model-cache misses use a nested read that restores the active pose
page. The pose pass restores the incoming mapping before recording begins. It
prepares the View rows once and tests homogeneous Q16.16 positions against
model bounds using one dot product per plane. The cache keeps immutable bounds
and batch ranges by model ID. It has 64 rows for at most 512 linked models and
256 rows for larger packages.
Accepted parts write the transposed Q12 basis and Q16.16 translation directly
into the GPU affine rows. The pose pass appends the record offset and its
half-color bit to each phase with a nonempty draw range, preserving source order.
Each phase then walks its list and reads the linked draw rows through the asset window.
Blended parts retain their sorting depth and merge with the light groups in
source order.

## Light resources

The selected pickup wave/ray, boost cross/glow/flame, animated shield, projectile
lights, explosion frames, shockwave rings and additive smoke are represented
by finished straight-alpha RGBA4444 tiles. Original vertex gradients and color
samples are included in the tile content. Repeated light submissions retain
their order. The full-screen flash is omitted.

`rcc/render_settings.rs` defines the selected appearance. The live draw path
uses its blend and depth settings. The tile package carries
the selected material curves below.

| Material | Selected appearance |
| --- | --- |
| Shield | Original animated RGB; gain 2.8; alpha cap 8/15 |
| Pickup wave and ray | Gain 2.15; white core 0.37; alpha scale 0.73 |
| Explosion ring | Gain 1.1; neutral mix 0.45; alpha scale 1 |
| Boost cross | Folded blue-white outer/core; alpha 0.12/0.4; falloff 0.5/1.2 |
| Small additive smoke | Maximum gain 1.5 |

The scene contains 768 unique 16-square light tiles in three immutable
256-square RGBA4444 atlases. Each atlas uses a 16 by 16 cell grid. Final native
column texture bytes are linked directly and remain resident for the example.
Tiles that share a meshlet stay on the same page. The layout favors placing
tiles from adjacent draws together. Each tile retains its texel values and
sampling within its cell, and meshlets keep their original depth order.

`tankracer.native-effects.v3` stores one contiguous meshlet range per replay
sample. The frame index contains a first meshlet and count. Each meshlet has a
four-word group record containing uniform alpha, atlas page, and Q16.16
sorting depth. At link time each sample becomes one contiguous span with its
Q16.16 depths first, followed by one word per meshlet carrying the atlas index
and A8. The meshlets carry finished uniform20 positions, vertex colors, atlas
UVs and triangle indices. The native linker relocates the mesh directory.

The offline publication applies the source front-face/double-sided rules and
clips to the selected native view before quantization.
Sprite depth bias changes depth along the view ray, retaining projected XY.
Sorting keys use source depth before clipping and bias.

## RCC preparation and ownership

`rcc/effects.rs` reads the selected range and its group records. Both CBs
reference the same immutable meshlets and the three light atlases. Each frame
keeps its own recorded material and matrix snapshots.

Light sampling uses base-level bilinear filtering and ClampToEdge. UVs stay
between the first and last texel centers of each cell. Light draws use SrcOver,
LessEqual and disabled depth writes. World-space geometry uses an identity
World transform and the same camera as models and terrain. The linker builds a
World palette for frames with at least eight effect groups. Each eligible group
keeps its original depth and encodes a palette index in its binding word.
At startup the application publishes one 128-byte sector per distinct atlas
and opacity pair. Short frames and assets with more than 64 pairs use ordinary
packed bindings. Camera changes still use the regular View path.

Native models retain one registered mesh directory. The lights register the
selected directory span once per frame. Each draw uses a meshlet range and
the directory's pre-encoded meshlet DMA words. The light path scans depths up
to the next model depth boundary and passes the matching binding words directly
to the meshlet encoder. The scan includes equal-depth lights before that model,
preserving their original order.
The linker emits compact native bindings for model and light textures. Pass
state and packed tint complete the draw, and unlit model updates copy only the
position matrix.

Dynamic examples default to Prepared static ranges. Each frame establishes
Target/View, links the selected static ranges and records the moving models
and ordered effect tail. The two frame CBs retain separate View/World
snapshots. The ordinary Prepared map path records any opaque groups that
exceed its range budget in the frame CB. `--recording always` selects the
immediate path.

## Vehicle materials and scene order

Vehicle parts use their usual opaque and cutout materials during invincibility.
The animated shield remains a separate light effect. Opaque parts draw before
the transparent pass, and cutouts use the GPU's full-alpha-qualified depth
writes. Transparent models and light groups merge by depth with SrcOver and
LessEqual, leaving the scene depth intact.

Native full-alpha-qualified cutout depth differs from the Rust renderer's 0.5
cutoff at filtered edges. Source and native fixed-point projection also differ
slightly. Projected decals, sky and additional vehicle material layers remain
separate presentation work.

## Race prop ring

`cpu-v3-app build bench-tankracer-static --dynamic vehicles --prepared-selection unit-pvs --prop-ring mock`
adds opaque ENGLAND Fall and Bounce props to the 60-second race replay.
`opaque-props.zip` contains their native meshlets, initial World poses, authored
IDs and one fixed-grid RGB565 atlas. Its manifest identifies the authored scene
and pose export. The ring covers initially active opaque props. Cutout, blended
and lap-activated props use the separate scene replay path.

The linker sorts props by their nearest point on the closed route, then
computes each segment's tightest circular span enclosing its candidates. The
bound covers the original sphere screen, the camera corridor and the mocked
displacement. Each segment stores a start and count. The renderer uses the same
projected camera route segment as the static map. An unchanged span reuses its
command offsets, a wrapped span links tail then head, and out-of-corridor views
link the whole ring. There are no per-prop visibility tests in the frame loop.

Startup records the shared-state draws and a four-command atlas setup once.
The frame list links the setup and one or two draw ranges before moving opaque
models. The setup binds the atlas from the tail of a resident World packet.
The draw ranges wait for data DMA and preserve the shared raster and response.
Frame lists record View, vehicle and effect commands. The mock moves the
authored bollard at sample 300 and restores it
when playback loops. The CPU applies the position change after GPU retirement
and before the next list publishes its memory.

The renderer reserves three frame-list entries for the prop setup and the two
possible draw ranges.


## Live presentation interface

Publish the camera, ordered vehicle parts and object changes after the game's
world and camera updates. Pass the same affine View to static selection and
all later draw phases. The renderer can prepare the next frame while the GPU
executes the previous list. Publish changed resident Worlds after the previous
submission retires and before the next one starts.

Use stable object IDs with the final pose and visibility for the frame.
Distinguish pose updates, removal and reset so each slot can reuse its geometry
and material. Keep the authored opaque/cutout/alpha classification after a
collision. Transparent draws share a back-to-front order and a stable tie-break.
Update timing and RNG belong to the gameplay publisher.

For live effect inputs, prepack local geometry, material bindings and discrete
animation variants. Publish the World matrix, tint, sort depth and selected
variant for each visible effect. Use the following geometry boundaries.

| Effect | Resident geometry | Frame inputs |
| --- | --- | --- |
| Shield | Local shell and gradient | Vehicle pose, center offset, spin, tint |
| Boost cross and flame | Facing cards and tail shape variants | Center, roll, scale, tint, deformation index |
| Pickup wave, rays and shockwave | Rings and short cards | Center, scale, inner/outer ratio, ray angles |
| Explosion, smoke and projectile lights | Cards or trimmed outlines | Center, size, texture cell, tint, depth bias |
| Projectiles, pickup boxes and rigid fragments | Per-part mesh ranges | Active IDs and final poses |
| Brake and tail lights | Vehicle-local patches | Vehicle pose, light state and tint |
| Shadows, craters and tracks | Footprints on planar receivers | Receiver alignment and sparse clipping updates |

A live card or mesh that crosses the near plane needs a clipped fallback.
Keep draw visibility distinct from collision membership. Effect selection
controls presentation and leaves gameplay event order under the publisher.

## Build and checks

```powershell
python -B systems/cpu-v3-tang-nano-20k/applications/tankracer/tools/check_dynamic.py
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- build bench-tankracer-static --dynamic scene --replay-frame 130 --out target/tankracer-lights
cargo run --release -p cpu-v3-tools --bin cpu-v3-app -- preview bench-tankracer-static --snapshot target/tankracer-lights --presents 2 --max-steps 50000000
```

The resource checks cover payload identity, camera/sample agreement, pose
extents, draw directories, atlas layout, prop spans and ordered light groups. Representative native images use CPU instruction simulation with
the functional GPU. Target frame timing and SDRAM contention require the
backends in [application profiling](application-profiling.md).
