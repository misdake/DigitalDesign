//! Drive/powertrain scalar stages. Raw i32 pairs; no fixed-point `*` operator.
//! State: velocity0..3 angular3..6 track6 boost_target7 engine8 slip9
//! was_active10 gear11 lateral12 acceleration13..15 load15.
//! Config: Drive0..49, gear limits49..54 offsets54..59 gains59..69,
//! engine/boost approach/decay damping69..78, surfaces78..258 (18 slots each).
//! Frame: dt0 mode1 player2 active3 launch4 materials5..7 kinds7..11
//! contact_y11..15 airborne15 boost_charge16 boost_power17 extra_drive18
//! throttle19 brake20 steering21 action_flags22 alternate23 alt_lateral24 alt_rotation25.
//! Config0..20: rpm,power,turn,initial_power,power_mul,brakes,turn_gain,
//! hill_gain,understeer_gain,rearweight_decel_gain,rearweight_accel_gain,
//! traction,catchup_traction,sidegrip_gain. Gains use two i32 slots.
//! Damping blocks20,23,26,29,32,35,38,41,44 are [step,fraction,shift].
//! Turbo amount47/power_mul48; each surface is drag/grip/seven slide gains.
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
fn abs(v: fix32) -> fix32 {
    if v < n(0) {
        return -v;
    }
    v
}
pub fn gain(v: fix32, c: Array<u16>, i: u16) -> fix32 {
    integer::trunc_shift(integer::mul(v, g(c, i)), g(c, i + 1).lo_bits() & 255)
}
fn average(v: fix32, c: Array<u16>, a: u16, b: u16, channel: u16) -> fix32 {
    let first = gain(v, c, a + channel);
    let second = if a == b {
        first
    } else {
        gain(v, c, b + channel)
    };
    // Preserve the wrapped addition even when the same gain supplies both sides.
    (first + second) * fix32::from_words(32768, 0)
}
// X and Z angular rates share one coefficient pair and one time step.
pub fn damp_tilt(rates: Array<u16>, c: Array<u16>, dt: fix32) {
    let amount = fmul_lo32(g(c, 38), dt);
    let shift = g(c, 40).lo_bits();
    p(rates, 0, damp_step(g(rates, 0), amount, shift, dt));
    p(rates, 2, damp_step(g(rates, 2), amount, shift, dt));
}
fn damp_step(v: fix32, amount: fix32, shift: u16, dt: fix32) -> fix32 {
    let remaining = integer::approach_zero(v, amount);
    if remaining == fix32::zero() {
        return remaining;
    }
    integer::decay(remaining, shift, dt)
}
pub fn damp(v: fix32, c: Array<u16>, i: u16, dt: fix32) -> fix32 {
    damp_step(v, fmul_lo32(g(c, i), dt), g(c, i + 2).lo_bits(), dt)
}
#[inline]
pub fn damp_force(v: fix32, force: i16, c: Array<u16>, i: u16, dt: fix32) -> fix32 {
    damp_step(v, fmul_lo32(n(force), dt), g(c, i + 2).lo_bits(), dt)
}
fn approach(v: fix32, target: fix32, c: Array<u16>, i: u16, dt: fix32) -> fix32 {
    let scaled = n(((g(c, i + 1).lo_bits() * dt.lo_bits()) & 255) as i16);
    let force = n(integer::mul(g(c, i), dt).lo_bits() as i16);
    let remaining = integer::rate_step(v - target, force, n(1));
    if remaining == n(0) {
        return target;
    }
    let mut result =
        remaining - integer::trunc_shift(integer::mul(remaining, scaled), g(c, i + 2).lo_bits());
    if (remaining < n(0) && result > n(0)) || (remaining > n(0) && result < n(0)) {
        result = n(0);
    }
    result + target
}
fn gears(s: Array<u16>, c: Array<u16>, dt: fix32) -> bool {
    let mut remaining = abs(g(s, 6));
    let mut gear = 0u16;
    let mut count = n(0);
    if remaining > g(c, 49) {
        let mut more = true;
        while more {
            remaining = remaining - g(c, 49 + gear);
            if gear < 4 {
                gear += 1;
            }
            count = count + n(1);
            if count > fix32::from_words(0, 1) {
                return false;
            }
            more = remaining > g(c, 49 + gear);
        }
    }
    p(s, 11, n(gear as i16));
    let target = remaining + g(c, 54 + gear);
    p(s, 8, target + damp(g(s, 8) - target, c, 69, dt));
    true
}
/// 0 success, 1 missing surface, 2 invalid weather, 3 gear limit.
// Preserve the original damping, hill roll, track decay and launch order.
fn damping_step(s: Array<u16>, c: Array<u16>, f: Array<u16>) -> u16 {
    let ma = fix32::load_words(f, 10);
    let mb = fix32::load_words(f, 12);
    if ma < fix32::zero()
        || ma >= fix32::from_words(10, 0)
        || mb < fix32::zero()
        || mb >= fix32::from_words(10, 0)
    {
        return 1;
    }
    let a = 78 + ma.lo_bits() * 18;
    let b = 78 + mb.lo_bits() * 18;
    let dt = fix32::load_words(f, 0);
    let old_x = fix32::load_words(s, 0);
    let old_z = fix32::load_words(s, 4);
    let airborne = fix32::load_words(f, 30);
    let flags = fix32::load_words(f, 44).lo_bits();
    let player = fix32::load_words(f, 4) != fix32::zero();
    let alternate = fix32::load_words(f, 46) != fix32::zero();
    let active = fix32::load_words(f, 6) != fix32::zero();
    let throttle = fix32::load_words(f, 38);
    let brake = fix32::load_words(f, 40);
    let mode = fix32::load_words(f, 2);
    let mut lateral = fix32::zero();
    if player && alternate {
        lateral = integer::sar(
            integer::mul(fix32::load_words(c, 82), fix32::load_words(f, 48)),
            g(c, a + 5).lo_bits() & 255,
        );
    } else {
        let mut slide = 0u16;
        if player && flags & 3 != 0 {
            if flags & 56 == 0 {
                return 2;
            }
            slide = 4;
            if flags & 1 != 0 {
                slide = 1;
            }
            if flags & 8 == 0 {
                if flags & 16 != 0 {
                    slide += 1;
                } else {
                    slide += 2;
                }
            }
        }
        lateral = average(fix32::load_words(c, 82), c, a, b, 4 + slide * 2);
    }
    let force = integer::trunc_shift(
        integer::mul(
            integer::mul(lateral, fix32::load_words(c, 36)),
            fix32::load_words(s, 30),
        ),
        fix32::load_words(c, 38).lo_bits() & 255,
    );
    p(s, 0, damp_force(old_x, force.lo_bits() as i16, c, 41, dt));
    p(
        s,
        1,
        integer::rate_step(fix32::load_words(s, 2), fix32::load_words(c, 64), dt),
    );
    let force = average(fix32::load_words(c, 40), c, a, b, 0);
    p(
        s,
        2,
        damp_force(fix32::load_words(s, 4), force.lo_bits() as i16, c, 20, dt),
    );
    damp_tilt(unsafe { s.as_ptr().add(6).as_u16_array() }, c, dt);
    let mut descriptor = 35u16;
    let force = if alternate {
        descriptor = 20;
        gain(fix32::load_words(f, 50), c, a + 2)
    } else {
        average(fix32::load_words(c, 70), c, a, b, 2)
    };
    let force = integer::trunc_shift(integer::mul(fix32::from_words(4, 0) - airborne, force), 2);
    p(
        s,
        4,
        damp_force(
            fix32::load_words(s, 8),
            force.lo_bits() as i16,
            c,
            descriptor,
            dt,
        ),
    );
    p(s, 12, fix32::load_words(s, 0));
    if active && throttle == fix32::zero() && brake == fix32::zero() {
        let difference = fix32::load_words(f, 24) + fix32::load_words(f, 28)
            - fix32::load_words(f, 22)
            - fix32::load_words(f, 26);
        p(s, 2, fix32::load_words(s, 4) + gain(difference, c, 8));
    }
    descriptor = 23;
    if airborne == fix32::from_words(4, 0) {
        descriptor = 26;
    } else {
        if fix32::load_words(s, 18) != fix32::zero() {
            descriptor = 29;
        }
    }
    p(
        s,
        6,
        integer::decay(fix32::load_words(s, 12), g(c, descriptor + 2).lo_bits(), dt),
    );
    let mut active_word = fix32::zero();
    if active {
        active_word = fix32::from_words(1, 0);
    }
    if fix32::load_words(s, 20) != active_word {
        p(s, 10, active_word);
        if active && fix32::load_words(f, 8) != fix32::zero() {
            let launch = fix32::from_words(52344, 4);
            p(s, 6, launch);
            p(s, 7, launch);
            p(s, 2, fix32::from_words(19687, 0));
        }
    }
    0
}
// Catchup/boost, gear selection and drive/brake cap commit before traction.
fn engine_step(s: Array<u16>, c: Array<u16>, f: Array<u16>) -> u16 {
    let a = 78 + fix32::load_words(f, 10).lo_bits() * 18;
    let b = 78 + fix32::load_words(f, 12).lo_bits() * 18;
    let dt = fix32::load_words(f, 0);
    let airborne = fix32::load_words(f, 30);
    let throttle = fix32::load_words(f, 38);
    let brake = fix32::load_words(f, 40);
    let boost = fix32::load_words(s, 14);
    if boost != fix32::zero() {
        let track = fix32::load_words(s, 12);
        if track < boost {
            p(s, 6, approach(track, boost, c, 72, dt));
        }
        p(s, 7, damp(boost, c, 75, dt));
        let ceiling = fix32::from_words(52344, 4);
        if fix32::load_words(s, 4) < ceiling {
            p(
                s,
                2,
                (fix32::load_words(s, 4) + integer::mul(dt, fix32::from_words(512, 0))).min(ceiling),
            );
        }
    }
    let v = fix32::load_words(s, 4);
    let mut drive = fix32::load_words(s, 12);
    if (v > fix32::zero() && v > drive) || (v < fix32::zero() && -v > -drive) {
        let catchup = if boost == fix32::zero() {
            fix32::load_words(c, 34)
        } else {
            fix32::from_words(20000, 0)
        };
        let budget = average(integer::mul(catchup, dt), c, a, b, 2);
        if v > fix32::zero() {
            drive = drive + (v - drive).min(budget);
        } else {
            drive = drive - (drive - v).min(budget);
        }
    }
    p(s, 6, drive);
    if !gears(s, c, dt) {
        return 3;
    }
    let q = integer::sar(drive, 12);
    let square = integer::mul(q, q);
    let has_boost_power = fix32::load_words(f, 32) >= fix32::from_words(2501, 0);
    let power_mul = if has_boost_power {
        fix32::load_words(c, 96)
    } else {
        fix32::load_words(c, 8)
    };
    let mut cap = fix32::load_words(c, 6) - integer::mul(power_mul, square);
    if has_boost_power {
        cap = cap + fix32::load_words(f, 34);
    }
    cap = cap.max(fix32::zero()).min(fix32::load_words(c, 2));
    let mut term = integer::mul(
        integer::mul(integer::sar(cap, 8), integer::sar(throttle, 8)),
        dt,
    );
    if airborne == fix32::from_words(4, 0) {
        term = integer::mul(term, fix32::from_words(4, 0));
    }
    drive = fix32::load_words(s, 12)
        + gain(
            integer::sar(term, 15),
            c,
            59 + fix32::load_words(s, 22).lo_bits() * 2,
        );
    let mut base = fix32::zero();
    if abs(throttle) < fix32::from_words(1024, 0) {
        base = integer::mul(dt, fix32::from_words(16, 0));
    }
    let braking = integer::trunc_shift(
        integer::mul(
            integer::mul(
                integer::mul(
                    fix32::from_words(4, 0) - airborne,
                    integer::sar(fix32::load_words(c, 10), 23),
                ),
                integer::sar(brake, 8),
            ),
            dt,
        ),
        2,
    );
    if drive > fix32::zero() {
        drive = (drive - base - braking).max(fix32::zero());
    } else {
        drive = (drive + base + braking).min(fix32::zero());
    }
    p(
        s,
        6,
        drive.max(-fix32::load_words(c, 0)).min(fix32::load_words(c, 0)),
    );
    0
}
// Traction publishes slip/acceleration before the final steering mutation.
fn traction_step(s: Array<u16>, c: Array<u16>, f: Array<u16>, old_x: fix32, old_z: fix32) -> u16 {
    let a = 78 + fix32::load_words(f, 10).lo_bits() * 18;
    let b = 78 + fix32::load_words(f, 12).lo_bits() * 18;
    let dt = fix32::load_words(f, 0);
    let airborne = fix32::load_words(f, 30);
    let brake = fix32::load_words(f, 40);
    let mode = fix32::load_words(f, 2);
    let player = fix32::load_words(f, 4) != fix32::zero();
    let active = fix32::load_words(f, 6) != fix32::zero();
    let mut delta = fix32::zero();
    if airborne != fix32::from_words(4, 0) {
        delta = fix32::load_words(s, 12) - fix32::load_words(s, 4);
    }
    let mut fallback = false;
    let mut i = 0u16;
    while i < 4 {
        if g(f, 7 + i) == fix32::from_words(4, 0) {
            fallback = true;
        }
        i += 1;
    }
    let mut traction = fix32::load_words(c, 32);
    if (mode == fix32::from_words(4, 0) || mode == fix32::from_words(5, 0)) && fallback {
        traction = fix32::from_words(400, 0);
    }
    let budget = average(integer::mul(traction, dt), c, a, b, 2);
    let mut applied = delta;
    if player
        && (mode == fix32::zero()
            || mode == fix32::from_words(1, 0)
            || mode == fix32::from_words(5, 0))
        && abs(fix32::load_words(s, 4)) < fix32::from_words(37856, 4)
        && brake == fix32::zero()
        && fix32::load_words(s, 14) == fix32::zero()
        && !fallback
    {
        if delta > budget {
            applied = integer::mul(budget, fix32::from_words(2, 0));
        } else {
            if delta < -budget {
                applied = -integer::mul(budget, fix32::from_words(2, 0));
            }
        }
    } else {
        if delta > budget {
            applied = budget;
        } else {
            if delta < -budget {
                applied = -budget;
            }
        }
    }
    p(s, 9, delta - applied);
    if active {
        applied = integer::trunc_shift(
            integer::mul(
                fix32::from_words(4, 0) - airborne,
                applied + fix32::load_words(f, 36),
            ),
            2,
        );
    }
    p(s, 2, fix32::load_words(s, 4) + applied);
    p(s, 13, fix32::load_words(s, 0) - old_x);
    p(s, 14, fix32::load_words(s, 4) - old_z);
    p(s, 15, integer::trunc_shift(fix32::load_words(s, 30), 8));
    let mut term = integer::trunc_shift(
        integer::mul(fix32::load_words(f, 42), fix32::load_words(c, 4)),
        8,
    );
    term = integer::trunc_shift(
        integer::mul(
            integer::mul(term, fix32::load_words(c, 12)),
            fix32::load_words(s, 30),
        ),
        fix32::load_words(c, 14).lo_bits() & 255,
    );
    p(
        s,
        4,
        fix32::load_words(s, 8) - integer::mul(dt, term) + gain(-fix32::load_words(s, 0), c, 10),
    );
    0
}

