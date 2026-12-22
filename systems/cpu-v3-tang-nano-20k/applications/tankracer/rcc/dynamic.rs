//! Immutable models and sampled part records feed the ordinary SDK draw path.
use crate::dsl_rt::*;
mod boot_resources;
mod effects;
mod gpu_api;
mod gpu_board;
mod gpu_layout;
mod gpu_window;
mod static_buffer;
mod live_pose;
mod map_stage;
mod pickup_mesh;
mod playback;
mod prepared_map;
mod race_props;
mod range_map;
mod render_settings;
mod world;
use boot_resources::*;
use effects::Effects;
use gpu_api::*;
use gpu_board::*;
use gpu_layout::gpu_asset_bank_end;
use gpu_window::{gpu_memory_faulted, gpu_window_asset_read, gpu_window_asset_read_row8};
use playback::Playback;
use prepared_map::PreparedMap;
use race_props::RaceProps;
use range_map::RangeMap;
use render_settings::*;
use static_buffer::StaticBuffer;
use world::{DrawSpan, Selection, World};

// Use the wider table for packages with substantially more distinct models.
const MODEL_CACHE_ROWS: u16 = if LIVE_MATERIALS != 0 {
    32
} else if DYN_MODEL_COUNT > 512 {
    256
} else {
    64
};

#[static_buffer]
const MESH_SECTOR_RUNS: StaticBuffer = StaticBuffer::new(
    if LIVE_MESH_SLOT_ROWS == 0 { 128 } else { LIVE_MESH_SLOT_ROWS as usize * 8 }, 128);

fn mesh_sector_runs() -> MeshSectorRuns {
    MeshSectorRuns {
        memory: GpuMemory::from_buffer(MESH_SECTOR_RUNS),
        ranges: LIVE_MESH_RANGES.as_array(),
        range_count: LIVE_MESH_RANGE_COUNT,
        meshlet_count: LIVE_MESH_SLOT_ROWS,
    }
}
const MODEL_CACHE_MASK: u16 = MODEL_CACHE_ROWS - 1;
const MODEL_CACHE_FOLD_SHIFT: u16 = if MODEL_CACHE_ROWS == 64 { 6 } else { 5 };
const LIGHT_PART: u16 = 0x8000;
// Opaque and cutout counts share the bit position used by LIGHT_PART in alpha.
const DEPTH_TINT_RUN: u16 = 0x8000;
const VEHICLE_RANGE: u16 = 2;
const LATE_BEAM: u16 = 4;
const LIVE_TINT: u16 = 0x4000;
pub const LIGHT_TEXTURE_TILE: u16 = 0x2000;
pub const LIGHT_DEPTH_SHIFT: u16 = 1;
pub const TRIANGLE_ALPHA: u16 = 0x8000;
const TILED_SPRITE: u16 = 0x1000;
const SPRITE_PART: u16 = 0x0800;
const CLIPPED_SPRITE: u16 = 0x0400;
const SPRITE_BIAS_MASK: u16 = 0x07f8; // Signed Q5 bias for a projected card.
pub const SPRITE_ORDINARY_ALPHA: u16 = 0x0800; // Publication only; not retained as a draw option.
pub const SPRITE_CLIP: u16 = 0x8000;
pub const SPRITE_VIEW_EDGE: u16 = 0x4000;
pub const SPRITE_NATIVE_BLAST: u16 = 0x2000;
pub const SPRITE_WIDE_POSE: u16 = 0x1000;
pub const SPRITE_LOCAL_CARD: u16 = 4;
const EFFECT_FLAGS: u16 = LIGHT_PART | LIVE_TINT | LIGHT_TEXTURE_TILE
    | TILED_SPRITE | SPRITE_PART | CLIPPED_SPRITE;
pub const NO_SPRITE_TILE: u16 = 65535;
pub const BOOST_GLOW_FIRST_TILE_PAIR: u16 = 256;
// Each owner has a fixed slice. Its visible faces retain authored order for depth ties.
const SHIELD_FACE_FIRST: u16 = 0x3e00;
pub const SHIELD_FACE_WORDS: u16 = 3; // Q16 depth and meshlet index.
const SHIELD_FACE_COUNT: u16 = LIVE_SHIELD_OWNERS * LIVE_SHIELD_SOURCE_FACES;
const SHIELD_FACES_PER_OWNER: u16 = if LIVE_SHIELD_SOURCE_FACES != 0 { LIVE_SHIELD_SOURCE_FACES } else { 1 };
const SHIELD_POSE_WORDS: u16 = 17;
pub const SHELL_PART: u16 = 0x4000;
// The source pose already has nine signed Q12 basis words and six Q16
// translation words. Expand only at the ordinary SDK draw entry point.
const PART_WORDS: u16 = 23;
// Pose union for the resident program. Bit 15 is consumed before legacy poses
// are stored. Particle records retain the same depth and alpha ordering.
const GP_PARTICLE: u16 = 0x8003;
const GP_RAYS: u16 = 0x8007;
// Two 44-word index tables followed by smoke, trail and ray templates.
const PARTICLE_PACKETS: u16 = 88;

const SPRITE_DRAW_CACHE_ROWS: u16 = 8;
const PART_POSE: u16 = 6;
const PART_DEPTH: u16 = 21;
const DEPTH_ORDER_CAPACITY: u16 = 32;
const DEPTH_ORDER_STRIDE: u16 = DEPTH_ORDER_CAPACITY + 1;
const DEPTH_ORDER_STORAGE: u16 = if map_stage::HEAP_WORDS != 0
    && GROUP_SCRATCH_WORDS >= DEPTH_ORDER_CAPACITY { 2 * DEPTH_ORDER_STRIDE } else { 0 };
const ALL_PARTS: u16 = 0;
// Eight racing owners and the finish driver's handoff slot.
const SHELL_WORDS: u16 = 4;
const SHELL_CAPACITY: u16 = 9;

// The sprite catalog owns the consecutive dim/medium linked GLOW rows. Keep the
// original catalog bounds while bypassing general phase dispatch for trails.
pub struct TrailRows {
    rows: Buf<u16, 16>,
    ready: bool,
    radius: fix32,
    far: fix32,
}

impl TrailRows {
    pub fn new(first: u16, fixed_uv: bool) -> Self {
        let mut table = TrailRows {
            rows: Buf::new([0; 16]),
            ready: false,
            radius: fix32::zero(),
            far: fix32::zero(),
        };
        if !fixed_uv || first == 0 || first >= 8191 || first + 1 >= DYN_MODEL_COUNT {
            return table;
        }
        let rows = table.rows.as_array();
        if !gpu_window_asset_read(rows, DYN_MODELS.first_sector, first * 8, 16) { halt(0x7c15); }
        if rows[3u16] == 0 && rows[4u16] == 0 && rows[5u16] == 1
            && rows[11u16] == 0 && rows[12u16] == 0 && rows[13u16] == 1
            && rows[6u16] == rows[14u16] && rows[7u16] == rows[15u16]
        {
            let radius = rows[6u16];
            let distance = rows[7u16];
            table.radius = fix32::from_words(radius << 8, ((radius as i16) >> 8) as u16);
            table.far = fix32::from_words(distance << 8, ((distance as i16) >> 8) as u16) + table.radius;
            if LIVE_RESIDENT {
                // The model rows refer to draw-table word offsets. Resolve both
                // poses once, before replacing the table with sampler and tint.
                let first_draw = rows[2u16];
                let second_draw = rows[10u16];
                let high = unsafe { rows.as_ptr().add(8).as_u16_array() };
                if !gpu_window_asset_read(rows, DYN_DRAWS.first_sector, first_draw, 5)
                    || !gpu_window_asset_read(high, DYN_DRAWS.first_sector, second_draw, 5)
                { halt(0x7c15); }
            }
            table.ready = true;
        }
        table
    }

    pub fn ready(&self) -> bool { self.ready }
}

pub struct Models {
    mesh: Mesh,
    parts: Ptr,
    next_live: u16,
    live_overflow: u16,
    materials: Ptr,
    model_cache: Ptr,
    sprite_draw_rows: Ptr,
    // Each phase stores its count followed by part offsets with the half-color bit.
    phase_parts: Ptr,
    transform: Transform,
    opaque: RenderState,
    cutout: RenderState,
    alpha: RenderState,
    light: RenderState,
    effects: Effects,
    pickup: pickup_mesh::Batch,
    second_slot: bool,
    shell_color: RenderState,
    // Far to near: center depth and the owner's contiguous published part range.
    shells: Ptr,
    shell_count: u16,
    next_alpha: u16,
    beam_head: u16,
}

// Read each axis after the previous frustum plane has accepted the model.
#[inline]
fn view_dot(axis: &Vec4, position: vec4) -> fix32 {
    fdot(vec4::new(axis.x, axis.y, axis.z, axis.w), position)
}

// DYN_DRAWS is immutable. Preserve the row across depth-sorted draws
// and frames while the World and tint are supplied by each instance.
fn sprite_draw_row(cache: Ptr, word: u16) -> Array<u16> {
    let key = ((word >> 1) ^ (word >> 5)) & (SPRITE_DRAW_CACHE_ROWS - 1);
    let mut row = unsafe { cache.add((key * 6) as i16).as_u16_array() };
    if word == 65535 || row[5u16] != word {
        if !gpu_window_asset_read(row, DYN_DRAWS.first_sector, word, 5) {
            halt(0x7c15);
        }
        row[5u16] = word;
    }
    row
}

impl Models {
    pub fn new(mesh: Mesh, transform: Transform) -> Self {
        if LIVE_MESH_SLOT_ROWS != 0 {
            unsafe { mesh.pack_meshlet_sectors(LIVE_MESH_SLOTS, &mesh_sector_runs()) };
        }
        let state = RenderStateDesc::opaque(Lighting::ambient(fix32::one()))
            .with_depth(DepthFunc::LessEqual, true)
            .with_filter(TextureFilter::Trilinear);
        // Immutable model metadata stays hot while the posed parts change.
        // Eight contiguous descriptor words per model, then one tag per row.
        let model_cache = malloc(MODEL_CACHE_ROWS * 9 + DEPTH_ORDER_STORAGE);
        if DEPTH_ORDER_STORAGE != 0 {
            let order = model_cache.add((MODEL_CACHE_ROWS * 9) as i16);
            unsafe {
                order.write(0, 0);
                order.write(DEPTH_ORDER_STRIDE as i16, 0);
            }
        }
        let mut tags = unsafe { model_cache.add((MODEL_CACHE_ROWS * 8) as i16).as_u16_array() };
        let mut index: u16 = 0;
        while index < MODEL_CACHE_ROWS {
            tags[index] = 65535;
            index += 1;
        }
        let mut materials = Ptr::from_addr(0);
        if LIVE_MATERIALS != 0 {
            let extra = if LIVE_RESIDENT { PARTICLE_PACKETS + 3 * PARTICLE_TEMPLATE_WORDS } else { 0 };
            materials = malloc(LIVE_MATERIALS * 3 + extra);
            if LIVE_RESIDENT {
                let tables = unsafe { materials.add((LIVE_MATERIALS * 3) as i16).as_u16_array() };
                let sector = live_particle_tables();
                if !gpu_window_asset_read(tables, sector, 3 * 52, PARTICLE_PACKETS) { halt(0x7d32); }
                let params: Buf<u16, 52> = Buf::new([0; 52]);
                let mut i = 0u16;
                while i < 3 {
                    if !gpu_window_asset_read(params.as_array(), sector, i * 52, 52) { halt(0x7d32); }
                    unsafe {
                        let packet = tables.as_ptr().add((PARTICLE_PACKETS + i * PARTICLE_TEMPLATE_WORDS) as i16);
                        init_particle_template(packet.as_u16_array(), params.as_array());
                    }
                    i += 1;
                }
            }
            init_live_materials(unsafe { materials.as_array::<UnlitMaterial>() });
        }
        if LIVE_PICKUP_STYLE_COUNT != 0
            && (LIVE_ALPHA_WORDS < 1 + DYN_INSTANCES + SHIELD_FACE_COUNT + LIVE_PROJECTED_LIGHT_FACES
                || LIVE_ALPHA_WORDS > 768
                || SHIELD_FACE_COUNT * SHIELD_FACE_WORDS + LIVE_SHIELD_OWNERS * SHIELD_POSE_WORDS
                    > pickup_mesh::SHIELD_ORDER_WORDS)
        {
            halt(0x7c1b);
        }
        let mut opaque = RenderState::new(state);
        opaque.set_lod_bias(SCENE_LOD_BIAS);
        let mut cutout = RenderState::new(state.with_blend(BlendMode::SrcOver));
        cutout.set_lod_bias(SCENE_LOD_BIAS);
        let mut shell_color = RenderState::new(
            state.with_depth(EFFECT_DEPTH, EFFECT_DEPTH_WRITE).with_blend(EFFECT_BLEND),
        );
        shell_color.set_lod_bias(SCENE_LOD_BIAS);
        Self {
            materials,
            mesh,
            model_cache,
            next_live: 0,
            live_overflow: 0,
            parts: malloc(DYN_INSTANCES * PART_WORDS),
            phase_parts: if LIVE_PICKUP_STYLE_COUNT != 0 {
                malloc(2 * (DYN_INSTANCES + 1))
            } else {
                malloc(3 * (DYN_INSTANCES + 1))
            },
            effects: Effects::new(),
            pickup: pickup_mesh::Batch::new(),
            second_slot: false,
            transform,
            opaque,
            cutout,
            alpha: RenderState::new(
                state
                    .with_depth(EFFECT_DEPTH, EFFECT_DEPTH_WRITE)
                    .with_blend(EFFECT_BLEND),
            ),
            light: RenderState::new(
                state
                    .with_depth(EFFECT_DEPTH, EFFECT_DEPTH_WRITE)
                    .with_blend(EFFECT_BLEND)
                    .with_filter(TextureFilter::Bilinear),
            ),
            shell_color,
            shells: if LIVE_MATERIALS != 0 {
                malloc(SHELL_CAPACITY * SHELL_WORDS)
            } else {
                Ptr::from_addr(0)
            },
            shell_count: 0,
            next_alpha: 1,
            beam_head: 0,
            sprite_draw_rows: {
                let ptr = malloc(SPRITE_DRAW_CACHE_ROWS * 6);
                let mut cache = unsafe { ptr.as_u16_array() };
                let mut row = 0u16;
                while row < SPRITE_DRAW_CACHE_ROWS {
                    cache[row * 6 + 5] = 65535;
                    row += 1;
                }
                ptr
            },
        }
    }

