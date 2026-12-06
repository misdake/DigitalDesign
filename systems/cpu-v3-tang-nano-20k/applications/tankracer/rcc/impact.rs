//! Synchronous impact-ring generation and animation, sharing the world's RNG.
use crate::dsl_rt::*;
use crate::{attitude, collision, effect_pool, integer, random, trig_lookup};
pub struct Particle {
    pub distance: Buf<i16, 2>,
    pub speed: Buf<u16, 4>,
    pub pitch: Buf<u16, 4>,
    pub yaw: Buf<u16, 4>,
    pub line: fix32,
    pub colors: Buf<u16, 4>,
    direction: Buf<u16, 6>,
    has_direction: bool,
}
pub struct Batch {
    pub particles: Buf<Particle, 10>,
    pub kind: fix32,
    pub corner: fix32,
    pub owner: fix32,
    pub active: bool,
    pub age: fix32,
    pub frame: fix32,
}
pub struct State {
    pub batches: Array<Batch>,
    // 65535 uses resident rows. A banked stage selects DSEG2 for the complete
    // operation; Vehicle/Context views must stay resident outside that window.
    pub page: u16,
    pub next: fix32,
    // Optional low-memory presentation rows. Each row contains a meshlet
    // index, a frozen Q12 rotation, and the current raw contact position.
    pub visuals: Ptr,
}
pub const VISUAL_WORDS: u16 = 16;
pub const NO_VISUAL: u16 = 65535;
pub struct Vehicle {
    pub entity: fix32,
    pub cooldown: Array<u16>,
    pub contacts: Array<u16>,
    pub contact_stride: u16,
    pub forward: fix32,
    pub basis: Array<u16>,
    pub has_basis: bool,
}
pub struct Context {
    pub frame: fix32,
    pub seed: Array<u16>,
    pub pool: effect_pool::Pool,
    pub sine: Array<i16>,
    pub angle: Array<i16>,
    pub forward_offset: Array<u16>,
    pub reverse_offset: Array<u16>,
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
pub fn particle_zero() -> Particle {
    Particle {
        distance: Buf::new([0; 2]),
        speed: Buf::new([0; 4]),
        pitch: Buf::new([0; 4]),
        yaw: Buf::new([0; 4]),
        line: n(0),
        colors: Buf::new([0; 4]),
        direction: Buf::new([0; 6]),
        has_direction: false,
    }
}
pub fn batch_zero() -> Batch {
    Batch {
        particles: Buf::new([
            particle_zero(),
            particle_zero(),
            particle_zero(),
            particle_zero(),
            particle_zero(),
            particle_zero(),
            particle_zero(),
            particle_zero(),
            particle_zero(),
            particle_zero(),
        ]),
        kind: n(0),
        corner: n(0),
        owner: n(-1),
        active: false,
        age: n(0),
        frame: n(0),
    }
}
fn shifted(kind: fix32) -> bool {
    return kind == n(1) || kind == n(2) || kind == n(5) || kind == n(6);
}
fn offset(v: &Vehicle, c: &Context, out: Array<u16>) {
    let mut i = 0u16;
    while i < 3 {
        p(out, i, n(0));
        i += 1;
    }
    if v.has_basis {
        let mut source = c.forward_offset;
        if v.forward < n(0) {
            source = c.reverse_offset;
        }
        collision::transform(out, v.basis, source, false);
    }
}
// Raw sine/cosine lanes. The inner and outer Q12 products are rounded separately.
fn angles(yaw: fix32, pitch: fix32, sine: Array<i16>) -> vec4 {
    let y = (yaw.lo_bits() & 65532) >> 2;
    let a = (pitch.lo_bits() & 65532) >> 2;
    let pairs = trig_lookup::quarter_pairs(sine, y, a);
    let horizontal = pairs.x();
    let vertical = pairs.y();
    vec4::new(
        n(horizontal.lo_bits() as i16),
        n(horizontal.hi_bits() as i16),
        n(vertical.lo_bits() as i16),
        n(vertical.hi_bits() as i16),
    )
}
#[inline]
fn trunc12(value: fix32) -> fix32 {
    let magnitude = value.abs() * fix32::from_words(16, 0);
    if value < fix32::zero() {
        -magnitude
    } else {
        magnitude
    }
}
fn endpoint(r: fix32, a: vec4) -> vec3 {
    let x = trunc12(-fmul_lo32(r, a.x()));
    let z = trunc12(fmul_lo32(r, a.y()));
    let y = trunc12(fmul_lo32(z, a.z()));
    let z = trunc12(fmul_lo32(z, a.w()));
    vec3::new(x, y, z)
}
// A signed 16-bit radius and Q12 factors of magnitude <= 4096 bound the
// combined projection error to 3 raw units before line-pool quantization.
fn direction(a: vec4) -> vec3 {
    let scale = fix32::from_words(256, 0);
    let cy = a.y();
    vec3::new(
        -fmul_lo32(a.x(), fix32::from_words(16, 0)),
        fmul_lo32(cy, a.z()) * scale,
        fmul_lo32(cy, a.w()) * scale,
    )
}
fn ordinary_line(handle: fix32) -> bool {
    handle.hi_bits() == 0 && handle.lo_bits() >= 2 && handle.lo_bits() < 100
}
fn cache_direction(particle: &mut Particle, a: vec4) {
    let bound = fix32::from_words(4096, 0);
    particle.has_direction = a.x().abs() <= bound && a.y().abs() <= bound
        && a.z().abs() <= bound && a.w().abs() <= bound;
    if particle.has_direction {
        vec3::store_words(particle.direction.as_array(), 0, direction(a));
    }
}
pub fn restore_direction(particle: &mut Particle, sine: Array<i16>) {
    let yaw = particle.yaw.as_array();
    let pitch = particle.pitch.as_array();
    let y = g(yaw, 0);
    let p = g(pitch, 0);
    let speed = particle.speed.as_array();
    particle.has_direction = false;
    if ordinary_line(particle.line) && y == g(yaw, 1) && p == g(pitch, 1)
        && g(speed, 0) == g(speed, 1)
    {
        cache_direction(particle, angles(y, p, sine));
    }
}
fn ordinary_coordinates(base: vec3) -> bool {
    let limit = fix32::from_words(0, 32767);
    base.x() >= -limit && base.x() <= limit
        && base.y() >= -limit && base.y() <= limit
        && base.z() >= -limit && base.z() <= limit
}
fn visual_row(state: &State, index: u16) -> Array<u16> {
    unsafe { state.visuals.add((index * VISUAL_WORDS) as i16).as_u16_array() }
}
fn orient_spray(mut row: Array<u16>, a: vec4) {
    let sy = a.x();
    let cy = a.y();
    let ss = a.z();
    let cs = a.w();
    row[1u16] = trunc12(fmul_lo32(cy, cs)).lo_bits();
    row[2u16] = trunc12(-fmul_lo32(cy, ss)).lo_bits();
    row[3u16] = (-sy).lo_bits();
    row[4u16] = ss.lo_bits();
    row[5u16] = cs.lo_bits();
    row[6u16] = 0;
    row[7u16] = trunc12(fmul_lo32(sy, cs)).lo_bits();
    row[8u16] = trunc12(-fmul_lo32(sy, ss)).lo_bits();
    row[9u16] = cy.lo_bits();
}

fn orient_scatter(mut row: Array<u16>, v: &Vehicle, a: vec4) {
    let ss = a.z();
    let cs = a.w();
    let mut axis = 0u16;
    while axis < 3 {
        let mut right = n(0);
        let mut up = n(0);
        let mut forward = n(0);
        if v.has_basis {
            right = g(v.basis, axis);
            up = g(v.basis, 3 + axis);
            forward = g(v.basis, 6 + axis);
        } else {
            if axis == 0 { right = n(4096); }
            if axis == 1 { up = n(4096); }
            if axis == 2 { forward = n(4096); }
        }
        let i = 1 + axis * 3;
        row[i] = trunc12(fmul_lo32(right, cs) - fmul_lo32(forward, ss)).lo_bits();
        row[i + 1] = up.lo_bits();
        row[i + 2] = trunc12(fmul_lo32(right, ss) + fmul_lo32(forward, cs)).lo_bits();
        axis += 1;
    }
}

pub fn select(state: &State) -> u16 {
    let saved = read_dseg_page(2);
    if state.page != 65535 && state.page != saved {
        unsafe {
            write_dseg_page(2, state.page);
        }
    }
    saved
}
// Status: 0 skipped, 1 emitted, 2 arithmetic, 3 pool, 4 invalid ring/corner/basis.
pub fn emit(
    state: &mut State,
    v: &mut Vehicle,
    corner: fix32,
    kind: fix32,
    c: &mut Context,
) -> u16 {
    let saved = select(state);
    let status = emit_selected(state, v, corner, kind, c);
    effect_pool::restore(saved);
    status
}

// With floor(65536 / divisor), the high product underestimates the
// unsigned quotient by at most one. A single correction gives the remainder.
#[inline]
fn emission_remainder(value: u16, divisor: u16, reciprocal: u16) -> u16 {
    let remainder = value - mul16(value, reciprocal) * divisor;
    if remainder >= divisor { remainder - divisor } else { remainder }
}

fn release_batch(pool: &mut effect_pool::Pool, batch: &mut Batch, clear: bool) -> bool {
    let storage: Buf<u16, 20> = Buf::new([0; 20]);
    let handles = storage.as_array();
    let mut i = 0u16;
    while i < 10 {
        fix32::store_words(handles, i * 2, batch.particles[i].line);
        i += 1;
    }
    let done = unsafe { effect_pool::release_many(pool, handles, 10) };
    if clear {
        i = 0;
        let marker = effect_pool::released();
        while i < done {
            batch.particles[i].line = marker;
            i += 1;
        }
    }
    done == 10
}

fn emit_selected(
    state: &mut State,
    v: &mut Vehicle,
    corner: fix32,
    kind: fix32,
    c: &mut Context,
) -> u16 {
    // cooldown is u32 in the source.
    let cooldown = g(v.cooldown, 0);
    if kind != n(3) && kind != n(4) && cooldown.hi_bits() == 0 && cooldown.lo_bits() < 500 {
        return 0;
    }
    if state.next.hi_bits() != 0 || state.next.lo_bits() >= 4 || kind < n(0) || kind > n(6) {
        return 4;
    }
    let mut visual = visual_row(state, state.next.lo_bits());
    let prepared = state.visuals.addr() != 0;
    let batch = &mut state.batches[state.next.lo_bits()];
    let mut i = 0u16;
    if batch.active && !release_batch(&mut c.pool, batch, false) {
        return 3;
    }
    let mut angle = n(0);
    let mut spread = 65520u16;
    let mut spread_reciprocal = 1u16;
    if kind != n(0) {
        let mut first = 2u16;
        if kind == n(1) || kind == n(3) || kind == n(5) {
            first = 0;
        }
        let mut x =
            g(v.contacts, (first + 1) * v.contact_stride) - g(v.contacts, first * v.contact_stride);
        let mut z = g(v.contacts, (first + 1) * v.contact_stride + 2)
            - g(v.contacts, first * v.contact_stride + 2);
        if v.forward < n(0) {
            x = -x;
            z = -z;
        }
        let value = attitude::angle(c.angle, x, z);
        if value == n(-1) {
            return 2;
        }
        angle = -value;
        if kind == n(3) || kind == n(4) {
            p(v.cooldown, 0, n(0));
        }
        spread = 5460;
        spread_reciprocal = 12;
        if kind == n(5) || kind == n(6) {
            spread = 9100;
            spread_reciprocal = 7;
        }
    }
    let displacement: Buf<u16, 6> = Buf::new([0; 6]);
    let off = displacement.as_array();
    if shifted(kind) {
        offset(v, c, off);
    }
    if corner.hi_bits() != 0 || corner.lo_bits() >= 4 {
        return 4;
    }
    let origin = unsafe {
        v.contacts
            .as_ptr()
            .add((corner.lo_bits() * v.contact_stride * 2) as i16)
            .as_u16_array()
    };
    let base = vec3::load_words(origin, 0) + vec3::load_words(off, 0);
    let mut template = 0u16;
    let mut spin = 0u16;
    let mut full_batch = true;
    let mut first_line = 0u16;
    let mut seed = g(c.seed, 0);
    i = 0;
    while i < 10 {
        seed = random::next(seed);
        let r0 = (seed.lo_bits() >> 4) | (seed.hi_bits() << 12);
        seed = random::next(seed);
        let r1 = (seed.lo_bits() >> 4) | (seed.hi_bits() << 12);
        if prepared && i == 0 {
            template = (r0 & 3) * 4;
            spin = (seed.hi_bits() & 240) << 8;
        }
        let speed = fix32::from_words((emission_remainder(r0, 55, 1191) + 10) << 8, 0);
        let pitch = fix32::from_words(emission_remainder(r0, spread, spread_reciprocal), 0)
            - fix32::from_words(spread >> 1, 0);
        let yaw = fix32::from_words(emission_remainder(r1, spread, spread_reciprocal), 0)
            + angle - fix32::from_words(spread >> 1, 0);
        let particle = &mut batch.particles[i];
        particle.distance[0u16] = 1000;
        particle.distance[1u16] = 1800;
        vec2::store_words(particle.speed.as_array(), 0, vec2::new(speed, speed));
        vec2::store_words(particle.pitch.as_array(), 0, vec2::new(pitch, pitch));
        vec2::store_words(particle.yaw.as_array(), 0, vec2::new(yaw, yaw));
        let green = (emission_remainder(r0, 126, 520) - 126) & 255;
        particle.colors[0u16] = 0;
        particle.colors[1u16] = 0;
        particle.colors[2u16] = 255 | (green << 8);
        particle.colors[3u16] = 0;
        let a = angles(yaw, pitch, c.sine);
        let start = base + endpoint(n(1000), a);
        let end = base + endpoint(n(1800), a);
        let colors = vec2::new(fix32::from_words(0, 256), fix32::from_words(255 | (green << 8), 0));
        particle.line = effect_pool::allocate_endpoints(&mut c.pool, first_line, start, end, colors);
        if particle.line.hi_bits() == 0 {
            // Resume at the last selected slot within this emission batch.
            first_line = particle.line.lo_bits();
        }
        particle.has_direction = false;
        if particle.line.hi_bits() != 0 || particle.line.lo_bits() >= 100 {
            full_batch = false;
        }
        if ordinary_line(particle.line) {
            cache_direction(particle, a);
        }
        i += 1;
    }
    // The emitter owns this RNG stream through the whole batch.
    p(c.seed, 0, seed);
    batch.owner = v.entity;
    batch.active = true;
    batch.corner = corner;
    batch.frame = c.frame;
    batch.age = n(0);
    batch.kind = kind;
    if prepared && !full_batch {
        visual[0u16] = NO_VISUAL;
    }
    if prepared && full_batch {
        let a = angles(angle, fix32::from_words(spin, 0), c.sine);
        if shifted(kind) {
            orient_spray(visual, a);
            template += 16;
        } else {
            orient_scatter(visual, v, a);
        }
        vec3::store_words(visual, 10, base);
        visual[0u16] = template;
    }
    state.next = state.next + n(1);
    if state.next == n(4) {
        state.next = n(0);
    }
    1
}
pub fn tick(state: &mut State, v: &mut Vehicle, dt: fix32, c: &mut Context) -> u16 {
    let saved = select(state);
    let status = tick_selected(state, v, dt, c);
    effect_pool::restore(saved);
    status
}
fn tick_selected(state: &mut State, v: &mut Vehicle, dt: fix32, c: &mut Context) -> u16 {
    p(v.cooldown, 0, g(v.cooldown, 0) + dt);
    let pool_is_mapped = c.pool.page == 65535 || c.pool.page == read_dseg_page(2);
    let mut index = 0u16;
    while index < 4 {
        let mut visual = visual_row(state, index);
        let prepared = state.visuals.addr() != 0 && visual[0u16] != NO_VISUAL;
        let batch = &mut state.batches[index];
        if batch.owner == v.entity && batch.active {
            if batch.frame == c.frame {
                return 0;
            }
            if batch.corner.hi_bits() != 0 || batch.corner.lo_bits() >= 4 {
                return 4;
            }
            let origin = unsafe {
                v.contacts
                    .as_ptr()
                    .add((batch.corner.lo_bits() * v.contact_stride * 2) as i16)
                    .as_u16_array()
            };
            let mut base = vec3::load_words(origin, 0);
            let mut fits = ordinary_coordinates(base);
            let displaced = shifted(batch.kind);
            let step_scale = fix32::from_words(256, 0);
            let mut i = 0u16;
            while i < 10 {
                let particle = &mut batch.particles[i];
                let speed = particle.speed.as_array();
                let step = (fmul_lo32(g(speed, 0), dt) * step_scale).lo_bits() as i16;
                let mut tail_step = step;
                if !particle.has_direction {
                    tail_step = (fmul_lo32(g(speed, 1), dt) * step_scale).lo_bits() as i16;
                }
                particle.distance[1u16] += tail_step;
                particle.distance[0u16] += step;
                if i == 0 && displaced {
                    if !v.has_basis {
                        return 4;
                    }
                    let displacement: Buf<u16, 6> = Buf::new([0; 6]);
                    let off = displacement.as_array();
                    offset(v, c, off);
                    base = base + vec3::load_words(off, 0);
                    fits = ordinary_coordinates(base);
                }
                let head = n(particle.distance[0u16]);
                let tail = n(particle.distance[1u16]);
                let handle = particle.line;
                let mut start = base;
                let mut end = base;
                if fits && particle.has_direction {
                    let dir = vec3::load_words(particle.direction.as_array(), 0);
                    start = start + dir * head;
                    end = end + dir * tail;
                } else {
                    let yaw = particle.yaw.as_array();
                    let pitch = particle.pitch.as_array();
                    let y = g(yaw, 0);
                    let p = g(pitch, 0);
                    let a = angles(y, p, c.sine);
                    let mut b = a;
                    if y != g(yaw, 1) || p != g(pitch, 1) {
                        b = angles(g(yaw, 1), g(pitch, 1), c.sine);
                    }
                    start = start + endpoint(head, a);
                    end = end + endpoint(tail, b);
                }
                let color = vec2::new(
                    fix32::from_words(particle.colors[0u16], (particle.colors[1u16] & 255) | 256),
                    fix32::from_words(particle.colors[2u16], particle.colors[3u16] & 255),
                );
                if pool_is_mapped && particle.has_direction {
                    effect_pool::update_mapped_endpoints(&c.pool, handle.lo_bits(), start, end, color);
                } else if effect_pool::update_endpoints(&mut c.pool, handle, start, end, color) != 0 {
                    return 3;
                }
                i += 1;
            }
            batch.age = batch.age + dt;
            if batch.age > n(60) {
                if !release_batch(&mut c.pool, batch, true) {
                    return 3;
                }
                batch.active = false;
                batch.age = n(0);
                if prepared {
                    visual[0u16] = NO_VISUAL;
                }
            } else if prepared {
                let mut age_slot = batch.age.lo_bits() >> 4;
                if age_slot > 3 {
                    age_slot = 3;
                }
                visual[0u16] = (visual[0u16] & 65532) | age_slot;
                vec3::store_words(visual, 10, base);
            }
        }
        index += 1;
    }
    0
}
