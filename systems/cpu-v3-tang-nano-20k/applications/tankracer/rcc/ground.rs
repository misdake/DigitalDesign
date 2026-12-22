//! Ordered primary contacts, surface noise, shared effects and fallback sampling.
use crate::dsl_rt::*;
use crate::static_assets::AssetBytes;
use crate::{deformation, integer, random, sampling, terrain};

pub struct Point {
    pub local_x: fix32,
    pub local_y: fix32,
    pub local_z: fix32,
    pub x: fix32,
    pub y: fix32,
    pub z: fix32,
    pub kind: fix32,
    pub gap: fix32,
    pub previous_gap: fix32,
    pub raw_height: fix32,
    pub travel: fix32,
    pub flags: fix32,
    pub nx: fix32,
    pub ny: fix32,
    pub nz: fix32,
    pub surface: fix32,
    pub node: fix32,
}
pub struct State {
    pub points: Buf<Point, 4>,
    pub auxiliary: Buf<sampling::Auxiliary, 2>,
    // Original surface effect: timer, restore, active, phase, two impulses, pose, clear.
    pub effect: Buf<u16, 16>,
    pub load: fix32,
    pub airborne: fix32,
    pub special: fix32,
    pub flagged: fix32,
    pub has_extra: fix32,
    pub extra: Buf<u16, 8>,
    pub flagged_ground: fix32,
    pub material0: fix32,
    pub material1: fix32,
    pub fallback_mode: fix32,
    pub feedback: fix32,
    pub clear_slot: fix32,
    // Internal hints follow the fixed 206-word snapshot.
    pub hints: Array<terrain::ContactHint>,
}
pub struct World {
    pub terrain: terrain::Terrain,
    pub cells: AssetBytes,
    pub directory: Array<u16>,
    pub seed: fix32,
    // The installer qualifies the immutable, complete authored cell directory.
    pub contact_geometry_proven: bool,
    pub noise: Buf<u16, 16>,
    // Game-owned shield banks in DSEG3; 65535 keeps the sampler standalone.
    pub shield_page: u16,
    pub shield: Array<u16>,
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
pub fn zero_hit() -> terrain::Hit {
    terrain::Hit {
        height: n(0),
        node: n(-1),
        face: n(-1),
        nx: n(0),
        ny: n(0),
        nz: n(0),
        surface: n(0),
        special: n(0),
        extra0: n(0),
        extra1: n(0),
        extra2: n(0),
        extra3: n(0),
        flags: n(0),
    }
}
pub fn zero() -> State {
    State {
        points: Buf::new(
            [Point {
                local_x: fix32::zero(),
                local_y: fix32::zero(),
                local_z: fix32::zero(),
                x: fix32::zero(),
                y: fix32::zero(),
                z: fix32::zero(),
                kind: fix32::zero(),
                gap: fix32::zero(),
                previous_gap: fix32::zero(),
                raw_height: fix32::zero(),
                travel: fix32::zero(),
                flags: fix32::zero(),
                nx: fix32::zero(),
                ny: fix32::zero(),
                nz: fix32::zero(),
                surface: fix32::zero(),
                node: fix32::zero(),
            }; 4],
        ),
        auxiliary: Buf::new(
            [sampling::Auxiliary {
                x: fix32::zero(),
                y: fix32::zero(),
                z: fix32::zero(),
                kind: fix32::zero(),
                surface: fix32::zero(),
                cached: fix32::zero(),
            }; 2],
        ),
        effect: Buf::new([0; 16]),
        load: n(0),
        airborne: n(0),
        special: n(0),
        flagged: n(0),
        has_extra: n(0),
        extra: Buf::new([0; 8]),
        flagged_ground: n(0),
        material0: n(0),
        material1: n(0),
        fallback_mode: n(0),
        feedback: n(0),
        clear_slot: n(-1),
        hints: unsafe { Ptr::from_addr(0).as_array::<terrain::ContactHint>() },
    }
}
impl World {
    pub fn begin(cells: AssetBytes, seed: fix32, directory: Array<u16>) -> Self {
        let first = AssetBytes {
            first_sector: cells.first_sector,
            sector_count: 256,
            byte_len_lo: 32768,
            byte_len_hi: 0,
        };
        let mut world = Self {
            terrain: terrain::Terrain::begin(first),
            cells: cells,
            directory: directory,
            seed: seed,
            contact_geometry_proven: false,
            noise: Buf::new([0; 16]),
            shield_page: 65535,
            shield: unsafe { Ptr::from_addr(0).as_u16_array() },
        };
        let mut i = 0u16;
        while i < 16 {
            world.seed = random::next(world.seed);
            world.noise[i] = (world.seed.lo_bits() >> 4) | (world.seed.hi_bits() << 12);
            i += 1;
        }
        world
    }
    pub fn bind(&mut self, x: fix32, z: fix32) -> u16 {
        let cell = self.terrain.cell_at(x, z);
        self.bind_cell(cell);
        cell
    }
    fn bind_cell(&mut self, cell: u16) {
        // Authored maps check every sector header against its directory index.
        // A matching cell can restore the existing mapping without decoding it.
        if cell == 65535 || (self.contact_geometry_proven && cell == self.terrain.cell) {
            self.terrain.rebind();
            return;
        }
        let entry = self.directory[cell];
        if entry != 65535 {
            // Bit 15 selects a 128-byte sector offset; otherwise the entry
            // names a whole 32-KiB page, as used by isolated kernel fixtures.
            let mut offset = entry * 256;
            if entry & 32768 != 0 {
                offset = entry & 32767;
            } else if entry >= 256 {
                halt(0x7c05);
            }
            let sector = self.cells.first_sector + offset;
            if offset >= self.cells.sector_count || sector < self.cells.first_sector {
                halt(0x7c05);
            }
            let count = 256 - (sector & 255);
            self.terrain.bind(AssetBytes {
                first_sector: sector,
                sector_count: count,
                byte_len_lo: count << 7,
                byte_len_hi: 0,
            });
        } else {
            self.terrain.rebind();
        }
    }
    // Rendering borrows the same immutable receiver data and keeps its own cell cursor.
    pub fn height_sampler(&self) -> Self {
        Self {
            terrain: self.terrain,
            cells: self.cells,
            directory: self.directory,
            seed: fix32::zero(),
            contact_geometry_proven: self.contact_geometry_proven,
            noise: Buf::new([0; 16]),
            shield_page: 65535,
            shield: unsafe { Ptr::from_addr(0).as_u16_array() },
        }
    }

