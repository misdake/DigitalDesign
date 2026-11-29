//! Deterministic fifteen-slot trail bank; emission uses its own fixed sequence.
use crate::dsl_rt::*;
use crate::{attitude, collision, integer, particle_sprite, projectile};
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
pub fn emit(
    state: &projectile::State,
    pose: &projectile::Pose,
    ctx: &projectile::Context,
    dt: fix32,
) -> fix32 {
    let s = state.core;
    p(s, 10, g(s, 10) + dt);
    if g(s, 10) <= n(32) {
        return n(0);
    }
    p(s, 10, n(0));
    let noise: Buf<u16, 11> = Buf::new([
        48074, 62583, 14493, 46770, 58722, 10100, 51972, 35184, 42635, 8767, 23456,
    ]);
    let mut sequence = g(ctx.shared.core, 0);
    if sequence.hi_bits() != 0 || sequence.lo_bits() >= 11 {
        return n(-4);
    }
    let first = noise[sequence.lo_bits()];
    let mut index = sequence.lo_bits() + 1;
    if index == 11 {
        index = 0;
    }
    let second = noise[index];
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
    let fades: Buf<i16, 6> = Buf::new([128, 50, 30, 128, 50, 128]);
    let spreads: Buf<u16, 6> = Buf::new([4, 8, 3, 1, 2, 1]);
    let lifts: Buf<u16, 6> = Buf::new([2, 6, 2, 2, 3, 2]);
    let sizes: Buf<i16, 6> = Buf::new([250, 400, 300, 100, 1000, 560]);
    p(sprite, 0, g(ctx.resources.trail, kind));
    if kind == 5 {
        particle_sprite::rgb(sprite, 100, 100, 128);
    } else {
        // All lift multipliers are at most six. The discarded .072
        // or .144 per multiplier never adds up to one raw velocity unit.
        let lift = (131 * lifts[kind]) << (1 - (first & 1));
        p(at(t, 2), 1, fix32::from_words(lift, 0));
        let color = fades[kind] as u16;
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
    let delta: Buf<u16, 6> = Buf::new([0; 6]);
    if kind == 2 {
        collision::transform(
            delta.as_array(),
            pose.basis,
            ctx.resources.homing_tail,
            false,
        );
    } else if kind == 4 {
        collision::transform(delta.as_array(), pose.basis, at(s, 54), false);
    }
    let mut i = 0u16;
    while i < 3 {
        p(sprite, 1 + i, g(pose.position, i) + g(delta.as_array(), i));
        i += 1;
    }
    let spread = spreads[kind];
    // For k in 0..=7, trunc(k * 131072 / 1000) = 131*k.
    // The direction is -1, 0 or +1 and the original division truncates.
    let x = 131i16 * (second % spread) as i16 * (1i16 - (first % 3) as i16);
    let z = 131i16 * (first % spread) as i16 * (1i16 - (second % 3) as i16);
    p(at(t, 2), 0, n(x));
    p(at(t, 2), 2, n(z));
    p(sprite, 6, integer::from_i16(sizes[kind]));
    p(sprite, 7, integer::from_i16(sizes[kind]));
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
pub fn fade(state: &projectile::State, dt: fix32) -> fix32 {
    let kind = g(state.core, 2).lo_bits();
    let fades: Buf<u16, 6> = Buf::new([10, 5, 1, 10, 5, 8]);
    let decrement = fades[kind];
    let tick = dt.lo_bits();
    let shift8 = fix32::from_words(256, 0);
    let slow = dt * fix32::from_words(16384, 0);
    let growth = fmul_lo32(dt, fix32::from_words(2, 0));
    let spin_step = fmul_lo32(dt, fix32::from_words(8, 0));
    let mut selected = 65535u16;
    let mut component = 0u16;
    let mut i = 0u16;
    while i < 15 {
        let mut t = at(state.trails, i * 34);
        if t[0u16] == 0 {
            i += 1;
            continue;
        }
        t[1u16] += tick;
        if (t[1u16] as i16) <= 30 {
            i += 1;
            continue;
        }
        let channel = if kind == 3 { g(at(t, 32), 0) } else { n(0) };
        if channel >= n(0) && channel <= n(2) {
            selected = i;
            component = channel.lo_bits();
            if component == 1 {
                component = 2;
            } else if component == 2 {
                component = 1;
            }
        }
        if selected == 65535 {
            return n(-4);
        }
        let chosen = at(state.trails, selected * 34 + 10);
        let value = (particle_sprite::color(chosen, component) - decrement) & 255;
        particle_sprite::put_color(chosen, component, value);
        if value < decrement {
            t[0u16] = 0;
            let count = g(state.core, 8).lo_bits() - 1;
            p(state.core, 8, integer::from_i16(count as i16));
            i += 1;
            continue;
        }
        let sprite = at(t, 10);
        if kind == 5 {
            fix32::store_words(t, 4, fix32::load_words(t, 4) - slow);
        }
        if kind != 3 {
            let rg = sprite[18u16];
            particle_sprite::rgb(
                sprite,
                rg & 255,
                (rg >> 8) - decrement,
                (sprite[19u16] & 255) - decrement,
            );
        } else if channel >= n(0) && channel <= n(2) {
            if channel != n(2) {
                clamp_color(sprite, 1, decrement);
            }
            if channel == n(1) {
                clamp_color(sprite, 0, decrement);
            } else {
                if channel == n(2) {
                    clamp_color(sprite, 0, decrement);
                }
                clamp_color(sprite, 2, decrement);
            }
        }
        t[1u16] = 0;
        let angular = fix32::load_words(t, 8);
        t[30u16] += (fmul_lo32(dt, angular) * shift8).lo_bits();
        let mut word = 2u16;
        while word < 8 {
            let position = fix32::load_words(sprite, word);
            let velocity = fix32::load_words(t, word);
            fix32::store_words(sprite, word, position + fmul_lo32(velocity, dt) * shift8);
            word += 2;
        }
        if kind != 5 {
            fix32::store_words(sprite, 12, fix32::load_words(sprite, 12) + growth);
            fix32::store_words(sprite, 14, fix32::load_words(sprite, 14) + growth);
        }
        let spin = if angular <= fix32::zero() {
            -spin_step
        } else {
            spin_step
        };
        fix32::store_words(t, 8, angular - spin);
        i += 1;
    }
    n(0)
}
