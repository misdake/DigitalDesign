# Tank Racer dynamic rendering

The dynamic example uses the existing 20K mesh, texture and Replace/SrcOver
interfaces. Models, light tiles and sampled presentation state are finished
resources. The application build validates and links them. Authoring and
conversion run outside the project.

## Combined frame

The combined build gives command recording and its hot SDK calls a shared code
segment. Simulation updates, scene publication and display handoff use their own
code paths. Small shared routines can have local copies when the frame's call
sites cross those boundaries frequently. The application owns this placement.

The recorder expands a wide sprite's packed axes into World words in one pass.
When the packed pose contains the center used by the local card path, the same
pass copies the center to the World. The source precision and alpha draw order
are preserved.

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

For a CPU-constrained scene playback build, use
`--prepared-selection unit-pvs --static-visibility pvs`.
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

The cached alpha sorter partitions long lists into coarse depth buckets when
shared group scratch has room. Each bucket uses the full depth, fractional
depth, light priority and original publication index for ordering. Short lists
and lists without room for the bucket links use the existing full-list sort.

For a live depth-writing phase with 12 to 32 parts, the banked renderer
keeps the publication ranks from its last eligible sort. If the count
matches, those ranks seed the next sort. It compares the current full
depth and fractional depth, then uses the current publication rank to
break exact ties. Other lists use the original insertion sort. The two
phase permutations are CPU-owned and shared across both command slots.

## Light resources

The selected pickup wave/ray, boost cross/glow/flame, animated shield, projectile
lights, explosion frames, shockwave rings and additive smoke are represented
by finished straight-alpha RGBA4444 tiles. Original vertex gradients and color
samples are included in the tile content. Each light surface is submitted
once in sorted order.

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

Live light runs select an intensity profile using the union of their projected
card bounds. Long runs without a shield coverage budget visit the nearest
cards first, so they can stop as soon as the union exceeds the large-light
threshold. This traversal only evaluates the profile. Blending still uses the
original back-to-front order, and coverage-budgeted runs keep their original
traversal.

The live smoke publisher uses the tiled-sprite draw word emitted by the linker.
The linker checks that this model has a single alpha draw with its expected
view bounds. The live effects publisher reads quarter-turn sine and cosine
pairs from one mapping of the packed driving table. Each smoke card publishes
that draw directly with its own World
pose, sort depth and tile selection. Consecutive tiled cards from the same
explosion share one alpha page map. The publisher flushes the range before
an intervening sprite so equal-depth cards keep their publication order.

The effects catalog validates and retains the two fixed GLOW trail draw rows
at initialization. Trail publication reuses their view bounds and draw words.
Sprites with other layouts still go through the general sprite publisher.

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
position matrix. In live models, the linker marks opaque and cutout ranges of
two to eight single-meshlet draws that share one material and have distinct
consecutive tints, including after half-color conversion. The recorder
resolves the meshlets for the current CB slot in the idle UI scratch span.
It writes the individual World packets, then encodes the ordered commands
directly into the owned command page. Ranges crossing a command page use
the existing span writer.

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

The standalone replay benchmark records the shared-state draws and a
four-command atlas setup once. The frame list links the setup and one or two
draw ranges before moving opaque models. The setup binds the atlas from the
tail of a resident World packet.

The combined renderer links the original RGB565 mip chains and vertex UVs
from the scene's native material batches. The shape bindings in
`live-models.json` identify the source models. The linker verifies meshlet
layout, triangle order, vertex geometry and tint before copying UVs. The
draw record's high byte in the blue word selects a texture. Each Prepared
slice records its material binding during startup and the frame links one
or two ranges from the same resident ring.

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
executes the previous list. Publish changed resident Worlds in the recording
slot before linking its Prepared ranges.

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

## Combined ENGLAND application