    // The shadow renderer owns these five independent face hints per car.
    // Each hint is checked against the current cell and strict face interior.
    pub fn project_heights(
        &mut self,
        points: Array<u16>,
        count: u16,
        mut receivers: Array<terrain::ContactHint>,
    ) -> bool {
        let saved = read_dseg_page(3);
        // Each height query leaves DSEG3 bound to its receiver cell.
        let mut bound_cell = 65534u16; // Force a bind for the first query.
        let mut i = 0u16;
        while i < count {
            let at = i * 6;
            let x = fix32::load_words(points, at);
            let z = fix32::load_words(points, at + 4);
            let scale = fix32::from_words(8192, 0);
            let sx = x * scale;
            let sz = z * scale;
            let cell = self.terrain.cell_scaled(sx, sz);
            if cell != bound_cell {
                self.bind_cell(cell);
                bound_cell = cell;
            }
            let mut plane = terrain::Plane {
                status: 0,
                height: fix32::zero(),
            };
            if self.contact_geometry_proven {
                plane = self.terrain.height_cached_scaled(cell, sx, sz, &mut receivers[i]);
            } else {
                plane = self.terrain.height_cell(cell, x, z);
            }
            if plane.status != 1 {
                break;
            }
            fix32::store_words(points, at + 2, plane.height);
            i += 1;
        }
        if read_dseg_page(3) != saved {
            unsafe { write_dseg_page(3, saved) };
        }
        i == count
    }

