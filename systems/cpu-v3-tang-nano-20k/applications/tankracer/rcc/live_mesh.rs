//! Update native meshlet positions in the recording slot's owned packets.
use crate::dsl_rt::*;
use crate::{deform_contact, driving, scene_meshes};
mod boot_resources;
mod gpu_window;
use boot_resources::*;
use gpu_window::gpu_window_asset_read;

pub struct PlayerMesh {
    previous: Ptr,
    ready: bool,
    pending: Buf<u16, 3>,
    revisions: Buf<u16, 8>,
    revisions_ready: bool,
    gun_snapshot: Ptr,
    gun_words: u16,
}

impl PlayerMesh {
    pub fn new() -> Self {
        let mut previous = Ptr::from_addr(0);
        if LIVE_PLAYER_VERTEX_WORDS != 0 {
            previous = malloc(LIVE_PLAYER_SNAPSHOT_WORDS);
        }
        Self {
            previous,
            ready: false,
            pending: Buf::new([0; 3]),
            revisions: Buf::new([0; 8]),
            revisions_ready: false,
            gun_snapshot: Ptr::from_addr(0),
            gun_words: 0,
        }
    }

    pub fn reset(&mut self) {
        self.ready = false;
        self.revisions_ready = false;
    }

    // The caller supplies both four-word damage revisions for the ordinary
    // live player. Other sources use the full vertex comparison.
    pub fn update(
        &mut self,
        car: &driving::Car,
        remap: Array<u16>,
        second: bool,
        revisions: Array<u16>,
    ) {
        let tracked = revisions.as_ptr().addr() != 0;
        let slot_bit = 1u16 << second as u16;
        if tracked && self.revisions_ready
            && (self.pending[0u16] | self.pending[1u16] | self.pending[2u16]) & slot_bit == 0
            && self.matches_revisions(revisions) && self.matches_gun(car.gun)
        {
            return;
        }
        self.update_vertices(car, remap, second);
        self.revisions_ready = tracked;
        if tracked {
            vec4::store_words(self.revisions.as_array(), 0, vec4::load_words(revisions, 0));
        }
    }

    fn matches_revisions(&self, current: Array<u16>) -> bool {
        let cached = self.revisions.as_array();
        fix32::load_words(current, 0) == fix32::load_words(cached, 0)
            && fix32::load_words(current, 2) == fix32::load_words(cached, 2)
            && fix32::load_words(current, 4) == fix32::load_words(cached, 4)
            && fix32::load_words(current, 6) == fix32::load_words(cached, 6)
    }

    fn matches_gun(&self, gun: Array<i16>) -> bool {
        let cached = unsafe { self.gun_snapshot.as_i16_array() };
        let mut i = 0u16;
        while i < self.gun_words {
            if gun[i] != cached[i] {
                return false;
            }
            i += 1;
        }
        true
    }

    // Submission publishes the CPU stores before the GPU loads the meshlet.
    #[inline(never)]
    fn update_vertices(&mut self, car: &driving::Car, remap: Array<u16>, second: bool) {
        if !gpu_window_asset_read(remap, LIVE_PLAYER_VERTEX_MAP.first_sector, 0, LIVE_PLAYER_VERTEX_WORDS) {
            halt(0x7e36);
        }
        let saved = read_dseg_page(3);
        let mut at = 0u16;
        let mut cached = self.previous;
        let mut part = 0u16;
        let slot_bit = 1u16 << second as u16;
        while part < 3 {
            let count = remap[at];
            let meshlets = remap[at + 1];
            at += 2;
            let mut source = car.gun.as_ptr();
            if part < 2 {
                unsafe { write_dseg_page(3, car.body_page) };
                source = if part == 0 { car.body_mesh.as_ptr() } else { car.turret_mesh.as_ptr() };
                source = source.add(4);
            } else {
                self.gun_snapshot = cached;
                self.gun_words = count;
            }
            let mut dirty = !self.ready;
            let mut vertices = unsafe { cached.as_u16_array() };
            let words = unsafe { source.as_u16_array() };
            let mut i = 0u16;
            while i < count {
                let value = words[i];
                if !self.ready || value != vertices[i] {
                    vertices[i] = value;
                    dirty = true;
                }
                i += 1;
            }
            unsafe { write_dseg_page(3, saved) };
            if dirty {
                self.pending[part] = 3;
            }
            let needs_write = self.pending[part] & slot_bit != 0;
            let mut meshlet = 0u16;
            while meshlet < meshlets {
                let sector = remap[at];
                let count = remap[at + 1];
                let ids = unsafe { remap.as_ptr().add((at + 2) as i16).as_u16_array() };
                if needs_write {
                    update_meshlet(vertices, ids, meshlet_sector(sector, second), count);
                }
                at += count + 2;
                meshlet += 1;
            }
            self.pending[part] &= !slot_bit;
            cached = cached.add(count as i16);
            part += 1;
        }
        unsafe { write_dseg_page(3, saved) };
        self.ready = true;
    }
}