pub fn step(s: Array<u16>, c: Array<u16>, f: Array<u16>) -> u16 {
    let old_x = g(s, 0);
    let old_z = g(s, 2);
    let status = damping_step(s, c, f);
    if status != 0 {
        return status;
    }
    let status = engine_step(s, c, f);
    if status != 0 {
        return status;
    }
    traction_step(s, c, f, old_x, old_z)
}

pub fn large(v: Array<u16>) -> bool {
    let limit = fix32::from_words(41248, 7);
    abs(g(v, 0)) > limit || abs(g(v, 2)) > limit
}
pub fn transform(src: Array<u16>, matrix: Array<u16>, dst: Array<u16>, inverse: bool, big: bool) {
    let raw_x = fix32::load_words(src, 0);
    let raw_y = fix32::load_words(src, 2);
    let raw_z = fix32::load_words(src, 4);
    let scale4 = fix32::from_words(4096, 0);
    let scale8 = fix32::from_words(256, 0);
    let x_large = raw_x > raw_z;
    let x = raw_x * if big && x_large { scale8 } else { scale4 };
    let y = raw_y * scale4;
    let z = raw_z * if big && !x_large { scale8 } else { scale4 };
    let step = if inverse { 2u16 } else { 6u16 };
    let stride = if inverse { 6u16 } else { 2u16 };
    let mut source = 0u16;
    let mut word = 0u16;
    let temporary: Buf<u16, 6> = Buf::new([0; 6]);
    let result = temporary.as_array();
    while word < 6 {
        let mut tx = fmul_lo32(fix32::load_words(matrix, source), x);
        let mut ty = fmul_lo32(fix32::load_words(matrix, source + stride), y);
        let mut tz = fmul_lo32(fix32::load_words(matrix, source + stride * 2), z);
        let mut scale = scale8;
        if big {
            scale = scale4;
            if x_large {
                tz = tz * scale4;
            } else {
                tx = tx * scale4;
            }
            ty = ty * scale4;
        }
        fix32::store_words(result, word, (tx + tz + ty) * scale);
        source += step;
        word += 2;
    }
    vec3::store_words(dst, 0, vec3::load_words(result, 0));
}
pub fn correct_yaw(s: Array<u16>, c: Array<u16>) {
    let delta = g(s, 14);
    if delta == fix32::zero() {
        return;
    }
    let mut x = g(s, 0);
    let z = g(s, 2);
    let a = abs(x);
    let b = n(0);
    let d = abs(z);
    let mut length = n(0);
    if b > a && b > d {
        length = b + integer::sar(a, 2) + integer::sar(d, 2);
    } else {
        if a >= b && a > d {
            length = a + integer::sar(b, 2) + integer::sar(d, 2);
        } else {
            length = d + integer::sar(a, 2) + integer::sar(b, 2);
        }
    }
    if length > n(0) {
        if length > fix32::from_words(0, 4) {
            let denominator = integer::sar(length, 12);
            x = integer::div(x, denominator);
        } else {
            x = integer::div(integer::mul(x, n(4096)), length);
        }
    }
    let cross = integer::sar(integer::mul(n(-4096), x), 12);
    let mut change = integer::trunc_shift(integer::mul(abs(delta), cross), 12);
    let mut index = 14u16;
    if delta < n(0) {
        index = 12;
    }
    change = gain(change, c, index);
    if delta < n(0) {
        p(s, 4, g(s, 4) - change);
    } else {
        p(s, 4, g(s, 4) + change);
    }
}
