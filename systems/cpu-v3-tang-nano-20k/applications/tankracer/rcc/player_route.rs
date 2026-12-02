//! Live waypoint queries, player lap/progress state and the raw-time race clock.
use crate::dsl_rt::*;
use crate::{attitude, collision, entities, integer, scene_world};

pub struct Routes {
    // Caller binds this view's bank for the route-query phase.
    // origin XZ, shifts XZ, radius XZ, backwards index, fallback presence/entity.
    pub header: Array<u16>,
    // Per object: presence, progress, next binding kind (0 none/1 direct/2 named),
    // next entity, lap byte, hairpin byte, width.
    pub points: Array<u16>,
    pub count: u16,
    pub ranges: Array<u16>,
    pub items: Array<u16>,
    // Adjacent cell ranges are contiguous and the complete list fits 32767 IDs.
    pub packed_ranges: bool,
    // Fixed-world atlas. Address zero retains the full ordered search.
    pub hints: Array<u16>,
    pub hint_page: u16,
}
pub struct Car {
    // checkpoint presence/entity, passed, completed, records3, score,
    // previous score, wrong-way byte, warning timer (signed i16).
    pub route: Array<u16>,
    // elapsed, signed i16 laps, driving flag; shared with race_clock.
    pub race: Array<u16>,
    pub limit_laps: bool,
}
pub struct Query {
    pub position: Array<u16>,
    pub current: fix32,
    pub lap: fix32,
    pub limit: fix32,
    pub nearest: bool,
    // Presence/value, committed only on success. Missing progress is value -1.
    pub result: Array<u16>,
}
pub struct Frame {
    pub position: Array<u16>,
    pub entity: fix32,
    pub number: fix32,
    pub dt: fix32,
    pub limit: fix32,
}
#[inline]
fn n(v: i16) -> fix32 {
    fix32::from_words(v as u16, (v >> 15) as u16)
}
#[inline]
fn g(v: Array<u16>, i: u16) -> fix32 {
    fix32::load_words(v, i * 2)
}
#[inline]
fn p(v: Array<u16>, i: u16, x: fix32) {
    fix32::store_words(v, i * 2, x);
}
#[inline]
fn at(v: Array<u16>, w: u16) -> Array<u16> {
    unsafe { v.as_ptr().add(w as i16).as_u16_array() }
}
#[inline]
fn abs(v: fix32) -> fix32 {
    if v < n(0) {
        return -v;
    }
    v
}
#[inline]
fn above(a: fix32, b: fix32) -> bool {
    a.hi_bits() > b.hi_bits() || (a.hi_bits() == b.hi_bits() && a.lo_bits() > b.lo_bits())
}
#[inline]
fn exhausted(used: fix32, limit: fix32) -> bool {
    !above(limit, used)
}
fn point(r: &Routes, ids: &entities::State, entity: fix32) -> fix32 {
    let identity = entities::binding(ids, entity);
    if identity.kind != 1 {
        return n(-4);
    }
    let id = identity.index;
    if id.hi_bits() != 0 || id.lo_bits() >= r.count || g(at(r.points, id.lo_bits() * 14), 0) == n(0)
    {
        return n(-4);
    }
    id
}
fn hint(table: Array<u16>, cell: u16, x: fix32, z: fix32, shift_x: u16, shift_z: u16) -> u16 {
    let root = table[cell] & 49151;
    let code = if root & 32768 != 0 {
        root & 255
    } else {
        let tx = integer::sar(x, shift_x - 5).lo_bits() & 31;
        let tz = integer::sar(z, shift_z - 5).lo_bits() & 31;
        let tile = tx + tz * 32;
        let packed = table[root + 8 + (tile >> 2)];
        let code = (packed >> ((tile & 3) * 4)) & 15;
        (table[root + (code >> 1)] >> ((code & 1) * 8)) & 255
    };
    if code >= 128 && code < 254 && table[0u16] & 16384 != 0 {
        return table[64 + code - 128];
    }
    code
}
pub fn search(r: &Routes, world: &scene_world::World, ids: &entities::State, q: &Query) -> fix32 {
    let mut current = at(r.points, 0);
    if !q.nearest {
        let id = point(r, ids, q.current);
        if id < fix32::zero() {
            return id;
        }
        current = at(r.points, id.lo_bits() * 14);
    }
    if q.limit == fix32::zero() {
        return fix32::from_words(65535, 65535);
    }
    let px = g(q.position, 0);
    let pz = g(q.position, 2);
    let relative_x = px - g(r.header, 0);
    let relative_z = pz - g(r.header, 1);
    let shift_x = g(r.header, 2).lo_bits();
    let shift_z = g(r.header, 3).lo_bits();
    let gx = integer::sar(relative_x, shift_x);
    let gz = integer::sar(relative_z, shift_z);
    let rx = g(r.header, 4);
    let rz = g(r.header, 5);
    // For in-grid centers and radii 0..7, at most 240 grid steps and
    // 32767 items are charged. One high word of budget proves no early exit.
    // On that path all cells of a row contribute one contiguous item span.
    let zero = fix32::zero();
    let last = fix32::from_words(7, 0);
    let packed = r.packed_ranges
        && q.limit.hi_bits() != 0
        && gx >= zero
        && gx <= last
        && gz >= zero
        && gz <= last
        && rx >= zero
        && rx <= last
        && rz >= zero
        && rz <= last;
    let mut certified = 255u16;
    if packed && !q.nearest && r.hints.as_ptr().addr() != 0 {
        let previous = read_dseg_page(3);
        if r.hint_page != previous {
            unsafe {
                write_dseg_page(3, r.hint_page);
            }
        }
        certified = hint(
            r.hints,
            gx.lo_bits() + (gz.lo_bits() << 3),
            relative_x,
            relative_z,
            shift_x,
            shift_z,
        );
        if r.hint_page != previous {
            unsafe {
                write_dseg_page(3, previous);
            }
        }
    }
    if certified & 32768 != 0 && r.count <= world.fixed_count && r.count <= world.count {
        return scan_short(r, world, q, current, certified);
    }
    if certified == 254 {
        return missing(q);
    }
    if certified < 254
        && certified < world.fixed_count
        && certified < world.count
        && certified < r.count
    {
        let raw = at(world.colliders, certified * 60);
        let dx = (px - g(raw, 1)).abs();
        let dz = (pz - g(raw, 3)).abs();
        let minimum = if dx < dz { dx } else { dz };
        let distance = dx + dz - minimum * fix32::from_words(32768, 0);
        return publish(q, current, at(r.points, certified * 14), raw, distance);
    }
    scan(
        r,
        world,
        q,
        current,
        &GridScan {
            x: gx,
            z: gz,
            radius_x: rx,
            radius_z: rz,
            packed,
        },
    )
}