pub struct OpponentGuns {
    tip_z: Buf<i16, 9>,
    ready: u16,
    pending: Buf<u16, 9>,
}

impl OpponentGuns {
    pub fn new() -> Self {
        Self { tip_z: Buf::new([0; 9]), ready: 0, pending: Buf::new([0; 9]) }
    }

    pub fn reset(&mut self) {
        self.ready = 0;
    }

    pub fn update(&mut self, car: &driving::Car, scratch: Array<u16>, second: bool) {
        let slot = car.slot;
        // Slots 0 and 1 belong to the player and the finish handoff.
        if slot < 2 {
            return;
        }
        // The game translates the four tip vertices by the same integer Z offset.
        let tip = car.gun[LIVE_GUN_TIP_Z];
        let bit = 1u16 << slot;
        let slot_bit = 1u16 << second as u16;
        if self.ready & bit == 0 || self.tip_z[slot] != tip {
            self.pending[slot] = 3;
        }
        if self.pending[slot] & slot_bit == 0 {
            return;
        }
        let count = LIVE_GUN_WORDS;
        if !gpu_window_asset_read(scratch, LIVE_GUN_MAP.first_sector, (slot - 2) * count, count)
            || scratch[0u16] != 24 || scratch[1u16] != 1 || scratch[3u16] + 4 != count {
            halt(0x7e36);
        }
        let vertices: Buf<u16, 24> = Buf::new([0; 24]);
        let mut words = vertices.as_array();
        let mut i = 0u16;
        while i < 24 {
            words[i] = car.gun[i] as u16;
            i += 1;
        }
        let ids = unsafe { scratch.as_ptr().add(4).as_u16_array() };
        let saved = read_dseg_page(3);
        update_meshlet(words, ids, meshlet_sector(scratch[2u16], second), scratch[3u16]);
        unsafe { write_dseg_page(3, saved) };
        self.tip_z[slot] = tip;
        self.ready |= bit;
        self.pending[slot] &= !slot_bit;
    }
}

pub struct SurfaceMeshes {
    map: Ptr,
    revisions: Ptr,
    ready: Buf<u16, 2>,
}

impl SurfaceMeshes {
    pub fn reset(&mut self) {
        self.ready = Buf::new([0; 2]);
    }

    pub fn new() -> Self {
        let mut map = Ptr::from_addr(0);
        let mut revisions = Ptr::from_addr(0);
        if LIVE_SURFACE_COUNT != 0 {
            map = malloc(LIVE_SURFACE_COUNT * 3);
            revisions = malloc(LIVE_SURFACE_COUNT * 8);
            if !gpu_window_asset_read(unsafe { map.as_u16_array() },
                                      LIVE_SURFACE_MAP.first_sector, 0, LIVE_SURFACE_COUNT * 3) {
                halt(0x7e3a);
            }
        }
        Self { map, revisions, ready: Buf::new([0; 2]) }
    }

