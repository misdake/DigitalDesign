//! Clip projected light faces in the current View and pack consecutive faces.
use crate::dsl_rt::*;
mod boot_resources;
mod gpu_api;
mod integer;
mod static_buffer;
use boot_resources::*;
use gpu_api::*;
use static_buffer::StaticBuffer;

const PROJECTED_SLOTS: u16 = 16;
const SLOTS: u16 = PROJECTED_SLOTS + 12;
const RECORD_WORDS: u16 = 384;
const FIRST: u16 = 64;
const MESH_SECTORS: u16 = 1 + SLOTS * (RECORD_WORDS / 64);
const TRIANGLES: u16 = 16;
const POLYGON: u16 = FIRST + SLOTS * RECORD_WORDS;
const POLYGON_WORDS: u16 = 90;
const GROUP: u16 = POLYGON + 2 * POLYGON_WORDS;
const GROUP_TILES: u16 = GROUP + TRIANGLES * 3 * 10;
const GRID: u16 = GROUP_TILES + TRIANGLES;
const AXES: u16 = GRID + 7;
const EYE: u16 = AXES + 24;
const SOURCES: u16 = EYE + 6;
const SOURCE_WORDS: u16 = 19;
const INTERSECTION_AXES: u16 = SOURCES + LIVE_PROJECTED_LIGHT_FACES * SOURCE_WORDS;
// The GPU's original mesh extent ends here. The same CPU page has a
// separate tail for the draw order and the per-owner shield records.
const GEOMETRY_SECTORS: u16 = 224;
const ALPHA_WORD: u16 = GEOMETRY_SECTORS * 64;
const SHIELD_WORD: u16 = ALPHA_WORD + LIVE_ALPHA_WORDS;
pub const SHIELD_ORDER_WORDS: u16 = 16384 - SHIELD_WORD;
const DEPTH: u16 = 15;
const FRACTION: u16 = 17;
const TEXTURE: u16 = 18;
const CLIPPED_BAND: u16 = 0x8000;
pub const BAND_FACE_COUNT: u16 = 24;

pub const FIRST_FACE: u16 = 0x3d80;

#[static_buffer]
const PICKUP_GEOMETRY: StaticBuffer = StaticBuffer::new(
    if LIVE_PICKUP_STYLE_COUNT != 0 {
        32768
    } else {
        128
    },
    if LIVE_PICKUP_STYLE_COUNT != 0 {
        32768
    } else {
        128
    },
);

#[static_buffer]
const PICKUP_MESH_ALT: StaticBuffer = StaticBuffer::new(
    if LIVE_PICKUP_STYLE_COUNT != 0 { MESH_SECTORS as usize * 128 } else { 128 },
    if LIVE_PICKUP_STYLE_COUNT != 0 { 32768 } else { 128 },
);

pub struct Batch {
    transform: Transform,
    second_slot: bool,
    pub next: u16,
    next_smoke: u16,
    faces: u16,
    pub sources: u16,
}

impl Batch {
    pub fn new() -> Self {
        if LIVE_PICKUP_STYLE_COUNT != 0 {
            init_directory(PICKUP_GEOMETRY.first_sector());
            init_directory(PICKUP_MESH_ALT.first_sector());
        }
        Self {
            transform: Transform::new(Pose::identity()),
            second_slot: false,
            next: 0,
            next_smoke: PROJECTED_SLOTS,
            faces: 0,
            sources: 0,
        }
    }

    pub fn clear(&mut self) {
        self.next = 0;
        self.next_smoke = PROJECTED_SLOTS;
        self.faces = 0;
        self.sources = 0;
    }

    pub fn select_slot(&mut self, second: bool) {
        self.second_slot = second;
    }

    fn write_slot(&self, words: Array<u16>, slot: u16, first: u16, end: u16, atlas: u16) -> u16 {
        let record = FIRST + slot * RECORD_WORDS;
        if !self.second_slot {
            return write_record(words, words, record, first, end, atlas);
        }
        // The combined application's stack ends at 0x8000. The packet writer
        // can borrow DSEG2 while DSEG3 still holds the shared CPU scratch.
        let saved = read_dseg_page(2);
        unsafe { write_dseg_page(2, PICKUP_MESH_ALT.first_sector() >> 8) };
        let target = unsafe { Ptr::from_addr(0x8000).as_u16_array() };
        let count = write_record(words, target, record, first, end, atlas);
        unsafe { write_dseg_page(2, saved) };
        count
    }

    // The source record and its alpha index share the caller's bound page.
    pub fn publish_bound(&mut self, pose: Array<u16>, sector: u16, depth: fix32, fraction: u16) -> u16 {
        let mut words = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
        let first = SOURCES + self.sources * SOURCE_WORDS;
        vec3::store_words(words, first, vec3::load_words(pose, 1));
        vec3::store_words(words, first + 6, vec3::load_words(pose, 7));
        fix32::store_words(words, first + 12, fix32::load_words(pose, 13));
        words[first + 14] = pose[15u16];
        fix32::store_words(words, first + DEPTH, depth);
        words[first + FRACTION] = fraction;
        words[first + TEXTURE] = sector;
        let part = FIRST_FACE + self.sources;
        self.sources += 1;
        part
    }

