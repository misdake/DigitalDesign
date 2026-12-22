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
#[inline]
fn linear_sample(value: fix32) -> fix32 {
    let bits = (value.lo_bits() >> 4) | (value.hi_bits() << 12);
    return fix32::from_words(bits, 0) - fix32::from_words(32767, 0);
}

#[inline]
fn angular_sample(sign: fix32, magnitude: fix32) -> fix32 {
    let bits = ((magnitude.lo_bits() >> 5) | (magnitude.hi_bits() << 11)) & 32767;
    let value = fix32::from_words(bits + 20000, 0);
    if sign.lo_bits() & 32 != 0 {
        return value;
    }
    -value
}

#[inline]
fn scatter(seed: Array<u16>, factor: fix32, shift: u16, angular: bool) -> fix32 {
    // A component owns two consecutive samples. Only their final LCG state
    // escapes; spin draws one extra magnitude word for each sign.
    let mul = random::MULTIPLIER;
    let add = random::INCREMENT;
    let a = fmul_lo32(fix32::load_words(seed, 0), mul) + add;
    let b = fmul_lo32(a, mul) + add;
    let mut first = fix32::zero();
    let mut second = fix32::zero();
    if angular {
        let c = fmul_lo32(b, mul) + add;
        let d = fmul_lo32(c, mul) + add;
        fix32::store_words(seed, 0, d);
        first = fmul_lo32(angular_sample(a, b), factor);
        second = fmul_lo32(angular_sample(c, d), factor);
    } else {
        fix32::store_words(seed, 0, b);
        first = fmul_lo32(linear_sample(a), factor);
        second = fmul_lo32(linear_sample(b), factor);
    }
    // The first product selects the sign branch; the second supplies its bits.
    if shift == 10 {
        let scale = fix32::from_words(64, 0);
        return if first < fix32::zero() { -((-second) * scale) } else { second * scale };
    }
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
// A pending topology lives in the two otherwise unused words of each
// reserved face. Consume it once, before the first live simulation step.
const PLANNED: u16 = 4;
const SET_FLAG: u16 = 8;
pub fn has_plan(state: &State, limit: fix32) -> bool {
    crate::LIVE_RACE_EFFECTS && state.count != 0
        && limit >= fix32::from_words(state.count * 2, 0)
        && state.faces[15u16] & PLANNED != 0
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
    // Live effects only integrate the head of a paired face. Classify first
    // when the budget permits both passes. Diagnostics retain all face data
    // and the original partial-write order on a budget failure.
    let compact = crate::LIVE_RACE_EFFECTS && limit >= fix32::from_words(state.count * 2, 0);
    let planned = has_plan(state, limit);
    if compact && !planned {
        let status = pair_faces(state, mesh, hit, limit);
        if status != n(0) {
            return status;
        }
    }
    let mut flags = mesh.flags;
    let mut used = n(0);
    i = 0;
    while i < state.count {
        if exhausted(used, limit) {
            return n(-3);
        }
        used = used + n(1);
        let mut face = at(state.faces, i * 16);
        if planned {
            let mode = face[15u16];
            face[15u16] = mode & 3;
            if mode & SET_FLAG != 0 {
                flags[i] |= 1;
            }
        }
        if compact && face[15u16] == 1 {
            // 3 linear draws of 2 steps, 3 angular draws of 4, and lifetime.
            fix32::store_words(seed, 0, random::advance_face(fix32::load_words(seed, 0)));
            i += 1;
            continue;
        }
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
        if !compact {
            face[15u16] = 2;
            face[14u16] = 65535;
        }
        attitude::put(
            face,
            6,
            fix32::from_words((value.lo_bits() >> 4) & 1023, 0) + attitude::get(state.header, 3),
        );
        i += 1;
    }
    if !compact {
        let status = pair_faces(state, mesh, hit, limit);
        if status != n(0) {
            return status;
        }
    }
    let mut radius = mesh.radius;
    radius[0u16] = 5120;
    attitude::put(state.header, 0, n(0));
    n(0)
}
fn pair_faces(state: &State, mesh: &Mesh, hit: &Hit, limit: fix32) -> fix32 {
    let tail = if hit.has_paired_tail { fix32::from_words(hit.paired_tail, 0) } else { n(-1) };
    classify(state, mesh.indices, mesh.flags, tail, limit, false)
}

// At level load the immutable index list and reserved face slots are enough.
// Bit 2 marks a pending plan, bit 3 requests the original activation flag.
// Restored motions and diagnostic callers still use the normal classifier.
pub fn plan(state: &State, indices: Array<u16>) {
    let limit = fix32::from_words(state.count * 2, 0);
    if classify(state, indices, state.faces, n(-1), limit, true) != n(0) {
        let mut faces = state.faces;
        faces[15u16] = 0;
    }
}
fn classify(
    state: &State,
    indices: Array<u16>,
    mut flags: Array<u16>,
    mut tail: fix32,
    limit: fix32,
    plan: bool,
) -> fix32 {
    let mut touched = false;
    let paired = if plan { PLANNED | SET_FLAG } else { 0 };
    let mut used = fix32::from_words(state.count, 0);
    let mut i = 0u16;
    while i < state.count {
        if crate::LIVE_RACE_EFFECTS {
            let mut face = at(state.faces, i * 16);
            // A trailing single is flagged only if the previous attempt
            // already inspected it as the second face.
            face[15u16] = if plan && i + 1 == state.count && !touched {
                PLANNED | 2
            } else {
                paired | 2
            };
            face[14u16] = 65535;
        }
        if i + 1 == state.count {
            break;
        }
        if exhausted(used, limit) {
            return n(-3);
        }
        used = used + n(1);
        touched = true;
        if !plan {
            flags[i] |= 1;
            flags[i + 1] |= 1;
        }
        let first = at(indices, i * 3);
        let second = at(indices, (i + 1) * 3);
        if contains(second, first[0u16])
            || contains(second, first[1u16])
            || contains(second, first[2u16])
        {
            let mut j = 0u16;
            while j < 3 {
                if !contains(first, second[j]) {
                    tail = fix32::from_words(second[j], 0);
                }
                j += 1;
            }
            let mut face = at(state.faces, i * 16);
            face[15u16] = paired;
            i += 1;
            face = at(state.faces, i * 16);
            face[15u16] = paired | 1;
            touched = false;
            if tail < fix32::zero() {
                return n(-4);
            }
            face[14u16] = tail.lo_bits();
        }
        i += 1;
    }
    n(0)
}

fn advance_vertices(
    mesh: &Mesh,
    tri: Array<u16>,
    step: Array<u16>,
    center: Array<u16>,
    angles: vec3,
    tail: Ptr,
) -> bool {
    let mut points = mesh.vertices;
    let dx = step[0u16];
    let dy = step[1u16];
    let dz = step[2u16];
    let px = fix32::load_words(center, 0);
    let py = fix32::load_words(center, 2);
    let pz = fix32::load_words(center, 4);
    // Scale the signed sine and cosine words by 2^16 to recover the original
    // wrapping integer dot through DOTSTORE before each signed Q12 shift.
    // Both rows of each rotation share the same coordinate pair.
    let c = fix32::from_words(0, angles.x().hi_bits());
    let s = fix32::from_words(0, angles.x().lo_bits());
    let yaw_a = vec2::new(c, -s);
    let yaw_b = vec2::new(s, c);
    let c = fix32::from_words(0, angles.y().hi_bits());
    let s = fix32::from_words(0, angles.y().lo_bits());
    let pitch_a = vec2::new(c, -s);
    let pitch_b = vec2::new(s, c);
    let c = fix32::from_words(0, angles.z().hi_bits());
    let s = fix32::from_words(0, angles.z().lo_bits());
    let roll_a = vec2::new(c, -s);
    let roll_b = vec2::new(s, c);
    // Split each pair into positive and negative magnitudes in the FPU.
    // Shifting both before subtraction preserves truncation toward zero.
    let zero = vec2::new(fix32::zero(), fix32::zero());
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
        let vx = fix32::from_words(tx as u16, (tx >> 15) as u16) - px;
        let vy = fix32::from_words(ty as u16, (ty >> 15) as u16) - py;
        let vz = fix32::from_words(tz as u16, (tz >> 15) as u16) - pz;
        // Keep all three pairs in this loop so the compiler can retain the
        // point and basis in registers. Each pair truncates before the next.
        let input = vec2::new(vx, vz);
        let pair = vec2::new(fdot(yaw_a, input), fdot(yaw_b, input));
        let pos = pair.max(zero);
        let xz = pos * shift - (pos - pair) * shift;

        let input = vec2::new(xz.y(), vy);
        let pair = vec2::new(fdot(pitch_a, input), fdot(pitch_b, input));
        let pos = pair.max(zero);
        let zy = pos * shift - (pos - pair) * shift;

        let input = vec2::new(xz.x(), zy.y());
        let pair = vec2::new(fdot(roll_a, input), fdot(roll_b, input));
        let pos = pair.max(zero);
        let xy = pos * shift - (pos - pair) * shift;
        points[base] = (px + xy.x()).lo_bits() as i16;
        points[base + 1] = (py + xy.y()).lo_bits() as i16;
        points[base + 2] = (pz + zy.x()).lo_bits() as i16;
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
                let mut j = 0u16;
                // Ascending fragments cannot bounce. The live topology was
                // validated by the loader; diagnostics still check each index.
                let descending = fix32::load_words(face, 2) < fix32::zero();
                if !crate::LIVE_RACE_EFFECTS || descending {
                    let mut minimum = 32767i16;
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
                    let local = fix32::from_words(minimum as u16, (minimum >> 15) as u16);
                    let height = fix32::load_words(frame.position, 2) + fmul_lo32(local, fix32::from_words(8, 0));
                    if descending && height <= fix32::load_words(state.header, 2)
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
                }
                // Fragment positions use eleven fractional bits, compared
                // to eight for vehicles. Truncate only after multiplying.
                let motion = integer::scaled_displacement(
                    vec3::load_words(face, 0),
                    frame.dt,
                    fix32::from_words(32, 0),
                );
                step[0u16] = motion.x().lo_bits();
                step[1u16] = motion.y().lo_bits();
                step[2u16] = motion.z().lo_bits();
                let lengths = mesh.center_lengths;
                if lengths[0u16] == 65535 || i >= lengths[0u16]
                    || lengths[1u16] == 65535 || i >= lengths[1u16]
                    || lengths[2u16] == 65535 || i >= lengths[2u16] {
                    return fix32::from_words(65535, 65535);
                }
                let x_index = i;
                let y_index = i + mesh.center_stride;
                let z_index = y_index + mesh.center_stride;
                let mut centers = mesh.centers;
                let cx = centers[x_index];
                let cy = centers[y_index];
                let cz = centers[z_index];
                fix32::store_words(pivot, 0, integer::from_i16(cx));
                fix32::store_words(pivot, 2, integer::from_i16(cy));
                fix32::store_words(pivot, 4, integer::from_i16(cz));
                // Bounce has already changed this face's angular velocity.
                // Reuse its six exact lookup values for all three/four vertices;
                // retain the Y, X, Z arithmetic and truncation for each vertex.
                let y = fmul_lo32(frame.dt, fix32::load_words(face, 8)).lo_bits() >> 2;
                let x = fmul_lo32(frame.dt, fix32::load_words(face, 6)).lo_bits() >> 2;
                let z = fmul_lo32(frame.dt, fix32::load_words(face, 10)).lo_bits() >> 2;
                let angles = trig_lookup::quarter_triple(frame.sine, y, x, z);
                let has_tail = paired && i + 1 < state.count;
                let tail = if has_tail {
                    state.faces.as_ptr().add(((i + 1) * 16 + 14) as i16)
                } else {
                    Ptr::from_addr(0)
                };
                // Preserve first-face writes before reporting a missing tail.
                if !advance_vertices(mesh, tri, step, pivot, angles, tail) || (paired && !has_tail) {
                    return fix32::from_words(65535, 65535);
                }
                centers[x_index] = (cx as u16 + step[0u16]) as i16;
                centers[y_index] = (cy as u16 + step[1u16]) as i16;
                centers[z_index] = (cz as u16 + step[2u16]) as i16;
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