// Candidate rows are fixed and already ordered by the original item walk.
// Each row still runs the complete progress test for the current checkpoint.
#[inline(never)]
fn scan_short(
    r: &Routes,
    world: &scene_world::World,
    q: &Query,
    current: Array<u16>,
    candidates: u16,
) -> fix32 {
    let px = g(q.position, 0);
    let pz = g(q.position, 2);
    let progress = g(current, 1);
    let mut list = candidates & 16383;
    let mut best = 65535u16;
    let mut distance = fix32::from_words(40960, 15);
    let mut count = 0u16;
    while count < 2 {
        let object = list & 127;
        if object == 127 {
            break;
        }
        if object >= r.count {
            return n(-4);
        }
        let row = at(r.points, object * 14);
        if g(row, 0) == fix32::zero() {
            return n(-4);
        }
        if g(row, 1) != n(-1) {
            let raw = at(world.colliders, object * 60);
            let dx = px - g(raw, 1);
            let dz = pz - g(raw, 3);
            let value = progress_distance(dx, dz, progress, row, raw);
            if value < fix32::zero() {
                return value;
            }
            if value < distance {
                distance = value;
                best = object;
            }
        }
        count += 1;
        list >>= 7;
    }
    if best == 65535 {
        return missing(q);
    }
    publish(q, current, at(r.points, best * 14), at(world.colliders, best * 60), distance)
}