    fn begin_frame(&mut self, frame: u16, camera: CameraPtr) {
        let directory: Buf<u16, 2> = Buf::new([0; 2]);
        let index = directory.as_array();
        if !gpu_window_asset_read(index, DYN_FRAME_INDEX.first_sector, frame * 2, 2) {
            halt(0x7c13);
        }
        let part_count = index[1u16];
        self.clear();
        if part_count > DYN_INSTANCES {
            halt(0x7c14);
        }
        if part_count == 0 {
            return;
        }
        let asset = DYN_FRAME_BLOCKS[frame >> 5];
        let word = index[0u16];
        let span = part_count * 16;
        let bank_end = gpu_asset_bank_end(asset.first_sector);
        let first_sector = word >> 6;
        if gpu_memory_faulted()
            || word & 15 != 0
            || span - 1 > 65535 - word
            || bank_end == 0
            || asset.sector_count > bank_end - asset.first_sector
            || first_sector >= asset.sector_count
            || ((word & 63) + (span - 1)) >> 6 >= asset.sector_count - first_sector
        {
            halt(0x7c10);
        }
        let view = camera.view();
        let saved = read_dseg_page(3);
        let mut mapped = saved;
        let mut first: u16 = 0;
        while first < part_count {
            let at = word + first * 16;
            let sector = asset.first_sector + (at >> 6);
            let page = sector >> 8;
            let offset = ((sector & 255) << 6) | (at & 63);
            let mut count = (16384 - offset) >> 4;
            if count > part_count - first {
                count = part_count - first;
            }
            if mapped != page {
                unsafe { write_dseg_page(3, page) };
                if read_dseg_page(3) != page {
                    halt(0x7c10);
                }
                mapped = page;
            }
            // The nested model-cache read restores this same aperture.
            let input = Ptr::from_addr(0xc000 | offset);
            let mut item: u16 = 0;
            while item < count {
                let rows = unsafe { input.add((item * 16) as i16).as_u16_array() };
                let accepted = self.publish(rows, first + item, &view, 0);
                item += 1;
            }
            first += count;
        }
        if mapped != saved {
            unsafe { write_dseg_page(3, saved) };
            if read_dseg_page(3) != saved {
                halt(0x7c10);
            }
        }
    }

    #[inline]
    fn alpha_parts(&self) -> Array<u16> {
        if LIVE_PICKUP_STYLE_COUNT != 0 {
            return pickup_mesh::ordered_parts();
        }
        let first = self.phase_parts.add((2 * (DYN_INSTANCES + 1)) as i16);
        unsafe { first.as_u16_array() }
    }

    pub fn clear(&mut self) {
        let mut visible = unsafe { self.phase_parts.as_u16_array() };
        let stride = DYN_INSTANCES + 1;
        self.next_live = 0;
        self.live_overflow = 0;
        self.pickup.clear();
        self.shell_count = 0;
        self.next_alpha = 1;
        self.beam_head = 0;
        visible[0u16] = 0;
        visible[stride] = 0;
        let saved = pickup_mesh::bind_order();
        let mut alpha = self.alpha_parts();
        alpha[0u16] = 0;
        pickup_mesh::restore(saved);
    }

    pub fn select_recording_slot(&mut self, second: bool) {
        if (self.second_slot as u16) != second as u16 {
            if LIVE_MESH_SLOT_ROWS != 0 {
                unsafe { self.mesh.select_meshlet_sectors(&mesh_sector_runs(), second) };
            }
            self.pickup.select_slot(second);
            self.second_slot = second;
        }
    }

    pub fn second_recording_slot(&self) -> bool {
        self.second_slot
    }

    #[inline]
    fn append_alpha(&self, part: u16) {
        let saved = pickup_mesh::bind_order();
        self.append_bound_alpha(part);
        pickup_mesh::restore(saved);
    }

    #[inline]
    fn append_bound_alpha(&self, part: u16) {
        let mut parts = self.alpha_parts();
        let next = parts[0u16] + 1;
        parts[next] = part;
        parts[0u16] = next;
    }

    fn publish_position(
        &mut self,
        token: u16,
        point: vec3,
        item: u16,
        view: &Mat3x4,
        flags: u16,
    ) -> u16 {
        if token == 65535 {
            return 65535;
        }
        let cache = self.model_cache;
        let id = token & 16383;
        if id >= DYN_MODEL_COUNT {
            halt(0x7c11);
        }
        let hash = if LIVE_MATERIALS != 0 {
            // Live model IDs cluster in adjacent variants. Fold higher ID bits
            // into the same 32 slots without reserving extra render-heap space.
            (id * 29) ^ (id >> 6)
        } else {
            id ^ (id >> MODEL_CACHE_FOLD_SHIFT)
        };
        let key = hash & MODEL_CACHE_MASK;
        let model = unsafe { cache.add((key * 8) as i16).as_u16_array() };
        let mut tags = unsafe { cache.add((MODEL_CACHE_ROWS * 8) as i16).as_u16_array() };
        if tags[key] != id {
            if !gpu_window_asset_read_row8(model, DYN_MODELS.first_sector, id) {
                halt(0x7c15);
            }
            tags[key] = id;
        }
        let radius_q8 = model[6u16];
        let distance_q8 = model[7u16];
        let radius = fix32::from_words(radius_q8 << 8, ((radius_q8 as i16) >> 8) as u16);
        let distance = if flags & VEHICLE_RANGE != 0 {
            fix32::from_words(MAP_FAR_LOW, MAP_FAR_HIGH)
        } else {
            fix32::from_words(distance_q8 << 8, ((distance_q8 as i16) >> 8) as u16)
        };
        // The homogeneous lane adds an exact Q16 multiple before FDOT narrows.
        let axes = unsafe { addr_of(&view.row0.x).as_u16_array() };
        let position = vec4::new(point.x(), point.y(), point.z(), fix32::one());
        let z = -fdot(vec4::load_words(axes, 16), position);
        if z > -radius
            && z < distance + radius
            && fdot(vec4::load_words(axes, 0), position).abs() < z * fix!(0.8) + radius
            && fdot(vec4::load_words(axes, 8), position).abs() < z * fix!(0.5) + radius
        {
            return self.publish_visible(model, token, item, flags, z);
        }
        65535
    }

    fn publish_visible(
        &mut self,
        model: Array<u16>,
        token: u16,
        item: u16,
        flags: u16,
        depth: fix32,
    ) -> u16 {
        let needed = 1 + (flags & 1);
        if item + needed > DYN_INSTANCES {
            self.live_overflow += needed;
            return 65535;
        }
        let at = item * PART_WORDS;
        let row = self.parts.add(at as i16);
        let mut record = unsafe { row.as_u16_array() };
        let mut visible = unsafe { self.phase_parts.as_u16_array() };
        record[0u16] = model[0u16];
        record[1u16] = model[1u16];
        record[2u16] = model[2u16];
        let opaque = model[3u16];
        let cutout = model[4u16];
        let alpha = model[5u16];
        record[3u16] = opaque;
        record[4u16] = cutout;
        record[5u16] = alpha | (flags & LIGHT_PART);
        let mut part = at | (token & 0x8000);
        if flags & VEHICLE_RANGE != 0 {
            part |= token & SHELL_PART;
        }
        if opaque != 0 {
            let n = visible[0u16] + 1;
            visible[n] = part;
            visible[0u16] = n;
        }
        if cutout != 0 {
            let n = visible[DYN_INSTANCES + 1] + 1;
            visible[DYN_INSTANCES + 1 + n] = part;
            visible[DYN_INSTANCES + 1] = n;
        }
        if flags & LATE_BEAM != 0 {
            // The packed beam has only alpha draws, so its unused cutout offset can link the late pass.
            record[1u16] = self.beam_head;
            self.beam_head = at + 1;
        } else if alpha != 0 {
            self.append_alpha(part);
        }
        fix32::store_words(record, PART_DEPTH, depth);
        at + PART_POSE
    }

    #[inline]
    fn publish(&mut self, rows: Array<u16>, item: u16, view: &Mat3x4, flags: u16) -> bool {
        let token = rows[0u16];
        if token == 65535 {
            return false;
        }
        let pose = self.publish_position(token, vec3::load_words(rows, 10), item, view, flags);
        if pose == 65535 {
            return false;
        }
        self.store_sampled_pose(pose, rows);
        true
    }

    #[inline]
    fn store_sampled_pose(&self, pose: u16, rows: Array<u16>) {
        // Nine Q12 basis words followed by three Q16 translation pairs.
        let mut records = unsafe { self.parts.as_u16_array() };
        vec3::store_words(records, pose, vec3::load_words(rows, 1));
        vec3::store_words(records, pose + 6, vec3::load_words(rows, 7));
        fix32::store_words(records, pose + 12, fix32::load_words(rows, 13));
        records[pose + 14] = rows[15u16];
    }

    pub fn publish_live(&mut self, rows: Array<u16>, view: &Mat3x4) {
        if self.publish(rows, self.next_live, view, 0) {
            self.next_live += 1;
        }
    }

    pub fn publish_light_model(&mut self, rows: Array<u16>, view: &Mat3x4) {
        if self.publish(rows, self.next_live, view, LIGHT_PART) {
            self.next_live += 1;
        }
    }

    pub fn publish_live_columns(&mut self, source: Array<u16>, basis: u16, translation: u16,
                                token: u16, view: &Mat3x4) {
        self.publish_live_columns_at(source, basis, live_pose::part_position(source, translation), token, view);
    }

    #[inline]
    pub fn publish_live_columns_at(&mut self, source: Array<u16>, basis: u16, point: vec3,
                                   token: u16, view: &Mat3x4) {
        let pose = self.publish_position(token, point, self.next_live, view, 0);
        self.finish_columns(source, basis, point, pose);
    }

    pub fn publish_ufo_beam(&mut self, source: Array<u16>, basis: u16, view: &Mat3x4) {
        let point = live_pose::part_position(source, 2);
        let pose = self.publish_position(LIVE_UFO_BEAM, point, self.next_live, view, LATE_BEAM);
        self.finish_columns(source, basis, point, pose);
    }

    // Tracks need the published index for phase selection after the finish handoff.
    #[inline(never)]
    pub fn publish_vehicle_part(&mut self, source: Array<u16>, token: u16, view: &Mat3x4) -> u16 {
        let item = self.next_live;
        let point = live_pose::part_position(source, 18);
        let pose = self.publish_position(token, point, item, view, VEHICLE_RANGE);
        self.finish_columns(source, 0, point, pose);
        if pose == 65535 { 65535 } else { item }
    }

    #[inline]
    fn finish_columns(&mut self, source: Array<u16>, basis: u16, point: vec3, pose: u16) {
        if pose != 65535 {
            let mut records = unsafe { self.parts.as_u16_array() };
            // Source columns are widened Q12; the published pose keeps their low words.
            records[pose] = source[basis];
            records[pose + 1] = source[basis + 2];
            records[pose + 2] = source[basis + 4];
            records[pose + 3] = source[basis + 6];
            records[pose + 4] = source[basis + 8];
            records[pose + 5] = source[basis + 10];
            records[pose + 6] = source[basis + 12];
            records[pose + 7] = source[basis + 14];
            records[pose + 8] = source[basis + 16];
            vec3::store_words(records, pose + 9, point);
            self.next_live += 1;
        }
    }

    pub fn select_track_draw(&mut self, part: u16, offset: u16) {
        let mut records = unsafe { self.parts.as_u16_array() };
        let at = part * PART_WORDS;
        records[at] += offset;
        records[at + 1] += offset;
        records[at + 2] += offset;
    }

    pub fn part_count(&self) -> u16 {
        self.next_live
    }