    pub fn publish_clipped_band_bound(
        &mut self, points: Array<u16>, metadata: Array<u16>, mut alpha: Array<u16>,
    ) {
        let mut words = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
        let first = SOURCES + self.sources * SOURCE_WORDS;
        let first_alpha = alpha[0u16] + 1;
        let mut face = 0u16;
        while face < BAND_FACE_COUNT {
            let target = first + face * SOURCE_WORDS;
            let source = face * 4;
            words[target + 12] = first;
            fix32::store_words(words, target + DEPTH, fix32::load_words(metadata, source));
            words[target + FRACTION] = metadata[source + 2] | CLIPPED_BAND;
            words[target + TEXTURE] = metadata[source + 3];
            alpha[first_alpha + face] = FIRST_FACE + self.sources + face;
            face += 1;
        }
        // Two shared points fit in each source record's unused pose fields.
        // Retain them only for the single-face command-buffer fallback.
        let mut pair = 0u16;
        while pair < 13 {
            let target = first + pair * SOURCE_WORDS;
            vec3::store_words(words, target, vec3::load_words(points, pair * 12));
            vec3::store_words(words, target + 6, vec3::load_words(points, pair * 12 + 6));
            pair += 1;
        }
        alpha[0u16] += BAND_FACE_COUNT;
        self.sources += BAND_FACE_COUNT;
    }

    pub fn begin(&self, view: &Mat3x4) {
        let words = map();
        let a = view.row0;
        let b = view.row1;
        let c = view.row2;
        let x = vec4::new(a.x, a.y, a.z, a.w * fix!(16));
        let y = vec4::new(b.x, b.y, b.z, b.w * fix!(16));
        let w = vec4::new(-c.x, -c.y, -c.z, -c.w * fix!(16));
        vec4::store_words(words, AXES, x);
        vec4::store_words(words, AXES + 8, y);
        vec4::store_words(words, AXES + 16, w);
        intersection_axes(words, x, y, w);
        let t = vec3::new(a.w, b.w, c.w) * fix!(16);
        vec3::store_words(words, EYE, vec3::new(
            -fdot(vec3::new(a.x, b.x, c.x), t),
            -fdot(vec3::new(a.y, b.y, c.y), t),
            -fdot(vec3::new(a.z, b.z, c.z), t),
        ));
    }

    // A source face can produce seven clipped triangles. Reserve room for a
    // possible split at the group boundary before consuming it.
    pub fn room(&self) -> bool {
        self.next + 1 < PROJECTED_SLOTS
    }

    pub fn smoke_room(&self) -> bool {
        self.next_smoke < SLOTS
    }

    pub fn full_group(&self) -> bool {
        self.faces == TRIANGLES
    }

    pub fn add(&mut self, item: u16, atlas: u16) {
        let saved = read_dseg_page(3);
        let mut words = map();
        let first = source_word(item);
        if words[first + FRACTION] & CLIPPED_BAND != 0 {
            restore(saved);
            return;
        }
        let sector = words[first + TEXTURE];
        let pose = unsafe { words.as_ptr().add(first as i16).as_u16_array() };
        let mut axis = 0u16;
        while axis < 3 {
            let at = axis * 2;
            let origin = fix32::load_words(pose, 9 + at) * fix!(16);
            let x = signed(pose[axis]) * fix32::from_words(0, 1024);
            let y = signed(pose[axis + 3]) * fix32::from_words(0, 1024);
            fix32::store_words(words, POLYGON + at, origin);
            fix32::store_words(words, POLYGON + 10 + at, origin + x);
            fix32::store_words(words, POLYGON + 20 + at, origin + y);
            axis += 1;
        }
        let mut at = 0u16;
        while at < 30 {
            fix32::store_words(
                words,
                POLYGON + at + 6,
                if at == 10 { ONE_UV } else { fix32::zero() },
            );
            fix32::store_words(
                words,
                POLYGON + at + 8,
                if at == 20 { ONE_UV } else { fix32::zero() },
            );
            at += 10;
        }
        self.append_polygon(words, sector, atlas, true);
        restore(saved);
    }

    // Billboard triangles use the same clipping planes as projected lights.
    // A zero sector contributes to the shared grid without emitting a draw.
    pub fn add_card(&mut self, center: vec3, x: vec3, y: vec3, sector: u16) {
        let saved = read_dseg_page(3);
        let words = map();
        let a = center - x + y;
        let b = center + x + y;
        let c = center + x - y;
        let d = center - x - y;
        self.add_card_face(words, a * fix!(16), c * fix!(16), d * fix!(16), sector);
        self.add_card_face(words, a * fix!(16), b * fix!(16), c * fix!(16),
                           if sector != 0 { sector + 64 } else { 0 });
        restore(saved);
    }