fn progress_distance(
    dx: fix32,
    dz: fix32,
    current_progress: fix32,
    row: Array<u16>,
    raw: Array<u16>,
) -> fix32 {
    let reject = fix32::from_words(40960, 15);
    let cutoff = fix32::from_words(22528, 2);
    let ax = abs(dx);
    let az = abs(dz);
    if ax >= cutoff || az >= cutoff {
        return reject;
    }
    if g(raw, 29) == fix32::zero() {
        return n(-4);
    }
    let basis = at(raw, 26);
    if fmul_lo32(g(basis, 8), dz) + fmul_lo32(g(basis, 6), dx) >= fix32::zero() {
        return reject;
    }
    if g(row, 5) != fix32::zero() && g(row, 1) - current_progress != fix32::from_words(1, 0) {
        let width = fmul_lo32(dx, g(basis, 0)) + fmul_lo32(g(basis, 2), dz);
        if width != fix32::zero() && abs(width) >= g(row, 6) * fix32::from_words(32768, 0) {
            return reject;
        }
    }
    let minimum = if az < ax { az } else { ax };
    az - minimum * fix32::from_words(32768, 0) + ax
}

struct GridScan {
    x: fix32,
    z: fix32,
    radius_x: fix32,
    radius_z: fix32,
    packed: bool,
}

