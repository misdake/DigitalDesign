//! Damage/traction smoke; severe slip synchronously emits into the live impact pool.
use crate::dsl_rt::*;
use crate::track_effects::trunc_scale;
use crate::{attitude, collision, impact, integer, random};
pub const MASK_UNKNOWN: u16 = 32768;
const SLOT_MASK: u16 = 32767;

pub struct Input {
    pub live: Array<u16>,
    pub dt: fix32,
    pub player: bool,
    pub special: bool,
    pub velocity: Array<u16>,
    pub lateral: fix32,
    pub slip: fix32,
    pub penetration: fix32,
    pub materials: Array<u16>,
    pub contacts: Array<u16>,
    pub contact_stride: u16,
    pub corners: Array<u16>,
    pub corner_stride: u16,
    // Each pose is matrix9 and position3; the two views may be discontiguous.
    pub turret: Array<u16>,
    pub body: Array<u16>,
}
#[inline]
fn n(x: i16) -> fix32 {
    integer::from_i16(x)
}
#[inline]
fn g(v: Array<u16>, i: u16) -> fix32 {
    attitude::get(v, i)
}
#[inline]
fn p(v: Array<u16>, i: u16, x: fix32) {
    attitude::put(v, i, x);
}
#[inline]
fn at(v: Array<u16>, i: u16) -> Array<u16> {
    unsafe { v.as_ptr().add(i as i16).as_u16_array() }
}
fn abs(v: fix32) -> fix32 {
    if v < n(0) {
        return -v;
    }
    v
}
fn narrow(v: fix32) -> fix32 {
    n(v.lo_bits() as i16)
}
fn rotation(seed: Array<u16>) -> fix32 {
    let v = random::next(g(seed, 0));
    p(seed, 0, v);
    fix32::from_words((v.lo_bits() >> 4) | (v.hi_bits() << 12), 0)
}
fn velocity(row: Array<u16>, input: &Input, rising: bool) {
    let speed = vec3::load_words(input.velocity, 0);
    let shift6 = fix32::from_words(1024, 0);
    let lift = if rising { n(800) } else { fix32::zero() };
    vec3::store_words(
        row,
        6,
        vec3::new(
            trunc_scale(speed.x(), shift6),
            trunc_scale(speed.y(), shift6) + lift,
            trunc_scale(speed.z(), shift6),
        ),
    );
}
fn ordinary(row: Array<u16>, input: &Input, side: u16, life: fix32, seed: Array<u16>) -> bool {
    velocity(row, input, false);
    let mut value = narrow(life);
    p(row, 6, value);
    p(row, 8, rotation(seed));
    if value > n(2048) {
        value = n(2048);
    }
    p(row, 6, value);
    p(row, 7, n(8000));
    vec3::store_words(
        row,
        0,
        vec3::load_words(input.contacts, side * input.contact_stride * 4),
    );
    let mut direction = n(0);
    if side == 0 {
        direction = n(1);
    }
    p(row, 9, direction);
    p(row, 10, n(1));
    value > n(0)
}

// Rebuild the derived mask after a canonical row load or an inactive update.
pub fn live_mask(state: Array<u16>) -> u16 {
    let mut mask = 0u16;
    let mut slot = 0u16;
    while slot < 15 {
        let at = 32 + slot * 22;
        let high = state[at + 1] as i16;
        if high > 0 || (high == 0 && state[at] != 0) {
            mask |= 1u16 << slot;
        }
        slot += 1;
    }
    mask
}

#[inline]
fn first_slot(mut mask: u16) -> u16 {
    let mut slot = 0u16;
    if mask & 255 == 0 {
        slot = 8;
        mask >>= 8;
    }
    if mask & 15 == 0 {
        slot += 4;
        mask >>= 4;
    }
    if mask & 3 == 0 {
        slot += 2;
        mask >>= 2;
    }
    slot + ((mask & 1) == 0) as u16
}

