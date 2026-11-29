//! Complete post-collision motion: integrate, articulate, pose, then finish.
use crate::dsl_rt::*;
use crate::{attitude, body, integer, vehicle, vehicle_pose};
pub struct State {
    pub poses: vehicle_pose::State,
    // Native vehicles already store the attitude lanes in the kernel's order.
    // Detached component fixtures can supply distinct column views.
    pub packed_attitude: Array<u16>,
    pub previous: Array<u16>,
    pub velocity: Array<u16>,
    pub angular: Array<u16>,
    pub acceleration: Array<u16>,
    pub pivot: Array<u16>,
    pub articulation: Array<u16>,
    pub lean: Array<u16>,
    pub contacts: Array<u16>,
    pub contact_stride: u16,
    pub contact_gap: u16,
    pub travel: Array<u16>,
    pub hull: Array<u16>,
    // One canonical boolean word, also bindable to a live RCC bool field.
    pub ready: Array<u16>,
    pub rates: Array<u16>,
    pub gun: Array<i16>,
    pub gun_binding: Array<u16>,
}
pub struct Config {
    pub attitude: Array<u16>,
    pub body: Array<u16>,
    pub pose: Array<u16>,
    pub sine: Array<i16>,
    pub angle: Array<i16>,
}
pub struct Frame {
    pub dt: fix32,
    pub number: fix32,
    pub player: bool,
    pub mode: fix32,
    pub pose_timer: u16,
    pub pose_values: Array<u16>,
}
fn n(v: i16) -> fix32 {
    fix32::from_words(v as u16, (v >> 15) as u16)
}
fn g(v: Array<u16>, i: u16) -> fix32 {
    fix32::load_words(v, i * 2)
}
fn p(v: Array<u16>, i: u16, x: fix32) {
    fix32::store_words(v, i * 2, x);
}
pub fn integrate_and_pose(state: &State, config: &Config, frame: &Frame) -> fix32 {
    if frame.dt <= n(0) {
        return n(-2);
    }
    vec3::store_words(
        state.previous,
        0,
        vec3::load_words(state.poses.physical_position, 0),
    );
    let mut i = 0u16;
    while i < 3 {
        p(
            state.poses.physical_position,
            i,
            g(state.poses.physical_position, i)
                + integer::trunc_shift(integer::mul(g(state.velocity, i), frame.dt), 14),
        );
        i += 1;
    }
    if !advance_attitude(state, config, frame) {
        return n(-2);
    }
    if body::articulate(
        state.articulation,
        config.body,
        state.gun,
        state.gun_binding,
        frame.dt,
    ) != 0
    {
        return n(-1);
    }
    if frame.player && frame.mode != n(2) && frame.mode != n(3) {
        body::lean(state.lean, state.acceleration, config.body, frame.dt);
    }
    vehicle_pose::update(
        &state.poses,
        config.pose,
        state.travel,
        &vehicle_pose::Environment {
            timer: frame.pose_timer,
            values: frame.pose_values,
            recoil: g(state.articulation, 0),
            pitch: g(state.articulation, 2),
        },
        config.sine,
        config.angle,
    )
}

fn advance_attitude(state: &State, config: &Config, frame: &Frame) -> bool {
    let controls: Buf<u16, 3> = Buf::new([0; 3]);
    let mut control = controls.as_array();
    fix32::store_words(control, 0, frame.dt);
    let low = frame.number.lo_bits() % 10;
    let high = frame.number.hi_bits();
    control[2u16] = if high == 0 {
        low
    } else {
        (low + (high % 10) * 6) % 10
    };
    let flags: Buf<u16, 1> = Buf::new([0; 1]);
    let packed = state.packed_attitude;
    if packed.as_ptr().addr() != 0 {
        return attitude::step_with_rollback(
            packed,
            config.attitude,
            control,
            config.sine,
            config.angle,
            flags.as_array(),
        );
    }
    // Detached columns commit together after the same attitude kernel.
    let transaction: Buf<u16, 58> = Buf::new([0; 58]);
    let a = transaction.as_array();
    vehicle_pose::copy_basis(a, state.poses.reference);
    let mut axis = 0u16;
    while axis < 9 {
        p(a, 9 + axis, g(state.poses.body_basis, axis));
        axis += 1;
    }
    axis = 0;
    while axis < 3 {
        p(a, 18 + axis, g(state.poses.body_position, axis));
        p(a, 21 + axis, g(state.angular, axis));
        p(a, 26 + axis, g(state.pivot, axis));
        axis += 1;
    }
    p(a, 24, g(state.acceleration, 1));
    p(a, 25, g(state.acceleration, 0));
    if !attitude::step(
        a,
        config.attitude,
        control,
        config.sine,
        config.angle,
        flags.as_array(),
    ) {
        return false;
    }
    axis = 0;
    while axis < 9 {
        p(state.poses.body_basis, axis, g(a, 9 + axis));
        axis += 1;
    }
    axis = 0;
    while axis < 3 {
        p(state.poses.body_position, axis, g(a, 18 + axis));
        p(state.angular, axis, g(a, 21 + axis));
        axis += 1;
    }
    true
}
// Called only after the complete immediate effects stage succeeds (dt > 0).
pub fn finish(state: &State, dt: fix32) {
    body::hull_points(
        state.hull,
        state.poses.physical_position,
        state.previous,
        state.contacts,
        state.contact_stride,
        state.contact_gap,
    );
    let mut ready = state.ready;
    ready[0u16] = 1;
    vehicle::finish_rates(state.rates, dt);
}