// The certified lookup needs neither the collider scratch row nor the
// fallback scan's live cursor, work counter and nearest-distance state.
#[inline(never)]
fn scan(
    r: &Routes,
    world: &scene_world::World,
    q: &Query,
    current: Array<u16>,
    grid: &GridScan,
) -> fix32 {
    let px = g(q.position, 0);
    let py = g(q.position, 1);
    let pz = g(q.position, 2);
    let current_progress = if q.nearest {
        fix32::zero()
    } else {
        g(current, 1)
    };
    let zero = fix32::zero();
    let last = fix32::from_words(7, 0);
    let packed = grid.packed;
    let mut end_z = grid.z + grid.radius_z;
    let mut end_x = grid.x + grid.radius_x;
    let mut start_x = grid.x - grid.radius_x;
    let mut z = grid.z - grid.radius_z;
    if packed {
        if z < zero {
            z = zero;
        }
        if end_z > last {
            end_z = last;
        }
        if start_x < zero {
            start_x = zero;
        }
        if end_x > last {
            end_x = last;
        }
    }
    let mut used = fix32::zero();
    let mut best = 65535u16;
    let mut distance = fix32::from_words(40960, 15);
    let collider: Buf<u16, 60> = Buf::new([0; 60]);
    let mut raw = collider.as_array();
    let delta: Buf<u16, 6> = Buf::new([0; 6]);
    let d = delta.as_array();
    while z <= end_z {
        if !packed {
            if exhausted(used, q.limit) {
                return fix32::from_words(65533, 65535);
            }
            used = used + fix32::from_words(1, 0);
        }
        if z >= fix32::zero() && z < fix32::from_words(8, 0) {
            let mut x = start_x;
            while x <= end_x {
                if !packed {
                    if exhausted(used, q.limit) {
                        return fix32::from_words(65533, 65535);
                    }
                    used = used + fix32::from_words(1, 0);
                }
                if x >= fix32::zero() && x < fix32::from_words(8, 0) {
                    let cell = x.lo_bits() + z.lo_bits() * 8;
                    let start = r.ranges[cell * 2];
                    let mut count = r.ranges[cell * 2 + 1];
                    if packed {
                        let last_cell = (end_x.lo_bits() + z.lo_bits() * 8) * 2;
                        count = r.ranges[last_cell] + r.ranges[last_cell + 1] - start;
                    }
                    let mut index = 0u16;
                    while index < count {
                        if !packed {
                            if exhausted(used, q.limit) {
                                return fix32::from_words(65533, 65535);
                            }
                            used = used + fix32::from_words(1, 0);
                        }
                        let id = g(r.items, start + index);
                        index += 1;
                        if id.hi_bits() != 0 || id.lo_bits() >= r.count {
                            return fix32::from_words(65532, 65535);
                        }
                        let row = at(r.points, id.lo_bits() * 14);
                        if g(row, 0) == fix32::zero() {
                            return fix32::from_words(65532, 65535);
                        }
                        let progress = g(row, 1);
                        if progress == fix32::from_words(65535, 65535) {
                            continue;
                        }
                        let object = id.lo_bits();
                        if object < world.fixed_count {
                            if object >= world.count {
                                return fix32::from_words(65532, 65535);
                            }
                            raw = at(world.colliders, object * 60);
                        } else {
                            raw = collider.as_array();
                            if !scene_world::load_collider(world, object, raw) {
                                return fix32::from_words(65532, 65535);
                            }
                        }
                        let dx = px - g(raw, 1);
                        let dz = pz - g(raw, 3);
                        let ax = abs(dx);
                        let az = abs(dz);
                        let cutoff = fix32::from_words(22528, 2);
                        if ax >= cutoff || az >= cutoff {
                            continue;
                        }
                        let mut value = fix32::zero();
                        if q.nearest {
                            let dy = py - g(raw, 2);
                            if abs(dy) >= cutoff {
                                continue;
                            }
                            p(d, 0, dx);
                            p(d, 1, dy);
                            p(d, 2, dz);
                            value = collision::distance(d);
                        } else {
                            if g(raw, 29) == fix32::zero() {
                                return fix32::from_words(65532, 65535);
                            }
                            let basis = at(raw, 26);
                            if fmul_lo32(g(basis, 8), dz) + fmul_lo32(g(basis, 6), dx)
                                >= fix32::zero()
                            {
                                continue;
                            }
                            let mut width = fix32::zero();
                            if g(row, 5) != fix32::zero()
                                && progress - current_progress != fix32::from_words(1, 0)
                            {
                                width = fmul_lo32(dx, g(basis, 0)) + fmul_lo32(g(basis, 2), dz);
                            }
                            if width != fix32::zero()
                                && abs(width) >= (g(row, 6) * fix32::from_words(32768, 0))
                            {
                                continue;
                            }
                            let mut minimum = ax;
                            if az < minimum {
                                minimum = az;
                            }
                            value = az - (minimum * fix32::from_words(32768, 0)) + ax;
                        }
                        if (q.nearest && above(distance, value)) || (!q.nearest && value < distance)
                        {
                            distance = value;
                            best = id.lo_bits();
                        }
                    }
                }
                if packed {
                    break;
                }
                x = x + fix32::from_words(1, 0);
            }
        }
        z = z + fix32::from_words(1, 0);
    }
    if best == 65535 {
        return missing(q);
    }
    let row = at(r.points, best * 14);
    if best < world.fixed_count {
        if best >= world.count {
            return fix32::from_words(65532, 65535);
        }
        raw = at(world.colliders, best * 60);
    } else {
        raw = collider.as_array();
        if !scene_world::load_collider(world, best, raw) {
            return fix32::from_words(65532, 65535);
        }
    }
    publish(q, current, row, raw, distance)
}

fn missing(q: &Query) -> fix32 {
    p(q.result, 0, fix32::zero());
    let value = if q.nearest {
        fix32::zero()
    } else {
        fix32::from_words(65535, 65535)
    };
    p(q.result, 1, value);
    fix32::zero()
}

