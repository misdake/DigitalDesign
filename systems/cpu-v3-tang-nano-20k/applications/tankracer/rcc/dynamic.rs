//! Immutable models and sampled part records feed the ordinary SDK draw path.
use crate::dsl_rt::*;
mod boot_resources;
mod effects;
mod gpu_api;
mod gpu_board;
mod gpu_layout;
mod gpu_window;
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
use gpu_window::{gpu_memory_faulted, gpu_window_asset_read};
use playback::Playback;
use prepared_map::PreparedMap;
use race_props::RaceProps;
use range_map::RangeMap;
use render_settings::*;
use world::{DrawSpan, Selection, World};

// Use the wider table for packages with substantially more distinct models.
const MODEL_CACHE_ROWS: u16 = if LIVE_MATERIALS != 0 {
    32
} else if DYN_MODEL_COUNT > 512 {
    256
} else {
    64
};
const MODEL_CACHE_MASK: u16 = MODEL_CACHE_ROWS - 1;
const MODEL_CACHE_FOLD_SHIFT: u16 = if MODEL_CACHE_ROWS == 64 { 6 } else { 5 };
const LIGHT_PART: u16 = 0x8000;
const LIVE_TINT: u16 = 0x4000;
pub const LIGHT_TEXTURE_TILE: u16 = 0x2000;
pub const LIGHT_DEPTH_SHIFT: u16 = 1;
pub const TRIANGLE_ALPHA: u16 = 0x8000;
const TILED_SPRITE: u16 = 0x1000;
const SPRITE_PART: u16 = 0x0800;
const CLIPPED_SPRITE: u16 = 0x0400;
const REPEATED_SPRITE: u16 = 0x8000; // Sprite draw option in the cutout offset.
const SPRITE_BIAS_MASK: u16 = 0x07f8; // Signed Q5 bias for a projected card.
const SPRITE_SMALL_BLAST: u16 = 0x0800;
pub const SPRITE_CLIP: u16 = 0x8000;
pub const SPRITE_VIEW_EDGE: u16 = 0x4000;
pub const SPRITE_NATIVE_BLAST: u16 = 0x2000;
pub const SPRITE_WIDE_POSE: u16 = 0x1000;
pub const SPRITE_LOCAL_CARD: u16 = 4;
const EFFECT_FLAGS: u16 = LIGHT_PART | LIVE_TINT | LIGHT_TEXTURE_TILE
    | TILED_SPRITE | SPRITE_PART | CLIPPED_SPRITE;
pub const NO_SPRITE_TILE: u16 = 65535;
pub const BOOST_GLOW_FIRST_TILE_PAIR: u16 = 512;
const SHIELD_FOLD_COVERAGE: u16 = 3600;
const SHIELD_FOLD_AREA: fix32 = fix!(0.0375); // 900 of 400 × 240 pixels.
// Logical shield faces share the alpha order. Only visible faces have a draw row.
const SHIELD_FACE_FIRST: u16 = 0x3f00;
const SHIELD_FACE_WORDS: u16 = 4;
const SHIELD_FOLDED_ALPHA: u16 = 0x8000;
pub const SHELL_PART: u16 = 0x4000;
// The source pose already has nine signed Q12 basis words and six Q16
// translation words. Expand only at the ordinary SDK draw entry point.
const PART_WORDS: u16 = 23;
const PART_POSE: u16 = 6;
const PART_DEPTH: u16 = 21;
// These models have no cutout draws. Their unused cutout offset marks
// the per-face bounds used to delimit the reference light runs.
const PROFILE_PARACHUTE: u16 = 65535;
const PROFILE_ROLLS0: u16 = 65534;
const PROFILE_ROLLS1: u16 = 65533;
const ALL_PARTS: u16 = 0;
const FAR_ALPHA: u16 = 1;
const NEAR_ALPHA: u16 = 2;
const SHELL_COLOR: u16 = 3;

pub struct Models {
    mesh: Mesh,
    parts: Ptr,
    shield_faces: Ptr,
    next_live: u16,
    live_overflow: u16,
    materials: Ptr,
    model_cache: Ptr,
    // Each phase stores its count followed by part offsets with the half-color bit.
    phase_parts: Ptr,
    transform: Transform,
    opaque: RenderState,
    cutout: RenderState,
    alpha: RenderState,
    light: RenderState,
    effects: Effects,
    pickup: pickup_mesh::Batch,
    shell_color: RenderState,
    shell_depth: fix32,
    shell_active: bool,
    live_textures_dirty: bool,
}

// Read each axis after the previous frustum plane has accepted the model.
#[inline]
fn view_dot(axis: &Vec4, position: vec4) -> fix32 {
    fdot(vec4::new(axis.x, axis.y, axis.z, axis.w), position)
}

