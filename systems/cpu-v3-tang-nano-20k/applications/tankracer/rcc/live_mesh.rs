//! Update native meshlet positions after the previous GPU list retires.
use crate::dsl_rt::*;
use crate::{deform_contact, driving, scene_meshes};
mod boot_resources;
mod gpu_window;
use boot_resources::*;
use gpu_window::gpu_window_asset_read;

pub struct PlayerMesh {
    previous: Ptr,
    ready: bool,
}

impl PlayerMesh {
    pub fn new() -> Self {
        let mut previous = Ptr::from_addr(0);
        if LIVE_PLAYER_VERTEX_WORDS != 0 {
            previous = malloc(LIVE_PLAYER_SNAPSHOT_WORDS);
        }
        Self { previous, ready: false }
    }

    pub fn reset(&mut self) {
        self.ready = false;
    }

    // The renderer retires the previous GPU list before touching these packets.
    // Submission publishes the CPU stores before the GPU loads the meshlet.
    pub fn update(&mut self, car: &driving::Car, remap: Array<u16>) {
        if !gpu_window_asset_read(remap, LIVE_PLAYER_VERTEX_MAP.first_sector, 0, LIVE_PLAYER_VERTEX_WORDS) {
            halt(0x7e36);
        }
        let saved = read_dseg_page(3);
        let mut at = 0u16;
        let mut cached = self.previous;
        let mut part = 0u16;
        while part < 3 {
            let count = remap[at];
            let meshlets = remap[at + 1];
            at += 2;
            let mut source = car.gun.as_ptr();
            if part < 2 {
                unsafe { write_dseg_page(3, car.body_page) };
                source = if part == 0 { car.body_mesh.as_ptr() } else { car.turret_mesh.as_ptr() };
                source = source.add(4);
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
            let mut meshlet = 0u16;
            while meshlet < meshlets {
                let sector = remap[at];
                let count = remap[at + 1];
                let ids = unsafe { remap.as_ptr().add((at + 2) as i16).as_u16_array() };
                if dirty {
                    update_meshlet(vertices, ids, DYN_MESH_BYTES.first_sector + sector, count);
                }
                at += count + 2;
                meshlet += 1;
            }
            cached = cached.add(count as i16);
            part += 1;
        }
        unsafe { write_dseg_page(3, saved) };
        self.ready = true;
    }
}

pub struct OpponentGuns {
    slots: Ptr,
    tip_z: Buf<i16, 9>,
    ready: u16,
}

impl OpponentGuns {
    pub fn new() -> Self {
        let slots = malloc(27);
        if !gpu_window_asset_read(unsafe { slots.as_u16_array() }, LIVE_GUN_MAP.first_sector, 0, 27) {
            halt(0x7e36);
        }
        Self { slots, tip_z: Buf::new([0; 9]), ready: 0 }
    }

    pub fn reset(&mut self) {
        self.ready = 0;
    }

    pub fn model(&self, slot: u16) -> u16 {
        let slots = unsafe { self.slots.as_u16_array() };
        slots[slot * 3]
    }

    pub fn update(&mut self, car: &driving::Car, scratch: Array<u16>) {
        let slot = car.slot;
        let at = slot * 3;
        let slots = unsafe { self.slots.as_u16_array() };
        if slots[at] == 65535 {
            return;
        }
        // The game translates the four tip vertices by the same integer Z offset.
        let tip = car.gun[LIVE_GUN_TIP_Z];
        let bit = 1u16 << slot;
        if self.ready & bit != 0 && self.tip_z[slot] == tip {
            return;
        }
        let count = slots[at + 2];
        if !gpu_window_asset_read(scratch, LIVE_GUN_MAP.first_sector, slots[at + 1], count)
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
        update_meshlet(words, ids, DYN_MESH_BYTES.first_sector + scratch[2u16], scratch[3u16]);
        unsafe { write_dseg_page(3, saved) };
        self.tip_z[slot] = tip;
        self.ready |= bit;
    }
}

pub struct SurfaceMeshes {
    map: Ptr,
    revisions: Ptr,
    ready: u16,
}

impl SurfaceMeshes {
    pub fn reset(&mut self) {
        self.ready = 0;
    }

    pub fn new() -> Self {
        let mut map = Ptr::from_addr(0);
        let mut revisions = Ptr::from_addr(0);
        if LIVE_SURFACE_COUNT != 0 {
            map = malloc(LIVE_SURFACE_COUNT * 3);
            revisions = malloc(LIVE_SURFACE_COUNT * 4);
            if !gpu_window_asset_read(unsafe { map.as_u16_array() },
                                      LIVE_SURFACE_MAP.first_sector, 0, LIVE_SURFACE_COUNT * 3) {
                halt(0x7e3a);
            }
        }
        Self { map, revisions, ready: 0 }
    }