    pub fn add_vehicle_shell(&mut self, first: u16, center: vec3, view: &Mat3x4) {
        if first == self.next_live {
            return;
        }
        if self.shell_count >= SHELL_CAPACITY {
            halt(0x7c11);
        }
        let p = vec4::new(center.x(), center.y(), center.z(), fix32::one());
        let depth = -view_dot(&view.row2, p);
        let mut rows = unsafe { self.shells.as_u16_array() };
        let mut at = self.shell_count * SHELL_WORDS;
        while at != 0 {
            let prev = at - SHELL_WORDS;
            if fix32::load_words(rows, prev) >= depth {
                break;
            }
            rows[at] = rows[prev];
            rows[at + 1] = rows[prev + 1];
            rows[at + 2] = rows[prev + 2];
            rows[at + 3] = rows[prev + 3];
            at = prev;
        }
        fix32::store_words(rows, at, depth);
        rows[at + 2] = first * PART_WORDS;
        rows[at + 3] = self.next_live * PART_WORDS;
        self.shell_count += 1;
    }

    pub fn publish_shield(&mut self, owner: u16, rows: Array<u16>, faces: Array<u16>, count: u16, tint: fix32) {
        let saved = pickup_mesh::bind_order();
        let pose = SHIELD_FACE_COUNT * SHIELD_FACE_WORDS + owner * SHIELD_POSE_WORDS;
        let mut shield = pickup_mesh::shield_order();
        vec3::store_words(shield, pose, vec3::load_words(rows, 1));
        vec3::store_words(shield, pose + 6, vec3::load_words(rows, 7));
        fix32::store_words(shield, pose + 12, fix32::load_words(rows, 13));
        shield[pose + 14] = rows[15u16];
        fix32::store_words(shield, pose + 15, tint);

        let mut visible = self.alpha_parts();
        let next = visible[0u16] + 1;
        let first = owner * LIVE_SHIELD_SOURCE_FACES;
        let mut face = 0u16;
        while face < count {
            let from = face * SHIELD_FACE_WORDS;
            let to = (first + face) * SHIELD_FACE_WORDS;
            fix32::store_words(shield, to, fix32::load_words(faces, from));
            shield[to + 2] = faces[from + 2];
            visible[next + face] = SHIELD_FACE_FIRST + first + face;
            face += 1;
        }
        visible[0u16] += face;
        pickup_mesh::restore(saved);
    }

    pub fn trail_start(&self) -> u16 { self.next_live }

    pub fn trail_pose(&mut self, table: &TrailRows, shade: u16, center: vec3, view: &Mat3x4) -> Ptr {
        let axes = unsafe { addr_of(&view.row0.x).as_u16_array() };
        let z = -fdot(vec3::load_words(axes, 16), center) - view.row2.w;
        let radius = table.radius;
        if !(z > -radius && z < table.far) { return Ptr::from_addr(0); }
        let x = fdot(vec3::load_words(axes, 0), center) + view.row0.w;
        if x.abs() >= z * fix!(0.8) + radius { return Ptr::from_addr(0); }
        let y = fdot(vec3::load_words(axes, 8), center) + view.row1.w;
        if y.abs() >= z * fix!(0.5) + radius {
            return Ptr::from_addr(0);
        }
        if self.next_live >= DYN_INSTANCES {
            self.live_overflow += 1;
            return Ptr::from_addr(0);
        }
        let mut records = unsafe { self.parts.as_u16_array() };
        let at = self.next_live * PART_WORDS;
        let offset = shade * 8;
        let rows = table.rows.as_array();
        records[at] = rows[offset];
        records[at + 1] = if LIVE_RESIDENT { GP_PARTICLE } else { 0 };
        records[at + 2] = rows[offset + 2];
        records[at + 3] = 0;
        records[at + 4] = 0;
        let clip = if z < render_settings::EFFECT_NEAR_DEPTH { CLIPPED_SPRITE } else { 0 };
        records[at + 5] = 1 | LIGHT_PART | SPRITE_PART | clip;
        fix32::store_words(records, at + PART_DEPTH, z);
        if LIVE_RESIDENT {
            records[at] = NO_SPRITE_TILE;
            records[at + 3] = rows[offset + 4];
            fix32::store_words(records, at + PART_POSE + 4, x);
            fix32::store_words(records, at + PART_POSE + 8, y);
            fix32::store_words(records, at + PART_POSE + 12, z);
        } else {
            vec3::store_words(records, at + PART_POSE + 9, center);
        }
        self.next_live += 1;
        self.parts.add((at + PART_POSE) as i16)
    }

    pub fn append_alpha_range(&self, first: u16) {
        if first == self.next_live { return; }
        // Effects and the alpha list borrow different DSEG3 mappings.
        // Append consecutive reserved offsets before any fallback publishes.
        let saved = pickup_mesh::bind_order();
        let mut parts = self.alpha_parts();
        let mut next = parts[0u16] + 1;
        let mut at = first * PART_WORDS;
        let tail = self.next_live * PART_WORDS;
        while at < tail {
            parts[next] = at;
            next += 1;
            at += PART_WORDS;
        }
        parts[0u16] = next - 1;
        pickup_mesh::restore(saved);
    }

    // Local cards with the model's own texture need only two World columns.
    pub fn flat_sprite_pose(&mut self, token: u16, center: vec3, view: &Mat3x4, light: bool) -> Ptr {
        let flags = if light { LIGHT_PART } else { 0 };
        let pose = self.publish_position(token, center, self.next_live, view, flags);
        if pose == 65535 { return Ptr::from_addr(0); }
        let mut records = unsafe { self.parts.as_u16_array() };
        let at = pose - PART_POSE;
        records[at + 1] = 0;
        records[at + 5] |= SPRITE_PART;
        if fix32::load_words(records, at + PART_DEPTH) < render_settings::EFFECT_NEAR_DEPTH {
            records[at + 5] |= CLIPPED_SPRITE;
        }
        vec3::store_words(records, pose + 9, center);
        self.next_live += 1;
        self.parts.add(pose as i16)
    }

    pub fn flat_tinted_sprite_pose(
        &mut self, token: u16, center: vec3, view: &Mat3x4, light: bool, tint: fix32,
    ) -> Ptr {
        let position = self.flat_sprite_pose(token, center, view, light);
        if position.addr() != 0 {
            let at = position.addr() - self.parts.addr() - PART_POSE;
            self.store_sprite_tint(at, tint);
        }
        position
    }

    fn store_sprite_tint(&self, part: u16, tint: fix32) {
        let mut records = unsafe { self.parts.as_u16_array() };
        // Alpha-only cards have no opaque offset or cutout count.
        records[part] = tint.lo_bits();
        records[part + 4] = tint.hi_bits();
        records[part + 5] |= LIVE_TINT;
    }

    // The linked tiled sprite has one alpha row and fixed view bounds.
    // The caller finishes the returned pose before reserving another draw.
    pub fn reserve_smoke_sprite(&mut self, center: vec3, z: fix32, view: &Mat3x4, deferred: bool) -> u16 {
        let word = LIVE_TILED_SPRITE_DRAW_WORD;
        if word == 65535 { return 65535; }
        let axes = unsafe { addr_of(&view.row0.x).as_u16_array() };
        let radius = fix!(1.75);
        if !(z > -radius && z < fix!(65.75)) { return 65535; }
        let x = fdot(vec3::load_words(axes, 0), center) + view.row0.w;
        if x.abs() >= z * fix!(0.8) + radius { return 65535; }
        let y = fdot(vec3::load_words(axes, 8), center) + view.row1.w;
        if y.abs() >= z * fix!(0.5) + radius { return 65535; }
        if self.next_live >= DYN_INSTANCES {
            self.live_overflow += 1;
            return 65535;
        }
        let mut records = unsafe { self.parts.as_u16_array() };
        let at = self.next_live * PART_WORDS;
        if LIVE_RESIDENT {
            fix32::store_words(records, at + PART_POSE + 4, x);
            fix32::store_words(records, at + PART_POSE + 8, y);
        } else {
            records[at] = word;
            records[at + 2] = word;
            records[at + 4] = 0;
        }
        records[at + 5] = LIGHT_PART | 1;
        if !deferred {
            self.append_alpha(at);
        }
        fix32::store_words(records, at + PART_DEPTH, z);
        at + PART_POSE
    }

    pub fn finish_sprite(
        &mut self, pose: u16, rows: Array<u16>, correction: fix32, texture_pair: u16, face: u16,
    ) {
        self.store_sampled_pose(pose, rows);
        let tail = if face & SPRITE_WIDE_POSE != 0 { rows[16u16] } else { 0 };
        self.finish_sprite_pose(pose, correction, texture_pair, face, tail);
    }

    // A successful reserve returns the start of the 15-word pose.
    #[inline]
    pub fn sprite_pose_ptr(&self, pose: u16) -> Ptr {
        self.parts.add(pose as i16)
    }

    // Sort the whole coplanar burst once. Four following slots hold twelve
    // independent (half-width, half-span, sin/cos) records of six words each.
    pub fn reserve_rays(&mut self, tile: u16, x: fix32, y: fix32, z: fix32) -> Ptr {
        if self.next_live + 5 > DYN_INSTANCES { return Ptr::from_addr(0); }
        let at = self.next_live * PART_WORDS;
        let mut records = unsafe { self.parts.as_u16_array() };
        records[at] = tile;
        records[at + 1] = GP_RAYS;
        records[at + 2] = LIVE_RAY_MATERIAL;
        records[at + 3] = 65535;
        records[at + 4] = 0;
        records[at + 5] = LIGHT_PART | SPRITE_PART | 1;
        fix32::store_words(records, at + PART_POSE, x);
        fix32::store_words(records, at + PART_POSE + 2, y);
        fix32::store_words(records, at + PART_DEPTH, z);
        self.append_alpha(at);
        self.next_live += 5;
        self.parts.add((at + PART_WORDS) as i16)
    }

    pub fn finish_smoke_quad(&mut self, pose: u16, tile: u16, depth: fix32, correction: fix32) {
        let mut records = unsafe { self.parts.as_u16_array() };
        let at = pose - PART_POSE;
        records[at] = tile;
        records[at+1] = GP_PARTICLE;
        records[at+2] = LIVE_SMOKE_MATERIAL_FIRST;
        records[at+3] = 65535;
        records[at+5] |= SPRITE_PART;
        if depth < render_settings::EFFECT_NEAR_DEPTH { records[at+5] |= CLIPPED_SPRITE; }
        fix32::store_words(records, pose+12, depth);
        fix32::store_words(records, at+PART_DEPTH, fix32::load_words(records, at+PART_DEPTH) + correction);
        self.next_live += 1;
    }

    pub fn finish_sprite_pose(
        &mut self, pose: u16, correction: fix32, texture_pair: u16, face: u16, tail: u16,
    ) {
        let mut records = unsafe { self.parts.as_u16_array() };
        let at = pose - PART_POSE;
        if correction != fix32::zero() {
            let depth = at + PART_DEPTH;
            fix32::store_words(records, depth, fix32::load_words(records, depth) + correction);
        }
        records[at + 5] |= SPRITE_PART;
        // Sprites have no cutout draws. Zero selects the entire card.
        records[at + 1] = face & (3 | SPRITE_LOCAL_CARD | SPRITE_BIAS_MASK | SPRITE_VIEW_EDGE | SPRITE_NATIVE_BLAST | SPRITE_WIDE_POSE);
        if face & SPRITE_WIDE_POSE != 0 {
            // Projected billboards have no opaque phase.
            records[at + 3] = tail;
        }
        if face & SPRITE_CLIP != 0 {
            records[at + 5] |= CLIPPED_SPRITE;
        }
        if texture_pair != NO_SPRITE_TILE {
            records[at + 5] |= TILED_SPRITE;
            records[at] = texture_pair;
        }
        self.next_live += 1;
    }

    pub fn publish_sprite(
        &mut self, rows: Array<u16>, view: &Mat3x4, correction: fix32,
        texture_pair: u16, face: u16,
    ) {
        let token = rows[0u16];
        if token == 65535 { return; }
        let flags = if face & SPRITE_ORDINARY_ALPHA == 0 { LIGHT_PART } else { 0 };
        let pose = self.publish_position(token, vec3::load_words(rows, 10), self.next_live, view, flags);
        if pose != 65535 {
            self.finish_sprite(pose, rows, correction, texture_pair, face);
        }
    }

    pub fn publish_tinted_sprite(
        &mut self, rows: Array<u16>, view: &Mat3x4, correction: fix32, face: u16, tint: fix32,
    ) {
        let flags = if face & SPRITE_ORDINARY_ALPHA == 0 { LIGHT_PART } else { 0 };
        let center = vec3::load_words(rows, 10);
        let pose = self.publish_position(rows[0u16], center, self.next_live, view, flags);
        if pose != 65535 {
            self.finish_sprite(pose, rows, correction, NO_SPRITE_TILE, face);
            self.store_sprite_tint(pose - PART_POSE, tint);
        }
    }