    pub fn model(&mut self, key: u16, object: u16, components: Array<deform_contact::Component>,
                 scratch: Array<u16>, second: bool) -> u16 {
        if key >= LIVE_SURFACE_COUNT {
            halt(0x7e3a);
        }
        let map = unsafe { self.map.as_u16_array() };
        let at = key * 3;
        let model = map[at + 2];
        let component = &components[map[at]];
        let store = &component.resources[0u16];
        let slot = component.resource;
        if component.object != object || slot >= store.count || store.data[slot] == 0 {
            halt(0x7e3a);
        }
        let revision = slot * 13 + 4;
        let previous = unsafe { self.revisions.as_u16_array() };
        let bit = 1u16 << key;
        let cache_index = (key + LIVE_SURFACE_COUNT * second as u16) * 4;
        // The four revision words are one snapshot, independent for each CB.
        let source = store.records;
        if self.ready[second as u16] & bit == 0
            || previous[cache_index] != source[revision]
            || previous[cache_index + 1] != source[revision + 1]
            || previous[cache_index + 2] != source[revision + 2]
            || previous[cache_index + 3] != source[revision + 3]
        {
            vec2::store_words(previous, cache_index, vec2::load_words(source, revision));
            let view = scene_meshes::view(store, slot, false);
            if !view.valid {
                halt(0x7e3a);
            }
            let saved = read_dseg_page(3);
            let header: Buf<u16, 2> = Buf::new([0; 2]);
            let shape = header.as_array();
            let first = LIVE_SURFACE_COUNT * 3 + map[at + 1];
            if !gpu_window_asset_read(shape, LIVE_SURFACE_MAP.first_sector, first, 2)
                || shape[0u16] != view.mesh.vertex_count * 3 {
                halt(0x7e3a);
            }
            if view.page != 65535 {
                unsafe { write_dseg_page(3, view.page) };
            }
            // Stage complete raw words before borrowing DSEG3 for the other
            // recording slot. An XYZ stream need not end on a vector boundary.
            let mut vertices = scratch;
            let words = shape[0u16];
            let mut i = 0u16;
            while words - i >= 8 {
                let src = view.mesh.vertices.as_ptr().add(i as i16);
                vec4::export(vec4::import(src), vertices.as_ptr().add(i as i16));
                i += 8;
            }
            while i < words {
                vertices[i] = view.mesh.vertices[i] as u16;
                i += 1;
            }
            unsafe { write_dseg_page(3, saved) };
            let rolls = model == LIVE_ROLLS0 || model == LIVE_ROLLS1;
            let reuse = rolls && self.ready[second as u16] & bit != 0 && LIVE_ROLLS_VERTEX_WORDS <= 320;
            let changed: Buf<u16, 20> = Buf::new([0; 20]);
            let mut changed_vertices = changed.as_array();
            if rolls {
                let offset = rolls_cache_offset(model, second);
                let bank = LIVE_ROLLS_VERTICES.first_sector() >> 8;
                unsafe { write_dseg_page(3, bank) };
                let base = Ptr::from_addr(0xc000 + offset);
                let mut retained = unsafe { base.as_u16_array() };
                let mut moved = !reuse;
                i = 0;
                while i < LIVE_ROLLS_VERTEX_WORDS {
                    let x = vertices[i];
                    let y = vertices[i + 1];
                    let z = vertices[i + 2];
                    if reuse {
                        if retained[i] == x && retained[i + 1] == y && retained[i + 2] == z {
                            i += 3;
                            continue;
                        }
                        moved = true;
                        // The native remap names each XYZ triple by its first word.
                        changed_vertices[i >> 4] |= 1u16 << (i & 15);
                    }
                    retained[i] = x;
                    retained[i + 1] = y;
                    retained[i + 2] = z;
                    i += 3;
                }
                unsafe { write_dseg_page(3, saved) };
                // A revision can change without moving a single vertex in this
                // slot. Its material grids and packed positions are then still valid.
                if !moved {
                    return model;
                }
            }
            let draws = shape[1u16];
            let mut input = first + 2;
            let ranges = unsafe { vertices.as_ptr().add(shape[0u16] as i16).as_u16_array() };
            let mut draw = 0u16;
            while draw < draws {
                if !gpu_window_asset_read(shape, LIVE_SURFACE_MAP.first_sector, input, 2)
                    || !gpu_window_asset_read(ranges, LIVE_SURFACE_MAP.first_sector, input + 2, shape[1u16]) {
                    halt(0x7e3a);
                }
                let grid = surface_grid(vertices, ranges, shape[0u16]);
                // All meshlets in this material draw use the same grid. A
                // changed grid invalidates even meshlets with identical XYZ.
                let same_grid = reuse && shape[0u16] != 0
                    && existing_grid(meshlet_sector(ranges[0u16], second), saved) == grid.shift;
                let mut part = 0u16;
                let mut start = 0u16;
                while part < shape[0u16] {
                    let count = ranges[start + 1];
                    let ids = unsafe { ranges.as_ptr().add((start + 2) as i16).as_u16_array() };
                    if !same_grid || meshlet_changed(changed_vertices, ids, count) {
                        write_meshlet(vertices, ids, meshlet_sector(ranges[start], second), count, &grid);
                    }
                    start += count + 2;
                    part += 1;
                }
                unsafe { write_dseg_page(3, saved) };
                input += 2 + shape[1u16];
                draw += 1;
            }
            self.ready[second as u16] |= bit;
        }
        model
    }
}

