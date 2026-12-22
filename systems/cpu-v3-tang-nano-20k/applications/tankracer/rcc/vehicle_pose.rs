//! Complete part poses over caller-owned columns. Basis precedes XYZ in each pose.
use crate::dsl_rt::*;
use crate::{attitude, collision, integer, trig_lookup};

pub struct State {
    pub physical_position: Array<u16>,
    pub reference: Array<u16>,
    pub base_position: Array<u16>,
    pub body_basis: Array<u16>,
    pub body_position: Array<u16>,
    pub tracks: Array<u16>,
    pub turret: Array<u16>,
    pub gun: Array<u16>,
    pub attachments: Array<u16>,
    pub bottom_position: Array<u16>,
    // Factor, then shift, as extended byte fields.
    pub recoil: Array<u16>,
}
pub struct Environment {
    pub timer: u16,
    pub values: Array<u16>,
    pub recoil: fix32,
    pub pitch: fix32,
}
fn n(v: i16) -> fix32 {
    fix32::from_words(v as u16, (v >> 15) as u16)
}
#[inline]
fn g(v: Array<u16>, i: u16) -> fix32 {
    fix32::load_words(v, i * 2)
}
#[inline]
fn p(v: Array<u16>, i: u16, x: fix32) {
    fix32::store_words(v, i * 2, x);
}
fn at(v: Array<u16>, word: u16) -> Array<u16> {
    unsafe { v.as_ptr().add(word as i16).as_u16_array() }
}
pub fn copy_basis(out: Array<u16>, from: Array<u16>) {
    vec4::store_words(out, 0, vec4::load_words(from, 0));
    vec4::store_words(out, 8, vec4::load_words(from, 8));
    fix32::store_words(out, 16, fix32::load_words(from, 16));
}
fn copy_position(out: Array<u16>, from: Array<u16>) {
    vec3::store_words(out, 0, vec3::load_words(from, 0));
}
fn axis(basis: Array<u16>, local: Array<u16>, i: u16) -> fix32 {
    let word = i * 2;
    let dot = fmul_lo32(fix32::load_words(basis, word), fix32::load_words(local, 0))
        + fmul_lo32(
            fix32::load_words(basis, word + 6),
            fix32::load_words(local, 2),
        )
        + fmul_lo32(
            fix32::load_words(basis, word + 12),
            fix32::load_words(local, 4),
        );
    dot * fix32::from_words(16, 0)
}
// Append translation to the original wrapped Q12 transform in one pass.
pub fn translate(out: Array<u16>, basis: Array<u16>, local: Array<u16>, origin: Array<u16>) {
    let x = fix32::load_words(local, 0);
    let y = fix32::load_words(local, 2);
    let z = fix32::load_words(local, 4);
    let scale = fix32::from_words(16, 0);
    let mut word = 0u16;
    while word < 6 {
        let dot = fmul_lo32(fix32::load_words(basis, word), x)
            + fmul_lo32(fix32::load_words(basis, word + 6), y)
            + fmul_lo32(fix32::load_words(basis, word + 12), z);
        fix32::store_words(out, word, dot * scale + fix32::load_words(origin, word));
        word += 2;
    }
}
/// Copy a part's three basis columns and publish its translated position.
/// The input spans are disjoint from the destination part. Signed 16-bit
/// offsets use one vector transform with the original wrapping Q12 products.
pub fn copy_translated_basis(
    part: Array<u16>,
    basis: Array<u16>,
    local: Array<u16>,
    origin: Array<u16>,
) {
    let x = fix32::load_words(local, 0);
    let y = fix32::load_words(local, 2);
    let z = fix32::load_words(local, 4);
    let xl = x.lo_bits();
    let yl = y.lo_bits();
    let zl = z.lo_bits();
    if x.hi_bits() != ((xl as i16) >> 15) as u16
        || y.hi_bits() != ((yl as i16) >> 15) as u16
        || z.hi_bits() != ((zl as i16) >> 15) as u16
    {
        copy_basis(part, basis);
        translate(at(part, 18), part, local, origin);
        return;
    }
    let right = vec3::load_words(basis, 0);
    let up = vec3::load_words(basis, 6);
    let back = vec3::load_words(basis, 12);
    let offset = right * fix32::from_words(0, xl)
        + up * fix32::from_words(0, yl)
        + back * fix32::from_words(0, zl);
    let position = offset * fix32::from_words(16, 0) + vec3::load_words(origin, 0);
    vec3::store_words(part, 0, right);
    vec3::store_words(part, 6, up);
    vec3::store_words(part, 12, back);
    vec3::store_words(part, 18, position);
}