impl Models {
    pub fn new(mesh: Mesh, transform: Transform) -> Self {
        let state = RenderStateDesc::opaque(Lighting::ambient(fix32::one()))
            .with_depth(DepthFunc::LessEqual, true)
            .with_filter(TextureFilter::Trilinear);
        // Immutable model metadata stays hot while the posed parts change.
        // Eight contiguous descriptor words per model, then one tag per row.
        let model_cache = malloc(MODEL_CACHE_ROWS * 9);
        let mut tags = unsafe { model_cache.add((MODEL_CACHE_ROWS * 8) as i16).as_u16_array() };
        let mut index: u16 = 0;
        while index < MODEL_CACHE_ROWS {
            tags[index] = 65535;
            index += 1;
        }
        let mut materials = Ptr::from_addr(0);
        if LIVE_MATERIALS != 0 {
            materials = malloc(LIVE_MATERIALS * 3);
            init_live_materials(unsafe { materials.as_array::<UnlitMaterial>() });
        }
        if LIVE_PICKUP_STYLE_COUNT != 0
            && LIVE_ALPHA_WORDS < 1 + DYN_INSTANCES + LIVE_SHIELD_SOURCE_FACES + LIVE_PROJECTED_LIGHT_FACES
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
                malloc(3 * (DYN_INSTANCES + 1) + LIVE_SHIELD_SOURCE_FACES)
            },
            shield_faces: if LIVE_SHIELD_SOURCE_FACES == 0 { Ptr::from_addr(0) }
                else { malloc(LIVE_SHIELD_SOURCE_FACES * SHIELD_FACE_WORDS) },
            effects: Effects::new(),
            pickup: pickup_mesh::Batch::new(),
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
            shell_depth: fix32::zero(),
            shell_active: false,
            live_textures_dirty: false,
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
            return live_alpha_parts();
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
        self.shell_active = false;
        visible[0u16] = 0;
        visible[stride] = 0;
        let mut alpha = self.alpha_parts();
        alpha[0u16] = 0;
    }

    fn publish_position(&mut self, token: u16, point: vec3, item: u16, view: &Mat3x4, flags: u16) -> u16 {
        let mut records = unsafe { self.parts.as_u16_array() };
        let mut visible = unsafe { self.phase_parts.as_u16_array() };
        let stride = DYN_INSTANCES + 1;
        let cache = self.model_cache;
        let at = item * PART_WORDS;
        if token != 65535 {
            let id = token & 16383;
            if id >= DYN_MODEL_COUNT {
                halt(0x7c11);
            }
            let key = (id ^ (id >> MODEL_CACHE_FOLD_SHIFT)) & MODEL_CACHE_MASK;
            let model = unsafe { cache.add((key * 8) as i16).as_u16_array() };
            let mut tags = unsafe { cache.add((MODEL_CACHE_ROWS * 8) as i16).as_u16_array() };
            if tags[key] != id {
                if DYN_MODEL_COUNT <= 8192 {
                    if !gpu_window_asset_read(model, DYN_MODELS.first_sector, id * 8, 8) {
                        halt(0x7c15);
                    }
                } else {
                    let sector = DYN_MODELS.first_sector + (id >> 3);
                    let offset = (id & 7) * 8;
                    if !gpu_window_asset_read(model, sector, offset, 8) {
                        halt(0x7c15);
                    }
                }
                tags[key] = id;
            }
            let radius_q8 = model[6u16];
            let distance_q8 = model[7u16];
            let radius = fix32::from_words(radius_q8 << 8, ((radius_q8 as i16) >> 8) as u16);
            let distance = fix32::from_words(distance_q8 << 8, ((distance_q8 as i16) >> 8) as u16);
            let position = vec4::new(point.x(), point.y(), point.z(), fix32::one());
            let z = -view_dot(&view.row2, position);
            if z > -radius
                && z < distance + radius
                && view_dot(&view.row0, position).abs() < z * fix!(0.8) + radius
                && view_dot(&view.row1, position).abs() < z * fix!(0.5) + radius
            {
                let needed = 1 + (flags & 1);
                if item + needed > DYN_INSTANCES {
                    self.live_overflow += needed;
                    return 65535;
                }
                records[at] = model[0u16];
                records[at + 1] = if LIVE_PROFILE_FACES != 0 && id == LIVE_PROFILE_MODEL {
                    PROFILE_PARACHUTE
                } else if LIVE_PROFILE_ROLLS_FACES != 0 && id == LIVE_PROFILE_ROLLS0 {
                    PROFILE_ROLLS0
                } else if LIVE_PROFILE_ROLLS_FACES != 0 && id == LIVE_PROFILE_ROLLS1 {
                    PROFILE_ROLLS1
                } else {
                    model[1u16]
                };
                records[at + 2] = model[2u16];
                let opaque = model[3u16];
                let cutout = model[4u16];
                let alpha = model[5u16];
                records[at + 3] = opaque;
                records[at + 4] = cutout;
                records[at + 5] = alpha | (flags & LIGHT_PART);
                let mut part = at | (token & 0x8000);
                if self.shell_active {
                    part |= token & SHELL_PART;
                }
                if opaque != 0 {
                    let n = visible[0u16] + 1;
                    visible[n] = part;
                    visible[0u16] = n;
                }
                if cutout != 0 {
                    let n = visible[stride] + 1;
                    visible[stride + n] = part;
                    visible[stride] = n;
                }
                if alpha != 0 {
                    let mut parts = self.alpha_parts();
                    let n = parts[0u16] + 1;
                    parts[n] = part;
                    parts[0u16] = n;
                }
                fix32::store_words(records, at + PART_DEPTH, z);
                return at + PART_POSE;
            }
        }
        65535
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

    pub fn publish_live_columns(&mut self, source: Array<u16>, basis: u16, translation: u16,
                                token: u16, view: &Mat3x4) {
        let point = live_pose::part_position(source, translation);
        let pose = self.publish_position(token, point, self.next_live, view, 0);
        if pose != 65535 {
            let mut records = unsafe { self.parts.as_u16_array() };
            let mut i = 0u16;
            while i < 9 {
                records[pose + i] = source[basis + i * 2];
                i += 1;
            }
            vec3::store_words(records, pose + 9, point);
            self.next_live += 1;
        }
    }

    pub fn set_shell_center(&mut self, center: vec3, view: &Mat3x4) {
        let p = vec4::new(center.x(), center.y(), center.z(), fix32::one());
        let v = view.row2;
        self.shell_depth = -fdot(vec4::new(v.x, v.y, v.z, v.w), p);
        self.shell_active = true;
    }

    pub fn publish_shield_face(
        &mut self, rows: Array<u16>, view: &Mat3x4, depth: fix32, cover: u16, face: u16,
    ) {
        let mut visible = self.alpha_parts();
        let next = visible[0u16] + 1;
        let mut part = 65535u16;
        if rows[0u16] != 65535 && self.publish(rows, self.next_live, view, LIGHT_PART) {
            part = visible[next];
            let records = unsafe { self.parts.as_u16_array() };
            fix32::store_words(records, (part & 0x3fff) + PART_DEPTH, depth);
            self.next_live += 1;
        }
        let mut shield = unsafe { self.shield_faces.as_u16_array() };
        let at = face * SHIELD_FACE_WORDS;
        fix32::store_words(shield, at, depth);
        shield[at + 2] = cover;
        shield[at + 3] = part;
        visible[next] = SHIELD_FACE_FIRST + face;
        visible[0u16] = next;
    }

    // Local cards with the model's own texture need only two World columns.
    pub fn flat_sprite_pose(&mut self, token: u16, center: vec3, view: &Mat3x4) -> Ptr {
        let pose = self.publish_position(token, center, self.next_live, view, LIGHT_PART);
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

    // The caller finishes the returned pose before reserving another draw.
    pub fn reserve_sprite(&mut self, token: u16, center: vec3, view: &Mat3x4) -> u16 {
        self.publish_position(token, center, self.next_live, view, LIGHT_PART)
    }

    pub fn finish_sprite(
        &mut self, pose: u16, rows: Array<u16>, correction: fix32, texture_pair: u16, face: u16,
    ) {
        self.store_sampled_pose(pose, rows);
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
            records[at + 3] = rows[16u16];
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
        let pose = self.reserve_sprite(token, vec3::load_words(rows, 10), view);
        if pose != 65535 {
            self.finish_sprite(pose, rows, correction, texture_pair, face);
        }
    }

    pub fn live_texture_changed(&mut self) {
        self.live_textures_dirty = true;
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
            let part = self.pickup.publish(rows, paint.lo_bits(), depth, fraction);
            let mut visible = self.alpha_parts();
            let next = visible[0u16] + 1;
            visible[next] = part;
            visible[0u16] = next;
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

    pub fn live_overflow(&self) -> u16 {
        self.live_overflow
    }

    pub fn sort_live_depth_writers(&self, view: &Mat3x4) {
        let records = unsafe { self.parts.as_u16_array() };
        let stride = DYN_INSTANCES + 1;
        let forward = vec3::new(view.row2.x, view.row2.y, view.row2.z);
        let mut start = 0u16;
        while start <= stride {
            let phase = self.phase_parts.add(start as i16);
            let mut parts = unsafe { phase.as_u16_array() };
            let count = parts[0u16];
            let mut item = 2u16;
            while item <= count {
                let part = parts[item];
                let at = part & 0x3fff;
                let depth = fix32::load_words(records, at + PART_DEPTH);
                let mut slot = item;
                while slot > 1 {
                    let previous = parts[slot - 1];
                    let from = previous & 0x3fff;
                    let other = fix32::load_words(records, from + PART_DEPTH);
                    if other > depth || (other == depth
                        && view_depth_tail(records, from, forward) <= view_depth_tail(records, at, forward))
                    {
                        break;
                    }
                    parts[slot] = previous;
                    slot -= 1;
                }
                parts[slot] = part;
                item += 1;
            }
            start += stride;
        }
    }

    pub fn sort_live_alpha(&self, view: &Mat3x4) {
        let saved = read_dseg_page(3);
        if self.pickup.sources != 0 || (LIVE_PICKUP_STYLE_COUNT != 0 && FX_ENABLED == 0) {
            self.pickup.begin(view);
        }
        let records = unsafe { self.parts.as_u16_array() };
        let shield = unsafe { self.shield_faces.as_u16_array() };
        let visible = self.alpha_parts();
        let count = visible[0u16];
        let scratch = map_stage::groups_scratch();
        if count > 1 && count <= GROUP_SCRATCH_WORDS / 4 && scratch.addr() != 0 {
            sort_cached_alpha(records, shield, visible, unsafe { scratch.as_u16_array() }, count);
        } else if count > 1 {
            sort_alpha_parts(records, shield, visible, count);
        }
        assign_sprite_profiles(records, shield, visible, count, view);
        pickup_mesh::restore(saved);
    }

    fn record(&mut self, pass: &mut Pass, phase: u16, camera: CameraPtr, effects: MeshPtr, filter: u16) {
        if phase == 2 && self.live_textures_dirty {
            pass.invalidate_textures();
            self.live_textures_dirty = false;
        }
        let records = unsafe { self.parts.as_u16_array() };
        let shield = unsafe { self.shield_faces.as_u16_array() };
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
        let mut state = self.opaque.ptr();
        if phase == 1 {
            state = self.cutout.ptr();
        }
        if phase == 2 {
            state = self.alpha.ptr();
        }
        if filter == SHELL_COLOR {
            state = self.shell_color.ptr();
        }
        pass.set_state(state);
        let mut light_state = false;
        let phase_start = self.phase_parts.add((phase * (DYN_INSTANCES + 1)) as i16);
        let visible = if phase == 2 {
            self.alpha_parts()
        } else {
            unsafe { phase_start.as_u16_array() }
        };
        let count_visible = visible[0u16];
        let raw_world: Buf<u16, 24> = Buf::new([0; 24]);
        let position = raw_world.as_array();
        let shell_filter = if filter == SHELL_COLOR { SHELL_PART } else { 0 };
        let mut instance: u16 = 1;
        while instance <= count_visible {
            let mut part = visible[instance];
            if phase == 2 && pickup_face(part) {
                let z = pickup_mesh::depth(part);
                if !alpha_in_shell_pass(filter, z, self.shell_depth) {
                    instance += 1;
                    continue;
                }
                if self.effects.record_until(pass, z, effects) || !light_state {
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
                            || !alpha_in_shell_pass(filter, pickup_mesh::depth(part), self.shell_depth)
                            || pickup_mesh::atlas(part) != atlas
                        {
                            break;
                        }
                    }
                    self.pickup.finish_group(atlas);
                    self.pickup.record(pass, first, atlas);
                } else {
                    let transform = &mut self.transform;
                    draw_single_pickup(pass, transform, self.mesh.ptr(), part, position);
                    instance += 1;
                }
                continue;
            }
            let mut folded_shield = false;
            if phase == 2 && part & 0x3fff >= SHIELD_FACE_FIRST {
                let face = (part - SHIELD_FACE_FIRST) * SHIELD_FACE_WORDS;
                part = shield[face + 3];
                if part == 65535 {
                    instance += 1;
                    continue;
                }
                folded_shield = shield[face + 2] & SHIELD_FOLDED_ALPHA != 0;
            }
            let at = part & 0x3fff;
            if part & SHELL_PART != shell_filter {
                instance += 1;
                continue;
            }
            let mut word = records[at + phase];
            let count = records[at + phase + 3] & !EFFECT_FLAGS;
            if phase == 2 {
                // The offline light bake picked its area profile before clipping.
                // Keep this card in the sort and omit it only when recording.
                if records[at + 5] & CLIPPED_SPRITE != 0 {
                    instance += 1;
                    continue;
                }
                let z = fix32::load_words(records, at + PART_DEPTH);
                if !alpha_in_shell_pass(filter, z, self.shell_depth) {
                    instance += 1;
                    continue;
                }
                let light = records[at + 5] & LIGHT_PART != 0;
                if self.effects.record_until(pass, z, effects) || (light as u16) != (light_state as u16) {
                    pass.set_state(if light { self.light.ptr() } else { state });
                    light_state = light;
                }
                if is_tiled_smoke(records, at) && records[at + 1] & SPRITE_LOCAL_CARD != 0 {
                    let pose = at + PART_POSE;
                    expand_wide_sprite_world(position, records, pose);
                    let mut axis = 0u16;
                    while axis < 3 {
                        fix32::store_words(position, axis * 8 + 6, fix32::load_words(records, pose + 9 + axis * 2));
                        axis += 1;
                    }
                    let card = UnlitAssetDraws {
                        asset: LIVE_SMOKE_DRAWS, word: records[at] * 5, count: 1, half_color: false,
                    };
                    unsafe {
                        pass.draw_unlit_asset_batch_at_world(&mut self.transform, &self.mesh, materials, &card, position);
                    }
                    instance += 1;
                    continue;
                }
                if LIVE_PICKUP_STYLE_COUNT != 0 && FX_ENABLED == 0
                    && self.pickup.smoke_room() && billboard_page(records, at) != 0
                {
                    let end = self.record_billboard_run(pass, instance, filter);
                    if end > instance {
                        instance = end;
                        continue;
                    }
                }
            }
            let transform = &mut self.transform;
            expand_world(position, records, at + PART_POSE);
            let sprite_options = if records[at + 5] & SPRITE_PART != 0 { records[at + 1] } else { 0 };
            if phase == 2 && sprite_options & SPRITE_VIEW_EDGE != 0 {
                expand_sprite_fractions(position, records, at + PART_POSE);
                if self.pickup.room() {
                    let view = camera.view();
                    let saved = read_dseg_page(3);
                    self.pickup.begin(&view);
                    pickup_mesh::restore(saved);
                    let atlas = live_pickup_light_base();
                    let tile = blast_atlas_tile(records[at + PART_POSE + 8], sprite_options);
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
                    if sprite_options & REPEATED_SPRITE != 0 {
                        self.pickup.record(pass, first, atlas);
                    }
                    instance += 1;
                    continue;
                }
            }
            if filter == SHELL_COLOR {
                let world = transform.ptr();
                world.set_unlit_world(position);
                let mesh = self.mesh.ptr();
                let data: Buf<u16, 5> = Buf::new([0; 5]);
                let draw = data.as_array();
                let mut remaining = count;
                while remaining != 0 {
                    if !gpu_window_asset_read(draw, DYN_DRAWS.first_sector, word, 5) {
                        halt(0x7c15);
                    }
                    let mut rg = draw[3u16];
                    let mut b = draw[4u16] & 255;
                    if part & 0x8000 != 0 {
                        rg = (rg >> 1) & 0x7f7f;
                        b >>= 1;
                    }
                    let alpha = (fix32::from_int((draw[4u16] >> 8) as i16)
                        * VEHICLE_OPACITY).to_int() as u16;
                    let range = mesh.slice(draw[0u16], draw[1u16]);
                    pass.draw_unlit_material(world, range, &materials[draw[2u16]], rg, b | (alpha << 8));
                    word += 5;
                    remaining -= 1;
                }
                instance += 1;
                continue;
            }
            if folded_shield {
                let data: Buf<u16, 5> = Buf::new([0; 5]);
                let draw = data.as_array();
                if count != 1 || !gpu_window_asset_read(draw, DYN_DRAWS.first_sector, word, 5) {
                    halt(0x7c15);
                }
                let world = transform.ptr();
                world.set_unlit_world(position);
                let mesh = self.mesh.ptr();
                let range = mesh.slice(draw[0u16], draw[1u16]);
                let material = live_shield_folded_material();
                pass.draw_unlit_material(world, range, &material, draw[3u16], draw[4u16]);
                instance += 1;
                continue;
            }
            let style = records[at + 5] & (LIVE_TINT | LIGHT_TEXTURE_TILE | TILED_SPRITE);
            let sprite_face = sprite_options & 3;
            if phase == 2 && sprite_options & SPRITE_SMALL_BLAST != 0 {
                let mut frame = records[at + PART_POSE + 8];
                if sprite_options & SPRITE_NATIVE_BLAST != 0 {
                    frame = records[at + 3] >> 12;
                    expand_wide_sprite_world(position, records, at + PART_POSE);
                }
                let first = live_small_blast_meshlet(frame);
                let start = if sprite_face == 0 { first } else { first + sprite_face - 1 };
                let world = transform.ptr();
                world.set_unlit_world(position);
                let mesh = self.mesh.ptr();
                let range = mesh.slice(start, 1);
                let material = live_small_blast_material();
                pass.draw_unlit_material(world, range, &material, 65535, 65535);
                if sprite_options & REPEATED_SPRITE != 0 {
                    pass.draw_unlit_material(world, range, &material, 65535, 65535);
                }
                instance += 1;
                continue;
            }
            if phase == 2 && (style != 0 || sprite_face != 0) {
                let data: Buf<u16, 5> = Buf::new([0; 5]);
                let draw = data.as_array();
                if !gpu_window_asset_read(draw, DYN_DRAWS.first_sector, word, 5) {
                    halt(0x7c15);
                }
                if sprite_options & SPRITE_WIDE_POSE != 0 {
                    expand_wide_sprite_world(position, records, at + PART_POSE);
                } else if sprite_face != 0 {
                    expand_sprite_fractions(position, records, at + PART_POSE);
                }
                let world = transform.ptr();
                world.set_unlit_world(position);
                let mesh = self.mesh.ptr();
                let first = draw[0u16];
                let mut start = first;
                let mut length = draw[1u16];
                if sprite_face != 0 {
                    start += sprite_face - 1;
                    length = 1;
                }
                let range = mesh.slice(start, length);
                if style == TILED_SPRITE {
                    let sprite = records[at];
                    let sector = live_sprite_tile_base() + sprite * 8;
                    if sprite_face == 0 {
                        let lower = mesh.slice(first, 1);
                        let upper = mesh.slice(first + 1, 1);
                        draw_light_texture(pass, world, lower, sector, 4);
                        draw_light_texture(pass, world, upper, sector + 4, 4);
                        if sprite_options & REPEATED_SPRITE != 0 {
                            draw_light_texture(pass, world, lower, sector, 4);
                            draw_light_texture(pass, world, upper, sector + 4, 4);
                        }
                    } else {
                        draw_light_texture(pass, world, range, sector + (sprite_face - 1) * 4, 4);
                    }
                } else if style == LIGHT_TEXTURE_TILE {
                    draw_light_texture(pass, world, range, records[at], records[at + 1]);
                } else if style == LIVE_TINT {
                    pass.draw_unlit_material(
                        world, range, &materials[draw[2u16]],
                        records[at], (draw[4u16] & 0xff00) | records[at + 1],
                    );
                } else {
                    pass.draw_unlit_material(world, range, &materials[draw[2u16]], draw[3u16], draw[4u16]);
                }
                instance += 1;
                continue;
            }
            batch.half_color = part & 32768 != 0;
            if phase == 2 && FX_ENABLED == 0 && GROUP_SCRATCH_WORDS >= 7 * 24
                && !self.shell_active && count == 1 && sprite_options == 0 && instance < count_visible
            {
                let next = visible[instance + 1];
                let next_at = next & 0x3fff;
                let flags = records[at + 5];
                if same_single_alpha_row(records, next, next_at, part, word, flags) {
                    // The run is synchronous. No other draw uses selection scratch here.
                    let scratch = map_stage::groups_scratch();
                    let following = unsafe { scratch.as_u16_array() };
                    let mut more = 0u16;
                    while more < 7 && instance + more < count_visible {
                        let next = visible[instance + more + 1];
                        let next_at = next & 0x3fff;
                        if !same_single_alpha_row(records, next, next_at, part, word, flags) {
                            break;
                        }
                        let pose = unsafe { scratch.add((more * 24) as i16).as_u16_array() };
                        expand_world(pose, records, next_at + PART_POSE);
                        more += 1;
                    }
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
            let mut pending = count;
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
                        transform, &self.mesh, materials, &batch, position,
                    );
                }
                word += chunk * 5;
                pending -= chunk;
            }
            instance += 1;
        }
    }

    fn record_billboard_run(&mut self, pass: &mut Pass, first: u16, filter: u16) -> u16 {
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
            // The area profile has already accounted for these cards.
            // A card without a draw cannot separate two runs of visible faces.
            if at < pickup_mesh::FIRST_FACE && records[at + 5] & CLIPPED_SPRITE != 0 {
                item += 1;
                continue;
            }
            if part & SHELL_PART != 0 || billboard_page(records, at) != page
                || !alpha_in_shell_pass(filter, fix32::load_words(records, at + PART_DEPTH), self.shell_depth)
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
                let tile = blast_atlas_tile(tail >> 12, options);
                sector = blast + (((tile & 15) << 4) | (tile >> 4)) * 4;
            }
            let repeat = options & REPEATED_SPRITE;
            let bias = (options & SPRITE_BIAS_MASK) >> 3;
            let face = (options & 3) << 8;
            let control = bias | repeat | face | if main { 0x4000 } else { 0 };
            if !self.pickup.add_billboard(center, x, y, sector, control) {
                break;
            }
            item += 1;
        }
        if self.pickup.record_billboards(pass, smoke, blast) { item } else { first }
    }
}