pub fn rolls_cache_offset(model: u16, second: bool) -> u16 {
    (2 * second as u16 + (model != LIVE_ROLLS0) as u16) * LIVE_ROLLS_VERTEX_WORDS
}

pub fn meshlet_sector(relative: u16, second: bool) -> u16 {
    if !second {
        return DYN_MESH_BYTES.first_sector + relative;
    }
    if relative < LIVE_MESH_WRITE_FIRST || relative - LIVE_MESH_WRITE_FIRST >= LIVE_MESH_WRITE_COUNT {
        halt(0x7e36);
    }
    let word = relative - LIVE_MESH_WRITE_FIRST;
    let sector = LIVE_MESH_WRITE_MAP.first_sector + (word >> 6);
    let saved = read_dseg_page(3);
    let offset = ((sector & 255) << 6) | (word & 63);
    unsafe { write_dseg_page(3, sector >> 8) };
    let target = unsafe { Ptr::from_addr(0xc000 + offset).read(0) };
    unsafe { write_dseg_page(3, saved) };
    if target == 0 { halt(0x7e36); }
    DYN_MESH_BYTES.first_sector + target
}

fn existing_grid(sector: u16, saved: u16) -> u16 {
    let header = Ptr::from_addr(0xc000 + ((sector & 255) << 6));
    let step = unsafe {
        write_dseg_page(3, sector >> 8);
        let step = header.read(14);
        write_dseg_page(3, saved);
        step
    };
    step - 6
}

fn meshlet_changed(changed: Array<u16>, ids: Array<u16>, count: u16) -> bool {
    let mut i = 0u16;
    while i < count {
        let vertex = ids[i];
        if changed[vertex >> 4] & (1u16 << (vertex & 15)) != 0 {
            return true;
        }
        i += 1;
    }
    false
}

struct SurfaceGrid {
    x: i16,
    y: i16,
    z: i16,
    shift: u16,
    shared: bool,
}

static LOCAL_POSITION_GRID: SurfaceGrid =
    SurfaceGrid { x: 0, y: 0, z: 0, shift: 65535, shared: false };

// The archived model exporter uses one absolute position grid per material draw.
fn surface_grid(vertices: Array<u16>, ranges: Array<u16>, meshlets: u16) -> SurfaceGrid {
    let mut min_x = 32767i16;
    let mut min_y = 32767i16;
    let mut min_z = 32767i16;
    let mut max_x = -32768i16;
    let mut max_y = -32768i16;
    let mut max_z = -32768i16;
    let mut part = 0u16;
    let mut at = 0u16;
    while part < meshlets {
        let stop = at + 2 + ranges[at + 1];
        at += 2;
        while at < stop {
            let offset = ranges[at];
            let point = unsafe { vertices.as_ptr().add(offset as i16).as_u16_array() };
            let x = point[0u16] as i16;
            let y = point[1u16] as i16;
            let z = point[2u16] as i16;
            min_x = if x < min_x { x } else { min_x };
            min_y = if y < min_y { y } else { min_y };
            min_z = if z < min_z { z } else { min_z };
            max_x = if x > max_x { x } else { max_x };
            max_y = if y > max_y { y } else { max_y };
            max_z = if z > max_z { z } else { max_z };
            at += 1;
        }
        part += 1;
    }
    let shift = position_shift(max_x as u16 - min_x as u16,
                               max_y as u16 - min_y as u16,
                               max_z as u16 - min_z as u16);
    let mut shared = true;
    if shift != 0 {
        let bias = (1u16 << (shift - 1)) - 1;
        min_x = snap_position(min_x, shift, bias);
        min_y = snap_position(min_y, shift, bias);
        min_z = snap_position(min_z, shift, bias);
        shared = shared_axis_fits(min_x, max_x, shift, bias)
            && shared_axis_fits(min_y, max_y, shift, bias)
            && shared_axis_fits(min_z, max_z, shift, bias);
    }
    SurfaceGrid { x: min_x, y: min_y, z: min_z, shift, shared }
}