fn wobble(table: Array<i16>, phase: fix32) -> fix32 {
    integer::sar(
        fmul_lo32(
            trig_lookup::index(table, ((phase.lo_bits() & 511) * 128) >> 2),
            n(3),
        ),
        7,
    )
}
// Config: travel gain/shift, track length, track offsets[2], turret/gun offsets,
// attachments[2], bottom offset, gun pivot (27 i32). Environment: timer,
// ambient/session flags, phase, recoil mode, signed turret yaw, recoil/pitch,
// external kind (0 none/1 reference/2 custom) and custom matrix (18 i32).
pub fn update(
    state: &State,
    config: Array<u16>,
    travel: Array<u16>,
    input: &Environment,
    sine: Array<i16>,
    angle: Array<i16>,
) -> fix32 {
    let env = input.values;
    copy_position(state.body_position, state.physical_position);
    copy_basis(state.reference, state.body_basis);
    let mut wave = n(0);
    if input.timer != 0 {
        wave = wobble(sine, fix32::from_words(input.timer, 0));
        p(state.body_position, 1, g(state.body_position, 1) + wave);
    }
    if g(env, 1) != n(0) && g(env, 2) == n(0) {
        wave = wobble(sine, g(env, 3));
        p(state.body_position, 1, g(state.body_position, 1) + wave);
    }
    let status = update_tracks(state, config, travel, wave, sine, angle);
    if status != n(0) {
        return status;
    }
    update_armament(state, config, input, sine);
    if !crate::LIVE_RACE_EFFECTS {
        place_attachments(state.attachments, state.body_basis, state.body_position, config);
    }
    copy_position(state.base_position, state.physical_position);
    let mut sum = n(0);
    let gain = g(config, 0);
    let travel_shift = g(config, 1).lo_bits();
    let mut i = 0u16;
    while i < 4 {
        sum = sum + integer::trunc_shift(fmul_lo32(g(travel, i), gain), travel_shift);
        i += 1;
    }
    p(
        state.base_position,
        1,
        g(state.base_position, 1) + integer::sar(sum, 3),
    );
    copy_position(state.physical_position, state.body_position);
    translate(
        state.bottom_position,
        state.body_basis,
        at(config, 42),
        state.body_position,
    );
    n(0)
}

// Suspension travel is normally shorter than a track. In that octant
// the general integer angle routine reduces to a single table lookup.
fn track_pitch(table: Array<i16>, delta: fix32, length: fix32) -> fix32 {
    if delta == fix32::zero() && length > fix32::zero() {
        return fix32::zero();
    }
    if delta > fix32::zero() && delta < length && length.hi_bits() == 0 {
        let d = fmul_lo32(length, n(128));
        let index = integer::bounded_quotient(
            fmul_lo32(delta, fix32::from_words(32768, 0)),
            d,
            frcp(d),
        );
        return trig_lookup::index(table, index.lo_bits());
    }
    attitude::angle(table, delta, length)
}