The recorded and live publishers both call `dynamic::record_units`. They share
the command list, Prepared range linking, draw bindings, depth target, and
opaque/cutout/transparent passes. Each publisher supplies its camera and
visible model records. The recorded publisher supplies geometry prepared with
the captured camera, material, depth bias and blend order. The live publisher
reads model transforms and effect parameters from the game state.

| Draw category | Rendering capture fields | Live publisher |
| --- | --- | --- |
| Vehicle body, turret, gun, tracks and attachments | `vehicles.parts`, `poses`, `visible_vehicles`, `shaded` | `live_renderer` supplies seven part matrices and the ground half-color flag. |
| Player aerial | `vehicles.poses.aerial` | The recorded build links the reference native mesh and loads the authored socket and height. Live poses use the completed turret, body basis and lean springs. |
| Player vehicle deformation | Body and turret revisions, gun vertices | The recorded build clones the reference native topology and bindings for these three parts. The live publisher patches local positions from the damage and articulation owners. |
| Vehicle surface updates | `track_travel` and shadow | Track UVs use per-slot travel. The car and its projected shadow share the vehicle visibility decision, including the hidden interval of a UFO transfer. |
| Resident opaque props | Authored object identity and pose, Prepared route ranges | `race_props` applies an initial snapshot and dirty objects from tick, contact, transfer and terminal events. |
| Breakable guardhouse and wall inserts | Fragment lifetime and pose | The live publisher switches the intact model to independently moving pieces on impact. The linked barrier uses private face motion. |
| Other placed objects | `ordinary_objects`, `special_objects`, `objects.pose`, `reference`, `visibility` | `live_scene` reads the ordered lists, lifetime flags and final collider pose. |
| Pickup body, chute and rigid fragments | `actors.pickup`, `objects.auxiliary_mesh`, `auxiliary_active`, debris and mesh revisions | The body and chute have separate draw bindings. Once fractured, the object publishes its active private mesh with the original material ranges and per-face retirement flags. |
| Birds and train | `actors.flock.birds`, `actors.train` poses and running state | The flock and train publishers use the actor banks and common View. |
| Lamp, emitter and background movement | `actors.lamps`, `actors.emitter`, `actors.background` | The capture identifies these producers separately for a live binding. |
| Projectile, trail and ordinary explosion | `projectiles`, `weapon_glows`, `explosions` | `live_fx` reads the weapon directory, heads, trails and explosion smoke pools. `live_scene` submits the homing missile while its head is active. Trail particles retire independently after impact. |
| UFO transfer | `special_objects`, `ufos.sprite`, `ufos.flags`, `objects.pose` | `live_fx` publishes the live saucer sprite from the UFO material. `live_scene` publishes the authored translucent beam from the collider pose while mask `0x04` is set. |
| Temporary endpoints and electric mine glow | Vehicle temporary timer/slot, shared endpoint rows, active surface effect and shared orbit rows | `live_fx` submits the six GLOW endpoints and four FLARE3 orbit sprites with the source positions, sizes, RGB and rotation. |
| Chimney smoke | `actors.smoker.particles`, emitter state | `live_fx` reads active particles, position, size and roll. |
| Vehicle particles and rear lights | Tire smoke, track spray, landing dirt, brake and reverse inputs | Each near, drawable car publishes its active particles and mirrored rear light sockets. The ground light uses the quad pool and its own UV rectangle. |
| Pickup light, rings and weapon marks | `pickup_lights`, explosion bands and rings, `quads` | `live_fx` projects pickup and blast state for the current camera. Weapon marks use their stored pool geometry. |
| Boost, shield, spark and debris particles | `vehicles.boost`, `boost_uv`, `shields`, `lines`, `vehicle_debris` | `live_fx` uses the ability timers, pose and animation inputs. The shared line pool and debris packets require separate draw bindings. |
| Camera and screen presentation | `camera`, `view`, `overlay` | The frame fixture provides the captured View. Both publishers use it for selection and transparent sorting. |

