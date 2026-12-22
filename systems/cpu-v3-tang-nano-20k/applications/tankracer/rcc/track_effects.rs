//! Track spray, joining ground marks and brake/reverse lights on live buffers.
use crate::dsl_rt::*;
use crate::{attitude, collision, effect_pool, integer, quad_pool};
pub struct Spray {
    // timer, unsigned side, count.
    pub header: Array<u16>,
    // Eight rows: position3, velocity3, signed life, size, signed floor,
    // rotation, signed kind, side. Narrow fields are extended to i32.
    pub particles: Array<u16>,
}
pub struct SprayInput {
    pub dt: fix32,
    pub track_speed: fix32,
    pub velocity: Array<u16>,
    pub basis: Array<u16>,
    pub materials: Array<u16>,
    pub kinds: Array<u16>,
    pub kind_stride: u16,
    pub contacts: Array<u16>,
    pub contact_stride: u16,
    pub visible: fix32,
}
pub struct SprayTuning {
    pub kinds: Array<i16>,
    // Six rows: unsigned spin, initial size, gain multiplier, gain shift.
    pub styles: Array<u16>,
}
pub struct MarksInput {
    pub player: bool,
    pub deformable: bool,
    pub mode: fix32,
    pub dt: fix32,
    pub lateral: fix32,
    pub slip: fix32,
    pub velocity: Array<u16>,
    pub materials: Array<u16>,
    pub travel: Array<u16>,
    pub kinds: Array<u16>,
    pub kind_stride: u16,
    pub contacts: Array<u16>,
    pub contact_stride: u16,
    pub tracks: Array<u16>,
    pub track_stride: u16,
}
pub struct LightInput {
    pub player: bool,
    pub disabled: bool,
    pub active: bool,
    pub visible: fix32,
    pub queued: bool,
    pub reverse_braking: bool,
    pub material: fix32,
    pub throttle: fix32,
    pub brake: fix32,
    pub forward: fix32,
    pub position: Array<u16>,
    pub basis: Array<u16>,
    pub has_basis: bool,
    pub materials: Array<u16>,
    pub heights: Array<u16>,
    pub height_stride: u16,
    pub offset: Array<u16>,
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
fn g(v: Array<u16>, i: u16) -> fix32 {
    attitude::get(v, i)
}
fn p(v: Array<u16>, i: u16, x: fix32) {
    attitude::put(v, i, x);
}
fn at(v: Array<u16>, w: u16) -> Array<u16> {
    unsafe { v.as_ptr().add(w as i16).as_u16_array() }
}
fn narrow(v: fix32) -> fix32 {
    n(v.lo_bits() as i16)
}
fn word(v: fix32) -> fix32 {
    fix32::from_words(v.lo_bits(), 0)
}
fn abs(v: fix32) -> fix32 {
    if v < n(0) {
        return -v;
    }
    v
}
fn contact(kind: fix32) -> bool {
    let v = kind.lo_bits() as i16;
    v == 0 || v == 1
}
fn style(t: &SprayTuning, kind: fix32) -> Array<u16> {
    at(t.styles, kind.lo_bits() * 8)
}
// Signed particle motion uses the legacy sign/magnitude shift, including INT_MIN.
#[inline]
pub fn trunc_scale(value: fix32, coefficient: fix32) -> fix32 {
    let shifted = value.abs() * coefficient;
    if value < fix32::zero() {
        return -shifted;
    }
    shifted
}

// Tyre dust and smoke are render-only. In a live race, keep the Q10
// drag in the coefficient and round each axis down instead of toward zero.
// Neither position nor velocity participates in slot selection or collisions.
#[inline]
pub fn drift(row: Array<u16>, dt: fix32, lift: fix32) -> vec3 {
    let velocity = vec3::load_words(row, 6);
    if crate::LIVE_RACE_EFFECTS {
        let drag = fix32::from_words(940 << 6, 0);
        let next = vec3::new(velocity.x() * drag, velocity.y() + lift, velocity.z() * drag);
        vec3::store_words(row, 6, next);
        return next * fix32::from_words(dt.lo_bits() << 8, 0);
    }
    let drag = fix32::from_words(940, 0);
    let shift = fix32::from_words(64, 0);
    let next = vec3::new(
        trunc_scale(fmul_lo32(velocity.x(), drag), shift),
        velocity.y() + lift,
        trunc_scale(fmul_lo32(velocity.z(), drag), shift),
    );
    vec3::store_words(row, 6, next);
    integer::displacement(next, dt)
}

pub fn spray(s: &Spray, input: &SprayInput, t: &SprayTuning) -> fix32 {
    let mut count = 0u16;
    let life_step = fmul_lo32(input.dt, fix32::from_words(6, 0)).lo_bits();
    let size_step = fmul_lo32(input.dt, fix32::from_words(2, 0)).lo_bits();
    let mut free = 65535u16;
    let mut i = 0u16;
    while i < 8 {
        let row = at(s.particles, i * 24);
        if fix32::load_words(row, 12) < fix32::from_words(1, 0) {
            free = i;
            i += 1;
            continue;
        }
        count += 1;
        let kind = fix32::load_words(row, 20);
        if kind.hi_bits() != 0 || kind.lo_bits() >= 6 {
            p(s.header, 2, fix32::from_words(count, 0));
            return n(-1);
        }
        let config = style(t, kind);
        let delta = drift(row, input.dt, -fix32::from_words(100, 0));
        let next = vec3::load_words(row, 0) + delta;
        let floor = fix32::load_words(row, 16);
        let next = vec3::new(next.x(), next.y().max(floor), next.z());
        vec3::store_words(row, 0, next);
        let life = (fix32::load_words(row, 12).lo_bits() - life_step) as i16;
        fix32::store_words(row, 12, fix32::from_words(life as u16, (life >> 15) as u16));
        let size = fix32::load_words(row, 14).lo_bits() + size_step;
        fix32::store_words(row, 14, fix32::from_words(size, 0));
        let spin = fix32::load_words(config, 0);
        if spin != fix32::zero() {
            let mut angle = fmul_lo32(input.dt, narrow(spin));
            if g(row, 11) != n(0) {
                angle = -angle;
            }
            p(row, 9, word(g(row, 9) + angle));
        }
        i += 1;
    }
    p(s.header, 2, fix32::from_words(count, 0));
    p(s.header, 0, g(s.header, 0) + input.dt);
    if free == 65535 || g(s.header, 0) < n(40) {
        return n(0);
    }
    let side = n(1) - g(s.header, 1);
    p(s.header, 1, side);
    if side.hi_bits() != 0 || side.lo_bits() >= 2 {
        return n(-1);
    }
    let material = g(input.materials, side.lo_bits());
    if material.hi_bits() != 0 || material.lo_bits() >= 16 {
        return n(-1);
    }
    let kind = n(t.kinds[material.lo_bits()]);
    let row = at(s.particles, free * 24);
    p(row, 10, kind);
    if kind == n(-1) || (kind == n(5) && input.visible != n(1)) {
        return n(0);
    }
    let magnitude = abs(input.track_speed) - fix32::from_words(50000, 0);
    let front = side.lo_bits() * 2;
    if magnitude < n(1)
        || (!contact(g(input.kinds, front * input.kind_stride))
            && !contact(g(input.kinds, (front + 1) * input.kind_stride)))
    {
        return n(0);
    }
    if kind.hi_bits() != 0 || kind.lo_bits() >= 6 {
        return n(-1);
    }
    let config = style(t, kind);
    vec3::store_words(
        row,
        0,
        vec3::load_words(input.contacts, front * input.contact_stride * 2),
    );
    p(row, 11, side);
    // The local launch has only a Z component. Use the third basis row
    // directly, with the same low-product wrap and arithmetic Q12 shift.
    let local_z = -integer::trunc_shift(input.track_speed, 6);
    let basis = vec3::load_words(input.basis, 12);
    let shift12 = fix32::from_words(16, 0);
    let shift6 = fix32::from_words(1024, 0);
    let gain = integer::trunc_shift(
        integer::mul(magnitude, g(config, 2)),
        g(config, 3).lo_bits(),
    );
    vec3::store_words(
        row,
        6,
        vec3::new(
            fmul_lo32(basis.x(), local_z) * shift12
                + trunc_scale(fix32::load_words(input.velocity, 0), shift6),
            fmul_lo32(basis.y(), local_z) * shift12 + gain,
            fmul_lo32(basis.z(), local_z) * shift12
                + trunc_scale(fix32::load_words(input.velocity, 4), shift6),
        ),
    );
    p(row, 6, n(2048));
    p(row, 8, narrow(g(row, 1)));
    p(row, 7, word(g(config, 1) + gain));
    p(s.header, 0, n(0));
    n(0)
}
fn mark_push(
    s: Array<u16>,
    quad: Array<u16>,
    pool: &mut quad_pool::Pool,
    lines: &effect_pool::Pool,
) -> fix32 {
    if g(s, 5) == n(68) {
        let head = g(s, 6);
        if head.hi_bits() != 0 || head.lo_bits() >= 68 {
            return n(-1);
        }
        if quad_pool::release(pool, lines, g(s, 20 + head.lo_bits())) != 0 {
            return n(-1);
        }
        let mut value = head + n(1);
        if value == n(68) {
            value = n(0);
        }
        p(s, 6, value);
        p(s, 5, g(s, 5) - n(1));
    }
    let handle = quad_pool::allocate(pool, lines, quad);
    if handle != n(-1) {
        let tail = g(s, 7);
        if tail.hi_bits() != 0 || tail.lo_bits() >= 68 {
            return n(-1);
        }
        p(s, 20 + tail.lo_bits(), handle);
        let mut value = tail + n(1);
        if value == n(68) {
            value = n(0);
        }
        p(s, 7, value);
        p(s, 5, g(s, 5) + n(1));
    }
    n(0)
}
// State: active2, movement3, count/head/tail, endpoints12, handles68 (352 B).
pub fn marks(
    s: Array<u16>,
    input: &MarksInput,
    pool: &mut quad_pool::Pool,
    lines: &effect_pool::Pool,
) -> fix32 {
    if !input.player || input.deformable || input.mode == n(2) || input.mode == n(3) {
        return n(0);
    }
    if abs(input.lateral) < fix32::from_words(14464, 1) && abs(input.slip) < n(25000) {
        p(s, 0, n(0));
        p(s, 1, n(0));
        return n(0);
    }
    let mut axis = 0u16;
    while axis < 3 {
        p(
            s,
            2 + axis,
            integer::trunc_shift(integer::mul(g(input.velocity, axis), input.dt), 14),
        );
        axis += 1;
    }
    let quad: Buf<u16, 32> = Buf::new([0; 32]);
    let q = quad.as_array();
    let mut bytes = q;
    bytes[26u16] = 1536;
    bytes[27u16] = 1542;
    bytes[28u16] = 257;
    bytes[29u16] = 319;
    bytes[30u16] = 16191;
    bytes[31u16] = 16129;
    let mut side = 0u16;
    while side < 2 {
        let old = g(s, side) != n(0);
        if g(input.materials, side) != n(1) {
            side += 1;
            continue;
        }
        let front = side * 2;
        let rear = front + 1;
        let mut travel = g(input.travel, front);
        if g(input.travel, rear) > travel {
            travel = g(input.travel, rear);
        }
        let eligible = travel >= fix32::from_words(40001, 0)
            && (contact(g(input.kinds, front * input.kind_stride))
                || contact(g(input.kinds, rear * input.kind_stride)));
        let endpoints = 8 + side * 6;
        axis = 0;
        while axis < 3 {
            p(q, axis, g(s, endpoints + axis));
            p(q, 3 + axis, g(s, endpoints + 3 + axis));
            axis += 1;
        }
        if eligible {
            p(s, side, n(1));
            let matrix = at(input.tracks, side * input.track_stride * 2);
            let mut height = g(input.contacts, rear * input.contact_stride + 1);
            if g(input.contacts, front * input.contact_stride + 1) < height {
                height = g(input.contacts, front * input.contact_stride + 1);
            }
            axis = 0;
            while axis < 3 {
                let direction = integer::trunc_shift(integer::mul(g(matrix, axis), n(200)), 10);
                let offset = integer::trunc_shift(g(matrix, 6 + axis), 3);
                let mut rear_point = g(input.contacts, rear * input.contact_stride + axis);
                if axis == 1 {
                    rear_point = height;
                }
                rear_point = rear_point + offset + g(s, 2 + axis);
                let mut edge = rear_point + direction;
                if side != 0 {
                    edge = rear_point - direction;
                }
                if axis == 1 {
                    edge = rear_point;
                }
                p(s, endpoints + axis, edge);
                p(s, endpoints + 3 + axis, rear_point);
                p(q, 6 + axis, rear_point);
                p(q, 9 + axis, edge);
                axis += 1;
            }
            if !old {
                side += 1;
                continue;
            }
        } else if old {
            p(s, side, n(0));
            axis = 0;
            while axis < 3 {
                p(q, 6 + axis, g(q, 3 + axis) + g(s, 2 + axis));
                p(q, 9 + axis, g(q, axis) + g(s, 2 + axis));
                axis += 1;
            }
        } else {
            side += 1;
            continue;
        }
        let status = mark_push(s, q, pool, lines);
        if status != n(0) {
            return status;
        }
        side += 1;
    }
    n(0)
}
fn release_light(
    s: Array<u16>,
    side: u16,
    pool: &mut quad_pool::Pool,
    lines: &effect_pool::Pool,
) -> fix32 {
    if g(s, 1 + side) != n(0) {
        if quad_pool::release(pool, lines, g(s, 3 + side)) != 0 {
            return n(-1);
        }
        p(s, 1 + side, n(0));
    }
    n(0)
}
fn release_lights(s: Array<u16>, pool: &mut quad_pool::Pool, lines: &effect_pool::Pool) -> fix32 {
    let status = release_light(s, 0, pool, lines);
    if status != n(0) {
        return status;
    }
    release_light(s, 1, pool, lines)
}
// Share column products across the four corners. Shift only after
// the full wrapping dot product, exactly as collision::transform does.
fn light_corners(q: Array<u16>, input: &LightInput, x1: fix32, x2: fix32) {
    let z = g(input.offset, 2);
    let scale = fix32::from_words(16, 0);
    let mut axis = 0u16;
    while axis < 3 {
        let bx = g(input.basis, axis);
        let by = fmul_lo32(g(input.basis, axis + 3), n(-1500));
        let bz = g(input.basis, axis + 6);
        let left = fmul_lo32(bx, x1) + by;
        let right = fmul_lo32(bx, x2) + by;
        let near = fmul_lo32(bz, z);
        let far = fmul_lo32(bz, z + n(1200));
        let origin = g(input.position, axis);
        p(q, axis, origin + (right + far) * scale);
        p(q, axis + 3, origin + (left + far) * scale);
        p(q, axis + 6, origin + (left + near) * scale);
        p(q, axis + 9, origin + (right + near) * scale);
        axis += 1;
    }
}

// State: brake-mode byte, active2 bytes, handles2, all extended i32 (20 B).
pub fn lights(
    s: Array<u16>,
    input: &LightInput,
    pool: &mut quad_pool::Pool,
    lines: &effect_pool::Pool,
) -> fix32 {
    if input.visible != n(1) || (!input.player && (!input.active || input.disabled)) {
        return release_lights(s, pool, lines);
    }
    let brake = input.brake != n(0);
    if (!brake && g(s, 0) != n(0)) || (brake && g(s, 0) == n(0)) || input.throttle >= n(0) {
        let status = release_lights(s, pool, lines);
        if status != n(0) {
            return status;
        }
    }
    if input.queued {
        return n(0);
    }
    let mut gray = 0u16;
    if !brake {
        if input.throttle >= n(0) {
            return n(0);
        }
        p(s, 0, n(0));
        gray = 128;
    } else if (input.forward > n(1000) && input.throttle == n(0))
        || (input.reverse_braking && input.forward < n(-1000))
    {
        p(s, 0, n(1));
    } else {
        return release_lights(s, pool, lines);
    }
    let mut height = n(0);
    let mut i = 0u16;
    while i < 4 {
        height = height + g(input.heights, i * input.height_stride);
        i += 1;
    }
    height = integer::sar(height, 2);
    let quad: Buf<u16, 32> = Buf::new([0; 32]);
    let q = quad.as_array();
    let mut bytes = q;
    p(q, 12, input.material);
    bytes[26u16] = 32769;
    bytes[27u16] = gray | (gray << 8);
    bytes[28u16] = 257;
    bytes[29u16] = 287;
    bytes[30u16] = 7967;
    bytes[31u16] = 7937;
    let mut first_free = 0u16;
    let mut side = 0u16;
    while side < 2 {
        if g(input.materials, side) != n(1) || g(input.position, 1) - height > n(2999) {
            let status = release_light(s, side, pool, lines);
            if status != n(0) {
                return status;
            }
            side += 1;
            continue;
        }
        let x = g(input.offset, 0);
        let mut x1 = -x - n(325);
        let mut x2 = -x + n(125);
        if side != 0 {
            x1 = x - n(125);
            x2 = x + n(325);
        }
        if input.has_basis {
            light_corners(q, input, x1, x2);
        } else {
            let pos = vec3::load_words(input.position, 0);
            let y = n(-1500);
            let z = g(input.offset, 2);
            vec3::store_words(q, 0, pos + vec3::new(x2, y, z + n(1200)));
            vec3::store_words(q, 6, pos + vec3::new(x1, y, z + n(1200)));
            vec3::store_words(q, 12, pos + vec3::new(x1, y, z));
            vec3::store_words(q, 18, pos + vec3::new(x2, y, z));
        }
        if g(s, 1 + side) == n(0) {
            // No release between the left and right claims. Recheck the
            // returned slot in case its packed Y is itself the free marker.
            let handle = quad_pool::allocate_from(pool, lines, q, first_free);
            p(s, 3 + side, handle);
            if handle.lo_bits() < 160 {
                first_free = handle.lo_bits();
            }
            p(s, 1 + side, n(1));
        } else {
            let handle = g(s, 3 + side);
            if (handle < n(0) || handle > n(160)) && handle != n(-1) {
                return n(-1);
            }
            i = 0;
            while i < 12 {
                quad_pool::put(pool, lines, handle, i, integer::sar(g(q, i), 3));
                i += 1;
            }
        }
        side += 1;
    }
    n(0)
}