    // A quad's two templates use the same anchor and bounds. Reserve both
    // slots when the first triangle passes visibility.
    pub fn publish_effect_triangle(
        &mut self, rows: Array<u16>, view: &Mat3x4, paint: fix32, flags: u16, depth: fix32,
    ) -> bool {
        let fraction = (flags >> LIGHT_DEPTH_SHIFT) & 1023;
        if LIVE_PICKUP_STYLE_COUNT != 0 && rows[0u16] == LIVE_PICKUP_LIGHT {
            if self.pickup.sources + 1 + (flags & 1) > LIVE_PROJECTED_LIGHT_FACES {
                halt(0x7c1b);
            }
            let saved = pickup_mesh::bind_order();
            let part = self.pickup.publish_bound(rows, paint.lo_bits(), depth, fraction);
            self.append_bound_alpha(part);
            pickup_mesh::restore(saved);
            return true;
        }
        let light = if flags & TRIANGLE_ALPHA == 0 { LIGHT_PART } else { 0 };
        let next = self.next_live;
        if !self.publish(rows, next, view, light | (flags & 1)) {
            return false;
        }
        let mut records = unsafe { self.parts.as_u16_array() };
        let at = next * PART_WORDS;
        // Only the alpha phase is present. Reuse the first two draw offsets.
        if records[at + 3] != 0 || records[at + 4] != 0 || records[at + 5] != (light | 1) {
            halt(0x7c18);
        }
        records[at] = paint.lo_bits();
        records[at + 1] = paint.hi_bits();
        // The alpha list owns this triangle. Its cutout count is unused.
        records[at + 4] = fraction;
        records[at + 5] |= if flags & LIGHT_TEXTURE_TILE != 0 { LIGHT_TEXTURE_TILE } else { LIVE_TINT };
        fix32::store_words(records, at + PART_DEPTH, depth);
        self.next_live = next + 1;
        true
    }

    pub fn publish_clipped_band(&mut self, points: Array<u16>, metadata: Array<u16>) {
        if self.pickup.sources + pickup_mesh::BAND_FACE_COUNT > LIVE_PROJECTED_LIGHT_FACES {
            halt(0x7c1b);
        }
        let saved = pickup_mesh::bind_order();
        let alpha = self.alpha_parts();
        self.pickup.publish_clipped_band_bound(points, metadata, alpha);
        pickup_mesh::restore(saved);
    }

    pub fn live_overflow(&self) -> u16 {
        self.live_overflow
    }

    pub fn sort_live_depth_writers(&self, view: &Mat3x4) {
        let records = unsafe { self.parts.as_u16_array() };
        let stride = DYN_INSTANCES + 1;
        let mut start = 0u16;
        while start <= stride {
            let phase = self.phase_parts.add(start as i16);
            let mut parts = unsafe { phase.as_u16_array() };
            let count = parts[0u16];
            if DEPTH_ORDER_STORAGE != 0 && count >= 12 && count <= DEPTH_ORDER_CAPACITY {
                let order_word = MODEL_CACHE_ROWS * 9
                    + if start == 0 { 0 } else { DEPTH_ORDER_STRIDE };
                let order = self.model_cache.add(order_word as i16);
                sort_depth_order(records, parts, view, order, count);
                start += stride;
                continue;
            }
            let mut item = 2u16;
            while item <= count {
                let part = parts[item];
                let at = part & 0x3fff;
                let lo = records[at + PART_DEPTH];
                let hi = records[at + PART_DEPTH + 1] as i16;
                if depth_writer_precedes(records, parts[item - 1], at, lo, hi, view) {
                    item += 1;
                    continue;
                }
                // Locate the stable insertion boundary before moving IDs.
                let mut first = 1u16;
                let mut end = item - 1;
                while first < end {
                    let mid = (first + end) >> 1;
                    if depth_writer_precedes(records, parts[mid], at, lo, hi, view) {
                        first = mid + 1;
                    } else {
                        end = mid;
                    }
                }
                let mut slot = item;
                while slot - first >= 8 {
                    slot -= 8;
                    let ids = vec4::load_words(parts, slot);
                    vec4::store_words(parts, slot + 1, ids);
                }
                while slot > first {
                    parts[slot] = parts[slot - 1];
                    slot -= 1;
                }
                parts[slot] = part;
                item += 1;
            }
            start += stride;
        }
    }

    pub fn sort_live_alpha(&self, view: &Mat3x4) {
        let saved = pickup_mesh::bind_order();
        if self.pickup.sources != 0 || (LIVE_PICKUP_STYLE_COUNT != 0 && FX_ENABLED == 0) {
            self.pickup.begin(view);
        }
        let records = unsafe { self.parts.as_u16_array() };
        let shield = pickup_mesh::shield_order();
        let visible = self.alpha_parts();
        let count = visible[0u16];
        let scratch = map_stage::groups_scratch();
        if count > 1 && count <= GROUP_SCRATCH_WORDS / 4 && scratch.addr() != 0 {
            sort_cached_alpha(records, shield, visible, unsafe { scratch.as_u16_array() }, count);
        } else if count > 1 {
            sort_alpha_parts(records, shield, visible, count);
        }
        pickup_mesh::restore(saved);
    }

    fn record_beams(&mut self, pass: &mut Pass, camera: CameraPtr) {
        if self.beam_head == 0 {
            return;
        }
        pass.set_camera(camera);
        pass.set_state(self.alpha.ptr());
        let records = unsafe { self.parts.as_u16_array() };
        let materials = unsafe { self.materials.as_array::<UnlitMaterial>() };
        let world: Buf<u16, 24> = Buf::new([0; 24]);
        let position = world.as_array();
        let mut next = self.beam_head;
        while next != 0 {
            let at = next - 1;
            expand_world(position, records, at + PART_POSE);
            let world = self.transform.ptr();
            world.set_unlit_world(position);
            let mesh = self.mesh.ptr();
            let mut word = records[at + 2];
            let mut remaining = records[at + 5];
            while remaining != 0 {
                let count = if remaining > 8 { 8 } else { remaining };
                let batch = UnlitAssetDraws {
                    asset: DYN_DRAWS, word, count, half_color: false,
                };
                unsafe {
                    pass.draw_unlit_asset_batch(world, mesh, materials, &batch);
                }
                remaining -= count;
                word += count * 5;
            }
            next = records[at + 1];
        }
    }

    // Opaque and cutout draws have no billboard or alpha-merge scratch.
    // The same sorted phase lists and material rows feed the recording path.
    fn record_depth_writers(&mut self, pass: &mut Pass, phase: u16, camera: CameraPtr, filter: u16) {
        let shell_color = filter != ALL_PARTS;
        pass.set_camera(camera);
        let mut state = self.opaque.ptr();
        if phase == 1 {
            state = self.cutout.ptr();
        }
        if shell_color {
            state = self.shell_color.ptr();
        }
        pass.set_state(state);
        let materials = if LIVE_MATERIALS != 0 {
            unsafe { self.materials.as_array::<UnlitMaterial>() }
        } else {
            dynamic_materials()
        };
        let saved = read_dseg_page(3);
        let start = self.phase_parts.add((phase * (DYN_INSTANCES + 1)) as i16);
        let visible = unsafe { start.as_u16_array() };
        let records = unsafe { self.parts.as_u16_array() };
        let count_visible = visible[0u16];
        let mut linked =
            unsafe { pass.linked_unlit_assets(&mut self.transform, &self.mesh) };
        let raw_world: Buf<u16, 24> = Buf::new([0; 24]);
        let fallback = raw_world.as_array();
        let mut batch = UnlitAssetDraws {
            asset: DYN_DRAWS,
            word: 0,
            count: 0,
            half_color: false,
        };
        let mut shell_first = 0u16;
        let mut shell_end = 0u16;
        if shell_color {
            let shell = unsafe { self.shells.as_u16_array() };
            let row = (filter - 1) * SHELL_WORDS;
            shell_first = shell[row + 2];
            shell_end = shell[row + 3];
        }
        let mut item = 1u16;
        while item <= count_visible {
            let part = visible[item];
            item += 1;
            let at = part & 0x3fff;
            if shell_color {
                if at < shell_first || at >= shell_end { continue; }
            } else if part & SHELL_PART != 0 {
                continue;
            }
            let word = records[at + phase];
            let draw_count = records[at + phase + 3];
            let count = draw_count & !EFFECT_FLAGS;
            let half = part & 0x8000 != 0;
            let position = if shell_color {
                fallback
            } else {
                unsafe { linked.position_words(fallback) }
            };
            expand_world(position, records, at + PART_POSE);
            batch.word = word;
            batch.count = count;
            batch.half_color = half;
            if shell_color {
                self.record_shell_draws(pass, materials, position, &batch);
            } else {
                let mut word = batch.word;
                let mut pending = batch.count;
                while pending != 0 {
                    let chunk = if pending > 8 { 8 } else { pending };
                    batch.word = word;
                    batch.count = chunk;
                    // The linked draw ranges and their material indices were validated.
                    if draw_count & DEPTH_TINT_RUN != 0 {
                        unsafe { linked.draw_tint_run(materials, &batch, position) };
                    } else {
                        unsafe { linked.draw(materials, &batch, position) };
                    }
                    word += chunk * 5;
                    pending -= chunk;
                }
            }
        }
        pickup_mesh::restore(saved);
    }

    fn record_shell_draws(
        &mut self, pass: &mut Pass, materials: Array<UnlitMaterial>, position: Array<u16>,
        batch: &UnlitAssetDraws,
    ) {
        let mut word = batch.word;
        unsafe { self.transform.set_unlit_world(position) };
        // One position per part. Keep the linked material order and adjust
        // opacity in a local batch, without changing the immutable draw asset.
        let data: Buf<u16, 40> = Buf::new([0; 40]);
        let mut rows = data.as_array();
        let mut remaining = batch.count;
        while remaining != 0 {
            let count = if remaining > 8 { 8 } else { remaining };
            let words = count * 5;
            if !gpu_window_asset_read(rows, DYN_DRAWS.first_sector, word, words) {
                halt(0x7c15);
            }
            let mut at = 0u16;
            while at < words {
                let ba = rows[at + 4];
                let mut blue = ba & 255;
                if batch.half_color {
                    rows[at + 3] = (rows[at + 3] >> 1) & 0x7f7f;
                    blue >>= 1;
                }
                let alpha = (fix32::from_int((ba >> 8) as i16) * VEHICLE_OPACITY).to_int() as u16;
                rows[at + 4] = blue | (alpha << 8);
                at += 5;
            }
            unsafe { pass.draw_unlit_batch(self.transform.ptr(), self.mesh.ptr(), materials, rows, count) };
            word += words;
            remaining -= count;
        }
    }

    // Faces are sorted individually. Only a consecutive run on the same
    // shield shares a transform, tint and texture. Preserve the index order.
    #[inline(never)]
    fn record_shield_run(
        &mut self, pass: &mut Pass, start: u16, alpha_min: fix32, position: Array<u16>,
    ) -> u16 {
        let visible = self.alpha_parts();
        let shield = pickup_mesh::shield_order();
        let mut next = start;
        let owner = (visible[next] - SHIELD_FACE_FIRST) / SHIELD_FACES_PER_OWNER;
        let first = SHIELD_FACE_FIRST + owner * SHIELD_FACES_PER_OWNER;
        let pose = SHIELD_FACE_COUNT * SHIELD_FACE_WORDS + owner * SHIELD_POSE_WORDS;
        let data: Buf<u16, 40> = Buf::new([0; 40]);
        let mut rows = data.as_array();
        let mut words = 0u16;
        loop {
            let face = (visible[next] - SHIELD_FACE_FIRST) * SHIELD_FACE_WORDS;
            rows[words] = shield[face + 2];
            rows[words + 1] = 1;
            rows[words + 2] = 0;
            rows[words + 3] = shield[pose + 15];
            rows[words + 4] = shield[pose + 16];
            words += 5;
            next += 1;
            if FX_ENABLED != 0 || words == 40 || next > visible[0u16] { break; }
            let id = visible[next];
            if id < first || id >= first + SHIELD_FACES_PER_OWNER
                || fix32::load_words(shield, (id - SHIELD_FACE_FIRST) * SHIELD_FACE_WORDS) < alpha_min
            {
                break;
            }
        }
        expand_world(position, shield, pose);
        let material = light_texture(live_shield_texture_sector(), 6);
        unsafe {
            self.transform.set_unlit_world(position);
            pass.draw_unlit_batch(self.transform.ptr(), self.mesh.ptr(),
                addr_of(&material).as_array::<UnlitMaterial>(), rows, words / 5);
        }
        next
    }

