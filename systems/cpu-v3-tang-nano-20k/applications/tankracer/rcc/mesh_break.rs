//! Mutable triangle fragments on caller-owned vertices, centers and face state.
use crate::dsl_rt::*;
use crate::{attitude, collision, integer, random, trig_lookup};

#[derive(Copy, Clone)]
pub struct State {
    // Four i32 fields: retired count, ground height, prepared, lifetime.
    pub header: Array<u16>,
    // Six i32 velocity/angular fields, i32 life, i16 extra vertex, u16 mode.
    // Sixteen words per face. Modes: pair head 0, pair tail 1, single 2.
    pub faces: Array<u16>,
    pub count: u16,
}
#[derive(Copy, Clone)]
pub struct Mesh {
    pub vertices: Array<i16>,
    pub vertex_count: u16,
    pub indices: Array<u16>,
    pub flags: Array<u16>,
    pub triangle_count: u16,
    // Three strided i16 center arrays; each length is 65535 when absent.
    pub centers: Array<i16>,
    pub center_stride: u16,
    pub center_lengths: Array<u16>,
    pub radius: Array<u16>,
}
#[derive(Copy, Clone)]
pub struct Config {
    pub gravity: fix32,
    // Five multiplier/shift pairs: bounce, friction, push, velocity, spin.
    // Multipliers are unsigned u16; shifts use the source low five bits.
    pub gains: Array<u16>,
}
pub struct Hit {
    pub velocity: Array<u16>,
    pub has_velocity: bool,
    pub basis: Array<u16>,
    pub has_basis: bool,
    pub height: fix32,
    pub paired_tail: u16,
    pub has_paired_tail: bool,
}
pub struct Step {
    pub position: Array<u16>,
    pub dt: fix32,
    pub limit: fix32,
    pub sine: Array<i16>,
}
fn n(value: i16) -> fix32 {
    integer::from_i16(value)
}
fn at(data: Array<u16>, words: u16) -> Array<u16> {
    unsafe { data.as_ptr().add(words as i16).as_u16_array() }
}
fn exhausted(work: fix32, limit: fix32) -> bool {
    work.hi_bits() > limit.hi_bits()
        || (work.hi_bits() == limit.hi_bits() && work.lo_bits() >= limit.lo_bits())
}
fn draw(seed: Array<u16>) -> fix32 {
    let value = random::next(attitude::get(seed, 0));
    attitude::put(seed, 0, value);
    value
}
fn scatter_draw(seed: Array<u16>, angular: bool) -> fix32 {
    let sign = draw(seed);
    if !angular {
        let bits = (sign.lo_bits() >> 4) | (sign.hi_bits() << 12);
        return fix32::from_words(bits, 0) - n(32767);
    }
    let value = draw(seed);
    let bits = ((value.lo_bits() >> 5) | (value.hi_bits() << 11)) & 32767;
    let value = fix32::from_words(bits, 0) + n(20000);
    if sign.lo_bits() & 32 != 0 {
        return value;
    }
    -value
}
fn scatter(seed: Array<u16>, factor: fix32, shift: u16, angular: bool) -> fix32 {
    let first = integer::mul(scatter_draw(seed, angular), factor);
    let second = integer::mul(scatter_draw(seed, angular), factor);
    // The first product selects the sign branch; the second supplies its bits.
    if first < n(0) {
        return -integer::sar(-second, shift);
    }
    integer::sar(second, shift)
}
fn scaled(value: fix32, gains: Array<u16>, pair: u16) -> fix32 {
    integer::trunc_shift(
        integer::mul(value, fix32::from_words(gains[pair * 2], 0)),
        gains[pair * 2 + 1],
    )
}
fn contains(indices: Array<u16>, index: u16) -> bool {
    indices[0u16] == index || indices[1u16] == index || indices[2u16] == index
}
pub fn activate(
    state: &State,
    mesh: &Mesh,
    config: &Config,
    hit: &Hit,
    seed: Array<u16>,
    limit: fix32,
) -> fix32 {
    if limit == n(0) || state.count != mesh.triangle_count {
        return n(-1);
    }
    let velocity: Buf<u16, 6> = Buf::new([0; 6]);
    let incoming = velocity.as_array();
    let mut i = 0u16;
    if hit.has_velocity {
        while i < 3 {
            attitude::put(
                incoming,
                i,
                integer::trunc_shift(attitude::get(hit.velocity, i), 6),
            );
            i += 1;
        }
    }
    if hit.has_basis {
        collision::transform(incoming, hit.basis, incoming, true);
    }
    let mut speed = n(100);
    if hit.has_velocity {
        speed = integer::sar(collision::distance(incoming), 6);
    }
    i = 0;
    while i < 3 {
        attitude::put(
            incoming,
            i,
            scaled(attitude::get(incoming, i), config.gains, 2),
        );
        i += 1;
    }
    // Raw products keep the low 32 bits, so gain and hit speed can be
    // combined once without changing either scatter product or its sign.
    let velocity_factor = integer::mul(fix32::from_words(config.gains[6u16], 0), speed);
    let spin_factor = integer::mul(fix32::from_words(config.gains[8u16], 0), speed);
    let velocity_shift = config.gains[7u16];
    let spin_shift = config.gains[9u16];
    attitude::put(state.header, 1, hit.height);
    let mut used = n(0);
    i = 0;
    while i < state.count {
        if exhausted(used, limit) {
            return n(-3);
        }
        used = used + n(1);
        let mut face = at(state.faces, i * 16);
        let mut j = 0u16;
        while j < 3 {
            let value =
                attitude::get(incoming, j) + scatter(seed, velocity_factor, velocity_shift, false);
            attitude::put(face, j, value);
            j += 1;
        }
        j = 0;
        while j < 3 {
            attitude::put(face, 3 + j, scatter(seed, spin_factor, spin_shift, true));
            j += 1;
        }
        let value = draw(seed);
        face[15u16] = 2;
        face[14u16] = 65535;
        attitude::put(
            face,
            6,
            fix32::from_words((value.lo_bits() >> 4) & 1023, 0) + attitude::get(state.header, 3),
        );
        i += 1;
    }
    let mut tail = hit.paired_tail;
    let mut tail_valid = hit.has_paired_tail;
    let mut flags = mesh.flags;
    i = 0;
    while i + 1 < state.count {
        if exhausted(used, limit) {
            return n(-3);
        }
        used = used + n(1);
        flags[i] |= 1;
        flags[i + 1] |= 1;
        let first = at(mesh.indices, i * 3);
        let second = at(mesh.indices, (i + 1) * 3);
        if contains(second, first[0u16])
            || contains(second, first[1u16])
            || contains(second, first[2u16])
        {
            let mut j = 0u16;
            while j < 3 {
                if !contains(first, second[j]) {
                    tail = second[j];
                    tail_valid = true;
                }
                j += 1;
            }
            let mut face = at(state.faces, i * 16);
            face[15u16] = 0;
            i += 1;
            face = at(state.faces, i * 16);
            face[15u16] = 1;
            if !tail_valid {
                return n(-4);
            }
            face[14u16] = tail;
        }
        i += 1;
    }
    let mut radius = mesh.radius;
    radius[0u16] = 5120;
    attitude::put(state.header, 0, n(0));
    n(0)
}
fn advance_vertices(
    mesh: &Mesh,
    tri: Array<u16>,
    step: Array<u16>,
    center: Array<u16>,
    rotation: Array<u16>,
    tail: Ptr,
) -> bool {
    let mut points = mesh.vertices;
    let dx = step[0u16];
    let dy = step[1u16];
    let dz = step[2u16];
    let px = fix32::load_words(center, 0);
    let py = fix32::load_words(center, 2);
    let pz = fix32::load_words(center, 4);
    let c_yaw = fix32::load_words(rotation, 0);
    let s_yaw = fix32::load_words(rotation, 2);
    let c_pitch = fix32::load_words(rotation, 4);
    let s_pitch = fix32::load_words(rotation, 6);
    let c_roll = fix32::load_words(rotation, 8);
    let s_roll = fix32::load_words(rotation, 10);
    let shift = fix32::from_words(16, 0);
    let count = if tail.addr() != 0 { 4 } else { 3 };
    let mut j = 0u16;
    while j < count {
        let mut index = 0u16;
        if j < 3 {
            index = tri[j];
        } else {
            index = unsafe { tail.read(0) };
            if (index as i16) < 0 {
                return false;
            }
        }
        if index >= mesh.vertex_count {
            return false;
        }
        let base = index * 3;
        // Translation wraps at i16. Preserve each signed Q12 stage.
        let tx = (points[base] as u16 + dx) as i16;
        let ty = (points[base + 1] as u16 + dy) as i16;
        let tz = (points[base + 2] as u16 + dz) as i16;
        let vx = integer::from_i16(tx) - px;
        let vy = integer::from_i16(ty) - py;
        let vz = integer::from_i16(tz) - pz;
        // Keep the six shifts in this leaf. A Q16 multiply by ±1 restores
        // the sign after shifting ABS, including the wrapped INT_MIN case.
        let x = fmul_lo32(c_yaw, vx) - fmul_lo32(s_yaw, vz);
        let z = fmul_lo32(c_yaw, vz) + fmul_lo32(s_yaw, vx);
        let sign_x = (((x.hi_bits() as i16) >> 15) as u16) | 1;
        let sign_z = (((z.hi_bits() as i16) >> 15) as u16) | 1;
        let x = (x.abs() * shift) * fix32::from_words(0, sign_x);
        let z = (z.abs() * shift) * fix32::from_words(0, sign_z);
        let y = fmul_lo32(c_pitch, vy) + fmul_lo32(s_pitch, z);
        let z = fmul_lo32(c_pitch, z) - fmul_lo32(s_pitch, vy);
        let sign_y = (((y.hi_bits() as i16) >> 15) as u16) | 1;
        let sign_z = (((z.hi_bits() as i16) >> 15) as u16) | 1;
        let y = (y.abs() * shift) * fix32::from_words(0, sign_y);
        let z = (z.abs() * shift) * fix32::from_words(0, sign_z);
        let result_x = fmul_lo32(c_roll, x) - fmul_lo32(s_roll, y);
        let result_y = fmul_lo32(c_roll, y) + fmul_lo32(s_roll, x);
        let sign_x = (((result_x.hi_bits() as i16) >> 15) as u16) | 1;
        let sign_y = (((result_y.hi_bits() as i16) >> 15) as u16) | 1;
        let result_x = (result_x.abs() * shift) * fix32::from_words(0, sign_x);
        let result_y = (result_y.abs() * shift) * fix32::from_words(0, sign_y);
        points[base] = (px + result_x).lo_bits() as i16;
        points[base + 1] = (py + result_y).lo_bits() as i16;
        points[base + 2] = (pz + z).lo_bits() as i16;
        j += 1;
    }
    true
}
// Returns 0 active, 1 complete, or the original negative error. All views remain
// authoritative on failure, including earlier face/vertex/center writes.
pub fn tick(state: &State, mesh: &Mesh, config: &Config, frame: &Step) -> fix32 {
    if frame.limit == fix32::zero() {
        return fix32::from_words(65535, 65535);
    }
    let delta: Buf<u16, 3> = Buf::new([0; 3]);
    let center: Buf<u16, 6> = Buf::new([0; 6]);
    let rotation: Buf<u16, 12> = Buf::new([0; 12]);
    let turn = rotation.as_array();
    let mut step = delta.as_array();
    let pivot = center.as_array();
    let mut flags = mesh.flags;
    let mut i = 0u16;
    let mut used = fix32::zero();
    while i < state.count {
        if exhausted(used, frame.limit) {
            return fix32::from_words(65533, 65535);
        }
        used = used + fix32::from_words(1, 0);
        let face = at(state.faces, i * 16);
        let paired = face[15u16] == 0;
        let life = fix32::load_words(face, 12);
        if life > fix32::zero() {
            let life = life - frame.dt;
            fix32::store_words(face, 12, life);
            if life <= fix32::zero() {
                fix32::store_words(state.header, 0, fix32::load_words(state.header, 0) + fix32::from_words(1, 0));
                if i >= mesh.triangle_count {
                    return fix32::from_words(65535, 65535);
                }
                flags[i] |= 64;
                if paired {
                    fix32::store_words(state.header, 0, fix32::load_words(state.header, 0) + fix32::from_words(1, 0));
                    if i + 1 >= mesh.triangle_count {
                        return fix32::from_words(65535, 65535);
                    }
                    flags[i + 1] |= 64;
                }
            } else {
                fix32::store_words(face, 2, fix32::load_words(face, 2) - config.gravity);
                if i >= mesh.triangle_count {
                    return fix32::from_words(65535, 65535);
                }
                let tri = at(mesh.indices, i * 3);
                let mut minimum = 32767i16;
                let mut j = 0u16;
                while j < 3 {
                    let v = tri[j];
                    if v >= mesh.vertex_count {
                        return fix32::from_words(65535, 65535);
                    }
                    let height = mesh.vertices[v * 3 + 1];
                    if height < minimum {
                        minimum = height;
                    }
                    j += 1;
                }
                if fix32::load_words(frame.position, 2) + fmul_lo32(fix32::from_words(minimum as u16, (minimum >> 15) as u16), fix32::from_words(8, 0))
                    <= fix32::load_words(state.header, 2)
                    && fix32::load_words(face, 2) < fix32::zero()
                {
                    j = 0;
                    while j < 6 {
                        let mut pair = 1u16;
                        if j & 1 != 0 {
                            pair = 0;
                        }
                        let mut value = scaled(fix32::load_words(face, (j) * 2), config.gains, pair);
                        if j & 1 != 0 {
                            value = -value;
                        }
                        fix32::store_words(face, (j) * 2, value);
                        j += 1;
                    }
                }
                j = 0;
                while j < 3 {
                    step[j] =
                        integer::trunc_shift(fmul_lo32(fix32::load_words(face, (j) * 2), frame.dt), 11)
                            .lo_bits();
                    if mesh.center_lengths[j] == 65535 || i >= mesh.center_lengths[j] {
                        return fix32::from_words(65535, 65535);
                    }
                    let coordinate = mesh.centers[j * mesh.center_stride + i];
                    let coordinate = fix32::from_words(coordinate as u16, (coordinate >> 15) as u16);
                    fix32::store_words(pivot, j * 2, coordinate);
                    j += 1;
                }
                // Bounce has already changed this face's angular velocity.
                // Reuse its six exact lookup values for all three/four vertices;
                // retain the Y, X, Z arithmetic and truncation for each vertex.
                j = 0;
                while j < 3 {
                    let mut axis = j;
                    if j == 0 {
                        axis = 1;
                    } else if j == 1 {
                        axis = 0;
                    }
                    let angle = fmul_lo32(frame.dt, fix32::load_words(face, (3 + axis) * 2));
                    let index = (angle.lo_bits() & 65532) >> 2;
                    let angles = trig_lookup::pair(frame.sine, 4096 + index, index);
                    let c = angles.lo_bits();
                    let s = angles.hi_bits();
                    fix32::store_words(turn, (j * 2) * 2, fix32::from_words(c, ((c as i16) >> 15) as u16));
                    fix32::store_words(turn, (j * 2 + 1) * 2, fix32::from_words(s, ((s as i16) >> 15) as u16));
                    j += 1;
                }
                let has_tail = paired && i + 1 < state.count;
                let tail = if has_tail {
                    state.faces.as_ptr().add(((i + 1) * 16 + 14) as i16)
                } else {
                    Ptr::from_addr(0)
                };
                // Preserve first-face writes before reporting a missing tail.
                if !advance_vertices(mesh, tri, step, pivot, turn, tail) || (paired && !has_tail) {
                    return fix32::from_words(65535, 65535);
                }
                let mut centers = mesh.centers;
                j = 0;
                while j < 3 {
                    let index = j * mesh.center_stride + i;
                    centers[index] = (centers[index] as u16 + step[j]) as i16;
                    j += 1;
                }
            }
        }
        i += 1;
        if paired {
            i += 1;
        }
    }
    if fix32::load_words(state.header, 0) == fix32::from_words(state.count, 0) {
        return fix32::from_words(1, 0);
    }
    fix32::zero()
}