Scene model loading marks ordinary placements eligible for the coarse
source-coordinate box. Publication checks that box before reading the pose
basis. Inactive and broken objects still follow their lifetime rules, and
accepted models stay in the original ordinary and special list order.

Quad positions use Q7 and model translations use Q10. Both convert to Q16.16
before applying the same map scale and origin. The last quad slot uses
the pool accessor for its shared tail storage. The quad publisher reserves
both triangles after their shared visibility test and publishes gameplay
quads before ambient smoke and flocks. The quad pool's RGB channels supply
the tint and the linked variant supplies alpha. Light draws use base-level
bilinear and share a stable back-to-front order with transparent models.

The prop ring links authored IDs to zero-based collider rows with one rendering
owner per row. Tick, contact, transfer and terminal events mark an ID for both
CB slots. The recorder reads that object's final collider and lifetime flags,
builds its World, and patches the recording slot's resident record only when
its words differ. A retired or fractured object collapses its basis to
zero with the same translation. An active object restores its live basis.
The route selection still links one or two Prepared ranges. The host fixture
uses the asset manifest's draw counts to check every World sector against its
own collider and lifetime, including all draws of a multi-part object. It also
compares actual patch counts with changed object matrices across consecutive
frames.

Lap-scoped models use the same live ordinary and special lists as other placed
objects. The ENGLAND telephone booth at collider row 225 uses the native
two-sided model and RGBA4444 mip chain from the original assets. Its authored
lifetime shows it on lap two, and its draws use SrcOver with read-only depth.

The ENGLAND guardhouse and two masonry inserts use the same live publisher for
their intact model and authored rigid debris. The combined prop ring excludes
those three collider rows. During a shatter, the special list supplies their
current piece positions and bases, and retired pieces stop drawing. The
attached barrier keeps its existing private-face publisher and retires under
its own lifetime. Subsequent laps keep the contact and retirement history.

Reverse and brake ground lights use the live quad pool for every owner. Their
material 4 binds the same native GLOW texture as pickup material 6 with the
ground light's own texel rectangle. The authored additive role uses the
20K bilinear SrcOver light pass with depth writes disabled.

The render heap lives in the map selection bank. The combined application
keeps material bindings, selection work and replay-only effect scratch off the
physics stack.

The model directory caches immutable eight-word descriptors. A cache miss
reads the row from its containing sector through DSEG3 and restores the caller's mapping.
The visibility check uses the descriptor's radius and draw distance. A
visible instance stores its draw spans and depth in one part row and
adds the row index to the applicable phase queues.

The player's private meshlets keep the reference indices, texture coordinates
and material ranges. The packer checks each native position against the exact
authored vertex grid and stores the source vertex offsets. Once the previous
slot with the same meshlet copy has retired, a changed part updates the origin
and packed position words in that copy. The shared list submission publishes
those writes.
The live player's body and turret use their gameplay damage revisions to
skip the vertex scan when the recording slot is current. The gun keeps a vertex
comparison because it also moves independently of those revisions. A changed
part marks both slots pending, and each slot refreshes on its next use.
Recorded and finish-driver meshes use the full comparison.
The position writer fills the mapped payload one page at a time. A meshlet
whose local grid needs zero shift can pack its coordinate deltas directly.
Each opponent has one private gun-tip packet using the same position updater.
The game supplies the four displaced tip vertices and the renderer refreshes
the packet when their common Z displacement changes.

Breakable objects use the authored vertices, faces and UVs from the map
catalog. Each drawable has its own writable native payload. The game supplies
the private coordinates and face flags after its update. Retired faces
collapse to a point, preserving the draw range. The renderer reads these
records after map selection has released the group scratch. The range chooser
uses that same scratch for two words per possible disjoint visible run within
each Prepared page. The prior selection mask has its own storage across
frames. The remaining aligned space belongs to the render heap.
Pickup bindings are read under the physics DSEG2 mapping before the fragment
geometry is published under the render mapping.