    fn record_alpha(&mut self, pass: &mut Pass, camera: CameraPtr, effects: MeshPtr, filter: u16) {
        let records = unsafe { self.parts.as_u16_array() };
        let shield = pickup_mesh::shield_order();
        let materials = if LIVE_MATERIALS != 0 {
            unsafe { self.materials.as_array::<UnlitMaterial>() }
        } else {
            dynamic_materials()
        };
        let mut batch = UnlitAssetDraws {
            asset: DYN_DRAWS,
            word: 0,
            count: 0,
            half_color: false,
        };
        pass.set_camera(camera);
        let state = self.alpha.ptr();
        pass.set_state(state);
        let mut light_state = false;
        let saved = pickup_mesh::bind_order();
        let visible = self.alpha_parts();
        let count_visible = visible[0u16];
        let raw_world: Buf<u16, 24> = Buf::new([0; 24]);
        let position = raw_world.as_array();
        let mut alpha_min = fix!(-32768);
        if filter != ALL_PARTS {
            let shell = unsafe { self.shells.as_u16_array() };
            let at = (filter - 1) * SHELL_WORDS;
            alpha_min = fix32::load_words(shell, at);
        }
        let mut instance = self.next_alpha;
        while instance <= count_visible {
            let mut part = visible[instance];
            if pickup_face(part) {
                let z = pickup_mesh::depth(part);
                if z < alpha_min {
                    break;
                }
                if (FX_ENABLED != 0 && self.effects.record_until(pass, z, effects)) || !light_state
                {
                    pass.set_state(self.light.ptr());
                    light_state = true;
                }
                if self.pickup.room() {
                    let first = self.pickup.next;
                    let atlas = pickup_mesh::atlas(part);
                    while self.pickup.room() {
                        self.pickup.add(part, atlas);
                        instance += 1;
                        if instance > count_visible {
                            break;
                        }
                        part = visible[instance];
                        if !pickup_face(part)
                            || pickup_mesh::depth(part) < alpha_min
                            || pickup_mesh::atlas(part) != atlas
                        {
                            break;
                        }
                    }
                    self.pickup.finish_group(atlas);
                    self.pickup.record(pass, first, atlas);
                } else {
                    let transform = &mut self.transform;
                    draw_single_pickup(pass, transform, &self.mesh, part, position);
                    instance += 1;
                }
                continue;
            }
            if part & 0x3fff >= SHIELD_FACE_FIRST {
                let logical_face = part - SHIELD_FACE_FIRST;
                let face = logical_face * SHIELD_FACE_WORDS;
                let z = fix32::load_words(shield, face);
                if z < alpha_min {
                    break;
                }
                if (FX_ENABLED != 0 && self.effects.record_until(pass, z, effects)) || !light_state {
                    pass.set_state(self.light.ptr());
                    light_state = true;
                }
                instance = self.record_shield_run(pass, instance, alpha_min, position);
                continue;
            }
            let at = part & 0x3fff;
            if part & SHELL_PART != 0 {
                instance += 1;
                continue;
            }
            let word = records[at + 2];
            let count = records[at + 5] & !EFFECT_FLAGS;
            {
                // Keep this card in the sort and omit it only when recording.
                if records[at + 5] & CLIPPED_SPRITE != 0 {
                    instance += 1;
                    continue;
                }
                let z = fix32::load_words(records, at + PART_DEPTH);
                if z < alpha_min {
                    break;
                }
                let light = records[at + 5] & LIGHT_PART != 0;
                // A by-value mesh argument is copied before the callee can
                // see the disabled effect stream.
                if (FX_ENABLED != 0 && self.effects.record_until(pass, z, effects))
                    || (light as u16) != (light_state as u16)
                {
                    pass.set_state(if light { self.light.ptr() } else { state });
                    light_state = light;
                }
                let options = records[at + 1];
                if LIVE_RESIDENT && options == GP_RAYS {
                    self.record_rays(pass, at, &materials[word]);
                    instance += 1;
                    continue;
                }
                if LIVE_RESIDENT && options == GP_PARTICLE && records[at+5] & SPRITE_PART != 0 {
                    instance += self.record_particles(pass, instance, alpha_min, &materials[word]);
                    continue;
                }
                let local = options & SPRITE_LOCAL_CARD != 0;
                let smoke = local && is_smoke_card(records, at) && options & SPRITE_WIDE_POSE != 0;
                let blast = local && records[at + 5] & SPRITE_PART != 0
                    && options & (SPRITE_NATIVE_BLAST | SPRITE_VIEW_EDGE) != 0
                    && options & 3 == 0;
                if smoke || blast {
                    let pose = at + PART_POSE;
                    if options & SPRITE_WIDE_POSE != 0 {
                        expand_wide_sprite_world(position, records, pose);
                    } else {
                        expand_world(position, records, pose);
                        expand_sprite_fractions(position, records, pose);
                    }
                    if smoke {
                        let tile = records[at];
                        let material = LIVE_SMOKE_MATERIAL_FIRST + (tile >> 7);
                        let mut more = 0u16;
                        let scratch = map_stage::groups_scratch();
                        let following = unsafe { scratch.as_u16_array() };
                        let mut list = unsafe { scratch.add(7 * 24).as_u16_array() };
                        if FX_ENABLED == 0 && GROUP_SCRATCH_WORDS >= 7 * 24 + 8 && scratch.addr() != 0 {
                            while more < 7 && instance + more < count_visible {
                                let next = visible[instance + more + 1];
                                let part_at = next & 0x3fff;
                                if next & SHELL_PART != 0 || !is_smoke_card(records, part_at)
                                    || records[part_at] >> 7 != tile >> 7
                                    || records[part_at + 1] & (SPRITE_LOCAL_CARD | SPRITE_WIDE_POSE)
                                        != SPRITE_LOCAL_CARD | SPRITE_WIDE_POSE
                                    || records[part_at + 5] & LIGHT_PART != records[at + 5] & LIGHT_PART
                                    || fix32::load_words(records, part_at + PART_DEPTH) < alpha_min
                                { break; }
                                let pose_at = part_at + PART_POSE;
                                let dest = unsafe { scratch.add((more * 24) as i16).as_u16_array() };
                                expand_wide_sprite_world(dest, records, pose_at);
                                list[more + 1] = LIVE_SMOKE_MESHLET_FIRST + (records[part_at] & 127);
                                more += 1;
                            }
                        }
                        let first = LIVE_SMOKE_MESHLET_FIRST + (tile & 127);
                        if more == 0 {
                            let draw = UnlitDraw { first, length: 1, rg: 65535, ba: 65535 };
                            unsafe {
                                pass.draw_unlit_material_at_world_from_owners(
                                    &mut self.transform, &self.mesh, &materials[material], &draw, position,
                                );
                            }
                        } else {
                            list[0u16] = first;
                            let run = UnlitMeshletPositions {
                                worlds: UnlitPositions { first: position, following, more },
                                meshlets: list,
                            };
                            unsafe { pass.draw_unlit_material_positions(&mut self.transform, self.mesh.ptr(), &materials[material], &run); }
                            instance += more;
                        }
                    } else {
                        let card = UnlitAssetDraws { asset: DYN_DRAWS, word, count: 1, half_color: false };
                        unsafe {
                            pass.draw_unlit_asset_batch_at_world(&mut self.transform, &self.mesh, materials, &card, position);
                        }
                    }
                    instance += 1;
                    continue;
                }
                if LIVE_PICKUP_STYLE_COUNT != 0 && FX_ENABLED == 0
                    && records[at + 5] & SPRITE_PART != 0 && self.pickup.smoke_room() && billboard_page(records, at) != 0
                {
                    let end = self.record_billboard_run(pass, instance, alpha_min);
                    if end > instance {
                        instance = end;
                        continue;
                    }
                }
            }
            let flags = records[at + 5];
            let sprite_options = if flags & SPRITE_PART != 0 { records[at + 1] } else { 0 };
            let style = flags & (LIVE_TINT | LIGHT_TEXTURE_TILE | TILED_SPRITE);
            let sprite_face = sprite_options & 3;
            let styled = style != 0 || sprite_face != 0;
            if styled && sprite_options & SPRITE_WIDE_POSE != 0 {
                expand_wide_sprite_world(position, records, at + PART_POSE);
            } else {
                expand_world(position, records, at + PART_POSE);
                if sprite_face != 0 || sprite_options & SPRITE_VIEW_EDGE != 0 {
                    expand_sprite_fractions(position, records, at + PART_POSE);
                }
            }
            if sprite_options & SPRITE_VIEW_EDGE != 0 && self.pickup.room() {
                self.record_edge_blast(pass, camera, instance, position);
                instance += 1;
                continue;
            }
            let transform = &mut self.transform;
            if styled {
                let draw = sprite_draw_row(self.sprite_draw_rows, word);
                let first = draw[0u16];
                let mut start = first;
                let mut length = draw[1u16];
                if sprite_face != 0 {
                    start += sprite_face - 1;
                    length = 1;
                }
                let mut row = UnlitDraw { first: start, length, rg: 65535, ba: 65535 };
                if style == LIVE_TINT {
                    let blue = if records[at + 5] & SPRITE_PART != 0 { at + 4 } else { at + 1 };
                    row.rg = records[at];
                    row.ba = (draw[4u16] & 0xff00) | records[blue];
                    unsafe {
                        pass.draw_unlit_material_at_world_from_owners(
                            transform, &self.mesh, &materials[draw[2u16]], &row, position,
                        );
                    }
                    instance += 1;
                    continue;
                }
                unsafe { transform.set_unlit_world(position) };
                if style == TILED_SPRITE {
                    let sprite = records[at];
                    let sector = live_sprite_tile_base() + sprite * 8 - if LIVE_RESIDENT { 1024 } else { 0 };
                    if sprite_face == 0 {
                        row.length = 1;
                        draw_light_texture(pass, transform, &self.mesh, &row, sector, 4);
                        row.first = first + 1;
                        draw_light_texture(pass, transform, &self.mesh, &row, sector + 4, 4);
                    } else {
                        draw_light_texture(pass, transform, &self.mesh, &row, sector + (sprite_face - 1) * 4, 4);
                    }
                } else if style == LIGHT_TEXTURE_TILE {
                    draw_light_texture(pass, transform, &self.mesh, &row, records[at], records[at + 1]);
                } else {
                    row.rg = draw[3u16];
                    row.ba = draw[4u16];
                    pass.draw_unlit_material_from_owners(transform, &self.mesh, &materials[draw[2u16]], &row);
                }
                instance += 1;
                continue;
            }
            batch.half_color = part & 32768 != 0;
            if FX_ENABLED == 0 && GROUP_SCRATCH_WORDS >= 7 * 24
                && count == 1 && sprite_options == 0 && instance < count_visible
            {
                // Never consume a neighbor across the next shell's depth cut.
                // The run is synchronous, so it can reuse selection scratch.
                let flags = records[at + 5];
                let scratch = map_stage::groups_scratch();
                let mut more = 0u16;
                while more < 7 && instance + more < count_visible {
                    let next = visible[instance + more + 1];
                    let next_at = next & 0x3fff;
                    if !same_single_alpha_row(records, next, next_at, part, word, flags)
                        || fix32::load_words(records, next_at + PART_DEPTH) < alpha_min
                    {
                        break;
                    }
                    let pose = unsafe { scratch.add((more * 24) as i16).as_u16_array() };
                    expand_world(pose, records, next_at + PART_POSE);
                    more += 1;
                }
                if more != 0 {
                    let following = unsafe { scratch.as_u16_array() };
                    batch.count = 1;
                    batch.word = word;
                    unsafe {
                        pass.draw_unlit_asset_position_run(
                            transform, &self.mesh, materials, &batch,
                            &UnlitPositions { first: position, following, more },
                        );
                    }
                    instance += more + 1;
                    continue;
                }
            }
            batch.word = word;
            batch.count = count;
            record_asset_draws(pass, transform, &self.mesh, materials, &mut batch, position);
            instance += 1;
        }
        self.next_alpha = instance;
        pickup_mesh::restore(saved);
    }

    // Keep the camera copy and clipped grid construction off the common card path.
    #[inline(never)]
    fn record_edge_blast(&mut self, pass: &mut Pass, camera: CameraPtr, instance: u16,
                         position: Array<u16>) {
        let records = unsafe { self.parts.as_u16_array() };
        let visible = self.alpha_parts();
        let count_visible = visible[0u16];
        let at = visible[instance] & 0x3fff;
        let view = camera.view();
        let saved = read_dseg_page(3);
        self.pickup.begin(&view);
        pickup_mesh::restore(saved);
        let atlas = live_pickup_light_base();
        let tile = blast_atlas_tile(records[at + PART_POSE + 8]);
        let sector = atlas + (((tile & 15) << 4) | (tile >> 4)) * 4;
        let first = self.pickup.next;
        add_card_pose(&mut self.pickup, position, sector);
        // The smoke shares this card's position grid. Its own
        // texture draws stay in their original transparent order.
        let mut neighbor = instance;
        while neighbor > 1 && !self.pickup.full_group() {
            neighbor -= 1;
            if !add_smoke_bounds(&mut self.pickup, records, visible[neighbor], position) {
                break;
            }
        }
        neighbor = instance + 1;
        while neighbor <= count_visible && !self.pickup.full_group() {
            if !add_smoke_bounds(&mut self.pickup, records, visible[neighbor], position) {
                break;
            }
            neighbor += 1;
        }
        self.pickup.finish_group(atlas);
        self.pickup.record(pass, first, atlas);
    }

    fn record_rays(&self, pass: &mut Pass, at: u16, material: &UnlitMaterial) {
        let scratch = map_stage::groups_scratch();
        if scratch.addr() == 0 || GROUP_SCRATCH_WORDS < 272 { halt(0x7d31); }
        let mut out = unsafe { scratch.as_u16_array() };
        let records = unsafe { self.parts.as_u16_array() };
        let tile = records[at];
        let mut i = 0u16;
        while i < 12 {
            let dst = i * 20;
            let src = at + PART_WORDS + i * 6;
            // Unit scale. Rotate the local basis so the authored diagonal
            // and winding match the smoke index table.
            fix32::store_words(out, dst, fix32::one());
            fix32::store_words(out, dst + 2, fix32::one());
            fix32::store_words(out, dst + 4, fix32::load_words(records, src));
            fix32::store_words(out, dst + 6, fix32::load_words(records, at + PART_POSE));
            fix32::store_words(out, dst + 8, fix32::load_words(records, src + 2));
            fix32::store_words(out, dst + 10, fix32::load_words(records, at + PART_POSE + 2));
            let cs = (0u16 - records[src + 4]) as i16;
            let sn = (0u16 - records[src + 5]) as i16;
            out[dst + 12] = (cs as u16) << 4;
            out[dst + 13] = (cs >> 12) as u16;
            out[dst + 14] = (sn as u16) << 4;
            out[dst + 15] = (sn >> 12) as u16;
            out[dst + 16] = 128 + ((tile & 15) << 12);
            out[dst + 17] = 128 + ((tile >> 4) << 12);
            fix32::store_words(out, dst + 18, fix32::load_words(records, at + PART_DEPTH));
            i += 1;
        }
        self.submit_particles(pass, material, 12, 2, 65535);
    }