fn publish(
    q: &Query,
    current: Array<u16>,
    row: Array<u16>,
    raw: Array<u16>,
    distance: fix32,
) -> fix32 {
    let mut value = g(raw, 0);
    if !q.nearest {
        if g(row, 4) != fix32::zero() {
            value = fmul_lo32(
                q.lap + fix32::from_words(1, 0),
                fix32::from_words(16384, 156),
            ) - distance;
            if g(current, 2) == fix32::from_words(2, 0) {
                return fix32::from_words(65531, 65535);
            }
            let target = g(current, 3);
            if g(current, 2) == fix32::zero() || target != g(raw, 0) {
                value = value - fix32::from_words(16384, 156);
            }
        } else {
            value = fmul_lo32(
                g(row, 1) + fmul_lo32(q.lap, fix32::from_words(50, 0)),
                fix32::from_words(8192, 3),
            ) - distance;
            if g(current, 1) < g(row, 1) - fix32::from_words(2, 0) {
                value = value - fix32::from_words(16384, 156);
            }
        }
    }
    p(q.result, 0, fix32::from_words(1, 0));
    p(q.result, 1, value);
    fix32::zero()
}
// Shared checkpoint plane test. The caller resolves the link and collider;
// geometry is readonly and this query consumes no RNG.
pub fn inside_gate(raw: Array<u16>, position: Array<u16>, width: fix32) -> bool {
    let radius = fix32::from_words(51200, 0);
    let x = g(position, 0) - g(raw, 1);
    if abs(x) >= radius {
        return false;
    }
    let y = g(position, 1) - g(raw, 2);
    if abs(y) >= radius {
        return false;
    }
    let z = g(position, 2) - g(raw, 3);
    if abs(z) >= radius {
        return false;
    }
    let half = width * fix32::from_words(32768, 0);
    if g(raw, 29) == n(0) {
        return z > n(0) && abs(x) < half;
    }
    // The inverse Q12 transform is only consumed in X and Z. Preserve
    // the wrapped dot products and arithmetic shift used by collision.
    let shift = fix32::from_words(16, 0);
    let local_z = (fmul_lo32(g(raw, 19), x)
        + fmul_lo32(g(raw, 20), y)
        + fmul_lo32(g(raw, 21), z)) * shift;
    if local_z <= n(0) {
        return false;
    }
    let local_x = (fmul_lo32(g(raw, 13), x)
        + fmul_lo32(g(raw, 14), y)
        + fmul_lo32(g(raw, 15), z)) * shift;
    abs(local_x) < half
}
pub fn cross(
    r: &Routes,
    world: &scene_world::World,
    ids: &entities::State,
    car: &Car,
    position: Array<u16>,
    result: Array<u16>,
) -> fix32 {
    if g(car.route, 0) == n(0) {
        return n(-4);
    }
    let id = point(r, ids, g(car.route, 1));
    if id < n(0) {
        return id;
    }
    let current = at(r.points, id.lo_bits() * 14);
    let target = g(current, 3);
    if g(current, 2) == n(2) {
        return n(-5);
    }
    if g(current, 2) == n(0) {
        p(result, 0, n(0));
        return n(0);
    }
    let next_id = point(r, ids, target);
    if next_id < n(0) {
        return next_id;
    }
    let row = at(r.points, next_id.lo_bits() * 14);
    let object = next_id.lo_bits();
    let width = g(row, 6);
    let inside = if object < world.fixed_count {
        if object >= world.count {
            return n(-4);
        }
        inside_gate(at(world.colliders, object * 60), position, width)
    } else {
        let collider: Buf<u16, 60> = Buf::new([0; 60]);
        let raw = collider.as_array();
        if !scene_world::load_collider(world, object, raw) {
            return n(-4);
        }
        inside_gate(raw, position, width)
    };
    if !inside {
        p(result, 0, n(0));
        return n(0);
    }
    p(car.route, 1, target);
    p(car.route, 2, g(car.route, 2) + n(1));
    if g(row, 4) == n(0) {
        p(result, 0, n(0));
        return n(0);
    }
    let completed = g(car.route, 3);
    let events = g(car.race, 1) == completed;
    if events && completed < n(3) {
        if completed < n(0) {
            return n(-4);
        }
        p(car.route, 4 + completed.lo_bits(), g(car.race, 0));
        p(car.race, 0, n(0));
        p(car.route, 3, completed + n(1));
    }
    let lap = g(car.race, 1);
    if !car.limit_laps || lap < n(3) {
        p(car.race, 1, n((lap + n(1)).lo_bits() as i16));
    }
    let mut value = n(0);
    if events {
        value = n(1);
    }
    p(result, 0, value);
    n(0)
}
pub fn warning(car: &Car, entity: fix32, number: fix32, dt: fix32) {
    if g(car.race, 2) != n(0) && (entity.lo_bits() ^ number.lo_bits()) & 7 == 0 {
        let backwards = g(car.route, 7) < g(car.route, 8);
        let state = g(car.route, 9);
        let timer = g(car.route, 10);
        if state == n(0) && backwards {
            p(car.route, 9, n(1));
            p(car.route, 10, n(175));
        } else if state == n(1) {
            if !backwards {
                p(car.route, 9, n(0));
            } else if timer <= dt {
                p(car.route, 9, n(2));
                p(car.route, 10, n(50));
            } else {
                p(car.route, 10, n((timer - dt).lo_bits() as i16));
            }
        } else if state == n(2) {
            if timer > dt {
                p(car.route, 10, n((timer - dt).lo_bits() as i16));
            } else if backwards {
                p(car.route, 10, n(50));
            } else {
                p(car.route, 9, n(0));
            }
        }
    }
    p(car.route, 8, g(car.route, 7));
}
pub fn progress(
    r: &Routes,
    world: &scene_world::World,
    ids: &entities::State,
    car: &Car,
    f: &Frame,
) -> fix32 {
    if g(car.route, 0) == n(0) {
        return n(-4);
    }
    let current = g(car.route, 1);
    let result: Buf<u16, 4> = Buf::new([0; 4]);
    let out = result.as_array();
    let status = search(
        r,
        world,
        ids,
        &Query {
            position: f.position,
            current,
            lap: g(car.race, 1),
            limit: f.limit,
            nearest: false,
            result: out,
        },
    );
    if status != n(0) {
        return status;
    }
    let score = g(out, 1);
    p(car.route, 7, score);
    let id = point(r, ids, current);
    if id < n(0) {
        return id;
    }
    let relative = score - integer::mul(g(car.race, 1), fix32::from_words(16384, 156));
    let maximum = g(r.header, 6);
    if g(at(r.points, id.lo_bits() * 14), 1) > maximum
        && relative < integer::mul(maximum, fix32::from_words(8192, 3)) - fix32::from_words(8192, 3)
        && relative > n(0)
    {
        p(car.route, 0, g(r.header, 7));
        p(car.route, 1, g(r.header, 8));
    }
    warning(car, f.entity, f.number, f.dt);
    n(0)
}
// Clock: countdown, release/GO timer and display stage, before any racer update.
pub fn clock_time(clock: Array<u16>, elapsed: fix32) -> bool {
    let running = g(clock, 0) == n(0);
    let mut launch = false;
    if running {
        if g(clock, 1) != n(0) {
            let mut timer = g(clock, 1) - elapsed;
            if timer < n(0) {
                timer = n(0);
            }
            p(clock, 1, timer);
        }
    } else {
        let timer = g(clock, 0) - elapsed;
        if timer < n(1) {
            p(clock, 0, n(0));
            p(clock, 1, n(1000));
            p(clock, 2, n(4));
            launch = true;
        } else {
            p(clock, 0, timer);
            let mut display = n(1);
            if timer <= n(1500) {
                display = n(2);
                if timer < n(1001) {
                    display = n(3);
                }
            }
            p(clock, 2, display);
        }
    }
    launch
}
// Dense standalone racers have three i32 each. The session uses clock_time
// once and visits its existing racer-slot table over authoritative vehicle rows.
pub fn clock(clock: Array<u16>, racers: Array<u16>, count: u16, elapsed: fix32) {
    let running = g(clock, 0) == n(0);
    let launch = clock_time(clock, elapsed);
    let mut i = 0u16;
    while i < count {
        let racer = at(racers, i * 6);
        if running {
            p(racer, 0, g(racer, 0) + elapsed);
        } else if launch {
            p(racer, 2, n(1));
        }
        i += 1;
    }
}
pub fn physics_dt(raw: fix32) -> fix32 {
    if raw < n(10) {
        return n(10);
    }
    if raw > n(100) {
        return n(100);
    }
    raw
}