    // Pose and corners are Q20 until append_polygon rounds the clipped coordinates.
    pub fn add_billboard(&mut self, center: vec3, x: vec3, y: vec3, sector: u16, control: u16) -> bool {
        let saved = read_dseg_page(3);
        let mut words = map();
        let first = self.faces;
        let mut a = center - x + y;
        let mut b = center + x + y;
        let mut c = center + x - y;
        let mut d = center - x - y;
        let units = (((control & 255) << 8) as i16) >> 8;
        if units != 0 {
            let bias = fix32::from_words((units as u16) << 15, (units >> 1) as u16);
            let forward = vec3::load_words(words, AXES + 16);
            let offset = fix32::load_words(words, AXES + 22);
            let eye = vec3::load_words(words, EYE);
            let projected = fdot(forward, center) + offset;
            if projected > fix32::zero() {
                let eye_depth = fdot(forward, eye) + offset;
                // Recover the biased center depth D from D - bias / z * eye_depth.
                let depth = projected + (bias * frcp(projected - bias)) * eye_depth;
                if depth > fix32::zero() {
                    let gain = -bias * frcp(depth);
                    a = bias_corner(a, center, eye, forward, depth, gain);
                    b = bias_corner(b, center, eye, forward, depth, gain);
                    c = bias_corner(c, center, eye, forward, depth, gain);
                    d = bias_corner(d, center, eye, forward, depth, gain);
                }
            }
        }
        let face = (control >> 8) & 3;
        let mut fit = true;
        if face != 2 {
            fit = self.add_card_face(words, a, c, d, sector);
        }
        if fit && face != 1 {
            let stride = if control & 0x4000 != 0 { 64 } else { 4 };
            fit = self.add_card_face(words, a, b, c, sector + stride);
        }
        if fit && control & 0x8000 != 0 {
            let count = self.faces - first;
            fit = self.faces + count <= TRIANGLES;
            if fit {
                let mut i = 0u16;
                while i < count {
                    let from = first + i;
                    let to = self.faces + i;
                    copy_vertex(words, GROUP + to * 30, GROUP + from * 30);
                    copy_vertex(words, GROUP + to * 30 + 10, GROUP + from * 30 + 10);
                    copy_vertex(words, GROUP + to * 30 + 20, GROUP + from * 30 + 20);
                    words[GROUP_TILES + to] = words[GROUP_TILES + from];
                    i += 1;
                }
                self.faces += count;
            }
        }
        if !fit {
            self.faces = first;
        }
        restore(saved);
        fit
    }

    fn add_card_face(&mut self, words: Array<u16>, a: vec3, b: vec3, c: vec3, sector: u16) -> bool {
        vec3::store_words(words, POLYGON, a);
        vec3::store_words(words, POLYGON + 10, b);
        vec3::store_words(words, POLYGON + 20, c);
        fix32::store_words(words, POLYGON + 6, fix32::zero());
        fix32::store_words(words, POLYGON + 8, fix32::zero());
        fix32::store_words(words, POLYGON + 16, ONE_UV);
        fix32::store_words(words, POLYGON + 18, fix32::zero());
        fix32::store_words(words, POLYGON + 26, fix32::zero());
        fix32::store_words(words, POLYGON + 28, ONE_UV);
        self.append_polygon(words, sector, 0, false)
    }

    fn append_polygon(&mut self, mut words: Array<u16>, sector: u16, atlas: u16, split: bool) -> bool {
        let polygon = clip(words);
        let first = if polygon & 1 == 0 {
            POLYGON
        } else {
            POLYGON + POLYGON_WORDS
        };
        let length = polygon >> 1;
        let mut face = 1u16;
        while face + 1 < length && self.faces < TRIANGLES {
            let target = GROUP + self.faces * 30;
            store_group_vertex(words, target, first);
            store_group_vertex(words, target + 10, first + face * 10);
            store_group_vertex(words, target + 20, first + (face + 1) * 10);
            words[GROUP_TILES + self.faces] = sector;
            self.faces += 1;
            if self.faces == TRIANGLES && split {
                self.finish_group(atlas);
                words = map();
            }
            face += 1;
        }
        face + 1 >= length
    }

    pub fn finish_group(&mut self, atlas: u16) {
        if self.faces == 0 {
            return;
        }
        let saved = read_dseg_page(3);
        let words = map();
        group_grid(words, self.faces);
        let count = self.write_slot(words, self.next, 0, self.faces, atlas);
        unsafe { write_dseg_page(3, saved) };
        self.faces = 0;
        if count != 0 {
            self.next += 1;
        }
    }