    fn record_particles(&self, pass: &mut Pass, first: u16, alpha_min: fix32, material: &UnlitMaterial) -> u16 {
        let visible = self.alpha_parts();
        let records = unsafe { self.parts.as_u16_array() };
        let start = visible[first] & 0x3fff;
        let smoke = records[start] != NO_SPRITE_TILE;
        let scratch = map_stage::groups_scratch();
        if scratch.addr() == 0 || GROUP_SCRATCH_WORDS < 364 { halt(0x7d31); }
        let mut out = unsafe { scratch.as_u16_array() };
        let mut n = 0u16;
        while n < 16 && first+n <= visible[0u16] {
            let item = visible[first+n];
            let at = item & 0x3fff;
            if n != 0 && (FX_ENABLED != 0 || at >= pickup_mesh::FIRST_FACE || item & SHELL_PART != 0
                || records[at+1] != GP_PARTICLE || records[at+5] != records[start+5]
                || records[at+2] != records[start+2] || records[at+3] != records[start+3]
                || ((records[at] != NO_SPRITE_TILE) as u16) != (smoke as u16)
                || fix32::load_words(records,at+PART_DEPTH) < alpha_min) { break; }
            let pose = at + PART_POSE;
            let dst = n * 20;
            let k = fix32::load_words(records, pose);
            fix32::store_words(out, dst, k * fix!(8));
            // Sorted gather: copy the native k,w,x,h,y fields as raw bits.
            vec4::export(vec4::import(records.as_ptr().add(pose as i16)), scratch.add((dst + 2) as i16));
            fix32::store_words(out, dst + 10, fix32::load_words(records, pose + 8));
            let cs = records[pose+11] as i16;
            let sn = records[pose+10] as i16;
            out[dst+12] = (cs as u16) << 4;
            out[dst+13] = (cs >> 12) as u16;
            out[dst+14] = (sn as u16) << 4;
            out[dst+15] = (sn >> 12) as u16;
            let tile = records[at];
            out[dst+16] = if smoke { 128 + ((tile >> 4) << 12) } else { 0x0a00 };
            out[dst+17] = if smoke { 128 + ((tile & 15) << 12) } else { 0x0e00 };
            out[dst+18] = records[pose+12];
            out[dst+19] = records[pose+13];
            n += 1;
        }
        self.submit_particles(pass, material, n, if smoke { 0 } else { 1 }, records[start+3]);
        n
    }

    fn submit_particles(&self, pass: &mut Pass, material: &UnlitMaterial,
                        n: u16, kind: u16, ba: u16) {
        let scratch = map_stage::groups_scratch();
        let mut out = unsafe { scratch.as_u16_array() };
        // Three 18-bit triangles per row. Mask the final row and initialize
        // the entire ten-word speculative read after the last particle.
        let table = self.materials.add((LIVE_MATERIALS * 3) as i16);
        let indices = unsafe { table.add(if kind == 1 { 44 } else { 0 }).as_u16_array() };
        let rows = (2*n+2)/3;
        let end = n*20;
        let mut j = 0u16;
        // Unused rows are initialized speculation padding, never issued.
        let count = if rows < 5 { 20 } else { rows * 4 };
        while j + 8 <= count {
            vec4::export(vec4::import(indices.as_ptr().add(j as i16)), scratch.add((end+j) as i16));
            j += 8;
        }
        if j < count {
            fix32::store_words(out, end+j, fix32::load_words(indices, j));
            fix32::store_words(out, end+j+2, fix32::load_words(indices, j+2));
        }
        let last = end+rows*4;
        if 3*rows-2*n == 1 {
            out[last-2] &= 15;
            out[last-1] = 0;
        } else if 3*rows-2*n == 2 {
            out[last-3] &= 3;
            out[last-2] = 0;
            out[last-1] = 0;
        }
        unsafe {
            let offset = PARTICLE_PACKETS + kind * PARTICLE_TEMPLATE_WORDS;
            let packet = table.add(offset as i16);
            pass.draw_particle_quads(material, packet.as_u16_array(), out, n, ba);
        }
    }

    fn record_billboard_run(&mut self, pass: &mut Pass, first: u16, alpha_min: fix32) -> u16 {
        let records = unsafe { self.parts.as_u16_array() };
        let visible = self.alpha_parts();
        let count = visible[0u16];
        let smoke = live_sprite_tile_base();
        let blast = live_pickup_light_base();
        let page = billboard_page(records, visible[first] & 0x3fff);
        let mut item = first;
        while item <= count && !self.pickup.full_group() {
            let part = visible[item];
            let at = part & 0x3fff;
            // A card without a draw cannot separate two runs of visible faces.
            if at < pickup_mesh::FIRST_FACE && records[at + 5] & CLIPPED_SPRITE != 0 {
                item += 1;
                continue;
            }
            if part & SHELL_PART != 0 || billboard_page(records, at) != page
                || fix32::load_words(records, at + PART_DEPTH) < alpha_min
            {
                break;
            }
            let pose = at + PART_POSE;
            let x = wide_sprite_column(records, pose, 0);
            let y = wide_sprite_column(records, pose, 8);
            let tail = records[at + 3];
            let center = vec3::load_words(records, pose + 9) * fix!(16) + vec3::new(
                fix32::from_words(tail & 15, 0), fix32::from_words((tail >> 4) & 15, 0),
                fix32::from_words((tail >> 8) & 15, 0),
            );
            let options = records[at + 1];
            let main = options & SPRITE_NATIVE_BLAST != 0;
            let mut sector = smoke + records[at] * 8;
            if main {
                let tile = blast_atlas_tile(tail >> 12);
                sector = blast + (((tile & 15) << 4) | (tile >> 4)) * 4;
            }
            let bias = (options & SPRITE_BIAS_MASK) >> 3;
            let face = (options & 3) << 8;
            let control = bias | face | if main { 0x4000 } else { 0 };
            if !self.pickup.add_billboard(center, x, y, sector, control) {
                break;
            }
            item += 1;
        }
        if self.pickup.record_billboards(pass, smoke, blast) { item } else { first }
    }
}

#[inline]
fn record_asset_draws(
    pass: &mut Pass, transform: &mut Transform, mesh: &Mesh, materials: Array<UnlitMaterial>,
    batch: &mut UnlitAssetDraws, position: Array<u16>,
) {
    let mut word = batch.word;
    let mut pending = batch.count;
    while pending != 0 {
        let mut chunk = pending;
        if chunk > 8 {
            chunk = 8;
        }
        batch.word = word;
        batch.count = chunk;
        // The linker validates the asset records and their material indices.
        unsafe {
            pass.draw_unlit_asset_batch_at_world(
                transform, mesh, materials, batch, position,
            );
        }
        word += chunk * 5;
        pending -= chunk;
    }
}

fn blast_atlas_tile(frame: u16) -> u16 {
    (LIVE_PICKUP_STYLE_COUNT + frame) * 2
}

fn add_card_pose(batch: &mut pickup_mesh::Batch, pose: Array<u16>, sector: u16) {
    let x = vec3::new(fix32::load_words(pose, 0), fix32::load_words(pose, 8), fix32::load_words(pose, 16));
    let y = vec3::new(fix32::load_words(pose, 2), fix32::load_words(pose, 10), fix32::load_words(pose, 18));
    let center = vec3::new(fix32::load_words(pose, 6), fix32::load_words(pose, 14), fix32::load_words(pose, 22));
    batch.add_card(center, x, y, sector);
}

fn add_smoke_bounds(batch: &mut pickup_mesh::Batch, records: Array<u16>, part: u16, pose: Array<u16>) -> bool {
    let at = part & 0x3fff;
    if !is_tiled_smoke(records, at) {
        return false;
    }
    expand_world(pose, records, at + PART_POSE);
    add_card_pose(batch, pose, 0);
    true
}

#[inline]
fn same_single_alpha_row(
    records: Array<u16>, next: u16, at: u16, part: u16, word: u16, flags: u16,
) -> bool {
    at < pickup_mesh::FIRST_FACE
        && (next & 0xc000) == (part & 0xc000)
        && records[at + 2] == word
        && records[at + 5] == flags
        && (flags & SPRITE_PART == 0 || records[at + 1] == 0)
}

fn is_smoke_card(records: Array<u16>, at: u16) -> bool {
    at < pickup_mesh::FIRST_FACE
        && records[at + 5] & (TILED_SPRITE | SPRITE_PART | CLIPPED_SPRITE) == (TILED_SPRITE | SPRITE_PART)
        && records[at] < BOOST_GLOW_FIRST_TILE_PAIR
        && records[at + 1] & 3 == 0
}

fn is_tiled_smoke(records: Array<u16>, at: u16) -> bool {
    is_smoke_card(records, at) && records[at + 5] & LIGHT_PART != 0
}

fn billboard_page(records: Array<u16>, at: u16) -> u16 {
    if is_tiled_smoke(records, at) {
        if records[at + 1] & (SPRITE_WIDE_POSE | SPRITE_LOCAL_CARD) != SPRITE_WIDE_POSE { return 0; }
        let pair = records[at];
        let page = live_sprite_page(pair);
        return if page == 0 { 16 + (pair >> 7) } else { page };
    }
    if at < pickup_mesh::FIRST_FACE
        && records[at + 5] & (SPRITE_PART | CLIPPED_SPRITE | LIGHT_PART) == (SPRITE_PART | LIGHT_PART)
        && records[at + 1] & SPRITE_NATIVE_BLAST != 0
    {
        return live_blast_pages(records[at + 3] >> 12) & 15;
    }
    0
}

fn wide_sprite_column(records: Array<u16>, pose: u16, shift: u16) -> vec3 {
    let column = if shift == 0 { pose } else { pose + 3 };
    let a = records[column];
    let b = records[column + 1];
    let c = records[column + 2];
    vec3::new(
        fix32::from_words((a << 8) | ((records[pose + 6] >> shift) & 255), ((a as i16) >> 8) as u16),
        fix32::from_words((b << 8) | ((records[pose + 7] >> shift) & 255), ((b as i16) >> 8) as u16),
        fix32::from_words((c << 8) | ((records[pose + 8] >> shift) & 255), ((c as i16) >> 8) as u16),
    )
}

fn expand_world(output: Array<u16>, records: Array<u16>, at: u16) {
    // Each World row takes one component from each packed Q12 column.
    let mut destination = output.as_ptr();
    let mut column = records.as_ptr().add(at as i16);
    let mut translation = column.add(9);
    let end = translation.add(6).addr();
    while translation.addr() != end {
        unsafe {
            let x = column.read(0);
            let y = column.read(3);
            let z = column.read(6);
            destination.write(0, x << 4);
            destination.write(1, ((x as i16) >> 12) as u16);
            destination.write(2, y << 4);
            destination.write(3, ((y as i16) >> 12) as u16);
            destination.write(4, z << 4);
            destination.write(5, ((z as i16) >> 12) as u16);
            destination.write(6, translation.read(0));
            destination.write(7, translation.read(1));
        }
        destination = destination.add(8);
        column = column.add(1);
        translation = translation.add(2);
    }
}

fn expand_sprite_fractions(mut output: Array<u16>, records: Array<u16>, pose: u16) {
    let mut x = records[pose + 6];
    let mut y = records[pose + 7];
    let mut at = 0u16;
    while at < 24 {
        output[at] |= x & 15;
        output[at + 2] |= y & 15;
        output[at + 4] = 0;
        output[at + 5] = 0;
        x >>= 4;
        y >>= 4;
        at += 8;
    }
}

fn expand_wide_sprite_world(
    output: Array<u16>, records: Array<u16>, pose: u16,
) {
    // The packed axes are divided by sixteen when the World consumes them.
    // Split the shifted value directly into its low and signed high words.
    let mut dest = output.as_ptr();
    let mut axis = records.as_ptr().add(pose as i16);
    let mut center = axis.add(9);
    let end = axis.add(3).addr();
    while axis.addr() != end {
        unsafe {
            let x = axis.read(0);
            let y = axis.read(3);
            let fractions = axis.read(6);
            dest.write(0, (x << 4) | ((fractions >> 4) & 15));
            dest.write(1, ((x as i16) >> 12) as u16);
            dest.write(2, (y << 4) | (fractions >> 12));
            dest.write(3, ((y as i16) >> 12) as u16);
            dest.write(4, 0);
            dest.write(5, 0);
            dest.write(6, center.read(0));
            dest.write(7, center.read(1));
        }
        dest = dest.add(8);
        axis = axis.add(1);
        center = center.add(2);
    }
}

