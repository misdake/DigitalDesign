//! Deterministic fifteen-slot trail bank; emission uses its own fixed sequence.
use crate::dsl_rt::*;
use crate::{attitude, collision, integer, particle_sprite, projectile};

static EMISSION_NOISE: Buf<u16, 11> = Buf::new([
    48074, 62583, 14493, 46770, 58722, 10100, 51972, 35184, 42635, 8767, 23456,
]);
static EMISSION_COLOR: Buf<u16, 6> = Buf::new([128, 50, 30, 128, 50, 128]);
static EMISSION_SPREAD_MASK: Buf<u16, 6> = Buf::new([3, 7, 0, 0, 1, 0]);
static EMISSION_LIFT: Buf<u16, 6> = Buf::new([262, 786, 262, 262, 393, 262]);
static EMISSION_SIZE: Buf<u16, 6> = Buf::new([250, 400, 300, 100, 1000, 560]);
static FADE: Buf<u16, 6> = Buf::new([10, 5, 1, 10, 5, 8]);
#[inline]
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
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
fn at(v: Array<u16>, words: u16) -> Array<u16> {
    unsafe { v.as_ptr().add(words as i16).as_u16_array() }
}
pub fn emit(
    state: &projectile::State,
    pose: &projectile::Pose,
    ctx: &projectile::Context,
    dt: fix32,
) -> fix32 {
    let s = state.core;
    let age = fix32::load_words(s, 20) + dt;
    if age <= n(32) {
        fix32::store_words(s, 20, age);
        return n(0);
    }
    fix32::store_words(s, 20, fix32::zero());
    let sequence = fix32::load_words(ctx.shared.core, 0);
    if sequence.hi_bits() != 0 || sequence.lo_bits() >= 11 {
        return n(-4);
    }
    let first = EMISSION_NOISE[sequence.lo_bits()];
    let mut index = sequence.lo_bits() + 1;
    if index == 11 {
        index = 0;
    }
    let second = EMISSION_NOISE[index];
    index += 1;
    if index == 11 {
        index = 0;
    }
    p(ctx.shared.core, 0, fix32::from_words(index, 0));
    let cursor = g(s, 9);
    if cursor < n(0) || cursor >= n(15) {
        return n(-4);
    }
    let t = at(state.trails, cursor.lo_bits() * 34);
    let sprite = at(t, 10);
    let kind = g(s, 2).lo_bits();
    p(sprite, 0, g(ctx.resources.trail, kind));
    if kind == 5 {
        particle_sprite::rgb(sprite, 100, 100, 128);
    } else {
        // Authored Q12 lift magnitudes are 131 times the integer tuning.
        let lift = EMISSION_LIFT[kind] << (1 - (first & 1));
        fix32::store_words(t, 4, fix32::from_words(lift, 0));
        let color = EMISSION_COLOR[kind];
        if kind == 3 {
            let channel = first % 3;
            p(at(t, 32), 0, fix32::from_words(channel, 0));
            let a = first % color;
            let b = second % color;
            if channel == 0 {
                particle_sprite::rgb(sprite, color, a, b);
            } else if channel == 1 {
                particle_sprite::rgb(sprite, b, a, color);
            } else {
                particle_sprite::rgb(sprite, a, color, b);
            }
        } else {
            particle_sprite::rgb(sprite, color, color, color);
        }
    }
    p(sprite, 4, n(1));
    particle_sprite::rectangle(sprite, 0, 0, 63, 63);
    vec3::store_words(sprite, 2, vec3::load_words(pose.position, 0));
    if kind == 2 || kind == 4 {
        let local = if kind == 2 { ctx.resources.homing_tail } else { at(s, 54) };
        offset_emission(sprite, pose, local);
    }
    let mask = EMISSION_SPREAD_MASK[kind];
    // All spreads except the homing trail's three are powers of two.
    let from_first = if kind == 2 { first % 3 } else { first & mask };
    let from_second = if kind == 2 { second % 3 } else { second & mask };
    let x = 131i16 * from_second as i16 * (1i16 - (first % 3) as i16);
    let z = 131i16 * from_first as i16 * (1i16 - (second % 3) as i16);
    fix32::store_words(t, 2, n(x));
    fix32::store_words(t, 6, n(z));
    let size = fix32::from_words(EMISSION_SIZE[kind], 0);
    vec2::store_words(sprite, 12, vec2::new(size, size));
    let mut sprite = sprite;
    sprite[20u16] = 0;
    p(
        at(t, 8),
        0,
        integer::sar(
            fmul_lo32(fix32::from_words(first % 720, 0) - n(360), n(182)),
            2,
        ),
    );
    let mut t = t;
    t[0u16] = 1;
    let mut next = cursor.lo_bits() + 1;
    if next == 15 {
        next = 0;
    }
    p(s, 9, fix32::from_words(next, 0));
    if g(s, 8) < n(15) {
        p(s, 8, g(s, 8) + n(1));
    }
    n(0)
}
#[inline(never)]
fn offset_emission(sprite: Array<u16>, pose: &projectile::Pose, local: Array<u16>) {
    let delta: Buf<u16, 6> = Buf::new([0; 6]);
    collision::transform(delta.as_array(), pose.basis, local, false);
    let position = vec3::load_words(sprite, 2) + vec3::load_words(delta.as_array(), 0);
    vec3::store_words(sprite, 2, position);
}