When invincibility is active, the vehicle center separates the farther and
nearer transparency ranges. Between those ranges, the renderer draws the
vehicle shell in one color pass at opacity 0.6 with SrcOver and LessEqual.
Overlapping vehicle surfaces can each contribute color in this pass.
The vehicle shell and the light effects read scene depth and leave it
available for subsequent transparent draws.

### Render parity

Use the rendering branch at `59076d40` for the shared recorder check. Use
the archived `native-effects/optimization/native-final` workloads for the
visual acceptance check. These workloads reproduce the archived reference
PNGs at RGB565 precision and also provide their D16 planes. The frame index
addresses `cameras-effects.json.gz`. The update number addresses the
ENGLAND TRR2 recording named in `replay.json`.

| Reference image | Replay index | Source update |
| --- | ---: | ---: |
| `scene-explosion.png` | 8 | 500 |
| `scene-boost.png` | 76 | 1200 |
| `scene-pickup-shield.png` | 130 | 1337 |
| `scene-shockwave.png` | 196 | 2850 |
| `scene-large-explosion.png` | 248 | 2975 |

1. Compare both checkouts with the same recorded input, View, map settings
   and 400×240 output. Reuse the reference packer, bindings and command
   recorder. Compare all color and depth pixels, including blended pixels
   over distant opaque surfaces.
2. Supply vehicle parts, map actors, pickups and private fragment meshes
   from the live world. Reuse the source geometry and material ranges.
   Compare consecutive frames around contact, fracture and expiry.
   Vehicle meshes and shadows share the live render membership used by UFO
   transfer. Opponents also follow the active racer slots and the AI's
   on-rails flag. Recorded updates supply the same flag in their decision
   rows. The wake and collision flag can clear before the AI goes on rails.
   Vehicle parts use the View's far plane with their mesh bounds, so the
   archived model display distance does not truncate live racer draws.
   The 20K renderer uses the reference archive's forty UV phases per track.
   `tools/bake_track_models.py` resolves their source geometry hashes to model
   IDs. Track travel advances on the completed game update using tread speed,
   yaw and the reverse-brake lock. Recorded boot frames seed the two unsigned
   travel counters for each racer. `live_track_assets.py` verifies that all
   archived phases share each track's ordered draw bindings and model bounds.
   It stores the native phase meshes in immutable draw ranges and shares equal
   ranges across phases and racers. Each track has one visibility descriptor
   and forty consecutive draw groups. After publishing the live track pose,
   the renderer selects its draw group from the travel phase. Racers sharing a
   slot during the finish handoff use that slot's last published phase.
   The banked selection page shares repeated native map material rows through
   a packed index table. This leaves the original map material IDs and draw
   order intact and gives the render heap space for the larger mesh directory.
   Vehicle shadows project the suspension footprint and its center onto the
   collision terrain. Each point retains its own CPU-side face hint across
   frames. The terrain sampler validates the current cell and strict face
   interior before reuse, and the renderer clears the hints on race reset.
   The renderer batches the resulting untextured meshlets
   between the opaque ground and the vehicles with SrcOver and read-only depth.
   Mipmapped scenery and vehicle materials share a −1.5-level LOD bias: the
   analytic estimator's conservative half-level footprint plus one finer mip
   level for oblique glancing surfaces such as terrain, wooden pickup
   crates and bridge decks.