    pub fn record_billboards(&mut self, pass: &mut Pass, smoke: u16, blast: u16) -> bool {
        if self.faces == 0 {
            return true;
        }
        let saved = read_dseg_page(3);
        let words = map();
        let mut atlas = billboard_atlas(words[GROUP_TILES], smoke, blast);
        let mut need = 1u16;
        let mut face = 1u16;
        while face < self.faces {
            let current = billboard_atlas(words[GROUP_TILES + face], smoke, blast);
            if current != atlas { need += 1; }
            atlas = current;
            face += 1;
        }
        if self.next_smoke + need > SLOTS {
            self.faces = 0;
            restore(saved);
            return false;
        }
        group_grid(words, self.faces);
        let mut start = 0u16;
        while start < self.faces {
            let words = map();
            let atlas = billboard_atlas(words[GROUP_TILES + start], smoke, blast);
            let mut end = start + 1;
            while end < self.faces && billboard_atlas(words[GROUP_TILES + end], smoke, blast) == atlas {
                end += 1;
            }
            let slot = self.next_smoke;
            self.write_slot(words, slot, start, end, atlas);
            self.next_smoke += 1;
            restore(saved);
            self.record_range(pass, slot, 1, atlas);
            start = end;
        }
        self.faces = 0;
        restore(saved);
        true
    }

    pub fn record(&self, pass: &mut Pass, first: u16, atlas: u16) {
        if self.next == first {
            return;
        }
        self.record_range(pass, first, self.next - first, atlas);
    }

    fn record_range(&self, pass: &mut Pass, first: u16, length: u16, atlas: u16) {
        let memory = unsafe { GpuMemory::from_sectors(atlas, 1024) };
        let desc = TextureDesc {
            memory,
            size_log2: 8,
            full_mip: false,
            format: TextureFormat::Rgba4444,
        };
        let material = UnlitMaterial::textured(desc, TextureAddressMode::ClampToEdge);
        // Only the active range needs a directory cache while recording.
        let sector = if self.second_slot { PICKUP_MESH_ALT.first_sector() } else { PICKUP_GEOMETRY.first_sector() };
        let backing = unsafe { GpuMemory::from_sectors(sector, MESH_SECTORS) };
        let desc = MeshDesc::from_memory(backing, 0, SLOTS);
        let mesh = Mesh::from_native(desc.subset(first, length));
        let transform = &self.transform;
        let draw = UnlitDraw { first: 0, length, rg: 65535, ba: 65535 };
        pass.draw_unlit_material_from_owners(transform, &mesh, &material, &draw);
    }
}

fn init_directory(sector: u16) {
    let saved = read_dseg_page(3);
    unsafe { write_dseg_page(3, sector >> 8) };
    let mut words = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    let mut slot = 0u16;
    while slot < SLOTS {
        words[2 * slot] = sector + 1 + slot * 6;
        words[2 * slot + 1] = 5;
        slot += 1;
    }
    unsafe { write_dseg_page(3, saved) };
}

fn billboard_atlas(sector: u16, smoke: u16, blast: u16) -> u16 {
    if sector >= blast && sector - blast < 1024 {
        blast
    } else {
        smoke + ((sector - smoke) & 0xfc00)
    }
}

fn bias_corner(point: vec3, center: vec3, eye: vec3, forward: vec3, depth: fix32, gain: fix32) -> vec3 {
    // A corner already has the center ray scale. Its remaining scale is
    // (-bias / D) * depth_delta / (D + depth_delta).
    let delta = fdot(forward, (point - center) * fix!(16));
    let at_vertex = depth + rounded_scaled(delta, 8, fix32::from_words(4096, 0));
    if at_vertex <= fix32::zero() {
        return point;
    }
    let fine = (delta * gain) * (frcp(at_vertex) * fix!(16));
    let correction = (point - eye) * fine;
    point + vec3::new(rounded_scaled(correction.x(), 128, fix32::from_words(256, 0)), rounded_scaled(correction.y(), 128, fix32::from_words(256, 0)), rounded_scaled(correction.z(), 128, fix32::from_words(256, 0)))
}

fn source_word(item: u16) -> u16 {
    SOURCES + (item - FIRST_FACE) * SOURCE_WORDS
}

pub fn atlas(item: u16) -> u16 {
    let saved = read_dseg_page(3);
    let sector = map()[source_word(item) + TEXTURE];
    restore(saved);
    let blast = live_blast_quad_base();
    if sector >= blast && sector - blast < 1024 {
        blast
    } else {
        live_pickup_light_base()
    }
}

pub fn depth(item: u16) -> fix32 {
    let saved = read_dseg_page(3);
    let words = map();
    let value = fix32::load_words(words, source_word(item) + DEPTH);
    restore(saved);
    value
}

// Sorting holds this page across the whole alpha list. Neither lookup changes
// the DSEG mapping; temporary asset reads in that phase restore it.
#[inline]
pub fn depth_mapped(item: u16) -> fix32 {
    let words = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    fix32::load_words(words, source_word(item) + DEPTH)
}

#[inline]
pub fn fraction_mapped(item: u16) -> u16 {
    let words = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    words[source_word(item) + FRACTION] & !CLIPPED_BAND
}