fn clamp_color(sprite: Array<u16>, channel: u16, fade: u16) {
    let value = particle_sprite::color(sprite, channel);
    if value == 0 {
        return;
    }
    let mut next = 0u16;
    if value > fade {
        next = value - fade;
    }
    particle_sprite::put_color(sprite, channel, next);
}
#[inline]
pub fn monochrome(kind: u16) -> bool {
    kind != 3 && kind != 5
}

pub fn fade(state: &projectile::State, dt: fix32) -> fix32 {
    let kind = g(state.core, 2).lo_bits();
    let decrement = FADE[kind];
    let tick = dt.lo_bits();
    let shift8 = fix32::from_words(256, 0);
    // A signed 16-bit timestep in the high word makes VMULS the exact
    // wrapping integer product; the second multiply shifts it by eight.
    if monochrome(kind) && integer::fits_i16(dt) {
        return fade_ordinary(state, dt, decrement);
    }
    let slow = dt * fix32::from_words(16384, 0);
    let growth = fmul_lo32(dt, fix32::from_words(2, 0));
    let spin_step = fmul_lo32(dt, fix32::from_words(8, 0));
    let mut selected = 65535u16;
    let mut component = 0u16;
    let mut offset = 0u16;
    while offset < 510 {
        let current = offset;
        let mut t = at(state.trails, current);
        offset += 34;
        if t[0u16] == 0 {
            continue;
        }
        t[1u16] += tick;
        if (t[1u16] as i16) <= 30 {
            continue;
        }
        let sprite = at(t, 10);
        let mut value = 0u16;
        if kind == 3 {
            let channel = fix32::load_words(t, 32);
            let index = channel.lo_bits();
            let valid = channel.hi_bits() == 0 && index <= 2;
            if valid {
                selected = current;
                component = index;
                if index == 1 {
                    component = 2;
                } else if index == 2 {
                    component = 1;
                }
            }
            if selected == 65535 {
                return n(-4);
            }
            let chosen = at(state.trails, selected + 10);
            value = (particle_sprite::color(chosen, component) - decrement) & 255;
            particle_sprite::put_color(chosen, component, value);
            if value >= decrement && valid {
                if index != 2 {
                    clamp_color(sprite, 1, decrement);
                }
                if index == 1 || index == 2 {
                    clamp_color(sprite, 0, decrement);
                }
                if index != 1 {
                    clamp_color(sprite, 2, decrement);
                }
            }
        } else {
            let rg = t[28u16];
            value = ((rg & 255) - decrement) & 255;
            if value < decrement {
                t[28u16] = (rg & 65280) | value;
            } else {
                let b = t[29u16];
                t[28u16] = value | (((rg >> 8) - decrement) << 8);
                t[29u16] = (b & 65280) | ((b - decrement) & 255);
            }
        }
        if value < decrement {
            t[0u16] = 0;
            let count = g(state.core, 8).lo_bits() - 1;
            p(state.core, 8, integer::from_i16(count as i16));
            continue;
        }
        if kind == 5 {
            fix32::store_words(t, 4, fix32::load_words(t, 4) - slow);
        }
        t[1u16] = 0;
        let angular = fix32::load_words(t, 8);
        // Rotation uses only bits 23:8 of the product, regardless of overflow.
        t[30u16] += fmul_shr8(dt, angular).lo_bits();
        let x = fmul_lo32(fix32::load_words(t, 2), dt) * shift8;
        let y = fmul_lo32(fix32::load_words(t, 4), dt) * shift8;
        let z = fmul_lo32(fix32::load_words(t, 6), dt) * shift8;
        let position = vec3::load_words(sprite, 2);
        vec3::store_words(sprite, 2, position + vec3::new(x, y, z));
        if kind != 5 {
            let sizes = vec2::load_words(sprite, 12);
            vec2::store_words(sprite, 12, sizes + vec2::new(growth, growth));
        }
        let spin = if angular <= fix32::zero() { -spin_step } else { spin_step };
        fix32::store_words(t, 8, angular - spin);
    }
    n(0)
}