fn position_shift(x: u16, y: u16, z: u16) -> u16 {
    let mut span = x;
    if y > span { span = y; }
    if z > span { span = z; }
    let mut shift = 0u16;
    while shift < 7 && span > (1023u16 << shift) {
        shift += 1;
    }
    shift
}

#[inline]
fn absolute_delta(point: u16, origin: i16, shift: u16, bias: u16) -> u16 {
    // The origin is already on the material grid. Tie parity remains absolute.
    let parity = (point >> shift) & 1;
    (point - origin as u16 + bias + parity) >> shift
}

#[inline]
fn snap_position(point: i16, shift: u16, bias: u16) -> i16 {
    (absolute_delta(point as u16, 0, shift, bias) << shift) as i16
}

fn shared_axis_fits(low: i16, high: i16, shift: u16, bias: u16) -> bool {
    let last = snap_position(high, shift, bias);
    // Rounded endpoints can gain a grid step at opposite ties. Keep the
    // per-meshlet origin when this or a signed wrap escapes the packed range.
    (high <= 0 || last >= 0)
        && last >= low
        && ((last as u16 - low as u16) >> shift) <= 1023
}

pub fn update_meshlet(vertices: Array<u16>, ids: Array<u16>, sector: u16, count: u16) {
    write_meshlet(vertices, ids, sector, count, &LOCAL_POSITION_GRID);
}