pub fn fallback(item: u16, mut pose: Array<u16>) -> u16 {
    let saved = read_dseg_page(3);
    let words = map();
    let first = source_word(item);
    let sector = words[first + TEXTURE];
    if words[first + FRACTION] & CLIPPED_BAND != 0 {
        band_fallback(words, first, pose);
    } else if sector != 0 {
        let mut i = 0u16;
        while i < 15 {
            pose[i] = words[first + i];
            i += 1;
        }
    }
    restore(saved);
    sector
}

fn band_fallback(words: Array<u16>, first: u16, mut pose: Array<u16>) {
    let start = words[first + 12];
    let face = (first - start) / SOURCE_WORDS;
    let pair = start + (face >> 1) * SOURCE_WORDS;
    let corner = pair + SOURCE_WORDS + 6;
    let second = if face & 1 == 0 { corner } else { pair + 6 };
    let third = if face & 1 == 0 { corner - 6 } else { corner };
    let origin = vec3::load_words(words, pair);
    let x = vec3::load_words(words, second) - origin;
    let y = vec3::load_words(words, third) - origin;
    pose[0u16] = quad_edge(x.x());
    pose[1u16] = quad_edge(x.y());
    pose[2u16] = quad_edge(x.z());
    pose[3u16] = quad_edge(y.x());
    pose[4u16] = quad_edge(y.y());
    pose[5u16] = quad_edge(y.z());
    pose[6u16] = 0;
    pose[7u16] = 0;
    pose[8u16] = 0;
    vec3::store_words(pose, 9, origin);
}

// Convert a Q16.16 render edge divided by four to a signed Q12 basis.
#[inline]
pub fn quad_edge(edge: fix32) -> u16 {
    (edge.lo_bits() >> 6) | (edge.hi_bits() << 10)
}

pub fn restore(saved: u16) {
    if read_dseg_page(3) != saved {
        unsafe { write_dseg_page(3, saved) };
    }
}

// Live publishing may be holding a game or palette page. Keep that mapping
// across the CPU-only list update. Sorting and recording hold this page.
pub fn bind_order() -> u16 {
    let saved = read_dseg_page(3);
    if LIVE_PICKUP_STYLE_COUNT != 0 {
        map();
    }
    saved
}

#[inline]
pub fn ordered_parts() -> Array<u16> {
    unsafe { Ptr::from_addr(0xc000 + ALPHA_WORD).as_u16_array() }
}

#[inline]
pub fn shield_order() -> Array<u16> {
    unsafe { Ptr::from_addr(0xc000 + SHIELD_WORD).as_u16_array() }
}

fn map() -> Array<u16> {
    let page = PICKUP_GEOMETRY.first_sector() >> 8;
    if read_dseg_page(3) != page {
        unsafe { write_dseg_page(3, page) };
    }
    unsafe { Ptr::from_addr(0xc000).as_u16_array() }
}

const ONE_UV: fix32 = fix!(16);

fn signed(value: u16) -> fix32 {
    fix32::from_words(value, ((value as i16) >> 15) as u16)
}

fn copy_vertex(words: Array<u16>, to: u16, from: u16) {
    vec3::store_words(words, to, vec3::load_words(words, from));
    vec2::store_words(words, to + 6, vec2::load_words(words, from + 6));
}

fn store_group_vertex(words: Array<u16>, to: u16, from: u16) {
    let p = vec3::load_words(words, from);
    // Q20 to Q16, round to nearest even. Ties at 8 modulo 32 round down.
    let h = fix32::from_words(8, 0);
    let upper = (p + vec3::new(h, h, h)) * fix!(0.0625);
    let ties = vec3::new(
        fix32::from_words(((p.x().lo_bits() & 31) == 8) as u16, 0),
        fix32::from_words(((p.y().lo_bits() & 31) == 8) as u16, 0),
        fix32::from_words(((p.z().lo_bits() & 31) == 8) as u16, 0),
    );
    vec3::store_words(words, to, upper - ties);
    vec2::store_words(words, to + 6, vec2::load_words(words, from + 6));
}

fn clip_point(words: Array<u16>, at: u16) -> vec4 {
    vec4::new(
        fix32::load_words(words, at),
        fix32::load_words(words, at + 2),
        fix32::load_words(words, at + 4),
        fix32::one(),
    )
}

fn clip_planes(words: Array<u16>, at: u16) -> u16 {
    let point = clip_point(words, at);
    let x = fdot(vec4::load_words(words, AXES), point);
    let y = fdot(vec4::load_words(words, AXES + 8), point);
    let w = fdot(vec4::load_words(words, AXES + 16), point);
    let horizontal = w * fix!(0.78515625);
    let vertical = w * fix!(0.47265625);
    let left = horizontal + x;
    let right = horizontal - x;
    let bottom = vertical + y;
    let top = vertical - y;
    // Allow Q20 roundoff from earlier intersection planes before skipping one.
    let guard = fix32::from_words(8, 0);
    let active = ((w - fix!(0.5) <= guard) as u16)
        | (((fix!(1744) - w <= guard) as u16) << 1)
        | (((left <= guard) as u16) << 2)
        | (((right <= guard) as u16) << 3)
        | (((bottom <= guard) as u16) << 4)
        | (((top <= guard) as u16) << 5);
    // The high byte flags only strictly negative distances on the side planes.
    active
        | ((left.hi_bits() >> 15) << 10)
        | ((right.hi_bits() >> 15) << 11)
        | ((bottom.hi_bits() >> 15) << 12)
        | ((top.hi_bits() >> 15) << 13)
}