    pub fn model(&mut self, key: u16, object: u16, components: Array<deform_contact::Component>,
                 scratch: Array<u16>) -> u16 {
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
        let mut previous = unsafe { self.revisions.as_u16_array() };
        let bit = 1u16 << key;
        let mut dirty = self.ready & bit == 0;
        let mut i = 0u16;
        while i < 4 {
            let value = store.records[revision + i];
            if dirty || previous[key * 4 + i] != value {
                previous[key * 4 + i] = value;
                dirty = true;
            }
            i += 1;
        }
        if dirty {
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
            let mut vertices = scratch;
            i = 0;
            while i < shape[0u16] {
                vertices[i] = view.mesh.vertices[i] as u16;
                i += 1;
            }
            unsafe { write_dseg_page(3, saved) };
            let rolls = model == LIVE_PROFILE_ROLLS0 || model == LIVE_PROFILE_ROLLS1;
            let reuse = rolls && self.ready & bit != 0 && LIVE_PROFILE_ROLLS_VERTEX_WORDS <= 320;
            let changed: Buf<u16, 20> = Buf::new([0; 20]);
            let mut changed_vertices = changed.as_array();
            if rolls {
                let offset = if model == LIVE_PROFILE_ROLLS0 { 0 } else { LIVE_PROFILE_ROLLS_VERTEX_WORDS };
                let bank = LIVE_SHIELD_FOLDED_BANK.first_sector() >> 8;
                unsafe { write_dseg_page(3, bank) };
                let base = Ptr::from_addr(0xd000 + offset);
                let mut retained = unsafe { base.as_u16_array() };
                i = 0;
                while i < LIVE_PROFILE_ROLLS_VERTEX_WORDS {
                    let x = vertices[i];
                    let y = vertices[i + 1];
                    let z = vertices[i + 2];
                    if reuse && (retained[i] != x || retained[i + 1] != y || retained[i + 2] != z) {
                        // The native remap names each XYZ triple by its first word.
                        changed_vertices[i >> 4] |= 1u16 << (i & 15);
                    }
                    retained[i] = x;
                    retained[i + 1] = y;
                    retained[i + 2] = z;
                    i += 3;
                }
                unsafe { write_dseg_page(3, saved) };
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
                    && existing_grid(DYN_MESH_BYTES.first_sector + ranges[0u16], saved) == grid;
                let mut part = 0u16;
                let mut start = 0u16;
                while part < shape[0u16] {
                    let count = ranges[start + 1];
                    let ids = unsafe { ranges.as_ptr().add((start + 2) as i16).as_u16_array() };
                    if !same_grid || meshlet_changed(changed_vertices, ids, count) {
                        write_meshlet(vertices, ids, DYN_MESH_BYTES.first_sector + ranges[start], count, grid);
                    }
                    start += count + 2;
                    part += 1;
                }
                unsafe { write_dseg_page(3, saved) };
                input += 2 + shape[1u16];
                draw += 1;
            }
            self.ready |= bit;
        }
        model
    }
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

// The archived model exporter uses one absolute position grid per material draw.
fn surface_grid(vertices: Array<u16>, ranges: Array<u16>, meshlets: u16) -> u16 {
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
    position_shift(max_x as u16 - min_x as u16,
                   max_y as u16 - min_y as u16,
                   max_z as u16 - min_z as u16)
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

pub fn update_meshlet(vertices: Array<u16>, ids: Array<u16>, sector: u16, count: u16) {
    write_meshlet(vertices, ids, sector, count, 65535);
}

fn write_meshlet(vertices: Array<u16>, ids: Array<u16>, sector: u16, count: u16, grid: u16) {
    let mut min_x = 32767i16;
    let mut min_y = 32767i16;
    let mut min_z = 32767i16;
    let mut max_x = -32768i16;
    let mut max_y = -32768i16;
    let mut max_z = -32768i16;
    let mut i = 0u16;
    while i < count {
        let start = ids[i];
        let point = unsafe { vertices.as_ptr().add(start as i16).as_u16_array() };
        let x = point[0u16] as i16;
        let y = point[1u16] as i16;
        let z = point[2u16] as i16;
        min_x = if x < min_x { x } else { min_x };
        min_y = if y < min_y { y } else { min_y };
        min_z = if z < min_z { z } else { min_z };
        if grid == 65535 {
            max_x = if x > max_x { x } else { max_x };
            max_y = if y > max_y { y } else { max_y };
            max_z = if z > max_z { z } else { max_z };
        }
        i += 1;
    }
    let shift = if grid == 65535 {
        position_shift(max_x as u16 - min_x as u16,
                       max_y as u16 - min_y as u16,
                       max_z as u16 - min_z as u16)
    } else {
        grid
    };
    let absolute = grid != 65535 && shift != 0;
    let round = (shift != 0) as u16;
    let step = 1u16 << shift;
    let mask = step - 1;
    let bias = (step >> 1) - round;
    if absolute {
        min_x = (absolute_delta(min_x as u16, 0, shift, bias) << shift) as i16;
        min_y = (absolute_delta(min_y as u16, 0, shift, bias) << shift) as i16;
        min_z = (absolute_delta(min_z as u16, 0, shift, bias) << shift) as i16;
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
    let mut page = first_page;
    i = 0;
    while i < count {
        let word = first_word + 64 + i * 6;
        let target = first_page + (word >> 14);
        if target != page {
            unsafe { write_dseg_page(3, target) };
            page = target;
        }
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
        let position = base.add((word & 16383) as i16);
        unsafe {
            position.write(0, x | (y << 10));
            position.write(1, (y >> 6) | (z << 4));
        }
        i += 1;
    }
}