fn write_meshlet(vertices: Array<u16>, ids: Array<u16>, sector: u16, count: u16, grid: &SurfaceGrid) {
    let mut min_x = 32767i16;
    let mut min_y = 32767i16;
    let mut min_z = 32767i16;
    let mut i = 0u16;
    let mut shift = grid.shift;
    let local = shift == 65535;
    if grid.shared {
        min_x = grid.x;
        min_y = grid.y;
        min_z = grid.z;
    } else {
        let mut max_x = -32768i16;
        let mut max_y = -32768i16;
        let mut max_z = -32768i16;
        while i < count {
            let start = ids[i];
            let point = unsafe { vertices.as_ptr().add(start as i16).as_u16_array() };
            let x = point[0u16] as i16;
            let y = point[1u16] as i16;
            let z = point[2u16] as i16;
            min_x = if x < min_x { x } else { min_x };
            min_y = if y < min_y { y } else { min_y };
            min_z = if z < min_z { z } else { min_z };
            if local {
                max_x = if x > max_x { x } else { max_x };
                max_y = if y > max_y { y } else { max_y };
                max_z = if z > max_z { z } else { max_z };
            }
            i += 1;
        }
        if local {
            shift = position_shift(max_x as u16 - min_x as u16,
                                   max_y as u16 - min_y as u16,
                                   max_z as u16 - min_z as u16);
        }
    }
    let absolute = !local && shift != 0;
    let round = (shift != 0) as u16;
    let step = 1u16 << shift;
    let mask = step - 1;
    let bias = (step >> 1) - round;
    if absolute && !grid.shared {
        min_x = snap_position(min_x, shift, bias);
        min_y = snap_position(min_y, shift, bias);
        min_z = snap_position(min_z, shift, bias);
    }
    let first_page = sector >> 8;
    let first_word = (sector & 255) << 6;
    let base = Ptr::from_addr(0xc000);
    unsafe { write_dseg_page(3, first_page) };
    let header = base.add(first_word as i16);
    unsafe {
        header.write(8, (min_x as u16) << 6);
        header.write(9, (min_x >> 10) as u16);
        header.write(10, (min_y as u16) << 6);
        header.write(11, (min_y >> 10) as u16);
        header.write(12, (min_z as u16) << 6);
        header.write(13, (min_z >> 10) as u16);
        header.write(14, 6 + shift);
    }
    let payload = first_word + 64;
    let mut page = first_page;
    let mut word = payload;
    i = 0;
    while i < count {
        let target = first_page + (word >> 14);
        if target != page {
            unsafe { write_dseg_page(3, target) };
            page = target;
        }
        let offset = word & 16383;
        // Only the first two words of each six-word vertex are written.
        // A position can fit even when the rest of its vertex straddles a page.
        // The dividend is at most 16388, so the rounded-up reciprocal
        // cannot push any remainder across the next integer quotient.
        let room = mul16(16388 - offset, 10923);
        let stop = if room < count - i { i + room } else { count };
        let mut position = base.add(offset as i16);
        word += (stop - i) * 6;
        // Split pages first: even a single meshlet can span two windows.
        if shift == 0 {
            while i < stop {
                let point = vertices.as_ptr().add(ids[i] as i16);
                unsafe {
                    let x = point.read(0) - min_x as u16;
                    let y = point.read(1) - min_y as u16;
                    let z = point.read(2) - min_z as u16;
                    position.write(0, x | (y << 10));
                    position.write(1, (y >> 6) | (z << 4));
                }
                position = position.add(6);
                i += 1;
            }
            continue;
        }
        if absolute && shift == 1 {
            while i < stop {
                let point = vertices.as_ptr().add(ids[i] as i16);
                unsafe {
                    let px = point.read(0);
                    let py = point.read(1);
                    let pz = point.read(2);
                    let x = (px - min_x as u16 + ((px >> 1) & 1)) >> 1;
                    let y = (py - min_y as u16 + ((py >> 1) & 1)) >> 1;
                    let z = (pz - min_z as u16 + ((pz >> 1) & 1)) >> 1;
                    position.write(0, x | (y << 10));
                    position.write(1, (y >> 6) | (z << 4));
                }
                position = position.add(6);
                i += 1;
            }
            continue;
        }
        if local && shift < 7 {
            // At most 1023 steps plus half a step fit in a word for
            // shifts 1..6. Ties are relative to the unsnapped minimum.
            while i < stop {
                let point = vertices.as_ptr().add(ids[i] as i16);
                unsafe {
                    let dx = point.read(0) - min_x as u16;
                    let dy = point.read(1) - min_y as u16;
                    let dz = point.read(2) - min_z as u16;
                    let x = (dx + bias + ((dx >> shift) & 1)) >> shift;
                    let y = (dy + bias + ((dy >> shift) & 1)) >> shift;
                    let z = (dz + bias + ((dz >> shift) & 1)) >> shift;
                    position.write(0, x | (y << 10));
                    position.write(1, (y >> 6) | (z << 4));
                }
                position = position.add(6);
                i += 1;
            }
            continue;
        }
        while i < stop {
            let start = ids[i];
            let point = unsafe { vertices.as_ptr().add(start as i16).as_u16_array() };
            let px = point[0u16];
            let py = point[1u16];
            let pz = point[2u16];
            let mut x = 0u16;
            let mut y = 0u16;
            let mut z = 0u16;
            if absolute {
                x = absolute_delta(px, min_x, shift, bias);
                y = absolute_delta(py, min_y, shift, bias);
                z = absolute_delta(pz, min_z, shift, bias);
            } else {
                // Round the remainder, keeping carry out of the unsigned distance.
                let dx = px - min_x as u16;
                let dy = py - min_y as u16;
                let dz = pz - min_z as u16;
                let bx = dx >> shift;
                let by = dy >> shift;
                let bz = dz >> shift;
                x = bx + (((dx & mask) + bias + (bx & round)) >> shift);
                y = by + (((dy & mask) + bias + (by & round)) >> shift);
                z = bz + (((dz & mask) + bias + (bz & round)) >> shift);
            }
            unsafe {
                position.write(0, x | (y << 10));
                position.write(1, (y >> 6) | (z << 4));
            }
            position = position.add(6);
            i += 1;
        }
    }
}