fn light_texture(sector: u16, size_log2: u16) -> UnlitMaterial {
    let sectors = if size_log2 == 6 { 64 } else if size_log2 == 5 { 16 } else { 4 };
    let memory = unsafe { GpuMemory::from_sectors(sector, sectors) };
    let desc = TextureDesc { memory, size_log2, full_mip: false, format: TextureFormat::Rgba4444 };
    UnlitMaterial::textured(desc, TextureAddressMode::ClampToEdge)
}

fn draw_light_texture(
    pass: &mut Pass, world: &Transform, mesh: &Mesh, draw: &UnlitDraw, sector: u16, size_log2: u16,
) {
    let material = light_texture(sector, size_log2);
    pass.draw_unlit_material_from_owners(world, mesh, &material, draw);
}

fn draw_single_pickup(pass: &mut Pass, transform: &mut Transform, mesh: &Mesh, part: u16, world: Array<u16>) {
    let stash: Buf<u16, 15> = Buf::new([0; 15]);
    let pose = stash.as_array();
    let sector = pickup_mesh::fallback(part, pose);
    if sector == 0 {
        return;
    }
    let entry: Buf<u16, 5> = Buf::new([0; 5]);
    let data = entry.as_array();
    if !gpu_window_asset_read(data, DYN_MODELS.first_sector, LIVE_PICKUP_LIGHT * 8 + 2, 1)
        || !gpu_window_asset_read(data, DYN_DRAWS.first_sector, data[0u16], 5)
    {
        halt(0x7c15);
    }
    expand_world(world, pose, 0);
    unsafe { transform.set_unlit_world(world) };
    let draw = UnlitDraw { first: data[0u16], length: data[1u16], rg: 65535, ba: 65535 };
    draw_light_texture(pass, transform, mesh, &draw, sector, 4);
}

#[inline]
fn pickup_face(part: u16) -> bool {
    LIVE_PICKUP_STYLE_COUNT != 0 && part >= pickup_mesh::FIRST_FACE && part < SHIELD_FACE_FIRST
}

#[inline]
fn depth_writer_precedes(
    records: Array<u16>, previous: u16, at: u16, lo: u16, hi: i16, view: &Mat3x4,
) -> bool {
    // Q16.16 order compares the signed high word and the unsigned low word.
    let from = previous & 0x3fff;
    let other_hi = records[from + PART_DEPTH + 1] as i16;
    if other_hi != hi { return other_hi > hi; }
    let other_lo = records[from + PART_DEPTH];
    if other_lo != lo { return other_lo > lo; }
    depth_writer_tie(records, from, at, view)
}

// Reuse publication ranks as a seed when the phase count matches. Every
// item participates in the same exact depth comparison, regardless of
// whether the current object at that rank changed.
#[inline(never)]
fn sort_depth_order(
    records: Array<u16>, mut parts: Array<u16>, view: &Mat3x4, prior: Ptr, count: u16,
) {
    let mut order = unsafe { prior.as_u16_array() };
    if order[0u16] != count {
        order[0u16] = count;
        let mut index = 1u16;
        while index <= count {
            order[index] = index;
            index += 1;
        }
    }
    let mut item = 2u16;
    let mut previous = order[1u16];
    while item <= count {
        let rank = order[item];
        let part = parts[rank] & 0x3fff;
        let key = DepthOrderKey { rank, part, depth: fix32::load_words(records, part + PART_DEPTH) };
        if depth_rank_precedes(records, parts, previous, &key, view) {
            previous = rank;
            item += 1;
            continue;
        }
        let mut first = 1u16;
        let mut end = item - 1;
        while first < end {
            let mid = (first + end) >> 1;
            if depth_rank_precedes(records, parts, order[mid], &key, view) {
                first = mid + 1;
            } else {
                end = mid;
            }
        }
        let mut slot = item;
        while slot > first {
            order[slot] = order[slot - 1];
            slot -= 1;
        }
        order[first] = rank;
        item += 1;
    }
    let scratch = map_stage::groups_scratch();
    let mut output = unsafe { scratch.as_u16_array() };
    let mut index = 0u16;
    while index < count {
        output[index] = parts[order[index + 1]];
        index += 1;
    }
    let mut from = scratch;
    let mut to = parts.as_ptr().add(1);
    let mut left = count;
    while left >= 8 {
        vec4::export(vec4::import(from), to);
        from = from.add(8);
        to = to.add(8);
        left -= 8;
    }
    while left != 0 {
        unsafe { to.write(0, from.read(0)); }
        from = from.add(1);
        to = to.add(1);
        left -= 1;
    }
}

struct DepthOrderKey {
    rank: u16,
    part: u16,
    depth: fix32,
}

#[inline]
fn depth_rank_precedes(
    records: Array<u16>, parts: Array<u16>, rank: u16, current: &DepthOrderKey, view: &Mat3x4,
) -> bool {
    let before = parts[rank] & 0x3fff;
    let depth = fix32::load_words(records, before + PART_DEPTH);
    if depth != current.depth {
        return depth > current.depth;
    }
    if rank < current.rank {
        return depth_writer_tie(records, before, current.part, view);
    }
    !depth_writer_tie(records, current.part, before, view)
}

#[inline(never)]
fn depth_writer_tie(records: Array<u16>, from: u16, at: u16, view: &Mat3x4) -> bool {
    let forward = vec3::new(view.row2.x, view.row2.y, view.row2.z);
    view_depth_tail(records, from, forward) <= view_depth_tail(records, at, forward)
}

fn view_depth_tail(records: Array<u16>, part: u16, row: vec3) -> u16 {
    let p = vec3::load_words(records, part + PART_POSE + 9);
    // PART_DEPTH is the negated View dot product after narrowing. For an
    // equal stored depth, the smaller discarded fraction is farther away.
    fmul_lo32(row.x(), p.x()).lo_bits()
        + fmul_lo32(row.y(), p.y()).lo_bits()
        + fmul_lo32(row.z(), p.z()).lo_bits()
}

fn sort_cached_alpha(records: Array<u16>, shield: Array<u16>, mut visible: Array<u16>, mut keys: Array<u16>, count: u16) {
    // Each index points to its four-word key. Bit zero distinguishes light
    // from surface at equal depth. The row number preserves publication order.
    let mut item = 1u16;
    while item <= count {
        let part = visible[item];
        let at = part & 0x3fff;
        let row = (item - 1) * 4;
        keys[row + 3] = part;
        if at >= SHIELD_FACE_FIRST {
            let source = (at - SHIELD_FACE_FIRST) * SHIELD_FACE_WORDS;
            keys[row] = shield[source];
            keys[row + 1] = shield[source + 1];
            keys[row + 2] = 0;
            visible[item] = row | 1;
        } else if LIVE_PICKUP_STYLE_COUNT != 0 && at >= pickup_mesh::FIRST_FACE {
            fix32::store_words(keys, row, pickup_mesh::depth_mapped(at));
            keys[row + 2] = pickup_mesh::fraction_mapped(at);
            visible[item] = row | 1;
        } else {
            let flags = records[at + 5];
            keys[row] = records[at + PART_DEPTH];
            keys[row + 1] = records[at + PART_DEPTH + 1];
            keys[row + 2] = if flags & (LIGHT_TEXTURE_TILE | LIVE_TINT) != 0 && flags & SPRITE_PART == 0 {
                records[at + 4]
            } else {
                0
            };
            visible[item] = row | ((flags & LIGHT_PART != 0) as u16);
        }
        item += 1;
    }
    if count >= 32 && count <= GROUP_SCRATCH_WORDS / 5 {
        sort_alpha_depth_buckets(visible, keys, count);
    } else {
        sort_cached_alpha_keys(visible, keys, count);
    }
    item = 1;
    while item <= count {
        visible[item] = keys[(visible[item] & 65534) + 3];
        item += 1;
    }
}

// Coarse depth buckets partition the list. Each bucket still uses the entire
// sort key, including the original publication index for exact ties.
#[inline(never)]
fn sort_alpha_depth_buckets(mut visible: Array<u16>, keys: Array<u16>, count: u16) {
    let heads: Buf<u16, 16> = Buf::new([65535; 16]);
    let mut buckets = heads.as_array();
    let mut links = unsafe { keys.as_ptr().add((count * 4) as i16).as_u16_array() };
    let mut item = count;
    // Prepend in reverse, so each bucket starts in publication order.
    while item != 0 {
        let entry = visible[item];
        let row = entry & 65534;
        let depth = keys[row + 1] as i16;
        let bin = (depth >> 1) + 2;
        let index = if bin < 0 { 0 } else if bin > 15 { 15 } else { bin as u16 };
        links[row >> 2] = buckets[index];
        buckets[index] = entry;
        item -= 1;
    }
    let mut first = 1u16;
    let mut index = 16u16;
    while index != 0 {
        index -= 1;
        let mut entry = buckets[index];
        let mut end = first;
        while entry != 65535 {
            visible[end] = entry;
            end += 1;
            entry = links[entry >> 2];
        }
        if end - first > 1 {
            let group = unsafe { visible.as_ptr().add((first - 1) as i16).as_u16_array() };
            sort_cached_alpha_keys(group, keys, end - first);
        }
        first = end;
    }
}

fn sort_cached_alpha_keys(mut visible: Array<u16>, keys: Array<u16>, count: u16) {
    let mut gap = 1u16;
    // Small depth buckets start in publication order. For short runs the
    // extra Shell pass costs more than inserting directly into the prefix.
    if count > 12 {
        while gap * 3 + 1 < count { gap = gap * 3 + 1; }
    }
    while gap != 0 {
        let mut item = 1 + gap;
        while item <= count {
            let entry = visible[item];
            let row = entry & 65534;
            let depth = fix32::load_words(keys, row);
            let fraction = keys[row + 2];
            let mut slot = item;
            while slot > gap {
                let previous = visible[slot - gap];
                let other = previous & 65534;
                let z = fix32::load_words(keys, other);
                if z > depth { break; }
                if z == depth {
                    let f = keys[other + 2];
                    if f > fraction { break; }
                    if f == fraction {
                        let older_light = previous & 1;
                        let light = entry & 1;
                        if older_light > light || (older_light == light && previous < entry) { break; }
                    }
                }
                visible[slot] = previous;
                slot -= gap;
            }
            visible[slot] = entry;
            item += 1;
        }
        if gap == 1 { break; }
        gap = (gap - 1) / 3;
    }
}

fn sort_alpha_parts(records: Array<u16>, shield: Array<u16>, mut visible: Array<u16>, count: u16) {
    let mut item = 2u16;
    while item <= count {
        let part = visible[item];
        let at = part & 0x3fff;
        let depth = alpha_depth(records, shield, part);
        let fraction = light_depth_fraction(records, at);
        let light = alpha_flags(records, at) & LIGHT_PART != 0;
        let mut slot = item;
        // Keep an ordered tail in place. For an insertion, find the stable
        // boundary before shifting its contiguous table of one-word IDs.
        if alpha_precedes(records, shield, visible[item - 1], depth, fraction, light) {
            item += 1;
            continue;
        }
        let mut first = 1u16;
        let mut end = item - 1;
        while first < end {
            let mid = (first + end) >> 1;
            if alpha_precedes(records, shield, visible[mid], depth, fraction, light) {
                first = mid + 1;
            } else {
                end = mid;
            }
        }
        while slot - first >= 8 {
            slot -= 8;
            let ids = vec4::load_words(visible, slot);
            vec4::store_words(visible, slot + 1, ids);
        }
        while slot > first {
            visible[slot] = visible[slot - 1];
            slot -= 1;
        }
        visible[first] = part;
        item += 1;
    }
}

// For equal keys the older entry stays first, except that a light
// precedes a regular surface at the same depth and subpixel fraction.
#[inline]
fn alpha_precedes(records: Array<u16>, shield: Array<u16>, previous: u16,
                  depth: fix32, fraction: u16, light: bool) -> bool {
    let other = alpha_depth(records, shield, previous);
    if other != depth { return other > depth; }
    let at = previous & 0x3fff;
    let tail = light_depth_fraction(records, at);
    if tail != fraction { return tail > fraction; }
    !light || alpha_flags(records, at) & LIGHT_PART != 0
}

fn alpha_depth(records: Array<u16>, shield: Array<u16>, part: u16) -> fix32 {
    let at = part & 0x3fff;
    if at >= SHIELD_FACE_FIRST {
        return fix32::load_words(shield, (at - SHIELD_FACE_FIRST) * SHIELD_FACE_WORDS);
    }
    if LIVE_PICKUP_STYLE_COUNT != 0 && at >= pickup_mesh::FIRST_FACE {
        return pickup_mesh::depth_mapped(at);
    }
    fix32::load_words(records, at + PART_DEPTH)
}

fn alpha_flags(records: Array<u16>, at: u16) -> u16 {
    if at >= SHIELD_FACE_FIRST || (LIVE_PICKUP_STYLE_COUNT != 0 && at >= pickup_mesh::FIRST_FACE) {
        return LIGHT_PART;
    }
    records[at + 5]
}