fn plane_distance(words: Array<u16>, at: u16, plane: u16) -> fix32 {
    let point = clip_point(words, at);
    let w = fdot(vec4::load_words(words, AXES + 16), point);
    if plane == 0 {
        return w - fix!(0.5);
    }
    if plane == 1 {
        return fix!(1744) - w;
    }
    if plane < 4 {
        let x = fdot(vec4::load_words(words, AXES), point);
        let side = w * fix!(0.78515625);
        return if plane == 2 { side + x } else { side - x };
    }
    let y = fdot(vec4::load_words(words, AXES + 8), point);
    let side = w * fix!(0.47265625);
    if plane == 4 {
        side + y
    } else {
        side - y
    }
}

fn intersection_axes(words: Array<u16>, x: vec4, y: vec4, w: vec4) {
    // The extra eight bits preserve the exact 201/256 and 121/256 slopes.
    let depth = w * fix!(256);
    let near = vec4::new(depth.x(), depth.y(), depth.z(), depth.w() - fix!(128));
    let far_z = fix32::from_words(0, 1744u16 << 8);
    let far = vec4::new(-depth.x(), -depth.y(), -depth.z(), far_z - depth.w());
    let horizontal = w * fix!(201);
    let vertical = w * fix!(121);
    let x_scale = x * fix!(256);
    let y_scale = y * fix!(256);
    vec4::store_words(words, INTERSECTION_AXES, near);
    vec4::store_words(words, INTERSECTION_AXES + 8, far);
    vec4::store_words(words, INTERSECTION_AXES + 16, horizontal + x_scale);
    vec4::store_words(words, INTERSECTION_AXES + 24, horizontal - x_scale);
    vec4::store_words(words, INTERSECTION_AXES + 32, vertical + y_scale);
    vec4::store_words(words, INTERSECTION_AXES + 40, vertical - y_scale);
}

fn plane_distance_q23(words: Array<u16>, at: u16, axis: vec4, coarse: fix32) -> fix32 {
    let probe = fdot(axis, clip_point(words, at));
    // DOTSTORE's low bits carry the Q28 fraction modulo one word.
    // The coarse distance is within three Q20 counts of that full result.
    let tail = (probe.lo_bits() - (coarse.lo_bits() << 8)) as i16;
    coarse * fix!(8) + signed((tail >> 5) as u16)
}

fn crossing_ratio(
    words: Array<u16>, previous: u16, at: u16, plane: u16, before: fix32, after: fix32,
) -> fix32 {
    let span = (before - after).abs();
    // A span under 250 world units leaves room for both distances in Q23.
    if before.abs() < fix!(4000) && after.abs() < fix!(4000) && span < fix!(4000) {
        let axis = vec4::load_words(words, INTERSECTION_AXES + plane * 8);
        let a = plane_distance_q23(words, previous, axis, before);
        let b = plane_distance_q23(words, at, axis, after);
        if a != fix32::zero() && b != fix32::zero()
            && (a < fix32::zero()) as u16 == (before < fix32::zero()) as u16
            && (b < fix32::zero()) as u16 == (after < fix32::zero()) as u16
        {
            return ratio(a.abs(), (a - b).abs());
        }
    }
    ratio(before.abs(), span)
}

fn clip(words: Array<u16>) -> u16 {
    let mut first = POLYGON;
    let mut target = POLYGON + POLYGON_WORDS;
    let mut length = 3u16;
    let mut plane = 0u16;
    let mut turn = 0u16;
    let a = clip_planes(words, POLYGON);
    let b = clip_planes(words, POLYGON + 10);
    let c = clip_planes(words, POLYGON + 20);
    let mut active = (a | b | c) & 63;
    let first_plane = active & (0u16 - active);
    if first_plane & ((a & b & c) >> 8) != 0 {
        // The first clip would produce no vertices and swap the polygon buffers.
        // A later plane can see rounded intersections, so it still clips normally.
        return 1;
    }
    while active != 0 && length != 0 {
        let run = active & 1 != 0;
        active >>= 1;
        if !run {
            plane += 1;
            continue;
        }
        let mut previous = first + (length - 1) * 10;
        let mut before = plane_distance(words, previous, plane);
        let mut count = 0u16;
        let mut i = 0u16;
        while i < length {
            let at = first + i * 10;
            let after = plane_distance(words, at, plane);
            let inside = after >= fix32::zero();
            let was_inside = before >= fix32::zero();
            if ((inside && !was_inside) || (!inside && was_inside))
                && before != fix32::zero()
                && after != fix32::zero()
            {
                if count == 9 {
                    return 0;
                }
                let t = crossing_ratio(words, previous, at, plane, before, after);
                let mut field = 0u16;
                while field < 10 {
                    let from = fix32::load_words(words, previous + field);
                    let delta = fix32::load_words(words, at + field) - from;
                    let half = fmul_shr8(delta, t).lo_bits() >> 15;
                    fix32::store_words(
                        words,
                        target + count * 10 + field,
                        from + fmul_shr24(delta, t) + fix32::from_words(half, 0),
                    );
                    field += 2;
                }
                count += 1;
            }
            if inside {
                if count == 9 {
                    return 0;
                }
                copy_vertex(words, target + count * 10, at);
                count += 1;
            }
            previous = at;
            before = after;
            i += 1;
        }
        length = count;
        let swap = first;
        first = target;
        target = swap;
        turn ^= 1;
        plane += 1;
    }
    (length << 1) | turn
}