3. Supply boost and shield state, then projectile, smoke, explosion and
   ring state. Reuse the reference geometry, texture preparation and draw
   rules for view-depth bias, clipping and transparent order.
   Project active pickup and blast slots for the current render camera.
   Submit the resulting geometry in back-to-front SrcOver order. Blast
   projection shares the game calculation and uses one slot of group scratch.
   Directly drawn quad faces have both index windings over the same vertices
   and UVs. The GPU keeps the facing triangle.
   Projected explosion bands and rings use the pickup geometry batch with
   a dedicated 256×256 RGBA4444 atlas. Source color and corner clipping
   select a baked triangle pair from `tools/bake_blast_quads.mjs`. The
   sprite package manifest records the source material and profile hashes.
   The recorder combines consecutive faces that share an atlas after
   depth sorting. A conservative depth test rejects whole blast slots
   behind the camera before projecting their vertices.
   The prepared band projector loads its live origin and camera basis once.
   Its vector multiplies preserve the original signed low-word products
   for all 26 packed local vertices. The blast pool quantizes the shared strip
   vertices once before storing the individual faces with their common appearance.
   For native frame comparisons, keep the reference atlas pages from the
   original capture set. Atlas repacking can change which faces share a
   position grid and therefore change raster coverage at the same View.
   The A_EXP02 source directory records the logical page of each face. Both
   faces live in one native atlas. The live queue clips and packs the whole
   card at its source depth in one position grid, using the first logical
   page to select its run. The shared diagonal therefore keeps identical
   endpoints. Consecutive draws in the run can bind different resident
   textures. Cards rejected before recording still contribute to area
   profiles and leave the visible run continuous.
   Match the archived `vehicle-focus` material profile by applying each
   effect's tint and light gain before quantizing its straight-alpha texels.
   For pickup rays and waves, the source RGB and corner-clip branch select
   a pair of 16×16 tiles. Both windings of one triangle template share the
   selected read-only texture view. Its sorting depth comes from the
   original three corners before raster clipping.
   The live presenter can omit the ray half with two inner corners when
   its projected base is subpixel. For the 400-by-240 view it compares
   the inner radius times the wrapped angular span with 28 times the
   bank depth. This bounds the base to about 0.685 pixels before position
   quantization. The live presenter keeps the culled face in the sorted
   group with a zero texture sector. Its clipped corners still determine
   the group grid, and only visible faces emit packed vertices and draws.
   The pickup mesh builder clips the source corners and requantizes each
   consecutive draw group onto a shared 10-bit position grid. It interpolates
   tile UVs at the clipped vertices and keeps the original triangle depth
   for sorting.
   `tools/bake_pickup_atlas.mjs` regenerates `pickup-lights.bin` and its style
   keys. Use the input paths and hashes in
   `assets/england/pickup-atlas-sources.json` with an output directory.
   FLARE3 and GLOW provide the authored texels. The clipped pickup wave
   uses integer UV endpoints and interpolates them in the reference
   atlas coordinates to preserve texel rounding. Both UV states use the
   same face order. Pass the archived `unique-tiles.bin` as the last argument
   to verify the generated clipped pair against the capture in the manifest.
   Replaying four fixed states with six camera transforms per state matched
   all 480 wave faces, covering the clipped and unclipped UV states.
   The bake checks both the atlas and style directory against the inputs
   used by `live-sprites.zip`.
   The native packer keeps the pickup tiles at their authored addresses and
   places both 32-face A_EXP02 area profiles in unused macros of the same
   256×256 RGBA4444 atlas. Blast meshes use exact Q16 texel centers at that
   extent. Small cards use the reference's brighter profile. The optional
   second pass uses the projected coverage budget and keeps both passes
   adjacent in the light stream.
   A blast card that crosses the viewport retains both in-plane columns at
   Q16 precision and uses the same-source chase basis when it agrees with
   the active View. The projected mesh builder clips it in source vertex
   order and interpolates UVs before quantization. Adjacent smoke can
   contribute bounds to the shared position grid. The transparent queue
   keeps each effect's draw order.
   The two boost cross cards share a resident atlas containing four pairs of
   native triangle tiles. The frame-local light variation selects a pair,
   and the source sprite size, rotation and depth offset shape both cards.
   The round boost glow shares the smoke sprite templates and area profiles.
   `tools/bake_boost_glow.mjs` uses the original `GLOW` surface and live color
   combinations, with red and green set by the animation phase and blue set
   by the read-only presenter random stream.
   The ordinary FIREBALL card uses two pairs of authored 16×16 light tiles.
   These are copied from the renderer's native FX atlas at macros 0 and 16.
   The standard and small-area pairs use the same source card and camera.
   The shared sprite path selects the area profile using the extent of each
   run. Small isolated projectile and smoke cards share the shield intensity
   budget. The coverage estimate sums the two view-clipped triangle rectangles
   with their two-pixel pads.
   The boost core uses the 18 authored double-sided `FLAME4` faces.
   `tools/bake_flame4.mjs` uses the reference light encoder, render settings,
   authored UVs and `FLAME2B` RGBA surface to produce the face tiles. The two
   cone tips follow the boost animation. Apply their current World transforms
   to the face centers, then submit them with the other lights in view-depth
   order. The face meshlets use the same straight-alpha tile binding as the
   pickup rays.
   The shield uses the source spin pose and authored single-sided faces.
   Two shared 64×64 RGBA4444 atlases retain the neutral source tint and its
   edge-fill maps. The folded atlas rounds `a * (2 - a)` to RGBA4444.
   Small isolated faces that fit the existing coverage budget select the
   folded atlas. The asset builder fits an 8-bit RGBA tint for each packed
   spin color using reference alpha and premultiplied RGB. Each drawn face
   uses its owner's tint and samples one atlas. Fully faded spin colors use
   zero tint alpha. The per-color fit allows local differences from the
   reference palette response while retaining the existing draw order and
   depth rules.
   Use `tools/bake_shield_light.mjs` with the reference `effect_texture.mjs`,
   `render-settings.json`, `live-ability-meshes.json`, and source `HELIX` RGBA
   to regenerate `shield-light.json` in `assets/england/live-sprites.zip`.
   The two atlases occupy 16 KiB. The geometry and tint lookup share one
   CPU-read page, and the ROLLS vertex cache stays in the separate folded bank.
   The main explosion uses the reference `A_EXP02` triangle tiles. Bake all
   16 animation cells with `tools/bake_blast_sprite.mjs` and the reference
   encoder and settings. The packer builds two resident 64×64 RGBA4444
   atlas pages. The live explosion sprite supplies its UV cell, size,
   rotation, location and depth offset to the shared billboard path.
   The smoke publishers follow the reference scene's chimney, projectile
   trail and explosion owners.
   The chimney reads the ambient actor page and uses `smoker::sprites` to
   build the visible cards. Its ordinary alpha draw reuses the archived
   SMOKE2 mesh, UVs, life-dependent RGB tint and 128/255 opacity.
   `tools/bake_smoke_sprites.mjs` prepares `SMKE2` and `SMOKE2` for both
   projected-area profiles at each live grayscale value. The bake caps excess
   green on A4 levels 1–3 and extends the corrected color into fully transparent
   texels for bilinear sampling. The projected smoke and blast paths keep
   Q20 billboard poses through corner assembly and clipping in source
   winding. Each clipped position rounds once before meshlet packing.
   The shared light clipper keeps a 20-bit intersection ratio. It composes
   the affine planes from the active View and recovers three extra distance
   bits from the dot-product remainder for representable crossing spans.
   The ray bias includes the fractional camera eye contribution. Full-view
   smoke and blast cards whose depth offset remains clear of the near clamp
   correct each corner by its own depth before clipping. The center bias
   still supplies the card's sort depth.
   The biased card scale uses a rounded 20-bit division. For non-negative
   numerators below a denominator that fits 27 bits, it consumes four
   quotient bits per iteration. The binary path covers the remaining inputs.
   Consecutive smoke and full-view main blast cards with the same
   reference page share a position grid for up to sixteen faces.
   This logical page follows
   `assets/england/sprite-pages.json`. Each draw binds the appropriate
   resident 256×256 atlas and uses the group's original grid. An unmatched
   smoke variant groups with other unmatched variants on its resident page.
   `bake_sprite_pages.py` regenerates the directory from the archived
   `fx_texture_*.bin` pages, the existing sprite package, and a smoke bake
   made with `bake_smoke_sprites.mjs --reference-colors`. The ENGLAND
   directory identifies the pages from the 2026-11-28 reference's
   `native-final/large-explosion/tankracer-static-assets` build by SHA-256.
   Both source faces
   must resolve to one page. Uniquely matching tiles within one RGBA4444
   quantization step of one texel retain their page. The live draw still
   samples the edge-corrected tiles. Twelve mesh slots serve billboard
   groups in the projected geometry buffer. The original per-card
   templates cover the remaining draws.
   The original map's alpha triangle bounds delimit effect runs in the
   sorted queue. The geometric radius and the billboard's world-XZ
   expansion contribute separately to the side-plane tests. The landed
   parachute contributes its native face depths because its canopy can
   interleave with the boost cards and flame. Each run's clipped billboard
   rectangle selects the profile. An isolated `SMOKE2` card within the
   900-pixel area threshold repeats its two triangles in place when the
   shared 3,600-pixel budget covers both rectangles. The repeated draw uses
   the same SrcOver, depth test and disabled depth write as the first draw.
   Expand camera-facing sprites with the source horizontal basis and matching
   triangle winding. Apply signed depth offsets along the eye ray, with
   sorting based on each triangle's depth before that offset. The native
   draw omits cards behind the 0.03125 near plane after the depth offset.