fn light_depth_fraction(records: Array<u16>, at: u16) -> u16 {
    if at >= SHIELD_FACE_FIRST {
        return 0;
    }
    if LIVE_PICKUP_STYLE_COUNT != 0 && at >= pickup_mesh::FIRST_FACE {
        return pickup_mesh::fraction_mapped(at);
    }
    let flags = records[at + 5];
    if flags & (LIGHT_TEXTURE_TILE | LIVE_TINT) != 0 && flags & SPRITE_PART == 0 {
        return records[at + 4];
    }
    0
}

fn record_frame(
    world: &mut World,
    models: &mut Models,
    commands: &mut CommandBuffer,
    frame: u16,
    color: ColorBufferPtr,
    depth: DepthBufferPtr,
) {
    let selected = world.select_frame(frame);
    models.begin_frame(frame, world.camera());
    world.record_opaque(commands, &selected, color, depth);
    record_tail(world, models, commands, &selected, color, depth);
}

fn record_tail(
    world: &mut World,
    models: &mut Models,
    commands: &mut CommandBuffer,
    selected: &Selection,
    color: ColorBufferPtr,
    depth: DepthBufferPtr,
) {
    // Register only the current meshlet directory span; payloads remain resident.
    let effect_mesh = Mesh::from_native(models.effects.mesh_desc());
    let effects = effect_mesh.ptr();
    {
        let mut pass = commands.pass(color, depth, ColorLoad::load(), DepthLoad::load());
        models.record_depth_writers(&mut pass, 0, world.camera(), ALL_PARTS);
        models.record_depth_writers(&mut pass, 1, world.camera(), ALL_PARTS);
    }
    world.record_alpha(commands, selected, color, depth);
    let mut pass = commands.pass(color, depth, ColorLoad::load(), DepthLoad::load());
    models.record_alpha(&mut pass, world.camera(), effects, ALL_PARTS);
    models
        .effects
        .record_until(&mut pass, fix!(-32768), effects);
}

pub fn run() {
    if TANKRACER_PREPARED != 0 {
        run_prepared();
        return;
    }
    let mut gpu = Gpu::init(board_gpu_config());
    let mut commands = gpu.command_buffer();
    let mut recording = gpu.command_buffer();
    let color_a = board_color_a();
    let color_b = board_color_b();
    let depth = board_depth();
    let mut display = Display::open();
    let mut last_present = display.frame_index();
    let mut world = World::new();
    let mesh = Mesh::from_native(DYN_MESH);
    let transform = Transform::new(Pose::identity());
    let mut models = Models::new(mesh, transform);
    let mut playback = Playback::new();
    let frame = playback.next();
    models.effects.prepare(frame);
    record_frame(
        &mut world,
        &mut models,
        &mut commands,
        frame,
        color_b.ptr(),
        depth.ptr(),
    );
    gpu.submit(commands);
    let mut completed_color = color_b.ptr();
    let mut odd = true;
    loop {
        let mut back = color_b.ptr();
        if odd {
            back = color_a.ptr();
        }
        let frame = playback.next();
        models.effects.prepare(frame);
        record_frame(
            &mut world,
            &mut models,
            &mut recording,
            frame,
            back,
            depth.ptr(),
        );
        let completed = gpu.wait();
        if display.frame_index() == last_present {
            display.wait_vblank();
        }
        display.set_next_swap(completed_color);
        display.wait_vblank();
        last_present = display.frame_index();
        gpu.submit(recording);
        recording = completed;
        completed_color = back;
        odd = !odd;
    }
}

fn run_prepared() {
    let mut gpu = Gpu::init(board_gpu_config());
    let color_a = board_color_a();
    let color_b = board_color_b();
    let depth = board_depth();
    let mut display = Display::open();
    let mut last_present = display.frame_index();
    let mut world = World::new();
    let atlas = PreparedMap::new(&mut world);
    let mesh = Mesh::from_native(DYN_MESH);
    let transform = Transform::new(Pose::identity());
    let mut models = Models::new(mesh, transform);
    let ranges: Buf<u16, 90> = Buf::new([0; 90]);
    let mut plan = prepared_map::Plan::empty();
    let mut playback = Playback::new();
    let mut odd = false;
    let mut active = false;
    let mut completed_color = color_b.ptr();
    loop {
        let frame = playback.next();
        let mut back = color_b.ptr();
        if odd {
            back = color_a.ptr();
        }
        models.effects.prepare(frame);
        let selected = world.select_frame(frame);
        models.begin_frame(frame, world.camera());
        if MAP_PVS_ONLY == 0 || !selected.reuse_opaque {
            plan = atlas.plan(&world, &selected, ranges.as_array());
        }
        let mut commands = gpu.command_buffer();
        let mut segments: u16 = 1;
        if plan.ranges != 0 {
            segments = plan.ranges + 2;
        }
        commands.begin_list(segments);
        let seed = Mesh::from_native(TRACK_MESH.subset(plan.seed.first, plan.seed.count));
        world.record_prefix(&mut commands, seed.ptr(), &plan.seed, back, depth.ptr());
        drop(seed);
        atlas.append(&mut commands, ranges.as_array(), plan.ranges);
        world.record_opaque_tail(&mut commands, &selected, plan.tail_span, back, depth.ptr());
        record_tail(
            &mut world,
            &mut models,
            &mut commands,
            &selected,
            back,
            depth.ptr(),
        );
        let list = commands.finish_list();
        if active {
            gpu.wait_list();
            last_present = prepared_map::present_frame(&mut display, last_present, completed_color);
        }
        gpu.submit_list(list);
        active = true;
        completed_color = back;
        odd = !odd;
    }
}

pub fn run_prepared_units() {
    let mut gpu = Gpu::init(board_gpu_config());
    if RACE_PROP_COUNT != 0 {
        let commands = PreparedDraws::new(race_props::backing(false));
        replay_units(&mut gpu, RaceProps::prepare(commands.ptr()));
    } else {
        replay_units(&mut gpu, RaceProps::empty());
    }
}

fn replay_units(gpu: &mut Gpu, mut props: RaceProps) {
    let color_a = board_color_a();
    let color_b = board_color_b();
    let depth = board_depth();
    let mut display = Display::open();
    let mut last_present = display.frame_index();
    let mut world = World::new();
    let mut atlas = RangeMap::new(&mut world);
    let links: Buf<u16, 60> = Buf::new([0; 60]);
    let mesh = Mesh::from_native(DYN_MESH);
    let transform = Transform::new(Pose::identity());
    let mut models = Models::new(mesh, transform);
    let mut playback = Playback::new();
    let mut odd = false;
    let mut active = false;
    let mut completed_color = color_b.ptr();
    loop {
        let frame = playback.next();
        let mut back = color_b.ptr();
        if odd {
            back = color_a.ptr();
        }
        models.effects.prepare(frame);
        let mask = world.select_prepared_frame(frame);
        let mut change_prop = false;
        if RACE_PROP_COUNT != 0 {
            props.select(world.route_segment());
            change_prop = props.pending(frame);
        }
        if atlas.select(mask, &world) {
            atlas.resolve_links(links.as_array(), &world, map_link_limit(props.segment_count()));
        }
        let camera = world.camera();
        models.begin_frame(frame, camera);
        let shadow_mesh = models.mesh.ptr();
        let targets = UnitTargets { links: links.as_array(), color: back, depth: depth.ptr() };
        let shadows = ShadowDraw {
            mesh: shadow_mesh.slice(0, 0), transform: models.transform.ptr(),
            state: models.opaque.ptr(),
        };
        let mut cb = gpu.command_buffer();
        record_map_prefix(&mut cb, &mut world, &atlas, &props, &targets);
        let tail = record_units(cb, &mut world, &atlas, &mut models, &targets, &shadows);
        let list = tail.finish_list();
        if active {
            gpu.wait_list();
            last_present = prepared_map::present_frame(&mut display, last_present, completed_color);
        }
        if change_prop {
            props.apply_mock(gpu, frame);
        }
        gpu.submit_list(list);
        active = true;
        completed_color = back;
        odd = !odd;
    }
}

pub struct ShadowDraw {
    pub mesh: MeshPtr,
    pub transform: TransformPtr,
    pub state: RenderStatePtr,
}

pub struct UnitTargets {
    pub links: Array<u16>,
    pub color: ColorBufferPtr,
    pub depth: DepthBufferPtr,
}

// Reserve the prefix, dynamic solids and transparent tail in a 32-entry list.
const MAP_LINK_SLOTS: u16 = 32 - 3;
pub const MAP_LINK_WORDS: u16 = 2 + 2 * MAP_LINK_SLOTS;

pub fn map_link_limit(prop_segments: u16) -> u16 {
    // Reserve the shared-setup slot used by single-atlas prop rings.
    MAP_LINK_SLOTS - prop_segments - ((prop_segments != 0) as u16)
}

// Recording a Prepared prefix only touches the free command slot.
pub fn record_map_prefix(
    commands: &mut CommandBuffer, world: &mut World, atlas: &RangeMap,
    props: &RaceProps, targets: &UnitTargets,
) {
    let prop_segments = props.segment_count();
    let count = targets.links[0u16];
    let opaque = targets.links[1u16];
    let mut segments = count + prop_segments + 1;
    if opaque != 0 || prop_segments != 0 {
        segments += 1;
    }
    if prop_segments != 0 && PROP_ATLAS_GRID != 0 {
        segments += 1;
    }
    if count > opaque {
        segments += 1;
    }
    commands.begin_list(segments);
    let seed = atlas.seed_span();
    let seed_mesh = Mesh::from_native(TRACK_MESH.subset(seed.first, seed.count));
    let cutout_seed = seed.count != 0 && seed.item >= OPAQUE_COUNT;
    if cutout_seed {
        let empty = DrawSpan {
            first: 0,
            count: 0,
            material: 0,
            item: 0,
            page: 0,
        };
        world.record_prefix(commands, seed_mesh.ptr(), &empty, targets.color, targets.depth);
    } else {
        world.record_prefix(commands, seed_mesh.ptr(), &seed, targets.color, targets.depth);
    }
    atlas.link_ranges(commands, targets.links, 0, opaque);
    if RACE_PROP_COUNT != 0 {
        race_props::link(props, commands);
    }
}

pub fn record_units(
    mut commands: CommandBuffer, world: &mut World, atlas: &RangeMap,
    models: &mut Models, targets: &UnitTargets, shadows: &ShadowDraw,
) -> CommandBuffer {
    let camera = world.camera();
    let count = targets.links[0u16];
    let opaque = targets.links[1u16];
    let seed = atlas.seed_span();
    let cutout_seed = seed.count != 0 && seed.item >= OPAQUE_COUNT;
    // Prepared ranges and dynamic passes share the target set in the prefix.
    {
        let mut pass = commands.continue_list_pass();
        let shadow_mesh = shadows.mesh;
        if shadow_mesh.meshlet_count() != 0 {
            pass.set_camera(camera);
            pass.set_state(shadows.state);
            if LIVE_RAW {
                // The shared image includes PC336. Only the retired slot was updated.
                unsafe {
                    pass.draw_unlit_colored_with_entry(
                        shadows.transform, shadow_mesh, Rgba8::new(255, 255, 255, 128),
                        VertexEntry::new(336),
                    );
                }
            } else {
                pass.draw_unlit_material(
                    shadows.transform, shadow_mesh, &UnlitMaterial::colored(), 65535, 0x80ff,
                );
            }
        }
        models.record_depth_writers(&mut pass, 0, camera, ALL_PARTS);
        models.record_depth_writers(&mut pass, 1, camera, ALL_PARTS);
    }
    if cutout_seed {
        let seed_mesh = Mesh::from_native(TRACK_MESH.subset(seed.first, seed.count));
        world.record_cutout_seed(&mut commands, seed_mesh.ptr(), &seed, targets.color, targets.depth);
    }
    atlas.link_ranges(&mut commands, targets.links, opaque, count);
    if FX_ENABLED != 0 {
        let effect_mesh = Mesh::from_native(models.effects.mesh_desc());
        let effects = effect_mesh.ptr();
        record_unit_alpha(&mut commands, models, camera, effects);
    } else {
        let mesh = models.mesh.ptr();
        record_unit_alpha(&mut commands, models, camera, mesh);
    }
    commands
}

fn record_unit_alpha(
    commands: &mut CommandBuffer, models: &mut Models, camera: CameraPtr,
    effects: MeshPtr,
) {
    // Resume the same sorted alpha stream at each vehicle center.
    let mut shell = 1u16;
    while shell <= models.shell_count {
        {
            let mut pass = commands.continue_list_pass();
            models.record_alpha(&mut pass, camera, effects, shell);
            if FX_ENABLED != 0 {
                let rows = unsafe { models.shells.as_u16_array() };
                let depth = fix32::load_words(rows, (shell - 1) * SHELL_WORDS);
                models.effects.record_until(&mut pass, depth, effects);
            }
        }
        {
            let mut pass = commands.continue_list_pass();
            models.record_depth_writers(&mut pass, 0, camera, shell);
            models.record_depth_writers(&mut pass, 1, camera, shell);
        }
        shell += 1;
    }
    let mut pass = commands.continue_list_pass();
    models.record_alpha(&mut pass, camera, effects, ALL_PARTS);
    if FX_ENABLED != 0 {
        models.effects.record_until(&mut pass, fix!(-32768), effects);
    }
    models.record_beams(&mut pass, camera);
}