#[inline]
fn at_most_target(q: fix32, d: fix32, high: fix32, low: fix32) -> bool {
    let product = fmul_shr24(q, d);
    if product != high { return product < high; }
    let tail = fmul_lo32(q, d);
    fix32::from_words(tail.lo_bits(), tail.hi_bits() & 255) <= low
}

fn ratio(numerator: fix32, denominator: fix32) -> fix32 {
    if numerator >= denominator { return fix32::from_words(0, 256); }
    if numerator <= fix32::zero() {
        return if denominator == fix32::zero() { fix32::from_words(0, 256) } else { fix32::zero() };
    }
    // Normalize the reciprocal input while keeping the original operands for certification.
    let mut n = numerator;
    let mut d = denominator;
    if d.hi_bits() >= 4096 {
        n = n * fix!(0.0078125);
        d = d * fix!(0.0078125);
    } else if d.hi_bits() >= 256 {
        n = n * fix!(0.0625);
        d = d * fix!(0.0625);
    } else if d.hi_bits() == 0 {
        if d.lo_bits() < 256 {
            n = fix32::from_words(0, n.lo_bits());
            d = fix32::from_words(0, d.lo_bits());
        } else {
            n = n * fix!(256);
            d = d * fix!(256);
        }
    }
    // R estimates 2^43/d. Its product with d, shifted by 24, tends to 2^19.
    let unit = fix32::from_words(0, 8);
    let mut r = frcp(d * fix!(0.00390625)) * fix!(8);
    let mut error = unit - fmul_shr24(d, r);
    r = r + (r * error) * fix!(0.125);
    error = unit - fmul_shr24(d, r);
    r = r + (r * error) * fix!(0.125);
    let mut q = fmul_shr24(n + n, r);
    // Exact round-to-nearest quotient of (numerator << 20) / denominator.
    // Compare (q * denominator) with the full 51-bit half-up target.
    let half = denominator * fix!(0.5);
    let sum = fix32::from_words(0, (numerator.lo_bits() & 15) << 4)
            + fix32::from_words(half.lo_bits(), half.hi_bits() & 255);
    let low = fix32::from_words(sum.lo_bits(), sum.hi_bits() & 255);
    let high = numerator * fix!(0.0625)
             + fix32::from_words((half.hi_bits() >> 8) + (sum.hi_bits() >> 8), 0);
    let one = fix32::from_words(1, 0);
    while !at_most_target(q, denominator, high, low) { q = q - one; }
    while at_most_target(q + one, denominator, high, low) { q = q + one; }
    q * fix!(16)
}


#[inline]
fn rounded_scaled(value: fix32, half: u16, scale: fix32) -> fix32 {
    let upper = (value + fix32::from_words(half, 0)) * scale;
    let tie = (value.lo_bits() & ((half << 2) - 1)) == half;
    upper - fix32::from_words(tie as u16, 0)
}

fn rounded(value: fix32, shift: u16) -> fix32 {
    if shift == 0 {
        return value;
    }
    let bias = fix32::from_words(1 << (shift - 1), 0);
    let upper = integer::sar(value + bias, shift);
    let low = value.lo_bits();
    if shift < 16 {
        // A tie rounds down exactly when the low bits are ...0 100...0.
        let mask = ((1u16 << shift) - 1) | (1u16 << shift);
        return upper - fix32::from_words(((low & mask) == bias.lo_bits()) as u16, 0);
    }
    let floor = integer::sar(value, shift);
    upper - fix32::from_words(
        ((low & ((1u16 << shift) - 1)) == bias.lo_bits() && floor.lo_bits() & 1 == 0) as u16, 0,
    )
}