fn blast_atlas_tile(frame: u16, options: u16) -> u16 {
    let band = if options & SPRITE_SMALL_BLAST != 0 { 16 } else { 0 };
    (LIVE_PICKUP_STYLE_COUNT + frame + band) * 2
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

fn is_tiled_smoke(records: Array<u16>, at: u16) -> bool {
    at < pickup_mesh::FIRST_FACE
        && records[at + 5] & (TILED_SPRITE | SPRITE_PART | CLIPPED_SPRITE | LIGHT_PART)
            == (TILED_SPRITE | SPRITE_PART | LIGHT_PART)
        && records[at] < BOOST_GLOW_FIRST_TILE_PAIR
        && records[at + 1] & 3 == 0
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

fn expand_world(mut output: Array<u16>, records: Array<u16>, at: u16) {
    let mut axis = 0u16;
    while axis < 3 {
        let mut column = 0u16;
        while column < 3 {
            let value = records[at + axis + column * 3];
            output[axis * 8 + column * 2] = value << 4;
            output[axis * 8 + column * 2 + 1] = ((value as i16) >> 12) as u16;
            column += 1;
        }
        output[axis * 8 + 6] = records[at + 9 + axis * 2];
        output[axis * 8 + 7] = records[at + 10 + axis * 2];
        axis += 1;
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

fn expand_wide_sprite_world(mut output: Array<u16>, records: Array<u16>, pose: u16) {
    let x = wide_sprite_column(records, pose, 0) * fix!(0.0625);
    let y = wide_sprite_column(records, pose, 8) * fix!(0.0625);
    fix32::store_words(output, 0, x.x());
    fix32::store_words(output, 8, x.y());
    fix32::store_words(output, 16, x.z());
    fix32::store_words(output, 2, y.x());
    fix32::store_words(output, 10, y.y());
    fix32::store_words(output, 18, y.z());
    let mut row = 0u16;
    while row < 24 {
        output[row + 4] = 0;
        output[row + 5] = 0;
        row += 8;
    }
}

fn draw_light_texture(pass: &mut Pass, world: TransformPtr, range: MeshPtr, sector: u16, size_log2: u16) {
    let sectors = if size_log2 == 5 { 16 } else { 4 };
    let memory = unsafe { GpuMemory::from_sectors(sector, sectors) };
    let desc = TextureDesc { memory, size_log2, full_mip: false, format: TextureFormat::Rgba4444 };
    let material = UnlitMaterial::textured(desc, TextureAddressMode::ClampToEdge);
    pass.draw_unlit_material(world, range, &material, 65535, 65535);
}

fn draw_single_pickup(pass: &mut Pass, transform: &mut Transform, mesh: MeshPtr, part: u16, world: Array<u16>) {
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
    let handle = transform.ptr();
    handle.set_unlit_world(world);
    draw_light_texture(pass, handle, mesh.slice(data[0u16], data[1u16]), sector, 4);
}

#[inline]
fn alpha_in_shell_pass(filter: u16, depth: fix32, shell: fix32) -> bool {
    (filter != FAR_ALPHA || depth >= shell) && (filter != NEAR_ALPHA || depth < shell)
}

#[inline]
fn pickup_face(part: u16) -> bool {
    LIVE_PICKUP_STYLE_COUNT != 0 && part >= pickup_mesh::FIRST_FACE && part < SHIELD_FACE_FIRST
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
        fix32::store_words(keys, row, alpha_depth(records, shield, part));
        keys[row + 2] = light_depth_fraction(records, at);
        keys[row + 3] = part;
        visible[item] = row | ((alpha_flags(records, at) & LIGHT_PART != 0) as u16);
        item += 1;
    }
    let mut gap = 1u16;
    while gap * 3 + 1 < count { gap = gap * 3 + 1; }
    while gap != 0 {
        item = 1 + gap;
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
        gap = (gap - 1) / 3;
    }
    item = 1;
    while item <= count {
        visible[item] = keys[(visible[item] & 65534) + 3];
        item += 1;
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
    if records[at + 5] & (LIGHT_TEXTURE_TILE | LIVE_TINT) != 0 {
        return records[at + 4];
    }
    0
}

// Terrain alpha is recorded through Prepared ranges. Its original triangle
// depths still delimit the back-to-front effect runs used by the art profile.
fn static_alpha_cuts(
    records: Array<u16>, shield: Array<u16>, visible: Array<u16>, count: u16, view: &Mat3x4, mut cuts: Array<u16>,
) {
    if count < 2 {
        return;
    }
    let row0 = vec4::new(view.row0.x, view.row0.y, view.row0.z, view.row0.w);
    let row1 = vec4::new(view.row1.x, view.row1.y, view.row1.z, view.row1.w);
    let row2 = vec4::new(view.row2.x, view.row2.y, view.row2.z, view.row2.w);
    let side_x = fix!(0.78125);
    let side_y = fix!(0.46875);
    // The source's camera-facing foliage expands along world XZ only.
    let right = vec3::new(row0.x(), fix32::zero(), row0.z());
    let up = vec3::new(row1.x(), fix32::zero(), row1.z());
    let depth_axis = vec3::new(row2.x(), fix32::zero(), row2.z());
    let left_support = plane_axis_length(right - depth_axis * side_x);
    let right_support = plane_axis_length(right + depth_axis * side_x);
    let bottom_support = plane_axis_length(up - depth_axis * side_y);
    let top_support = plane_axis_length(up + depth_axis * side_y);
    let farthest = alpha_depth(records, shield, visible[1u16]);
    let nearest = alpha_depth(records, shield, visible[count]);
    let scratch: Buf<u16, 128> = Buf::new([0; 128]);
    let bounds = scratch.as_array();
    let mut first = 0u16;
    while first < ALPHA_TRIANGLE_COUNT {
        let mut length = ALPHA_TRIANGLE_COUNT - first;
        if length > 16 {
            length = 16;
        }
        if !gpu_window_asset_read(bounds, MAP_ALPHA_TRIANGLE_BOUNDS.first_sector, first * 8, length * 8) {
            halt(0x7c19);
        }
        let mut at = 0u16;
        while at < length * 8 {
            let point = vec4::new(fix32::load_words(bounds, at), fix32::load_words(bounds, at + 2),
                                  fix32::load_words(bounds, at + 4), fix32::one());
            let depth = -fdot(row2, point);
            if depth > nearest && depth <= farthest && depth > fix32::zero() {
                let radius_q8 = bounds[at + 6];
                let billboard_q8 = bounds[at + 7];
                let radius = fix32::from_words(radius_q8 << 8, radius_q8 >> 8);
                let billboard = fix32::from_words(billboard_q8 << 8, billboard_q8 >> 8);
                let x = fdot(row0, point);
                let y = fdot(row1, point);
                let x_support = if x >= fix32::zero() { right_support } else { left_support };
                let y_support = if y >= fix32::zero() { top_support } else { bottom_support };
                let margin = (point.x().abs() + point.y().abs() + point.z().abs()
                    + row0.w().abs() + row1.w().abs() + row2.w().abs()
                    + radius + billboard + fix32::one()) * fix!(0.0002);
                if x.abs() <= depth * side_x + radius * fix!(1.269) + billboard * x_support + margin
                    && y.abs() <= depth * side_y + radius * fix!(1.105) + billboard * y_support + margin
                {
                    let cut = alpha_cut_index(records, shield, visible, count, depth, false);
                    cuts[cut >> 4] |= 1u16 << (cut & 15);
                }
            }
            at += 8;
        }
        first += length;
    }
}

fn plane_axis_length(axis: vec3) -> fix32 {
    let square = fdot(axis, axis);
    if square == fix32::zero() { square } else { square * frsqrt(square) }
}

fn alpha_cut_index(
    records: Array<u16>, shield: Array<u16>, visible: Array<u16>, count: u16, depth: fix32, after_equal: bool,
) -> u16 {
    let mut lo = 1u16;
    let mut hi = count + 1;
    while lo < hi {
        let mid = (lo + hi) >> 1;
        let z = alpha_depth(records, shield, visible[mid]);
        if z > depth || (after_equal && z == depth) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn profile_mesh(records: Array<u16>, at: u16) -> bool {
    LIVE_PROFILE_FACES != 0 && at < SHIELD_FACE_FIRST && !pickup_face(at)
        && records[at + 5] & LIGHT_PART == 0 && records[at + 4] == 0
        && records[at + 1] >= PROFILE_ROLLS1
}

fn alpha_plane(
    planes: Array<u16>, at: u16, normal: vec3, offset: fix32, margin_unit: fix32,
) {
    vec3::store_words(planes, at, normal);
    fix32::store_words(planes, at + 6, offset);
    fix32::store_words(planes, at + 10, margin_unit);
}

fn alpha_planes(planes: Array<u16>, view: &Mat3x4, x: vec3, y: vec3, z: vec3) {
    let a = view.row0;
    let b = view.row1;
    let c = view.row2;
    let right = vec3::new(a.x, a.y, a.z) * fix!(1.28);
    let up = vec3::new(b.x, b.y, b.z) * fix!(2.1333333333333333);
    let forward = vec3::new(-c.x, -c.y, -c.z);
    let horizontal = a.w * fix!(1.28);
    let vertical = b.w * fix!(2.1333333333333333);
    let scale = fix32::from_words(MAP_LIVE_SCALE[0u16], MAP_LIVE_SCALE[1u16]);
    // Same side planes and 0.1..4000 range as the source view projection.
    alpha_plane(planes, 0, forward + right, -c.w + horizontal, scale);
    alpha_plane(planes, 12, forward - right, -c.w - horizontal, scale);
    alpha_plane(planes, 24, forward + up, -c.w + vertical, scale);
    alpha_plane(planes, 36, forward - up, -c.w - vertical, scale);
    // Normalize the near/far planes and scale their roundoff allowance with them.
    alpha_plane(planes, 48, forward, -c.w - scale * fix!(0.1), scale * fix!(0.4999875));
    alpha_plane(planes, 60, -forward, c.w + scale * fix!(4000), scale * fix!(19999.5));
    let mut at = 0u16;
    while at < 72 {
        let normal = vec3::load_words(planes, at);
        let local = vec3::new(fdot(normal, x), fdot(normal, y), fdot(normal, z));
        let square = fdot(local, local);
        let support = if square == fix32::zero() { square } else { square * frsqrt(square) };
        fix32::store_words(planes, at + 8, support);
        at += 12;
    }
}

fn alpha_sphere_visible(planes: Array<u16>, center: vec3, radius: fix32) -> bool {
    let absolute = center.abs();
    let mut at = 0u16;
    while at < 72 {
        let normal = vec3::load_words(planes, at);
        let offset = fix32::load_words(planes, at + 6);
        let bound = radius * fix32::load_words(planes, at + 8);
        let margin_unit = fix32::load_words(planes, at + 10);
        let margin = (fdot(normal.abs(), absolute) + offset.abs() + bound + margin_unit) * fix!(0.0001);
        if fdot(normal, center) + offset < -bound - margin {
            return false;
        }
        at += 12;
    }
    true
}

fn rolls_point(vertices: Array<u16>, at: u16) -> vec3 {
    let x = vertices[at];
    let y = vertices[at + 1];
    let z = vertices[at + 2];
    vec3::new(
        fix32::from_words(x << 6, ((x as i16) >> 10) as u16),
        fix32::from_words(y << 6, ((y as i16) >> 10) as u16),
        fix32::from_words(z << 6, ((z as i16) >> 10) as u16),
    )
}

fn rolls_radius(a: vec3, b: vec3, c: vec3) -> fix32 {
    let mut squared = fdot(a, a);
    let b2 = fdot(b, b);
    let c2 = fdot(c, c);
    if b2 > squared { squared = b2; }
    if c2 > squared { squared = c2; }
    if squared == fix32::zero() { return squared; }
    squared * frsqrt(squared) + fix!(0.00390625)
}

fn model_alpha_cuts(
    records: Array<u16>, shield: Array<u16>, visible: Array<u16>, view: &Mat3x4, mut cuts: Array<u16>,
) {
    let count = visible[0u16];
    if LIVE_PROFILE_FACES == 0 || count < 2 {
        return;
    }
    let farthest = alpha_depth(records, shield, visible[1u16]);
    let nearest = alpha_depth(records, shield, visible[count]);
    let scratch = map_stage::groups_scratch();
    let vertices = unsafe { scratch.as_u16_array() };
    let plane_words: Buf<u16, 72> = Buf::new([0; 72]);
    let planes = plane_words.as_array();
    let mut item = 1u16;
    while item <= count {
        let at = visible[item] & 0x3fff;
        if profile_mesh(records, at) {
            let kind = records[at + 1];
            let rolls = kind != PROFILE_PARACHUTE;
            let source = if kind == PROFILE_ROLLS1 { LIVE_PROFILE_ROLLS_VERTEX_WORDS } else { 0 };
            let mut bounds = vertices;
            if rolls {
                let first = live_shield_folded_sector();
                if !gpu_window_asset_read(vertices, first, 4096 + source, LIVE_PROFILE_ROLLS_VERTEX_WORDS) {
                    halt(0x7c1a);
                }
                bounds = unsafe { scratch.add(LIVE_PROFILE_ROLLS_VERTEX_WORDS as i16).as_u16_array() };
            }
            let stride = if rolls { 3 } else { 8 };
            let first = DYN_MODEL_COUNT * 8 + if rolls { LIVE_PROFILE_FACES * 8 } else { 0 };
            let length = if rolls { LIVE_PROFILE_ROLLS_FACES * 3 } else { LIVE_PROFILE_FACES * 8 };
            let c = view.row2;
            let row2 = vec3::new(c.x, c.y, c.z);
            let x = basis_column(records, at + PART_POSE);
            let y = basis_column(records, at + PART_POSE + 3);
            let z = basis_column(records, at + PART_POSE + 6);
            let translation = at + PART_POSE + 9;
            let p = vec3::new(fix32::load_words(records, translation),
                              fix32::load_words(records, translation + 2),
                              fix32::load_words(records, translation + 4));
            let local_depth = vec3::new(-fdot(row2, x), -fdot(row2, y), -fdot(row2, z));
            let offset = -fdot(row2, p) - c.w;
            alpha_planes(planes, view, x, y, z);
            let mut word = 0u16;
            while word < length {
                let mut span = length - word;
                let page = if rolls { 48 } else { 256 };
                if span > page { span = page; }
                if !gpu_window_asset_read(bounds, DYN_MODELS.first_sector, first + word, span) {
                    halt(0x7c1a);
                }
                let mut face = 0u16;
                while face < span {
                    let mut a = vec3::new(fix32::zero(), fix32::zero(), fix32::zero());
                    let mut b = a;
                    let mut c = a;
                    let local = if rolls {
                        a = rolls_point(vertices, bounds[face]);
                        b = rolls_point(vertices, bounds[face + 1]);
                        c = rolls_point(vertices, bounds[face + 2]);
                        (a + b + c) * fix!(0.3333333333333333)
                    } else {
                        vec3::new(fix32::load_words(bounds, face),
                                  fix32::load_words(bounds, face + 2),
                                  fix32::load_words(bounds, face + 4))
                    };
                    let depth = fdot(local_depth, local) + offset;
                    if depth > nearest && depth <= farthest && depth > fix32::zero() {
                        let center = p + x * local.x() + y * local.y() + z * local.z();
                        let radius = if rolls {
                            rolls_radius(a - local, b - local, c - local)
                        } else {
                            let q8 = bounds[face + 6];
                            fix32::from_words(q8 << 8, q8 >> 8)
                        };
                        if alpha_sphere_visible(planes, center, radius) {
                            // Source effect objects precede placed scenery at equal depth.
                            let cut = alpha_cut_index(records, shield, visible, count, depth, true);
                            cuts[cut >> 4] |= 1u16 << (cut & 15);
                        }
                    }
                    face += stride;
                }
                word += span;
            }
        }
        item += 1;
    }
}

fn assign_sprite_profiles(
    mut records: Array<u16>, mut shield: Array<u16>, visible: Array<u16>, count: u16, view: &Mat3x4,
) {
    let mut first = 1u16;
    while first <= count {
        let at = visible[first] & 0x3fff;
        if at >= SHIELD_FACE_FIRST || alpha_flags(records, at) & TILED_SPRITE != 0
            || blast_sprite(records, at)
        {
            break;
        }
        first += 1;
    }
    if first > count {
        return;
    }
    // The native package accepts up to 512 part records, plus the end marker.
    let breaks: Buf<u16, 33> = Buf::new([0; 33]);
    let cuts = breaks.as_array();
    // In route-PVS mode the map uses baked ordering, including foliage.
    // The moving alpha surfaces still delimit effect intensity runs.
    if MAP_PVS_ONLY == 0 {
        static_alpha_cuts(records, shield, visible, count, view, cuts);
    }
    model_alpha_cuts(records, shield, visible, view, cuts);
    let mut fold_pixels_left = SHIELD_FOLD_COVERAGE;
    first = 1;
    while first <= count {
        let at = visible[first] & 0x3fff;
        if alpha_flags(records, at) & LIGHT_PART == 0 {
            first += 1;
            continue;
        }
        let mut end = first + 1;
        let mut lights = 1u16;
        while end <= count && cuts[end >> 4] & (1u16 << (end & 15)) == 0 {
            let at = visible[end] & 0x3fff;
            if alpha_flags(records, at) & LIGHT_PART != 0 {
                lights += 1;
            } else if !profile_mesh(records, at) {
                break;
            }
            end += 1;
        }
        let mut item = first;
        while item < end {
            fold_pixels_left = blast_profile(records, visible, item, end, view, fold_pixels_left);
            item += 1;
        }
        if lights == 1 && at >= SHIELD_FACE_FIRST {
            let face = (at - SHIELD_FACE_FIRST) * SHIELD_FACE_WORDS;
            let cover = shield[face + 2];
            if cover != 0 && cover <= fold_pixels_left {
                fold_pixels_left -= cover;
                shield[face + 2] = cover | SHIELD_FOLDED_ALPHA;
            }
            first = end;
            continue;
        }
        if at >= SHIELD_FACE_FIRST || pickup_face(at) {
            first = end;
            continue;
        }
        let style = records[at];
        let mut sprite_coverage = 0u16;
        if lights == 1 && records[at + 5] & TILED_SPRITE != 0
            && (style == LIVE_FIREBALL_TILE_PAIR || (style < BOOST_GLOW_FIRST_TILE_PAIR && style & 256 != 0))
        {
            // Small projectile and smoke cards share the shield intensity budget.
            sprite_coverage = fold_pixels_left;
        }
        let area = light_run_area(records, visible, first, end, view, &mut sprite_coverage);
        if area <= fix!(0.1706666666666667) {
            fold_pixels_left -= sprite_coverage;
            let mut item = first;
            while item < end {
                let at = visible[item] & 0x3fff;
                if alpha_flags(records, at) & TILED_SPRITE != 0 {
                    let mut style = records[at];
                    if style == LIVE_FIREBALL_TILE_PAIR {
                        style += 1;
                    } else if style >= BOOST_GLOW_FIRST_TILE_PAIR {
                        style |= 16;
                    } else {
                        style |= 128;
                    }
                    records[at] = style;
                }
                item += 1;
            }
        }
        first = end;
    }
}

fn blast_sprite(records: Array<u16>, at: u16) -> bool {
    at < pickup_mesh::FIRST_FACE
        && records[at + 5] & (SPRITE_PART | CLIPPED_SPRITE) == SPRITE_PART
        && records[at + 1] & (SPRITE_VIEW_EDGE | SPRITE_NATIVE_BLAST) != 0
}

fn blast_profile(
    mut records: Array<u16>, visible: Array<u16>, item: u16, end: u16, view: &Mat3x4, budget: u16,
) -> u16 {
    let at = visible[item] & 0x3fff;
    if !blast_sprite(records, at) || records[at + 1] & 3 == 2 {
        return budget;
    }
    let mut coverage = budget;
    let area = light_run_area(records, visible, item, item + 1, view, &mut coverage);
    if area > fix!(0.1706666666666667) {
        return budget;
    }
    let profile = SPRITE_SMALL_BLAST | if coverage != 0 { REPEATED_SPRITE } else { 0 };
    let face = records[at + 1] & 3;
    records[at + 1] |= profile;
    if face == 1 && item + 1 < end && visible[item + 1] & 0x3fff == at + PART_WORDS {
        records[at + PART_WORDS + 1] |= profile;
    }
    budget - coverage
}

// Screen coordinates are normalized to [-1, 1]. A full screen has area 4.
fn light_run_area(
    records: Array<u16>, visible: Array<u16>, first: u16, end: u16, view: &Mat3x4, sprite_coverage: &mut u16,
) -> fix32 {
    let coverage_limit = *sprite_coverage;
    *sprite_coverage = 0;
    let row0 = vec3::new(view.row0.x, view.row0.y, view.row0.z);
    let row1 = vec3::new(view.row1.x, view.row1.y, view.row1.z);
    let row2 = vec3::new(view.row2.x, view.row2.y, view.row2.z);
    let mut x0 = fix32::one();
    let mut x1 = -x0;
    let mut y0 = x0;
    let mut y1 = x1;
    let mut item = first;
    while item < end {
        let at = visible[item] & 0x3fff;
        if profile_mesh(records, at) {
            item += 1;
            continue;
        }
        if alpha_flags(records, at) & SPRITE_PART == 0 || fix32::load_words(records, at + PART_DEPTH) <= fix!(0.00390625) {
            return fix!(4);
        }
        let translation = at + PART_POSE + 9;
        let center = vec3::new(fix32::load_words(records, translation),
                               fix32::load_words(records, translation + 2),
                               fix32::load_words(records, translation + 4));
        let depth = -fdot(row2, center) - view.row2.w;
        if depth <= fix!(0.00390625) {
            return fix!(4);
        }
        let a = basis_column(records, at + PART_POSE);
        let b = basis_column(records, at + PART_POSE + 3);
        let inverse = frcp(depth);
        let fx = inverse * fix!(1.28);
        let fy = inverse * fix!(2.1333333333333333);
        let x = (fdot(row0, center) + view.row0.w) * fx;
        let y = (fdot(row1, center) + view.row1.w) * fy;
        let ar = fdot(row0, a);
        let br = fdot(row0, b);
        let au = fdot(row1, a);
        let bu = fdot(row1, b);
        let w = (ar.abs() + br.abs()) * fx;
        let h = (au.abs() + bu.abs()) * fy;
        if x - w < x0 { x0 = x - w; }
        if x + w > x1 { x1 = x + w; }
        if y - h < y0 { y0 = y - h; }
        if y + h > y1 { y1 = y + h; }
        if coverage_limit != 0 && (unit_screen(x1) - unit_screen(x0)) * (unit_screen(y1) - unit_screen(y0))
            <= SHIELD_FOLD_AREA
        {
            // Each native triangle shares the 0–2 diagonal. Charge both pixel
            // rectangles, including the reference's two-pixel rounding pad.
            let ax = ar * fx;
            let bx = br * fx;
            let ay = au * fy;
            let by = bu * fy;
            let x0 = x - ax + bx;
            let x2 = x + ax - bx;
            let y0 = y - ay + by;
            let y2 = y + ay - by;
            let pixels = sprite_span(x0, x2, x + ax + bx, 200) * sprite_span(y0, y2, y + ay + by, 120)
                + sprite_span(x0, x2, x - ax - bx, 200) * sprite_span(y0, y2, y - ay - by, 120);
            if pixels <= coverage_limit {
                *sprite_coverage = pixels;
            }
        }
        item += 1;
    }
    (unit_screen(x1) - unit_screen(x0)) * (unit_screen(y1) - unit_screen(y0))
}

fn sprite_span(a: fix32, b: fix32, c: fix32, half_size: u16) -> u16 {
    let mut lowest = if a < b { a } else { b };
    let mut highest = if a > b { a } else { b };
    if c < lowest { lowest = c; }
    if c > highest { highest = c; }
    let size = fix32::from_words(0, half_size);
    let floor = (unit_screen(lowest) + fix32::one()) * size;
    let ceil = (unit_screen(highest) + fix32::one()) * size;
    let mut span = ceil.hi_bits() - floor.hi_bits() + 2;
    if ceil.lo_bits() != 0 { span += 1; }
    if span > half_size * 2 { span = half_size * 2; }
    span
}

pub fn shield_fold_coverage(a: vec3, b: vec3, c: vec3) -> u16 {
    if a.z() <= fix!(0.00390625) || b.z() <= fix!(0.00390625) || c.z() <= fix!(0.00390625) {
        return 0;
    }
    let width = triangle_screen_span(a.x(), b.x(), c.x());
    let height = triangle_screen_span(a.y(), b.y(), c.y());
    if width * height > SHIELD_FOLD_AREA { return 0; }
    sprite_span(a.x(), b.x(), c.x(), 200) * sprite_span(a.y(), b.y(), c.y(), 120)
}

fn triangle_screen_span(a: fix32, b: fix32, c: fix32) -> fix32 {
    let mut lowest = if a < b { a } else { b };
    let mut highest = if a > b { a } else { b };
    if c < lowest { lowest = c; }
    if c > highest { highest = c; }
    unit_screen(highest) - unit_screen(lowest)
}

fn basis_column(records: Array<u16>, at: u16) -> vec3 {
    let a = records[at];
    let b = records[at + 1];
    let c = records[at + 2];
    vec3::new(fix32::from_words(a << 4, ((a as i16) >> 12) as u16),
              fix32::from_words(b << 4, ((b as i16) >> 12) as u16),
              fix32::from_words(c << 4, ((c as i16) >> 12) as u16))
}

fn unit_screen(value: fix32) -> fix32 {
    if value < -fix32::one() { return -fix32::one(); }
    if value > fix32::one() { return fix32::one(); }
    value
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
        models.record(&mut pass, 0, world.camera(), effects, ALL_PARTS);
        models.record(&mut pass, 1, world.camera(), effects, ALL_PARTS);
    }
    world.record_alpha(commands, selected, color, depth);
    let mut pass = commands.pass(color, depth, ColorLoad::load(), DepthLoad::load());
    models.record(&mut pass, 2, world.camera(), effects, ALL_PARTS);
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
        let commands = PreparedDraws::new(race_props::backing());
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
            pass.draw_unlit_material(
                shadows.transform, shadows.mesh, &UnlitMaterial::colored(), 65535, 0x80ff,
            );
        }
        let mesh_input = models.mesh.ptr();
        models.record(&mut pass, 0, camera, mesh_input, ALL_PARTS);
        models.record(&mut pass, 1, camera, mesh_input, ALL_PARTS);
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
    let mut filter = ALL_PARTS;
    if models.shell_active {
        {
            let mut pass = commands.continue_list_pass();
            models.record(&mut pass, 2, camera, effects, FAR_ALPHA);
            models.effects.record_until(&mut pass, models.shell_depth, effects);
        }
        {
            let mut pass = commands.continue_list_pass();
            models.record(&mut pass, 0, camera, effects, SHELL_COLOR);
            models.record(&mut pass, 1, camera, effects, SHELL_COLOR);
        }
        filter = NEAR_ALPHA;
    }
    let mut pass = commands.continue_list_pass();
    models.record(&mut pass, 2, camera, effects, filter);
    models.effects.record_until(&mut pass, fix!(-32768), effects);
}
