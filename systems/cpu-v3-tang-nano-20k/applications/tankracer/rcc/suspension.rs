//! Four real contact springs, pre-response load and contact-dependent pivot.
//! State i32 slots: points[4][kind,gap,corner,travel,rate,output] 0..24;
//! angular24..26 tilt26..28 penetration28 travel_sum29 vertical30 vy31 y32
//! timer33 auxiliary_type34..36 cached36..38 max38 last39 load40 pivot41..44.
//! Config i32 slots: bounds0..2; positive/negative force gains2..6;
//! output/tilt gains6..10; shape shift10; positive/negative spring gains11..15;
//! damping shift15, dead step16; load base/floor/gain17..21; geometry layout21..26.
//! Every gain is [unsigned multiplier, arithmetic shift]; contact stride is 6.
use crate::dsl_rt::*;
use crate::integer;
#[inline]
fn n(v: i16) -> fix32 {
    fix32::from_words(v as u16, (v >> 15) as u16)
}
#[inline]
fn g(a: Array<u16>, i: u16) -> fix32 {
    fix32::load_words(a, i * 2)
}
#[inline]
fn p(a: Array<u16>, i: u16, v: fix32) {
    fix32::store_words(a, i * 2, v);
}
fn gain(v: fix32, c: Array<u16>, i: u16) -> fix32 {
    let word = i * 2;
    integer::sar(fmul_lo32(v, fix32::load_words(c, word)), c[word + 2])
}
fn minimum(a: fix32, b: fix32) -> fix32 {
    if a < b {
        return a;
    }
    b
}
fn maximum(a: fix32, b: fix32) -> fix32 {
    if a > b {
        return a;
    }
    b
}
fn agree(a: fix32, b: fix32) -> fix32 {
    if a > n(0) && b > n(0) {
        return minimum(a, b);
    }
    if a < n(0) && b < n(0) {
        return maximum(a, b);
    }
    n(0)
}
pub struct Response {
    pub dt: fix32,
    pub dead: fix32,
    pub airborne: fix32,
    pub penetration_shift: u16,
    min_travel: fix32,
    max_travel: fix32,
    shape_scale: fix32,
    damping_scale: fix32,
}

// A zero coefficient leaves shifts >=16 to the full integer path.
#[inline]
fn shift_scale(count: u16) -> fix32 {
    let shift = count & 31;
    if shift == 0 {
        return fix32::one();
    }
    if shift < 16 {
        return fix32::from_words(1u16 << (16 - shift), 0);
    }
    fix32::zero()
}