    // Single-query scenery calls borrow DSEG3, then return to the caller's
    // property/geometry stage. Four-contact sampling keeps its batched binding.
    pub fn height(&mut self, x: fix32, z: fix32) -> terrain::Plane {
        let saved = read_dseg_page(3);
        let cell = self.bind(x, z);
        let result = self.terrain.height_cell(cell, x, z);
        if read_dseg_page(3) != saved {
            unsafe {
                write_dseg_page(3, saved);
            }
        }
        result
    }
    pub fn query(&mut self, x: fix32, z: fix32, out: &mut terrain::Hit) -> u16 {
        let saved = read_dseg_page(3);
        let cell = self.bind(x, z);
        let result = self.terrain.query_cell(cell, x, z, out);
        if read_dseg_page(3) != saved {
            unsafe {
                write_dseg_page(3, saved);
            }
        }
        result
    }
    pub fn normal_height(
        &mut self,
        x: fix32,
        z: fix32,
        normal: &mut terrain::Normal,
    ) -> terrain::Plane {
        let saved = read_dseg_page(3);
        let cell = self.bind(x, z);
        let result = self.terrain.normal_height_cell(cell, x, z, normal);
        if read_dseg_page(3) != saved {
            unsafe {
                write_dseg_page(3, saved);
            }
        }
        result
    }
    pub fn fallback(
        &mut self,
        x: fix32,
        y: fix32,
        z: fix32,
        mode: u16,
        normal: &mut terrain::Normal,
    ) -> u16 {
        let saved = read_dseg_page(3);
        self.bind(x, z);
        let result = self.terrain.fallback(x, y, z, mode, normal);
        if read_dseg_page(3) != saved {
            unsafe {
                write_dseg_page(3, saved);
            }
        }
        result
    }
}
pub fn effect_step(state: &mut State, world: &mut World, dt: fix32, frame: u16) {
    let e = state.effect.as_array();
    sampling::put(e, 7, n(0));
    if sampling::raw(e, 0) <= n(0) {
        return;
    }
    let timer = (sampling::raw(e, 0).lo_bits() as i16) - (dt.lo_bits() as i16);
    sampling::put(e, 0, n(timer));
    world.seed = random::next(world.seed);
    let random = (world.seed.lo_bits() >> 4) | (world.seed.hi_bits() << 12);
    sampling::put(
        e,
        3,
        sampling::raw(e, 3) + fix32::from_words(random % 4000, 0) - n(2000),
    );
    if frame & 3 == 0 {
        sampling::put(e, 4, sampling::raw(e, 4) - n(100));
        sampling::put(e, 5, sampling::raw(e, 5) - n(900));
    }
    let mut change = n(200);
    if frame & 1 == 0 {
        change = n(-200);
    }
    sampling::put(e, 6, sampling::raw(e, 6) + change);
    if timer <= 0 {
        sampling::put(e, 6, sampling::raw(e, 1));
        if sampling::raw(e, 2) != n(0) {
            sampling::put(e, 7, n(1));
        }
        sampling::put(e, 2, n(0));
    }
}
pub fn bind_hints(state: &mut State, mut hints: Array<terrain::ContactHint>) {
    state.hints = hints;
    let mut i = 0u16;
    while i < 6 {
        hints[i] = terrain::no_contact_hint();
        i += 1;
    }
}

// The recorded snapshot contains the previous queries. Recreate their
// disposable hints while loading, just as a continuous run would keep them.
pub fn prime(state: &mut State, world: &mut World) {
    if !world.contact_geometry_proven || state.hints.as_ptr().addr() == 0 {
        return;
    }
    let saved = read_dseg_page(3);
    let mut i = 0u16;
    while i < 4 {
        let point = &state.points[i];
        let x = point.x;
        let z = point.z;
        let cell = world.bind(x, z);
        world.terrain.prime_contact(cell, x, z, &mut state.hints[i]);
        i += 1;
    }
    i = 0;
    while i < 2 {
        let point = &state.auxiliary[i];
        let x = point.x;
        let z = point.z;
        let cell = world.bind(x, z);
        world
            .terrain
            .prime_contact(cell, x, z, &mut state.hints[4 + i]);
        i += 1;
    }
    if saved != read_dseg_page(3) {
        unsafe {
            write_dseg_page(3, saved);
        }
    }
}

// Each authored side shares local X/Y. Keep the common products in the
// wrapped integer domain and round each complete dot product independently.
fn transform_pair(track: Array<u16>, front: &Point, rear: &Point, out: Array<u16>) {
    let common = front.local_x == rear.local_x && front.local_y == rear.local_y;
    let scale = fix32::from_words(16, 0);
    if common
        && integer::fits_i16(front.local_x)
        && integer::fits_i16(front.local_y)
        && integer::fits_i16(front.local_z)
        && integer::fits_i16(rear.local_z)
    {
        // The scalars have zero fractional bits. Multiplication therefore
        // keeps exactly the same low 32 bits as each integer product.
        let x = vec3::load_words(track, 0) * fix32::from_words(0, front.local_x.lo_bits());
        let y = vec3::load_words(track, 6) * fix32::from_words(0, front.local_y.lo_bits());
        let shared = x + y;
        let axis = vec3::load_words(track, 12);
        let origin = vec3::load_words(track, 18);
        let front = shared + axis * fix32::from_words(0, front.local_z.lo_bits());
        let rear = shared + axis * fix32::from_words(0, rear.local_z.lo_bits());
        vec3::store_words(out, 0, front * scale + origin);
        vec3::store_words(out, 6, rear * scale + origin);
        return;
    }
    let mut word = 0u16;
    while word < 6 {
        let x = fix32::load_words(track, word);
        let y = fix32::load_words(track, word + 6);
        let z = fix32::load_words(track, word + 12);
        let origin = fix32::load_words(track, word + 18);
        let a = fmul_lo32(x, front.local_x) + fmul_lo32(y, front.local_y);
        let b = if common {
            a
        } else {
            fmul_lo32(x, rear.local_x) + fmul_lo32(y, rear.local_y)
        };
        fix32::store_words(
            out,
            word,
            (a + fmul_lo32(z, front.local_z)) * scale + origin,
        );
        fix32::store_words(
            out,
            word + 6,
            (b + fmul_lo32(z, rear.local_z)) * scale + origin,
        );
        word += 2;
    }
}

pub struct SampleFrame {
    // Produced by the primary pass for the suspension and fallback passes.
    pub contact_mask: u16,
    pub missing: bool,
    pub dt: fix32,
    pub number: u16,
    pub player: fix32,
    pub force_surface: bool,
    pub auxiliary: Array<u16>,
}
// Config: ten packed bump gains, effect gain multiplier/shift, then
// load base/floor/multiplier/shift (raw i32).
pub fn sample(
    state: &mut State,
    world: &mut World,
    tracks: Array<u16>,
    config: Array<u16>,
    frame: &mut SampleFrame,
    deformable: &mut deformation::Surface,
) -> u16 {
    let status = sample_points(state, world, tracks, config, frame, deformable);
    if status != 0 {
        return status;
    }
    effect_step(state, world, frame.dt, frame.number);
    if sampling::raw(state.effect.as_array(), 7) != n(0) {
        state.clear_slot = fix32::from_words(frame.player.lo_bits() & 255, 0);
        if world.shield_page != 65535 {
            if state.clear_slot >= n(2) {
                return 6;
            }
            let saved = read_dseg_page(3);
            unsafe {
                write_dseg_page(3, world.shield_page);
            }
            sampling::put(world.shield, state.clear_slot.lo_bits() * 45 + 44, n(0));
            unsafe {
                write_dseg_page(3, saved);
            }
        }
    }
    state.fallback_mode = n(0);
    if state.flagged_ground == n(4) {
        state.fallback_mode = n(2);
    } else if state.flagged_ground == n(0) {
        state.fallback_mode = n(1);
    }
    let mut points = state.points.as_array();
    if points[0u16].surface == points[2u16].surface {
        state.material0 = points[0u16].surface;
        state.material1 = points[0u16].surface;
    } else {
        let mut i = 0u16;
        while i < 2 {
            let status = auxiliary(state, world, tracks, frame, i);
            if status >= 2 {
                return status;
            }
            i += 1;
        }
        state.material0 = state.auxiliary[0u16].surface;
        state.material1 = state.auxiliary[1u16].surface;
    }
    let mut i = 0u16;
    while i < 4 && frame.missing {
        if points[i].kind == n(3) {
            world.bind(points[i].x, points[i].z);
            let mut normal = terrain::Normal {
                x: points[i].nx,
                y: points[i].ny,
                z: points[i].nz,
            };
            let status = world.terrain.fallback(
                points[i].x,
                points[i].y,
                points[i].z,
                state.fallback_mode.lo_bits(),
                &mut normal,
            );
            if status >= 2 {
                return status;
            }
            if status == 1 {
                points[i].kind = n(4);
                points[i].nx = normal.x;
                points[i].ny = normal.y;
                points[i].nz = normal.z;
            }
        }
        i += 1;
    }
    state.feedback = n(0);
    if frame.player != n(0) {
        state.feedback = n(1);
    }
    0
}

fn sample_points(
    state: &mut State,
    world: &mut World,
    tracks: Array<u16>,
    config: Array<u16>,
    frame: &mut SampleFrame,
    deformable: &mut deformation::Surface,
) -> u16 {
    state.clear_slot = fix32::from_words((-1i16) as u16, 65535);
    state.load = fix32::zero();
    state.airborne = fix32::zero();
    state.special = fix32::zero();
    state.flagged = fix32::zero();
    state.has_extra = fix32::zero();
    state.flagged_ground = fix32::zero();
    let active = sampling::raw(state.effect.as_array(), 0) > fix32::zero();
    let force = frame.force_surface;
    let reuse = world.contact_geometry_proven && state.hints.as_ptr().addr() != 0;
    let mut hints = state.hints;
    let mut hit = terrain::empty_contact();
    let mut points = state.points.as_array();
    let pair: Buf<u16, 12> = Buf::new([0; 12]);
    let transformed = pair.as_array();
    let scale = fix32::from_words(8192, 0);
    let mut loads = fix32::zero();
    let mut mask = 0u16;
    frame.missing = false;
    // Contact queries keep their cell mapped; deformation::sample restores
    // DSEG3 if it temporarily maps the deformable vertex page.
    let mut bound_cell = 65534u16; // Force a bind for the first query.
    let mut i = 0u16;
    while i < 4 {
        let rear = i & 1;
        if rear == 0 {
            let track = unsafe { tracks.as_ptr().add((i * 12) as i16).as_u16_array() };
            transform_pair(track, &points[i], &points[i + 1], transformed);
        }
        let point = &mut points[i];
        let position = vec3::load_words(transformed, rear * 6);
        point.x = position.x();
        point.y = position.y();
        point.z = position.z();
        let scaled = position * scale;
        let sx = scaled.x();
        let sz = scaled.z();
        let cell = world.terrain.cell_scaled(sx, sz);
        if cell != bound_cell {
            world.bind_cell(cell);
            bound_cell = cell;
        }
        if reuse {
            world
                .terrain
                .contact_cached_scaled(cell, sx, sz, &mut hints[i], &mut hit);
        } else {
            world.terrain.contact_scaled(cell, sx, sz, &mut hit);
        }
        let status = hit.status;
        if status >= 2 {
            return status;
        }
        if status == 0 {
            frame.missing = true;
            point.gap = point.previous_gap;
            point.kind = fix32::from_words(3, 0);
            point.surface = fix32::zero();
            point.node = fix32::from_words((-1i16) as u16, 65535);
        } else {
            let mut surface = hit.surface;
            if force {
                surface = 1;
            }
            point.surface = fix32::from_words(surface, 0);
            point.node = hit.node;
            point.raw_height = hit.height;
            point.flags = fix32::from_words(hit.flags, 0);
            if surface >= 10 {
                return 5;
            }
            let scale = fix32::from_words(128, 0);
            let key = (point.x.abs() * scale + point.z.abs() * scale).lo_bits() & 15;
            let noise = fix32::from_words(world.noise[key], 0) - fix32::from_words(127, 0);
            let at = surface * 2;
            let mut height = hit.height
                + integer::trunc_shift(
                    fmul_lo32(noise, fix32::from_words(config[at], 0)),
                    config[at + 1],
                );
            if active {
                height = height
                    + integer::trunc_shift(
                        fmul_lo32(noise, fix32::from_words(config[20u16], 0)),
                        config[21u16],
                    );
            }
            if deformable.enabled {
                // The packed Point keeps its world XYZ in three adjacent i32 fields.
                let v = unsafe { view_of(&mut point.x).as_ptr().as_u16_array() };
                let extra = deformation::sample(deformable, v);
                height = height + extra.offset;
            }
            if hit.flags & 4 != 0 {
                state.flagged_ground = state.flagged_ground + fix32::from_words(1, 0);
            }
            if hit.special {
                state.special = state.special + fix32::from_words(1, 0);
            }
            if hit.flags & 0x2000 != 0 {
                state.flagged = state.flagged + fix32::from_words(1, 0);
            }
            if hit.flags & 0x10 != 0 {
                state.has_extra = fix32::from_words(1, 0);
                let e = state.extra.as_array();
                sampling::put(e, 0, n(hit.extra[0u16] as i16));
                sampling::put(e, 1, n(hit.extra[1u16] as i16));
                sampling::put(e, 2, n(hit.extra[2u16] as i16));
                sampling::put(e, 3, n(hit.extra[3u16] as i16));
            }
            point.gap = point.y - height;
            point.previous_gap = point.gap;
            point.kind = fix32::from_words(2, 0);
            if point.gap < fix32::from_words((-75i16) as u16, 65535) {
                point.kind = fix32::zero();
            } else if point.gap < fix32::from_words(75, 0) {
                point.kind = fix32::from_words(1, 0);
            }
            if point.kind == fix32::from_words(2, 0) {
                state.airborne = state.airborne + fix32::from_words(1, 0);
            } else {
                mask |= 1u16 << i;
                let value = sampling::raw(config, 11) + point.travel;
                if value > fix32::zero() {
                    loads = loads
                        + integer::trunc_shift(
                            fmul_lo32(value, sampling::raw(config, 13)),
                            sampling::raw(config, 14).lo_bits(),
                        );
                }
                loads = loads + sampling::raw(config, 12);
            }
        }
        i += 1;
    }
    // A failed terrain query returns before the original load is committed.
    frame.contact_mask = mask;
    state.load = loads;
    0
}

pub fn auxiliary(
    state: &mut State,
    world: &mut World,
    tracks: Array<u16>,
    frame: &SampleFrame,
    side: u16,
) -> u16 {
    let t = unsafe { tracks.as_ptr().add((side * 24) as i16).as_u16_array() };
    let local = unsafe {
        frame
            .auxiliary
            .as_ptr()
            .add((side * 6) as i16)
            .as_u16_array()
    };
    let x = sampling::raw(local, 0);
    let y = sampling::raw(local, 1);
    let z = sampling::raw(local, 2);
    let point = &mut state.auxiliary[side];
    let position = sampling::position(t, x, y, z);
    point.x = position.x();
    point.y = position.y();
    point.z = position.z();
    if world.contact_geometry_proven && state.hints.as_ptr().addr() != 0 {
        let scale = fix32::from_words(8192, 0);
        let sx = point.x * scale;
        let sz = point.z * scale;
        let cell = world.terrain.cell_scaled(sx, sz);
        world.bind_cell(cell);
        let mut surface = terrain::Surface {
            status: 0,
            height: fix32::zero(),
            material: 0,
        };
        world
            .terrain
            .surface_cached_scaled(cell, sx, sz, &mut state.hints[4 + side], &mut surface);
        return point.classify_height(
            surface.status,
            surface.height,
            surface.material,
            frame.force_surface,
        );
    }
    let cell = world.bind(point.x, point.z);
    point.classify(&world.terrain, cell, frame.force_surface)
}
