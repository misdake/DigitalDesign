//! Two shared debris banks; bank theft immediately updates the previous owner.
use crate::dsl_rt::*;
use crate::{attitude, collision, integer, random};
pub struct Owners {
    // entity, active, cooldown, previous-plane. Stride is in i32 columns.
    pub rows: Array<u16>,
    pub count: u16,
    pub stride: u16,
}
pub struct Input {
    pub dt: fix32,
    pub player: bool,
    pub position: Array<u16>,
    pub velocity: Array<u16>,
    pub has_plane: fix32,
    pub plane_distance: fix32,
    pub materials: Array<u16>,
    pub contacts: Array<u16>,
    pub contact_stride: u16,
    pub camera_position: Array<u16>,
    pub camera_forward: Array<u16>,
}
pub struct Context {
    pub kinds: Array<i16>,
    pub seed: Array<u16>,
    pub impact_accumulator: Array<u16>,
    // Sound-draw presence and value belong to the shared world, not the car.
    pub sound: Array<u16>,
}
fn n(x: i16) -> fix32 {
    integer::from_i16(x)
}
fn g(v: Array<u16>, i: u16) -> fix32 {
    attitude::get(v, i)
}
fn p(v: Array<u16>, i: u16, x: fix32) {
    attitude::put(v, i, x);
}
fn at(v: Array<u16>, i: u16) -> Array<u16> {
    unsafe { v.as_ptr().add(i as i16).as_u16_array() }
}
fn owner(o: &Owners, i: u16) -> Array<u16> {
    if o.stride == 0 {
        return unsafe { Ptr::from_addr(o.rows[i]).as_u16_array() };
    }
    at(o.rows, i * o.stride * 2)
}
fn bank(state: Array<u16>, player: bool) -> Array<u16> {
    if player {
        return at(state, 182);
    }
    state
}
fn draw(c: &Context) -> fix32 {
    let v = random::next(g(c.seed, 0));
    p(c.seed, 0, v);
    v
}
fn jitter(c: &Context, mask: u16) -> fix32 {
    let v = draw(c);
    fix32::from_words(((v.lo_bits() >> 4) | (v.hi_bits() << 12)) & mask, 0)
}
fn color(c: &Context, surface: bool, component: u16) -> fix32 {
    // A color uses the fourth LCG value. Compose four steps modulo 2^32
    // and publish the same seed as the original four calls.
    let v = fmul_lo32(g(c.seed, 0), fix32::from_words(59281, 2425))
        + fix32::from_words(21300, 43769);
    p(c.seed, 0, v);
    let mut factor = n(30);
    let mut mask = 4095u16;
    let mut shift = 8u16;
    if surface {
        mask = 16383;
        shift = 6;
        factor = n(33);
        if component == 1 {
            factor = n(18);
        } else if component == 2 {
            factor = n(10);
        }
    }
    let sample = fix32::from_words(integer::sar(v, shift).lo_bits() & mask, 0);
    fix32::from_words(
        integer::sar(
            integer::mul(fix32::from_words(65535, 0) - sample, factor),
            16,
        )
        .lo_bits()
            & 255,
        0,
    )
}
// Each 91-column bank: eight [velocity3,position3,color3,active,size] rows,
// followed by floor, owner presence, owner entity. Total 728 B.
// Vehicle borrows the active, cooldown and previous-plane columns directly.
pub fn clear(state: Array<u16>, player: bool, vehicle: Array<u16>) {
    if g(vehicle, 0) == n(0) {
        return;
    }
    let b = bank(state, player);
    let mut i = 0u16;
    while i < 8 {
        p(b, i * 11 + 9, n(0));
        i += 1;
    }
    p(b, 89, n(0));
    p(b, 90, n(0));
    p(vehicle, 0, n(0));
    p(vehicle, 1, n(0));
}
pub fn step(state: Array<u16>, owners: &Owners, own: u16, input: &Input, c: &Context) -> fix32 {
    let b = bank(state, input.player);
    if own >= owners.count {
        return n(-1);
    }
    let vehicle = owner(owners, own);
    let entity = g(vehicle, 0);
    if g(vehicle, 1) != n(0) {
        let dt = input.dt;
        let shift8 = fix32::from_words(256, 0);
        let gravity = crate::track_effects::trunc_scale(fmul_lo32(dt, n(5000)), shift8);
        let floor = g(b, 88);
        let mut active = false;
        let mut i = 0u16;
        while i < 8 {
            let row = at(b, i * 22);
            if g(row, 9) != n(0) {
                let velocity = vec3::load_words(row, 0);
                let vy = velocity.y() - gravity;
                fix32::store_words(row, 2, vy);
                let delta = if dt == fix32::from_words(50, 0) {
                    crate::track_effects::displacement50(vec3::new(velocity.x(), vy, velocity.z()))
                } else {
                    vec3::new(
                        crate::track_effects::trunc_scale(fmul_lo32(dt, velocity.x()), shift8),
                        crate::track_effects::trunc_scale(fmul_lo32(dt, vy), shift8),
                        crate::track_effects::trunc_scale(fmul_lo32(dt, velocity.z()), shift8),
                    )
                };
                let position = vec3::load_words(row, 6) + delta;
                vec3::store_words(row, 6, position);
                if position.y() < floor {
                    p(row, 9, n(0));
                } else {
                    active = true;
                }
            }
            i += 1;
        }
        if !active {
            p(b, 89, n(0));
            p(b, 90, n(0));
            p(vehicle, 1, n(0));
        }
    }
    let mut timer = g(vehicle, 2) - input.dt;
    if timer < n(0) {
        timer = n(0);
    }
    p(vehicle, 2, timer);
    let mut speed = fix32::zero();
    if input.has_plane != n(0)
        && timer == n(0)
        && (g(vehicle, 3) == n(0)
            || (g(vehicle, 1) == n(0) && g(input.velocity, 1).abs() >= fix32::from_words(36865, 1)))
    {
        speed = collision::distance(input.velocity);
    }
    if speed.hi_bits() > 1 || (speed.hi_bits() == 1 && speed.lo_bits() > 36864) {
        let sound = draw(c);
        p(c.sound, 0, n(1));
        p(c.sound, 1, sound);
        let surfaces: Buf<u16, 2> = Buf::new([0; 2]);
        let mut surface = surfaces.as_array();
        let mut side = 0u16;
        while side < 2 {
            let material = g(input.materials, side);
            if material.hi_bits() != 0 || material.lo_bits() >= 16 {
                return n(-1);
            }
            if c.kinds[material.lo_bits()] == 1i16 {
                surface[side] = 1;
            }
            side += 1;
        }
        p(vehicle, 1, n(1));
        p(vehicle, 2, n(500));
        p(c.impact_accumulator, 0, g(c.impact_accumulator, 0) + n(100));
        let mut dot = n(0);
        let mut axis = 0u16;
        while axis < 3 {
            dot = dot
                + integer::mul(
                    g(input.position, axis) - integer::mul(g(input.camera_position, axis), n(8)),
                    g(input.camera_forward, axis),
                );
            axis += 1;
        }
        if input.player || dot >= n(0) {
            if g(b, 89) != n(0) {
                let previous = g(b, 90);
                let mut found = false;
                let mut i = 0u16;
                while i < owners.count {
                    let row = owner(owners, i);
                    if g(row, 0) == previous {
                        p(row, 1, n(0));
                        found = true;
                        break;
                    }
                    i += 1;
                }
                if !found {
                    return n(-1);
                }
            }
            p(vehicle, 1, n(1));
            p(b, 89, n(1));
            p(b, 90, entity);
            let floor = integer::mul(input.plane_distance, n(-8));
            p(b, 88, floor);
            let position = vec3::load_words(input.position, 0);
            let velocity = vec3::load_words(input.velocity, 0);
            let vx = integer::trunc_shift(velocity.x(), 7);
            let vz = integer::trunc_shift(velocity.z(), 7);
            let negative = -velocity.y();
            let vertical = if negative < n(0) {
                -integer::sar(velocity.y(), 7)
            } else {
                integer::sar(negative, 7)
            };
            let speed_step = fix32::from_words(
                (speed.lo_bits() >> 8) | (speed.hi_bits() << 8),
                speed.hi_bits() >> 8,
            );
            let vy = speed_step + vertical;
            let mut i = 0u16;
            while i < 8 {
                let row = at(b, i * 22);
                let side = i & 1;
                let dirt = surface[side] != 0;
                let r = color(c, dirt, 0);
                let g = color(c, dirt, 1);
                let b = color(c, dirt, 2);
                vec3::store_words(row, 12, vec3::new(r, g, b));

                let contact = at(input.contacts, side * input.contact_stride * 2);
                let x = fix32::load_words(contact, 0) + jitter(c, 2047) - n(1024);
                let z = fix32::load_words(contact, 4) + jitter(c, 2047) - n(1024);
                vec3::store_words(row, 6, vec3::new(x, floor, z));
                let dx = vx + jitter(c, 2047) - n(1024) + integer::mul(x - position.x(), n(2));
                let dz = vz + jitter(c, 2047) - n(1024) + integer::mul(z - position.z(), n(2));
                let dy = jitter(c, 1023) + vy;
                vec3::store_words(row, 0, vec3::new(dx, dy, dz));
                p(row, 9, n(1));
                p(row, 10, jitter(c, 511) + n(500));
                i += 1;
            }
        }
    }
    p(vehicle, 3, input.has_plane);
    n(0)
}
