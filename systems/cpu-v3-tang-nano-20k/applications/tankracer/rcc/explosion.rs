//! Explosion sprites, smoke and contact fragments on caller-owned state.
use crate::dsl_rt::*;
use crate::{attitude, collision, integer, particle_sprite, projectile, trig_lookup};
pub struct State {
    // 21 i32: slot, timer, angular, visible, smoke timer/count, band/ring,
    // owner presence/ID, velocity XYZ, attachment XYZ, fragments enabled/count,
    // fragment time and fragment-vehicle presence/ID. Two packed UV words follow.
    pub core: Array<u16>,
    pub uv: Array<u16>,
    pub sprite: Array<u16>,
    // Ten 34-word rows: sprite[22], velocity[6], lift[2], angular[2], active/pad.
    // The first pad tags the compact smoke bank for emitter bombs.
    pub smoke: Array<u16>,
    // Fifteen 18-word rows: position[6], velocity[6], size[2], angular[2], rotation/pad.
    pub fragments: Array<u16>,
}
pub struct Context {
    // Main/smoke material, small flag, packed damping and map-fog flag (i32).
    pub resources: Array<u16>,
    pub seed: Array<u16>,
    pub sine: Array<i16>,
}
pub struct Frame {
    pub dt: fix32,
    pub origin: Array<u16>,
    pub has_owner_pose: bool,
    pub owner_basis: Array<u16>,
    pub owner_position: Array<u16>,
}
pub struct Contact {
    pub owner: fix32,
    pub vehicle_velocity: Array<u16>,
    pub local_point: Array<u16>,
    pub world_point: Array<u16>,
    pub velocity: Array<u16>,
    pub kind: u16,
    pub spin: fix32,
    pub has_body: bool,
    pub radius: i16,
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
fn at(data: Array<u16>, offset: u16) -> Array<u16> {
    unsafe { data.as_ptr().add(offset as i16).as_u16_array() }
}
fn g(data: Array<u16>, i: u16) -> fix32 {
    attitude::get(data, i)
}
fn p(data: Array<u16>, i: u16, value: fix32) {
    attitude::put(data, i, value)
}
pub fn view(data: Array<u16>) -> State {
    State {
        core: data,
        uv: at(data, 42),
        sprite: at(data, 44),
        smoke: at(data, 66),
        fragments: at(data, 406),
    }
}
pub fn initialize(state: &State, origin: Array<u16>, first: fix32, ctx: &Context) {
    let mut sprite = state.sprite;
    vec3::store_words(sprite, 2, vec3::load_words(origin, 0));
    fix32::store_words(state.core, 32, fix32::from_words(first.lo_bits() & 1, 0));
    sprite[16u16] = 0;
    sprite[17u16] = 7967;
    let draw = projectile::random_word(ctx.seed);
    // The Q16 coefficient is rounded down by less than one raw unit.
    // Times 55..94 this cannot cross the smallest remainder of 32/1000.
    let spin = fix32::from_words(draw % 40 + 55, 0) * fix32::from_words(38797, 46);
    fix32::store_words(state.core, 4, spin);
    sprite[20u16] = first.lo_bits() * 182;
    let size = if fix32::load_words(ctx.resources, 4) == fix32::zero() { 3000 } else { 2000 };
    let extent = fix32::from_words(size, 0);
    vec2::store_words(sprite, 12, vec2::new(extent, extent));
    fix32::store_words(sprite, 10, fix32::from_words(65530, 65535));
    sprite[18u16] = 32896;
    sprite[19u16] = (sprite[19u16] & 65280) | 128;
    fix32::store_words(sprite, 8, fix32::from_words(1, 0));
    fix32::store_words(sprite, 0, fix32::load_words(ctx.resources, 0));
}
pub fn finish_spawn(state: &State) {
    p(state.core, 3, n(1));
    p(state.core, 6, n(-1));
    p(state.core, 7, n(-1));
}
pub fn contact(state: &State, hit: &Contact, ctx: &Context) -> fix32 {
    let core = state.core;
    p(core, 8, n(1));
    p(core, 9, hit.owner);
    p(core, 10, integer::sar(g(hit.vehicle_velocity, 2), 6));
    let attachment = at(core, 26);
    let mut i = 0u16;
    while i < 3 {
        p(attachment, i, g(hit.local_point, i));
        i += 1;
    }
    collision::normalize(attachment);
    if !hit.has_body {
        return n(-4);
    }
    i = 0;
    while i < 3 {
        p(
            attachment,
            i,
            integer::sar(fmul_lo32(n(hit.radius), g(attachment, i)), 9),
        );
        i += 1;
    }
    let mut count = 0u16;
    if hit.kind == 1 {
        count = 15;
    } else if g(core, 16) != n(0) {
        if hit.kind == 2 {
            count = 11;
        } else if hit.kind == 0 || hit.kind == 3 {
            count = 7;
        }
    }
    if count == 0 {
        return n(0);
    }
    let mut a = projectile::random_word(ctx.seed);
    let mut b = projectile::random_word(ctx.seed);
    if hit.spin >= n(1) {
        return n(0);
    }
    p(core, 17, fix32::from_words(count, 0));
    p(core, 19, n(1));
    p(core, 20, hit.owner);
    let mut uv = state.uv;
    let u = a % 111;
    let v = b % 111;
    uv[0u16] = u | (v << 8);
    uv[1u16] = (u + 16) | ((v + 16) << 8);
    // The source supplies the same horizontal shot velocity to every fragment.
    let horizontal: Buf<u16, 6> = Buf::new([0; 6]);
    let base = horizontal.as_array();
    fix32::store_words(base, 0, fix32::load_words(hit.velocity, 0));
    fix32::store_words(base, 4, fix32::load_words(hit.velocity, 4));
    collision::normalize(base);
    let x = fix32::load_words(base, 0);
    let z = fix32::load_words(base, 4);
    let speed = fix32::from_words(12000, 0);
    let q12 = fix32::from_words(16, 0);
    let origin = vec3::load_words(hit.world_point, 0);
    i = 0;
    while i < count {
        let mut row = at(state.fragments, i * 18);
        let spread = fix32::from_words(a % 2500, 0) - fix32::from_words(1250, 0);
        let lift = fix32::from_words(b % 30, 0) - fix32::from_words(15, 0);
        vec3::store_words(row, 0, origin);
        fix32::store_words(row, 6, fmul_lo32(spread + x, speed) * q12);
        fix32::store_words(row, 8, fmul_lo32(lift, fix32::from_words(256, 0)));
        fix32::store_words(row, 10, fmul_lo32(z - spread, speed) * q12);
        row[12u16] = 175;
        row[13u16] = 175;
        let mut angular = fix32::from_words(16364, 1);
        if a & 1 == 0 {
            angular = -angular;
        }
        fix32::store_words(row, 14, angular);
        a = projectile::random_word(ctx.seed);
        b = projectile::random_word(ctx.seed);
        i += 1;
    }
    n(0)
}
pub fn tick_fragments(state: &State, dt: fix32, ctx: &Context) {
    let count = g(state.core, 17).lo_bits();
    if count == 0 {
        return;
    }
    let time = g(state.core, 18) + dt;
    p(state.core, 18, time);
    let wave =
        integer::sar(trig_lookup::index(ctx.sine, (time.lo_bits() & 255) << 6), 6).lo_bits() as i16;
    let scale = fix32::from_words(256, 0);
    let vector_dt = integer::fits_i16(dt);
    let step = fix32::from_words(0, dt.lo_bits());
    let gravity = fmul_lo32(dt, fix32::from_words(4, 0));
    let spin_step = fmul_lo32(dt, fix32::from_words(64, 0));
    let mut i = 0u16;
    while i < count {
        let mut row = at(state.fragments, i * 18);
        if vector_dt {
            // A signed 16-bit dt in the high half keeps the same low 32
            // product bits in VMULS. Apply the signed shift after that wrap.
            let motion = vec3::load_words(row, 6) * step;
            vec3::store_words(row, 0, vec3::load_words(row, 0) + motion * scale);
        } else {
            let mut word = 0u16;
            while word < 6 {
                let velocity = fix32::load_words(row, word + 6);
                let position = fix32::load_words(row, word);
                fix32::store_words(row, word, position + fmul_lo32(velocity, dt) * scale);
                word += 2;
            }
        }
        fix32::store_words(row, 8, fix32::load_words(row, 8) - gravity);
        let omega = fix32::load_words(row, 14);
        row[16u16] = row[16u16] + (fmul_lo32(dt, omega) * scale).lo_bits();
        let spin = if omega < fix32::from_words(1, 0) {
            -spin_step
        } else {
            spin_step
        };
        fix32::store_words(row, 14, omega - spin);
        let mut width = (row[12u16] as i16) + wave;
        let mut height = 350i16 - width;
        if width < 30 {
            width = 30;
        } else if width > 350 {
            width = 350;
        }
        if height < 30 {
            height = 30;
        } else if height > 350 {
            height = 350;
        }
        row[12u16] = width as u16;
        row[13u16] = height as u16;
        i += 1;
    }
}
// True retires before motion, shared blast work or smoke/RNG consumption.
pub fn begin_tick(state: &State, frame: &Frame, ctx: &Context) -> bool {
    let dt = frame.dt;
    tick_fragments(state, dt, ctx);
    let timer = g(state.core, 1) + dt;
    p(state.core, 1, timer);
    let s = state.sprite;
    if timer > n(30) {
        p(state.core, 1, n(0));
        if particle_sprite::uv(s, 0) < 95 {
            particle_sprite::put_uv(s, 0, particle_sprite::uv(s, 0) + 32);
            particle_sprite::put_uv(s, 2, particle_sprite::uv(s, 2) + 32);
        } else if particle_sprite::uv(s, 1) < 95 {
            particle_sprite::put_uv(s, 0, 0);
            particle_sprite::put_uv(s, 1, particle_sprite::uv(s, 1) + 32);
            particle_sprite::put_uv(s, 2, 31);
            particle_sprite::put_uv(s, 3, particle_sprite::uv(s, 3) + 32);
        } else {
            p(state.core, 3, n(0));
            if !smoke_available(state.smoke) {
                return true;
            }
        }
    }
    let omega = g(state.core, 2) - dt;
    p(state.core, 2, omega);
    let mut sprite = s;
    let scale = fix32::from_words(256, 0);
    sprite[20u16] += (fmul_lo32(dt, omega) * scale).lo_bits();
    if integer::fits_i16(dt) {
        let motion = vec3::load_words(state.core, 20) * fix32::from_words(0, dt.lo_bits());
        vec3::store_words(s, 2, vec3::load_words(s, 2) + motion * scale);
    } else {
        let mut i = 0u16;
        while i < 3 {
            p(
                s,
                1 + i,
                g(s, 1 + i) + fmul_lo32(g(state.core, 10 + i), dt) * scale,
            );
            i += 1;
        }
    }
    let packed = g(ctx.resources, 3);
    let mut i = 0u16;
    while i < 3 {
        if i != 1 {
            p(
                state.core,
                10 + i,
                integer::decay(
                    integer::rate_step(g(state.core, 10 + i), n(packed.lo_bits() as i16), dt),
                    packed.hi_bits() >> 8,
                    dt,
                ),
            );
        }
        i += 1;
    }
    false
}
// Shared band/ring updates belong between begin_tick and finish_tick.
pub fn finish_tick(state: &State, frame: &Frame, ctx: &Context) {
    let count = fix32::load_words(state.core, 10).lo_bits();
    if count < 10 {
        spawn_smoke(state, frame, ctx, count);
    }
    if count == 0 && !smoke_available(state.smoke) {
        return;
    }
    update_puffs(state.smoke, frame.dt);
}

const BOMBER_SMOKE: u16 = 33;

pub fn mark_bomber(state: &State) {
    let mut smoke = state.smoke;
    smoke[BOMBER_SMOKE] = 1;
}

#[inline]
pub fn smoke_end(smoke: Array<u16>) -> u16 {
    if !crate::LIVE_RACE_EFFECTS { return 10 * 34; }
    if smoke[BOMBER_SMOKE] != 0 { 3 * 34 } else { 4 * 34 }
}

fn smoke_available(smoke: Array<u16>) -> bool {
    let mut offset = 32u16;
    let end = smoke_end(smoke);
    while offset < end {
        if smoke[offset] != 0 {
            return true;
        }
        offset += 34;
    }
    false
}

fn update_puffs(smoke: Array<u16>, dt: fix32) {
    let scale = fix32::from_words(256, 0);
    let vector_dt = integer::fits_i16(dt);
    let step = fix32::from_words(0, dt.lo_bits());
    let growth = dt * fix32::from_words(32768, 0);
    let gravity = fmul_lo32(dt, fix32::from_words(8, 0));
    let spin_step = fmul_lo32(dt, fix32::from_words(2, 0));
    let fade = dt * fix32::from_words(4096, 0);
    let mut offset = 0u16;
    let end = smoke_end(smoke);
    while offset < end {
        let mut puff = at(smoke, offset);
        offset += 34;
        if puff[32u16] != 0 {
            let lift = fix32::load_words(puff, 28);
            if vector_dt {
                let zero = fix32::zero();
                let speed = vec3::load_words(puff, 22) + vec3::new(zero, lift, zero);
                let motion = speed * step;
                vec3::store_words(puff, 2, vec3::load_words(puff, 2) + motion * scale);
            } else {
                let mut word = 0u16;
                while word < 6 {
                    let mut speed = fix32::load_words(puff, 22 + word);
                    if word == 2 {
                        speed = speed + lift;
                    }
                    let position = fix32::load_words(puff, 2 + word);
                    fix32::store_words(puff, 2 + word, position + fmul_lo32(speed, dt) * scale);
                    word += 2;
                }
            }
            if lift != fix32::zero() {
                let next = lift - gravity;
                fix32::store_words(
                    puff,
                    28,
                    if next < fix32::zero() {
                        fix32::zero()
                    } else {
                        next
                    },
                );
            }
            vec2::store_words(puff, 12, vec2::load_words(puff, 12) + vec2::new(growth, growth));
            let omega = fix32::load_words(puff, 30);
            puff[20u16] += fmul_shr8(dt, omega).lo_bits();
            let spin = if omega < fix32::from_words(1, 0) {
                -spin_step
            } else {
                spin_step
            };
            fix32::store_words(puff, 30, omega - spin);
            let rg = puff[18u16];
            let red = rg & 255;
            if fade < fix32::from_words(red, 0) {
                let rest = fade.lo_bits();
                particle_sprite::rgb(
                    puff,
                    red - rest,
                    (rg >> 8) - rest,
                    (puff[19u16] & 255) - rest,
                );
            } else {
                puff[32u16] = 0;
            }
        }
    }
}

fn spawn_smoke(state: &State, frame: &Frame, ctx: &Context, count: u16) {
    let core = state.core;
    let timer = fix32::load_words(core, 8) + frame.dt;
    fix32::store_words(core, 8, timer);
    let attached = fix32::load_words(core, 16) != fix32::zero();
    let interval = fix32::from_words(if attached { 65 } else { 97 }, 0);
    if timer < interval {
        return;
    }
    let a = projectile::random_word(ctx.seed);
    let b = projectile::random_word(ctx.seed);
    fix32::store_words(core, 8, fix32::zero());
    fix32::store_words(core, 10, fix32::from_words(count + 1, 0));
    // Advance all ten timer/RNG events. Keep the first and last in both
    // sets, so the smoke tail terminates on its original simulation tick.
    let mut slot = count;
    if crate::LIVE_RACE_EFFECTS {
        if state.smoke[BOMBER_SMOKE] != 0 {
            if count != 0 && count != 4 && count != 9 { return; }
            slot = count >> 2;
        } else {
            if count % 3 != 0 { return; }
            slot = count / 3;
        }
    }
    let mut puff = at(state.smoke, slot * 34);
    let position = if !attached {
        let origin = vec3::load_words(frame.origin, 0);
        vec3::new(origin.x(), origin.y() - fix32::from_words(1024, 0), origin.z())
    } else if frame.has_owner_pose {
        let offset: Buf<u16, 6> = Buf::new([0; 6]);
        collision::transform(offset.as_array(), frame.owner_basis, at(core, 26), false);
        vec3::load_words(offset.as_array(), 0) + vec3::load_words(frame.owner_position, 0)
    } else {
        vec3::load_words(frame.origin, 0)
    };
    vec3::store_words(puff, 2, position);
    fix32::store_words(puff, 0, fix32::load_words(ctx.resources, 2));
    puff[16u16] = 0;
    puff[17u16] = 16191;
    fix32::store_words(puff, 8, fix32::from_words(1, 0));
    let size = fix32::from_words(300, 0);
    vec2::store_words(puff, 12, vec2::new(size, size));
    fix32::store_words(puff, 10, fix32::from_words(65520, 65535));
    puff[18u16] = 32896;
    puff[19u16] = (puff[19u16] & 65280) | 128;
    puff[20u16] = 0;
    let x = integer::from_i16(((a & 1) as i16 - 1) << 7);
    let y = fix32::from_words((a % 3 + 2) * 192, 0);
    let z = integer::from_i16(((b & 1) as i16 - 1) << 7);
    vec3::store_words(puff, 22, vec3::new(x, y, z));
    let turn = (((b % 360) as i16 - 180) * 182) >> 2;
    fix32::store_words(puff, 30, integer::from_i16(turn));
    puff[32u16] = 1;
    if !attached {
        fix32::store_words(puff, 28, fix32::from_words(1536, 0));
    }
}
// Public ordinary-explosion kernel: nonempty shared blast references require
// the scene's middle stage and preserve the original -5 failure prefix.
pub fn tick(state: &State, frame: &Frame, ctx: &Context) -> fix32 {
    if begin_tick(state, frame, ctx) {
        return n(1);
    }
    if g(state.core, 6) != n(-1) || g(state.core, 7) != n(-1) {
        return n(-5);
    }
    finish_tick(state, frame, ctx);
    n(0)
}