pub fn response(
    spring: Array<u16>,
    tuning: Array<u16>,
    frame: Array<u16>,
    position: Array<u16>,
    needs_airborne: bool,
) -> Response {
    let dt = g(frame, 0);
    let mut airborne = fix32::zero();
    if needs_airborne {
        let half = g(tuning, 1) != n(0) && g(frame, 2) == n(0);
        let mut modified = half;
        if !modified && g(tuning, 3) == n(5) {
            let x = g(position, 0);
            let z = g(position, 2);
            modified =
                x >= g(tuning, 7) && x <= g(tuning, 9) && z >= g(tuning, 8) && z <= g(tuning, 10);
        }
        if modified {
            let mut index = 13u16;
            if g(tuning, 4) != n(0) {
                index = 11;
            }
            airborne = -integer::mul(
                integer::sar(
                    integer::mul(g(tuning, index), fix32::from_words(0, 75)),
                    g(tuning, index + 1).lo_bits(),
                ),
                dt,
            );
            if half {
                airborne = integer::sar(airborne, 1);
            }
        } else {
            airborne = integer::mul(fix32::from_words(0, 0xffb5), dt);
        }
    }
    Response {
        dt,
        dead: integer::mul(g(spring, 16), dt),
        airborne,
        penetration_shift: g(tuning, 15).lo_bits(),
        min_travel: g(spring, 0),
        max_travel: g(spring, 1),
        shape_scale: shift_scale(g(spring, 10).lo_bits()),
        damping_scale: shift_scale(g(spring, 15).lo_bits()),
    }
}
pub fn contact(
    s: Array<u16>,
    at: u16,
    c: Array<u16>,
    mut force: fix32,
    response: &Response,
    auxiliary: fix32,
) -> fix32 {
    let row = at * 2;
    let pushing = force > fix32::zero();
    let allow_tilt_at_rest = auxiliary == fix32::from_words(2, 0);
    let mut rate = fix32::load_words(s, row + 8);
    if pushing {
        rate = rate + gain(force, c, 2);
    } else {
        if force < fix32::zero() {
            rate = rate + gain(force, c, 4);
        } else {
            fix32::store_words(s, row + 10, fix32::zero());
        }
    }
    let mut travel = fix32::load_words(s, row + 6);
    let shaped = if response.shape_scale == fix32::zero() {
        integer::sar(travel, c[20u16])
    } else {
        travel * response.shape_scale
    };
    let compressed = travel <= fix32::zero();
    let index = if compressed { 13 } else { 11 };
    let restoring = gain(fmul_lo32(shaped, shaped), c, index);
    let restoring = fmul_lo32(restoring, response.dt);
    if compressed {
        rate = rate + restoring;
    } else {
        rate = rate - restoring;
    }
    let previous = rate;
    let decay = fmul_lo32(previous, response.dt);
    rate = previous
        - if response.damping_scale == fix32::zero() {
            integer::sar(decay, c[30u16])
        } else {
            decay * response.damping_scale
        };
    if (previous < fix32::zero() && rate > fix32::zero())
        || (previous > fix32::zero() && rate < fix32::zero())
    {
        rate = fix32::zero();
    }
    travel = travel + rate;
    let dead = response.dead;
    if dead < travel {
        travel = travel - dead;
    } else {
        if travel < -dead {
            travel = travel + dead;
        } else {
            travel = fix32::zero();
        }
    }
    if travel < response.min_travel {
        travel = response.min_travel;
    }
    if travel > response.max_travel {
        travel = response.max_travel;
    }
    fix32::store_words(s, row + 6, travel);
    fix32::store_words(s, row + 8, rate);
    if pushing {
        force = gain(travel, c, 6);
    }
    fix32::store_words(s, row + 10, force * fix32::from_words(4, 0));
    let tilt = gain(force, c, 8);
    let corner = fix32::load_words(s, row + 4);
    if corner >= fix32::from_words(4, 0) || (tilt <= fix32::zero() && !allow_tilt_at_rest) {
        return travel;
    }
    let tilt = tilt * fix32::from_words(128, 0);
    let mut x = tilt;
    let mut z = tilt;
    if corner == fix32::zero() || corner == fix32::from_words(2, 0) {
        x = -x;
    }
    if corner < fix32::from_words(2, 0) {
        z = -z;
    }
    fix32::store_words(s, 52, fix32::load_words(s, 52) + x);
    fix32::store_words(s, 54, fix32::load_words(s, 54) + z);
    travel
}
pub fn prepare(s: Array<u16>, c: Array<u16>, events: Array<u16>) {
    let mut load = fix32::zero();
    let mut mask = 0u16;
    let mut i = 0u16;
    while i < 4 {
        let kind = g(s, i * 6);
        if kind == fix32::zero() || kind == fix32::from_words(1, 0) {
            mask |= 1u16 << i;
            let value = g(c, 17) + g(s, i * 6 + 3);
            if value > n(0) {
                load =
                    load + integer::trunc_shift(integer::mul(value, g(c, 19)), g(c, 20).lo_bits());
            }
            load = load + g(c, 18);
        }
        i += 1;
    }
    prepare_contacts(s, c, events, mask, load);
}
pub fn prepare_contacts(
    s: Array<u16>,
    c: Array<u16>,
    mut events: Array<u16>,
    mask: u16,
    load: fix32,
) {
    events[0u16] = 0;
    events[1u16] = 0;
    events[2u16] = 0;
    p(s, 40, load);
    let left = mask & 3 != 0;
    let right = mask & 12 != 0;
    let front = mask & 5 != 0;
    let rear = mask & 10 != 0;
    let mut x = n(0);
    let mut y = n(0);
    let mut z = n(0);
    if left && !right {
        x = g(c, 21);
    } else {
        if right && !left {
            x = g(c, 24);
        }
    }
    if left || right {
        y = g(c, 22);
    }
    if rear && !front {
        z = g(c, 23);
    } else {
        if front && !rear {
            z = g(c, 25);
        }
    }
    p(s, 41, x);
    p(s, 42, y);
    p(s, 43, z);
    p(s, 26, n(0));
    p(s, 27, n(0));
    p(s, 28, n(0));
    p(s, 29, n(0));
    p(s, 38, n(0));
    p(s, 39, n(0));
}
pub fn force(s: Array<u16>, response: &Response, i: u16, mut events: Array<u16>) -> fix32 {
    let at = i * 6;
    let kind = g(s, at);
    if kind == n(2) {
        events[2u16] |= 1u16 << i;
        return response.airborne;
    }
    if kind != n(0) {
        return fix32::zero();
    }
    events[2u16] |= 16u16 << i;
    let penetration = n(-75) - g(s, at + 1);
    let mut travel = g(s, at + 3) + integer::shl(penetration, response.penetration_shift);
    let maximum_travel = response.max_travel;
    if travel > maximum_travel {
        let last = integer::trunc_shift(travel - maximum_travel, response.penetration_shift);
        p(s, 39, last);
        p(s, 38, maximum(g(s, 38), last));
        travel = maximum_travel;
    }
    p(s, at + 3, travel);
    let force = integer::mul(minimum(penetration, n(400)), n(10240));
    p(s, 28, g(s, 28) + force);
    force
}
pub fn complete(s: Array<u16>, dt: fix32, mut events: Array<u16>) {
    p(s, 24, g(s, 24) - g(s, 26));
    p(s, 25, g(s, 25) - g(s, 27));
    let a = g(s, 5);
    let b = g(s, 11);
    let c0 = g(s, 17);
    let d = g(s, 23);
    p(s, 30, agree(a + c0, b + d) + agree(a + b, c0 + d));
    if g(s, 38) > n(0) {
        events[1u16] = 1;
        p(s, 30, maximum(g(s, 30), n(0)));
        if g(s, 31) < n(0) {
            p(s, 31, integer::trunc_shift(g(s, 31), 1));
        }
        p(s, 32, g(s, 32) + g(s, 39) + n(1));
    }
    if g(s, 33) > n(0) {
        p(s, 33, g(s, 33) - dt);
        events[1u16] |= 2;
    }
}

pub fn step(s: Array<u16>, c: Array<u16>, e: Array<u16>, mut events: Array<u16>) {
    let dt = g(e, 0);
    prepare(s, c, events);
    let needs_airborne = g(s, 0) == n(2) || g(s, 6) == n(2) || g(s, 12) == n(2) || g(s, 18) == n(2);
    let position: Buf<u16, 6> = Buf::new([0; 6]);
    p(position.as_array(), 0, g(e, 5));
    p(position.as_array(), 2, g(e, 6));
    let response = response(c, e, e, position.as_array(), needs_airborne);
    let mut travel_sum = fix32::zero();
    let mut i = 0u16;
    while i < 4 {
        let at = i * 6;
        let force = force(s, &response, i, events);
        let side = i / 2;
        if force <= n(0) && g(s, 36 + side) == n(0) {
            p(s, 34 + side, g(e, 16 + side));
            p(s, 36 + side, n(1));
            events[0u16] |= 1u16 << side;
        }
        travel_sum = travel_sum + contact(s, at, c, force, &response, g(s, 34 + side));
        i += 1;
    }
    p(s, 29, travel_sum);
    complete(s, dt, events);
}