fn group_grid(mut words: Array<u16>, faces: u16) {
    // Group positions have already shifted from signed Q20 to Q16. Each
    // lane is within +/-2^27, so sums and differences fit signed i32.
    let mut low = vec3::load_words(words, GROUP);
    let mut high = low;
    let mut at = GROUP + 10;
    let end = GROUP + faces * 30;
    while at < end {
        let vertex = vec3::load_words(words, at);
        low = (low + vertex - (low - vertex).abs()) * fix!(0.5);
        high = (high + vertex + (high - vertex).abs()) * fix!(0.5);
        at += 10;
    }
    vec3::store_words(words, GRID, low);
    let span = high - low;
    let mut extent = span.x();
    if span.y() > extent { extent = span.y(); }
    if span.z() > extent { extent = span.z(); }
    let mut shift = 0u16;
    while extent > fix32::from_words(1023, 0) {
        extent = (extent + fix32::from_words(1, 0)) * fix!(0.5);
        shift += 1;
    }

    words[GRID + 6] = shift;
}

fn write_record(words: Array<u16>, mut target: Array<u16>, record: u16, first: u16, end: u16, atlas: u16) -> u16 {
    let shift = words[GRID + 6];
    // group_grid bounds every rounded local coordinate to ten bits.
    let origin = vec3::load_words(words, GRID);
    // Compute the common power-of-two scale and tie-to-even mask once per meshlet.
    let mut scale = fix32::one();
    let mut half = 0u16;
    let mut mask = 0u16;
    let mut tie = 65535u16;
    if shift != 0 && shift < 16 {
        half = 1u16 << (shift - 1);
        mask = (half << 2) - 1;
        tie = half;
        scale = fix32::from_words(1u16 << (16 - shift), 0);
    }
    let h = fix32::from_words(half, 0);
    let bias = vec3::new(h, h, h);
    let mut face = first;
    let mut count = 0u16;
    while face < end {
        let sector = words[GROUP_TILES + face];
        if sector != 0 {
            let tile = (sector - atlas) >> 2;
            let u = (tile >> 4) * 4096 + 128;
            let v = (tile & 15) * 4096 + 128;
            let mut corner = 0u16;
            while corner < 3 {
                let at = GROUP + (face * 3 + corner) * 10;
                let local = vec3::load_words(words, at) - origin;
                let upper = (local + bias) * scale;
                let mut x = upper.x().lo_bits() - ((local.x().lo_bits() & mask) == tie) as u16;
                let mut y = upper.y().lo_bits() - ((local.y().lo_bits() & mask) == tie) as u16;
                let mut z = upper.z().lo_bits() - ((local.z().lo_bits() & mask) == tie) as u16;
                if shift >= 16 {
                    x = rounded(local.x(), shift).lo_bits();
                    y = rounded(local.y(), shift).lo_bits();
                    z = rounded(local.z(), shift).lo_bits();
                    if x > 1023 { x = 1023; }
                    if y > 1023 { y = 1023; }
                    if z > 1023 { z = 1023; }
                }
                let to = record + 64 + (count * 3 + corner) * 6;
                target[to] = x | (y << 10);
                target[to + 1] = (y >> 6) | (z << 4);
                target[to + 2] = 0;
                target[to + 3] = 8176;
                target[to + 4] = u + atlas_uv(fix32::load_words(words, at + 6));
                target[to + 5] = v + atlas_uv(fix32::load_words(words, at + 8));
                corner += 1;
            }
            count += 1;
        }
        face += 1;
    }
    if count == 0 {
        return 0;
    }
    let vertices = count * 3;
    let index = (vertices * 3 + 1) >> 1;
    target[record] = vertices | (count << 8);
    target[record + 1] = 20 | (index << 8);
    target[record + 2] = 0;
    target[record + 3] = 0;
    target[record + 4] = 0;
    target[record + 5] = 0;
    target[record + 6] = 0;
    target[record + 7] = 0;
    let mut axis = 0u16;
    while axis < 6 {
        target[record + 8 + axis] = words[GRID + axis];
        target[record + 9 + axis] = words[GRID + axis + 1];
        axis += 2;
    }
    target[record + 14] = shift;
    target[record + 15] = 0;

    // Three packed 18-bit triangles per u64.
    let mut at = record + 64 + index * 4;
    face = 0;
    while face < count {
        let a = 3 * face;
        let b = a + 3;
        let c = a + 6;
        target[at] = a | ((a + 1) << 6) | ((a + 2) << 12);
        target[at + 1] = (a + 2) >> 4;
        target[at + 2] = 0;
        target[at + 3] = 0;
        if face + 1 < count {
            target[at + 1] |= (b << 2) | ((b + 1) << 8) | ((b + 2) << 14);
            target[at + 2] |= (b + 2) >> 2;
        }
        if face + 2 < count {
            target[at + 2] |= (c << 4) | ((c + 1) << 10);
            target[at + 3] = c + 2;
        }
        face += 3;
        at += 4;
    }
    count
}

fn atlas_uv(value: fix32) -> u16 {
    // Q20 UV lies in 0..1. Round 3840 * UV using the full product.
    if value == fix32::zero() { return 0; }
    if value == ONE_UV { return 3840; }
    let uv = rounded_scaled(value * fix!(15), 2048, fix32::from_words(16, 0));
    if uv < fix32::zero() {
        return 0;
    }
    if uv.lo_bits() > 3840 {
        return 3840;
    }
    uv.lo_bits()
}