fn update_tracks(
    state: &State,
    config: Array<u16>,
    travel: Array<u16>,
    wave: fix32,
    sine: Array<i16>,
    angle: Array<i16>,
) -> fix32 {
    let local_buffer: Buf<u16, 6> = Buf::new([0; 6]);
    let local = local_buffer.as_array();
    let mut side = 0u16;
    let travel_shift = g(config, 1).lo_bits();
    let track_length = g(config, 2);
    while side < 2 {
        let front = integer::trunc_shift(g(travel, side * 2), travel_shift);
        let rear = integer::trunc_shift(g(travel, side * 2 + 1), travel_shift);
        let mut delta = front - rear;
        if delta < n(0) {
            delta = -delta;
        }
        let mut pitch = track_pitch(angle, delta, track_length);
        if pitch == n(-1) {
            return n(-2);
        }
        if front < rear {
            pitch = -pitch;
        }
        let track = at(state.tracks, side * 24);
        p(local, 0, g(config, 3 + side * 3));
        p(
            local,
            1,
            g(config, 4 + side * 3) + integer::sar(front + rear, 1) - wave,
        );
        p(local, 2, g(config, 5 + side * 3));
        copy_translated_basis(track, state.body_basis, local, state.body_position);
        attitude::rotate(track, 0, 0, pitch, sine);
        side += 1;
    }
    n(0)
}

// The two rigid attachments depend only on the body and authored offsets.
pub fn place_attachments(
    parts: Array<u16>, body: Array<u16>, origin: Array<u16>, config: Array<u16>,
) {
    let mut side = 0u16;
    while side < 2 {
        let attachment = at(parts, side * 24);
        copy_translated_basis(
            attachment,
            body,
            at(config, 30 + side * 6),
            origin,
        );
        side += 1;
    }
}

fn update_armament(state: &State, config: Array<u16>, input: &Environment, sine: Array<i16>) {
    let env = input.values;
    let local_buffer: Buf<u16, 6> = Buf::new([0; 6]);
    let local = local_buffer.as_array();
    let mut shift = 1u16;
    let mut factor = n(1);
    if g(env, 4) == n(3) {
        shift = 2;
        factor = n(3);
    } else if g(env, 4) == n(5) {
        shift = 0;
    }
    p(state.recoil, 0, factor);
    p(state.recoil, 1, fix32::from_words(shift, 0));
    let amount = fmul_lo32(integer::trunc_shift(input.recoil, shift), factor);
    let yaw = g(env, 5);
    copy_translated_basis(
        state.turret,
        state.body_basis,
        at(config, 18),
        state.body_position,
    );
    if amount != fix32::zero() {
        p(local, 1, fix32::zero());
        let index = (yaw.lo_bits() & 65532) >> 2;
        let angles = trig_lookup::pair(sine, index, 4096 + index);
        let sin = n(angles.lo_bits() as i16);
        let cos = n(angles.hi_bits() as i16);
        p(local, 0, integer::trunc_shift(-fmul_lo32(amount, sin), 12));
        p(local, 2, integer::trunc_shift(fmul_lo32(amount, cos), 12));
        if g(env, 8) == n(1) {
            collision::transform(local, state.reference, local, false);
        } else if g(env, 8) == n(2) {
            collision::transform(local, at(env, 18), local, false);
        }
        let mut i = 0u16;
        while i < 3 {
            p(state.turret, 9 + i, g(state.turret, 9 + i) + g(local, i));
            i += 1;
        }
    }
    attitude::rotate(state.turret, 0, 1, yaw, sine);
    copy_basis(state.gun, state.turret);
    p(local, 0, g(config, 12));
    p(local, 1, g(config, 13));
    p(local, 2, g(config, 14) + input.recoil);
    let pitch = -input.pitch;
    if pitch != fix32::zero() {
        attitude::rotate(state.gun, 0, 0, pitch, sine);
        let pivot = at(config, 48);
        if g(pivot, 0) != fix32::zero()
            || g(pivot, 1) != fix32::zero()
            || g(pivot, 2) != fix32::zero()
        {
            let mut i = 0u16;
            while i < 3 {
                p(
                    local,
                    i,
                    g(local, i) + axis(state.turret, pivot, i) - axis(state.gun, pivot, i),
                );
                i += 1;
            }
        }
    }
    translate(at(state.gun, 18), state.turret, local, at(state.turret, 18));
}