4. Repeat the five reference views and short live sequences. Check the
   gameplay outputs and RNG against the same replay while comparing the
   rendered color, depth and transparent effect footprints.
   The combined build defaults to `--static-visibility pvs`. Within the
   table's camera coverage, the renderer selects Prepared ranges from the
   route PVS alone. Views outside that coverage use geometric culling.
   Use `--static-visibility precise` on `bench-tankracer-combined` to check
   the reference display distance. This mode tests member bounding spheres
   against the current View and can trim or split Prepared ranges at marked
   draws within the command-list budget.
   Replay startup restores the three flock flight states, bird poses and
   wing model vertices from the player snapshot. The ordinary world update
   then consumes random values from each restored actor's current phase.

The combined renderer resolves deformable scenery through the same component
and mesh slot as collision. The packer links each authored vertex to the
native meshlets that use it. It reserves a distinct writable copy for each
object that can deform, keeping the original draw groups, UVs and materials.
The renderer checks the four-word mesh revision for the recording slot and
re-encodes positions on the native draw's shared grid when it changes. Meshlets
share the draw origin when the rounded bounds fit the packed coordinates
and stay in the signed source range. Race snapshot startup restores these
same vertices and the component's hit and sampling state before it advances
the first recorded update.

The dynamic draw queue stores the source Q12 bases and Q16 translations.
It expands them only when recording World through the existing SDK draw
entry points. The unpacker walks the packed columns and writes one contiguous
row at a time, preserving the signed basis and the full translation words.
Opaque and cutout draws share a recorder with World and linked
row scratch. The alpha recorder merges effects and resumes at each vehicle
shell boundary. The opaque and cutout phases follow the reference export's
back-to-front order by part center. Equal Q16 depths compare the discarded
View dot-product fraction, and exact ties keep publication order. A shared
sorted index keeps blend ordering across transparent models and light triangles. The Prepared map keeps its existing page and
range layout, sizing each page's push area against its original draw count.