// Ordinary trails use the same decrement on all three color channels and
// never integrate vertical acceleration. The less common kinds share the
// original loop because they can update another slot or change velocity.
#[inline(never)]
fn fade_ordinary(state: &projectile::State, dt: fix32, decrement: u16) -> fix32 {
    let elapsed = dt.lo_bits();
    let scaled_dt = fix32::from_words(0, dt.lo_bits());
    let shift8 = fix32::from_words(256, 0);
    let growth = fmul_lo32(dt, fix32::from_words(2, 0));
    let spin_step = fmul_lo32(dt, fix32::from_words(8, 0));
    let mut offset = 0u16;
    while offset < 510 {
        let mut trail = at(state.trails, offset);
        offset += 34;
        if trail[0u16] == 0 {
            continue;
        }
        let time = trail[1u16] + elapsed;
        if (time as i16) <= 30 {
            trail[1u16] = time;
            continue;
        }
        let rg = trail[28u16];
        let red = ((rg & 255) - decrement) & 255;
        if red < decrement {
            trail[28u16] = (rg & 65280) | red;
            trail[1u16] = time;
            trail[0u16] = 0;
            let count = fix32::load_words(state.core, 16).lo_bits() - 1;
            fix32::store_words(state.core, 16, n(count as i16));
            continue;
        }
        // Ordinary live trails are monochrome squares. Keep one intensity
        // and one extent until the renderer actually needs a full sprite.
        if crate::LIVE_RACE_EFFECTS {
            trail[28u16] = red;
        } else {
            let b = trail[29u16];
            trail[28u16] = red | (((rg >> 8) - decrement) << 8);
            trail[29u16] = (b & 65280) | ((b - decrement) & 255);
        }
        trail[1u16] = 0;
        let angular = fix32::load_words(trail, 8);
        trail[30u16] += fmul_shr8(dt, angular).lo_bits();

        let velocity = vec3::load_words(trail, 2);
        let step = (velocity * scaled_dt) * shift8;
        vec3::store_words(trail, 12, vec3::load_words(trail, 12) + step);
        if crate::LIVE_RACE_EFFECTS {
            // At most 30 fades of 50 ms, starting at no more than 1000.
            trail[22u16] += elapsed * 2;
        } else {
            let sizes = vec2::load_words(trail, 22);
            vec2::store_words(trail, 22, sizes + vec2::new(growth, growth));
        }
        let spin = if angular <= fix32::zero() { -spin_step } else { spin_step };
        fix32::store_words(trail, 8, angular - spin);
    }
    n(0)
}
