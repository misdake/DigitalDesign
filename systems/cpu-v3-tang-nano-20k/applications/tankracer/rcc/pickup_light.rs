//! Two pickup light banks: allocation, activation projection, follow and fade.
use crate::dsl_rt::*;
use crate::{attitude, collision, effect_pool, integer, quad_pool, trig_lookup};

pub struct State {
    // Two banks, each 408 i32: header 18, ten rays of 22, ten rings of 17.
    pub banks: Array<u16>,
}
pub struct Start {
    pub target: fix32,
    pub origin: Array<u16>,
    pub velocity: Array<u16>,
    pub frame: fix32,
    pub follow: bool,
}
pub struct Context {
    // Camera position XYZ then its nine basis values.
    pub camera: Array<u16>,
    pub materials: Array<u16>,
    // Three i32 growth rates then ten RGB byte values in u16 lanes.
    pub tuning: Array<u16>,
    pub sine: Array<i16>,
}
pub struct Frame {
    pub target: fix32,
    pub position: Array<u16>,
    pub number: fix32,
    pub dt: fix32,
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
fn at(v: Array<u16>, words: u16) -> Array<u16> {
    unsafe { v.as_ptr().add(words as i16).as_u16_array() }
}
fn above(a: fix32, b: fix32) -> bool {
    a.hi_bits() > b.hi_bits() || (a.hi_bits() == b.hi_bits() && a.lo_bits() > b.lo_bits())
}
fn ray(b: Array<u16>, i: u16) -> Array<u16> {
    at(b, 36 + i * 44)
}
// Angular span between the two inner corners of a projected ray.
#[inline]
pub fn ray_span(b: Array<u16>, i: u16) -> u16 {
    let r = ray(b, i);
    let span = (r[0u16] & 65532) - (r[2u16] & 65532);
    if span > 32768 { 0u16 - span } else { span }
}
fn ring(b: Array<u16>, i: u16) -> Array<u16> {
    at(b, 476 + i * 34)
}
pub fn reset(state: &State) {
    let mut i = 0u16;
    while i < 1632 {
        let mut data = state.banks;
        data[i] = 0;
        i += 1;
    }
    let mut bank = 0u16;
    while bank < 2 {
        let b = at(state.banks, bank * 816);
        i = 0;
        while i < 10 {
            let r = ray(b, i);
            p(r, 5, quad_pool::released());
            p(r, 19, n(1));
            let r = ring(b, i);
            p(r, 0, quad_pool::released());
            p(r, 14, n(1));
            i += 1;
        }
        bank += 1;
    }
}
fn retire(
    records: Array<u16>,
    stride: u16,
    handle: u16,
    quads: &mut quad_pool::Pool,
    lines: &effect_pool::Pool,
) -> fix32 {
    let mut i = 0u16;
    while i < 10 {
        let r = at(records, i * stride);
        let h = g(r, handle);
        if h != quad_pool::released() {
            if quad_pool::release(quads, lines, h) != 0 {
                return n(-1);
            }
            p(r, handle, quad_pool::released());
        }
        i += 1;
    }
    n(0)
}
fn color(mut quad: Array<u16>, tuning: Array<u16>, index: u16, life: fix32, scaled: bool) {
    let mut r = fix32::from_words(tuning[6 + index * 3], 0);
    let mut g = fix32::from_words(tuning[7 + index * 3], 0);
    let mut b = fix32::from_words(tuning[8 + index * 3], 0);
    if scaled {
        r = integer::sar(fmul_lo32(r, life), 17);
        g = integer::sar(fmul_lo32(g, life), 17);
        b = integer::sar(fmul_lo32(b, life), 17);
    }
    quad[26u16] = (quad[26u16] & 255) | ((r.lo_bits() & 255) << 8);
    quad[27u16] = (g.lo_bits() & 255) | ((b.lo_bits() & 255) << 8);
}
fn direction(angle: u16, ctx: &Context) -> fix32 {
    let index = angle >> 2;
    trig_lookup::pair(ctx.sine, 4096 + index, index)
}
#[inline]
fn radial(radius: fix32, direction: i16) -> fix32 {
    let product = fmul_lo32(radius, integer::from_i16(direction));
    // Keep the legacy signed-magnitude truncation, including wrapped INT_MIN.
    let magnitude = product.abs() * fix32::from_words(16, 0);
    if product < fix32::zero() {
        return -magnitude;
    }
    magnitude
}

fn point(out: Array<u16>, origin: Array<u16>, radius: fix32, angles: fix32, camera: Array<u16>) {
    let x = radial(radius, angles.lo_bits() as i16);
    let y = radial(radius, angles.hi_bits() as i16);
    // The local Z is zero. CPU V3 MUL with a raw coefficient of 16
    // shifts each wrapped dot product right by 12 with sign extension.
    let scale = fix32::from_words(16, 0);
    let dx = fmul_lo32(fix32::load_words(camera, 6), x)
        + fmul_lo32(fix32::load_words(camera, 12), y);
    fix32::store_words(out, 0, fix32::load_words(origin, 0) + dx * scale);
    let dy = fmul_lo32(fix32::load_words(camera, 8), x)
        + fmul_lo32(fix32::load_words(camera, 14), y);
    fix32::store_words(out, 2, fix32::load_words(origin, 2) + dy * scale);
    let dz = fmul_lo32(fix32::load_words(camera, 10), x)
        + fmul_lo32(fix32::load_words(camera, 16), y);
    fix32::store_words(out, 4, fix32::load_words(origin, 4) + dz * scale);
}
fn far(angle: i16, view: Array<u16>, previous: fix32, second: bool) -> fix32 {
    let x = fix32::load_words(view, 0).abs();
    let z = fix32::load_words(view, 4);
    let radius = if x < fix32::from_words(2048, 0) {
        z
    } else if second {
        z + x
    } else {
        let magnitude = if angle < 0 { 0u16 - angle as u16 } else { angle as u16 };
        if magnitude < 8190 {
            z - fix32::load_words(view, 2).abs()
        } else if magnitude > 24570 {
            z + fix32::load_words(view, 2).abs()
        } else if magnitude != 8190 && magnitude != 24570 {
            z + x
        } else {
            previous
        }
    };
    let minimum = fix32::from_words(12288, 0);
    if radius < minimum {
        return minimum;
    }
    radius
}
pub fn projection_origin(b: Array<u16>, ctx: &Context, view: Array<u16>) -> Array<u16> {
    let mut origin = at(b, 16);
    if g(b, 2) != n(0) {
        origin = at(b, 22);
    }
    let local: Buf<u16, 6> = Buf::new([0; 6]);
    let mut i = 0u16;
    while i < 3 {
        p(
            local.as_array(),
            i,
            g(origin, i) - fmul_lo32(g(ctx.camera, i), n(8)),
        );
        i += 1;
    }
    collision::transform(view, at(ctx.camera, 6), local.as_array(), true);
    origin
}

// Keep each ray's world-space fallback in the same order as the original.
fn project_ray(b: Array<u16>, origin: Array<u16>, view: Array<u16>, ctx: &Context, i: u16) {
    let r = ray(b, i);
    let q = at(r, 12);
    let a = r[0u16];
    let c = r[2u16];
    let dir_a = direction(a, ctx);
    let dir_c = direction(c, ctx);
    let inner = fix32::load_words(b, 34);
    point(q, origin, inner, dir_a, ctx.camera);
    point(at(q, 18), origin, inner, dir_c, ctx.camera);
    // The first far corner reads back the fourth corner just written.
    let radius = far(a as i16, view, fix32::load_words(q, 18), false);
    point(at(q, 6), origin, radius, dir_a, ctx.camera);
    let radius = far(c as i16, view, fix32::load_words(q, 6), true);
    point(at(q, 12), origin, radius, dir_c, ctx.camera);
}

fn project_rings(b: Array<u16>, origin: Array<u16>, ctx: &Context) {
    let first = ring(b, 0);
    let mut previous = at(first, 2);
    let mut adjacent = false;
    let inner = fix32::load_words(b, 30);
    let outer = fix32::load_words(b, 32);
    let mut i = 0u16;
    let mut angle = 1820u16;
    while i < 10 {
        let r = ring(b, i);
        if fix32::load_words(r, 0) != quad_pool::released() {
            let q = at(r, 2);
            // The previous card's end is this card's start.
            if adjacent {
                vec3::store_words(q, 12, vec3::load_words(previous, 6));
                vec3::store_words(q, 18, vec3::load_words(previous, 0));
            } else {
                let axes = direction(angle, ctx);
                point(at(q, 12), origin, outer, axes, ctx.camera);
                point(at(q, 18), origin, inner, axes, ctx.camera);
            }
            if i == 9 && fix32::load_words(first, 0) != quad_pool::released() {
                let first_quad = at(first, 2);
                vec3::store_words(q, 0, vec3::load_words(first_quad, 18));
                vec3::store_words(q, 6, vec3::load_words(first_quad, 12));
            } else {
                let next = if i == 9 { 1820 } else { angle + 6552 };
                let axes = direction(next, ctx);
                point(q, origin, inner, axes, ctx.camera);
                point(at(q, 6), origin, outer, axes, ctx.camera);
            }
            previous = q;
            adjacent = true;
        } else {
            adjacent = false;
        }
        angle += 6552;
        i += 1;
    }
}

fn geometry(b: Array<u16>, ctx: &Context) {
    let scratch: Buf<u16, 6> = Buf::new([0; 6]);
    let view = scratch.as_array();
    let origin = projection_origin(b, ctx, view);
    let mut i = 0u16;
    while i < 10 {
        project_ray(b, origin, view, ctx, i);
        i += 1;
    }
    project_rings(b, origin, ctx);
}

pub fn project(
    state: &State,
    target: fix32,
    frame: fix32,
    ctx: &Context,
    quads: &quad_pool::Pool,
    lines: &effect_pool::Pool,
) -> fix32 {
    let mut i = 0u16;
    while i < 2 {
        let b = at(state.banks, i * 816);
        if g(b, 4) != n(0) && g(b, 5) == target && g(b, 0) != n(0) {
            if g(b, 7) == frame {
                if g(b, 1) == n(1) {
                    return n(0);
                }
                p(b, 1, n(1));
            }
            geometry(b, ctx);
            let mut j = 0u16;
            while j < 10 {
                let r = ray(b, j);
                if quad_pool::replace(quads, lines, g(r, 5), at(r, 12)) != 0 {
                    return n(-1);
                }
                j += 1;
            }
            j = 0;
            while j < 10 {
                let r = ring(b, j);
                if g(r, 0) != quad_pool::released()
                    && quad_pool::replace(quads, lines, g(r, 0), at(r, 2)) != 0
                {
                    return n(-1);
                }
                j += 1;
            }
        }
        i += 1;
    }
    n(0)
}
pub fn start(
    state: &State,
    input: &Start,
    ctx: &Context,
    quads: &mut quad_pool::Pool,
    lines: &effect_pool::Pool,
) -> fix32 {
    let mut selected = 0u16;
    let mut oldest = n(-1);
    let mut i = 0u16;
    while i < 2 {
        let b = at(state.banks, i * 816);
        let frame = g(b, 7);
        if above(oldest, frame) || oldest == n(-1) {
            selected = i;
            oldest = frame;
        }
        i += 1;
    }
    let b = at(state.banks, selected * 816);
    if !crate::BAKED_PICKUP_LIGHTS && g(b, 0) != n(0) {
        i = 0;
        while i < 10 {
            let r = ray(b, i);
            if quad_pool::release(quads, lines, g(r, 5)) != 0 {
                return n(-1);
            }
            p(r, 5, quad_pool::released());
            i += 1;
        }
        let status = retire(ring(b, 0), 34, 0, quads, lines);
        if status != n(0) {
            return status;
        }
    }
    p(b, 0, n(1));
    p(b, 4, n(1));
    p(b, 5, input.target);
    p(b, 7, input.frame);
    p(b, 1, n(0));
    i = 0;
    while i < 3 {
        p(b, 8 + i, g(input.origin, i));
        i += 1;
    }
    p(b, 2, n(0));
    p(b, 3, n(0));
    p(b, 6, fix32::from_words(0, 1));
    if input.follow {
        p(b, 2, n(1));
        let velocity: Buf<u16, 6> = Buf::new([0; 6]);
        i = 0;
        while i < 3 {
            p(b, 11 + i, g(b, 8 + i));
            p(
                velocity.as_array(),
                i,
                integer::sar(g(input.velocity, i), 6),
            );
            i += 1;
        }
        p(b, 14, collision::distance(velocity.as_array()));
    }
    // The baked renderer needs only the origin, follow state and lifetime.
    // Never allocate quads it would have to recognize and discard.
    if crate::BAKED_PICKUP_LIGHTS {
        return n(0);
    }
    p(b, 16, n(1500));
    p(b, 15, n(100));
    p(b, 17, n(100));
    let sectors: Buf<i16, 40> = Buf::new([
        7280, 10920, -1863, -5031, 10192, 11648, 3540, 2143, 11284, 16380, 7547, 3727, 27300,
        30940, -3960, -7221, 29848, 32760, -2003, -4798, 32760, -27316, 7920, 3261, -20946, -18034,
        -3820, -5870, -18216, -15304, -2888, -4938, -14030, -11482, 4938, 2143, -12210, -4930,
        10017, 4426,
    ]);
    let mut cursor = 0u16;
    i = 0;
    while i < 10 {
        let r = ray(b, i);
        let q = at(r, 12);
        let mut j = 0u16;
        while j < 2 {
            p(r, j, fix32::from_words(sectors[i * 4 + j] as u16, 0));
            p(r, 2 + j, integer::from_i16(sectors[i * 4 + 2 + j]));
            j += 1;
        }
        p(r, 4, fix32::from_words(i, 0));
        color(q, ctx.tuning, i, n(0), false);
        let mut uv = q;
        uv[28u16] = 13621;
        uv[29u16] = 2613;
        uv[30u16] = 2570;
        uv[31u16] = 13578;
        p(q, 12, g(ctx.materials, 0));
        let handle = quad_pool::allocate_from(quads, lines, q, cursor);
        cursor = handle.lo_bits();
        p(r, 5, handle);
        i += 1;
    }
    i = 0;
    while i < 10 {
        let r = ring(b, i);
        let q = at(r, 2);
        let mut style = q;
        style[26u16] = (style[26u16] & 255) | 32768;
        style[27u16] = 0;
        style[28u16] = 13621;
        style[29u16] = 2613;
        style[30u16] = 2570;
        style[31u16] = 13578;
        p(q, 12, g(ctx.materials, 1));
        let handle = quad_pool::allocate_from(quads, lines, q, cursor);
        cursor = handle.lo_bits();
        p(r, 0, handle);
        i += 1;
    }
    project(state, input.target, input.frame, ctx, quads, lines)
}
pub fn fade(
    state: &State,
    frame: &Frame,
    tuning: Array<u16>,
    quads: &mut quad_pool::Pool,
    lines: &effect_pool::Pool,
) -> fix32 {
    let target = frame.target;
    let position = frame.position;
    let dt = frame.dt;
    let mut i = 0u16;
    while i < 2 {
        let b = at(state.banks, i * 816);
        if g(b, 4) != n(0) && g(b, 5) == target && g(b, 0) != n(0) {
            if g(b, 7) == frame.number {
                return n(0);
            }
            let status = fade_bank(b, position.as_ptr(), dt, tuning, quads, lines);
            if status != n(0) {
                return status;
            }
        }
        i += 1;
    }
    n(0)
}

pub fn owner(b: Array<u16>) -> fix32 {
    if g(b, 0) == n(0) || g(b, 4) == n(0) {
        return n(-1);
    }
    g(b, 5)
}

pub fn fade_without_vehicle(
    b: Array<u16>, number: fix32, dt: fix32, tuning: Array<u16>,
    quads: &mut quad_pool::Pool, lines: &effect_pool::Pool,
) -> fix32 {
    if g(b, 7) == number {
        return n(0);
    }
    fade_bank(b, Ptr::from_addr(0), dt, tuning, quads, lines)
}

fn fade_bank(
    b: Array<u16>, position_ptr: Ptr, dt: fix32,
    tuning: Array<u16>, quads: &mut quad_pool::Pool, lines: &effect_pool::Pool,
) -> fix32 {
    if position_ptr.addr() != 0 && (g(b, 2) != n(0) || g(b, 3) != n(0)) {
        let position = unsafe { position_ptr.as_u16_array() };
        let direction: Buf<u16, 6> = Buf::new([0; 6]);
        let mut j = 0u16;
        while j < 3 {
            p(direction.as_array(), j, g(position, j) - g(b, 11 + j));
            j += 1;
        }
        collision::normalize(direction.as_array());
        j = 0;
        while j < 3 {
            p(
                b,
                11 + j,
                g(b, 11 + j)
                    + integer::sar(
                        fmul_lo32(
                            integer::sar(
                                fmul_lo32(g(direction.as_array(), j), g(b, 14)),
                                12,
                            ),
                            dt,
                        ),
                        8,
                    ),
            );
            j += 1;
        }
        let mut speed = g(b, 14) - fmul_lo32(dt, n(128));
        if speed < n(0) {
            speed = n(0);
        }
        p(b, 14, speed);
    }
    if !crate::BAKED_PICKUP_LIGHTS {
        let status = fade_geometry(b, dt, tuning, quads, lines);
        if status != n(0) {
            return status;
        }
    }
    let life = g(b, 6) - fmul_lo32(dt, n(192));
    p(b, 6, life);
    if life < n(1) {
        if !crate::BAKED_PICKUP_LIGHTS {
            let status = retire(ray(b, 0), 44, 5, quads, lines);
            if status != n(0) {
                return status;
            }
            let status = retire(ring(b, 0), 34, 0, quads, lines);
            if status != n(0) {
                return status;
            }
        }
        p(b, 0, n(0));
    }
    n(0)
}

fn fade_geometry(
    b: Array<u16>, dt: fix32, tuning: Array<u16>,
    quads: &mut quad_pool::Pool, lines: &effect_pool::Pool,
) -> fix32 {
    p(
        b,
        16,
        g(b, 16) + integer::sar(fmul_lo32(g(tuning, 0), dt), 8),
    );
    p(
        b,
        15,
        g(b, 15) + integer::sar(fmul_lo32(g(tuning, 1), dt), 8),
    );
    p(
        b,
        17,
        g(b, 17) + integer::sar(fmul_lo32(g(tuning, 2), dt), 8),
    );
    let mut j = 0u16;
    while j < 10 {
        let r = ray(b, j);
        let mut k = 0u16;
        while k < 2 {
            p(
                r,
                k,
                fix32::from_words(
                    (g(r, k) + integer::sar(fmul_lo32(g(r, k + 2), dt), 8)).lo_bits(),
                    0,
                ),
            );
            k += 1;
        }
        let index = g(r, 4);
        if index.hi_bits() != 0 || index.lo_bits() >= 10 {
            return n(-1);
        }
        color(at(r, 12), tuning, index.lo_bits(), g(b, 6), true);
        let mut next = index + n(1);
        if next == n(10) {
            next = n(0);
        }
        p(r, 4, next);
        j += 1;
    }
    if g(b, 16) > n(25600) && g(b, 15) > n(25600) {
        let status = retire(ring(b, 0), 34, 0, quads, lines);
        if status != n(0) {
            return status;
        }
    }
    n(0)
}