Use `check_game_flow.py --host-replay --capture --capture-planes` to
save live RGB565 and D16 in addition to PPM. The camera fixture uses the
same signed position conversion as the rendering branch. Each render input
pairs the native View with its source position and Q12 basis so camera-facing
effects can reuse the same integer projection as the reference.
The ENGLAND slice starting at update 1332 uses six consecutive inputs and
ends at the standard pickup view. Starting at 1387 exercises one more pickup
breaking while other fragments are active.
Qualify the opponent turret and gun poses as well as the player trajectory.
For a continuous host replay, feed the recorded opponent turret yaw before
building that tick's pose, alongside the other recorded opponent controls.
Use `compare_frames.py <workload-capture> <live-capture> --live-frame 0
--near 20 --near-mode union --out <report>` to compare the first live update
with a reference capture.
Add `--region X0 Y0 X1 Y1` to compare a prop or effect over every pixel in
its screen rectangle. The rectangle excludes the right and bottom edges.
RGB and D16 differences have separate pixel budgets and both default to
zero. Use the same replay step and View when choosing the rectangle.

## Fixed-tick effect preparation

The board path advances game time by a fixed 50 ms per tick. The present does
not stage before the second Display frame edge after the frame start, so its
swap collects the third VBlank. Counting edges rather than milliseconds keeps
the frame at three VBlanks while the millisecond counter drifts against the
pixel clock. An overrun delays the next tick and keeps the 50 ms step. Each
effect's authored
update owns its lifetime and RNG calls. Host Replay carries the original
elapsed time.