#[inline]
fn remember(mut live: Array<u16>, slot: u16) {
    if live.as_ptr().addr() != 0 {
        live[0u16] |= 1u16 << slot;
    }
}
// Header: timer, unsigned side, force, count, damage2, sockets2, damage timers2.
// Then fifteen [position3,velocity3,life,size,rotation,direction,expanding] rows.
// All narrow fields are extended in their canonical i32 columns: 700 B total.
pub fn step(
    state: Array<u16>,
    input: &Input,
    sockets: Array<u16>,
    impacts: &mut impact::State,
    vehicle: &mut impact::Vehicle,
    c: &mut impact::Context,
) -> fix32 {
    let mut force = g(state, 2);
    if input.penetration > force {
        force = input.penetration;
    }
    if force != n(0) {
        force = integer::decay(integer::rate_step(force, n(800), input.dt), 10, input.dt);
    }
    p(state, 2, force);
    let left_damage = g(state, 4) != fix32::zero();
    let right_damage = g(state, 5) != fix32::zero();
    let dt = input.dt;
    let life_step = dt.lo_bits() << 1;
    let size_step = fmul_lo32(dt, fix32::from_words(15, 0)).lo_bits();
    let spin_step = fmul_lo32(dt, fix32::from_words(40, 0)).lo_bits();
    let drag = fix32::from_words(940, 0);
    let shift10 = fix32::from_words(64, 0);
    let shift8 = fix32::from_words(256, 0);
    let mut cache = input.live;
    let persistent = cache.as_ptr().addr() != 0;
    let mut live = MASK_UNKNOWN;
    if persistent {
        live = cache[0u16];
    }
    if live == MASK_UNKNOWN {
        live = live_mask(state);
    }
    let mut vacant = SLOT_MASK ^ live;
    let mut surviving = live;
    let mut count = 0u16;
    while live != 0 {
        let slot = first_slot(live);
        let bit = 1u16 << slot;
        live ^= bit;
        let row = at(state, 20 + slot * 22);
        count += 1;
        let life = (row[12u16] - life_step) as i16;
        p(row, 6, n(life));
        if life <= 0 {
            surviving ^= bit;
        }
        // A hidden damage puff still occupies its slot until the original
        // expiry. Traction smoke and impacts share this allocation order.
        if !crate::DRAW_DAMAGE_SMOKE && row[20u16] == 0 {
            continue;
        }
        let vx = trunc_scale(fmul_lo32(fix32::load_words(row, 6), drag), shift10);
        let vz = trunc_scale(fmul_lo32(fix32::load_words(row, 10), drag), shift10);
        let vy = fix32::load_words(row, 8) + fix32::from_words(20, 0);
        vec3::store_words(row, 6, vec3::new(vx, vy, vz));
        let displacement = if dt == fix32::from_words(50, 0) {
            crate::track_effects::displacement50(vec3::new(vx, vy, vz))
        } else {
            vec3::new(
                trunc_scale(fmul_lo32(vx, dt), shift8),
                trunc_scale(fmul_lo32(vy, dt), shift8),
                trunc_scale(fmul_lo32(vz, dt), shift8),
            )
        };
        vec3::store_words(row, 0, vec3::load_words(row, 0) + displacement);
        if g(row, 10) != fix32::zero() {
            p(row, 7, fix32::from_words(row[14u16] + size_step, 0));
        }
        let mut angle = spin_step;
        if g(row, 9) != fix32::zero() {
            angle = 0u16 - angle;
        }
        p(row, 8, fix32::from_words(row[16u16] + angle, 0));
    }
    if persistent {
        cache[0u16] = surviving;
    }
    // Vacancies come from the incoming mask. Expired rows open next tick.
    let mut damaged0 = 65535u16;
    let mut damaged1 = 65535u16;
    let mut free = 65535u16;
    if left_damage && vacant != 0 {
        damaged0 = first_slot(vacant);
        vacant ^= 1u16 << damaged0;
    }
    if right_damage && vacant != 0 {
        damaged1 = first_slot(vacant);
        vacant ^= 1u16 << damaged1;
    }
    if vacant != 0 {
        free = first_slot(vacant);
    }
    p(state, 3, fix32::from_words(count, 0));
    p(state, 0, g(state, 0) + dt);
    p(state, 8, g(state, 8) + input.dt);
    p(state, 9, g(state, 9) + input.dt);
    let mut body = 0u16;
    while body < 2 {
        let mut slot = damaged0;
        if body == 1 {
            slot = damaged1;
        }
        if slot != 65535 {
            let mut threshold = n(300);
            if g(state, 4 + body) > n(8) {
                threshold = n(150);
            }
            if g(state, 8 + body) >= threshold {
                p(state, 8 + body, n(0));
                let row = at(state, 20 + slot * 22);
                // Keep the shared race RNG in step even without a visible puff.
                let angle = rotation(c.seed);
                p(row, 6, n(2048));
                p(row, 10, n(0));
                remember(cache, slot);
                if crate::DRAW_DAMAGE_SMOKE {
                    velocity(row, input, true);
                    p(row, 8, angle);
                    p(row, 7, n(5600));
                    let socket = g(state, 6 + body);
                    if socket.hi_bits() != 0 || socket.lo_bits() >= 6 {
                        return n(-1);
                    }
                    let mut pose = input.turret;
                    if body != 0 {
                        pose = input.body;
                    }
                    collision::transform(
                        row,
                        pose,
                        at(sockets, (body * 18 + socket.lo_bits() * 3) * 2),
                        false,
                    );
                    vec3::store_words(
                        row,
                        0,
                        vec3::load_words(row, 0) + vec3::load_words(pose, 18),
                    );
                }
            } else if free == 65535 {
                free = slot;
            }
        }
        body += 1;
    }
    if free == 65535 || g(state, 0) < n(70) || (input.special && input.player) {
        return n(0);
    }
    let row = at(state, 20 + free * 22);
    let value = input.lateral;
    if (value < fix32::from_words(30536, 65535) && g(input.materials, 0) == n(1))
        || (value > fix32::from_words(35000, 0) && g(input.materials, 1) == n(1))
    {
        let mut side = 0u16;
        if value > fix32::from_words(35000, 0) {
            side = 1;
        }
        if ordinary(
            row,
            input,
            side,
            integer::trunc_shift(abs(value) - fix32::from_words(35000, 0), 5),
            c.seed,
        ) {
            remember(cache, free);
        }
        p(state, 0, n(0));
        if !input.player
            || (side == 1 && value < fix32::from_words(64465, 1))
            || (side == 0 && value > fix32::from_words(1071, 65534))
        {
            return n(0);
        }
        if collision::distance(input.velocity) < fix32::from_words(53393, 3) {
            return n(0);
        }
        let mut contact = side * 2;
        if vehicle.forward >= n(0) {
            contact += 1;
        }
        let mut kind = n(1);
        if side != 0 {
            kind = n(2);
        }
        let status = impact::emit(
            impacts,
            vehicle,
            g(input.corners, contact * input.corner_stride),
            kind,
            c,
        );
        if status < 2 {
            return n(0);
        }
        if status == 2 {
            return n(-2);
        }
        if status == 3 {
            return n(-1);
        }
        return n(-4);
    }
    let magnitude = abs(input.slip);
    if force < fix32::from_words(2305, 61) && magnitude < n(1) {
        return n(0);
    }
    let side = n(1) - g(state, 1);
    p(state, 1, side);
    if side.hi_bits() != 0 || side.lo_bits() >= 2 {
        return n(-1);
    }
    if g(input.materials, side.lo_bits()) != n(1) {
        return n(0);
    }
    let mut life = integer::sar(magnitude, 4);
    if magnitude < n(1) {
        life = integer::trunc_shift(force - fix32::from_words(2304, 61), 11);
    }
    if ordinary(row, input, side.lo_bits(), life, c.seed) {
        remember(cache, free);
    }
    p(state, 0, n(0));
    n(0)
}