| Effect | Resident data | Per-view work |
| --- | --- | --- |
| Impact and skid sparks | The current bank already has local scatter and age meshes. A prepared range per mesh can also retain its material and draw commands. | Select the age mesh and publish one World per visible batch. |
| Expanding blast band | Bake the local ring at each reachable age, including its initial radius and the authored seam. The 12 quads fit one meshlet with separate UV edges. | Publish the camera-facing World. Keep face ranges for near-plane clipping and for other transparent geometry that interleaves in depth. |
| FLAME4 | The two local cones already have native faces and style tables. Keep prepared face ranges for each material variant. | Publish the two cone Worlds, then select and sort the visible faces. |
| A_EXP02 and smoke | The sprite shape and the baked tile variants can stay resident. | Select the cell, place and sort the live card, and use the clipping path at the near plane. |
| Random blast rays and shield | Reuse local face templates, baked shield atlases and the tint lookup. | Retain live ray parameters, shield color, visibility and transparent order. |

The expanding band starts at radius 10 and adds 45 units per game
millisecond. The two authored limits are 15,360 and 20,480 units. Over
the three possible birth phases, the larger limit admits 23 distinct
radius pairs, including the initial pair. Its 26 pairs of signed local
coordinates take 104 bytes per shape. Each shape occupies one 128-byte
sector, for 2,944 bytes in the asset. A 40-word directory selects the
sector by exact radius. The combined renderer applies the authored
fixed-point view transform to the selected local shape.
A radius outside the table uses the original projection. Face clipping
and depth ordering run for the current view.

## Frame storage and display cadence

The live renderer acquires the next command buffer while the previous list
runs. The configured CB slot selects its push data, car shadows, HUD grid,
mutable meshlets, projected geometry and active-prop Prepared ring. Static
meshlets, textures, and the CPU clipping and sorting scratch are shared.
The mesh directory used during recording snapshots the chosen physical
sectors in the commands. At startup the renderer validates both copies of each
writable meshlet packet against the mesh's registered storage and packs their
directory entries into short contiguous runs. A slot change copies those runs
into the CPU directory before recording. The renderer updates
the slot's shadow and car meshlets after publishing and sorting live draws.
It then updates the prop Worlds, records the map prefix with its Prepared
ring, and records the dynamic draws. Mesh and HUD caches retain pending
changes until their respective slots next use them.

The two color buffers follow display ownership. After recording the map
prefix, the CPU can retire a completed GPU list and queue its color buffer
while recording the rest of the next list. The frame pacer saves the VBlank
targeted at queue time, including when recording finishes after a later edge.
It queues the flip once the next
VBlank can be at least two edges after the previous flip. If either condition
is still pending, the CPU retires the previous list and queues the flip after
sealing the next list. A late frame can use any subsequent edge, including
the third edge. The CPU submits the sealed list after the display applies
the flip and releases the old scanout reads. The game still advances in fixed
50 ms steps.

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
