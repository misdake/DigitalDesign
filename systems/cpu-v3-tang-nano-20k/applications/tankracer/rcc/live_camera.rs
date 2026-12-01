//! Chase pose and the corresponding renderer View, sampled after the car update.
use crate::dsl_rt::*;
use crate::{attitude, driving, integer, trig_lookup};
mod boot_resources;
mod live_pose;
use boot_resources::*;

pub struct Chase {
    pitch: fix32,
    yaw: fix32,
    initialized: bool,
}

impl Chase {
    pub fn new() -> Self {
        Self {
            pitch: fix32::zero(),
            yaw: fix32::zero(),
            initialized: false,
        }
    }

    /// The first 24 words are the Q16 View. The next 24 are the published
    /// camera position and original Q12 basis consumed by effect geometry.
    pub fn advance(
        &mut self,
        car: &driving::Car,
        config: &driving::Config,
        dt: fix32,
        rear: bool,
        output: Array<u16>,
    ) {
        let basis = car.attitude;
        let pitch = attitude::angle(
            config.angle,
            attitude::get(basis, 7),
            attitude::length2(attitude::get(basis, 6), attitude::get(basis, 8)),
        );
        let yaw = -attitude::angle(
            config.angle,
            attitude::get(basis, 6),
            attitude::get(basis, 8),
        );
        let pitch_bias = tuning(3);
        if !self.initialized {
            self.pitch = pitch;
            self.yaw = yaw;
            self.initialized = true;
        } else {
            let yaw_delta = wrap(self.yaw - yaw);
            let rotation = fmul_lo32(fmul_lo32(yaw_delta, dt), tuning(5));
            let next_yaw = self.yaw - integer::div(rotation, tuning(6));
            self.yaw = settle(yaw, yaw_delta, next_yaw);
            let pitch_delta = wrap(self.pitch - pitch);
            let rotation = fmul_lo32(fmul_lo32(pitch_delta, dt), tuning(4));
            // The signed high-multiply in the source implements truncation by -4550.
            let next_pitch = self.pitch + integer::div(rotation, n(-4550));
            self.pitch = settle(pitch, pitch_delta, next_pitch);
        }
        let mut view_pitch = self.pitch + pitch_bias;
        let mut view_yaw = self.yaw;
        if rear {
            view_pitch = pitch_bias - self.pitch;
            view_yaw = view_yaw + n(32760);
        }
        let pose = at(output, 24);
        let x = (view_pitch.lo_bits() & 65532) >> 2;
        let y = (view_yaw.lo_bits() & 65532) >> 2;
        let pitch_pair = trig_lookup::pair(config.sine, x, 4096 + x);
        let yaw_pair = trig_lookup::pair(config.sine, y, 4096 + y);
        let sx = n(pitch_pair.lo_bits() as i16);
        let cx = n(pitch_pair.hi_bits() as i16);
        let sy = n(yaw_pair.lo_bits() as i16);
        let cy = n(yaw_pair.hi_bits() as i16);
        attitude::put(pose, 3, cy);
        attitude::put(pose, 4, fix32::zero());
        attitude::put(pose, 5, sy);
        attitude::put(pose, 6, mul_q12(sy, sx));
        attitude::put(pose, 7, cx);
        attitude::put(pose, 8, -mul_q12(cy, sx));
        attitude::put(pose, 9, mul_q12(-cx, sy));
        attitude::put(pose, 10, sx);
        attitude::put(pose, 11, mul_q12(cy, cx));
        let mut i = 0u16;
        while i < 3 {
            let offset = fmul_lo32(attitude::get(pose, 3 + i), tuning(0))
                + fmul_lo32(attitude::get(pose, 6 + i), tuning(1))
                + fmul_lo32(attitude::get(pose, 9 + i), tuning(2));
            let base = attitude::get(car.motion, 9 + i);
            attitude::put(pose, i, integer::sar(base + integer::sar(offset, 12), 3));
            i += 1;
        }
        publish_view(output, pose);
    }
}

fn n(value: i16) -> fix32 {
    integer::from_i16(value)
}

fn at(words: Array<u16>, offset: i16) -> Array<u16> {
    unsafe { words.as_ptr().add(offset).as_u16_array() }
}

fn tuning(index: u16) -> fix32 {
    fix32::from_words(
        LIVE_CHASE_TUNING[index * 2],
        LIVE_CHASE_TUNING[index * 2 + 1],
    )
}

fn mul_q12(a: fix32, b: fix32) -> fix32 {
    integer::sar(fmul_lo32(a, b), 12)
}

fn wrap(mut angle: fix32) -> fix32 {
    if angle > n(32760) {
        angle = angle - fix32::from_words(65520, 0);
    } else if angle < n(-32760) {
        angle = angle + fix32::from_words(65520, 0);
    }
    angle
}

fn settle(target: fix32, delta: fix32, value: fix32) -> fix32 {
    let remaining = wrap(value - target);
    if (delta < fix32::zero() && remaining > fix32::zero())
        || (delta > fix32::zero() && remaining < fix32::zero())
    {
        return target;
    }
    wrap(value)
}

fn direction(pose: Array<u16>, offset: u16) -> vec3 {
    let raw = vec3::load_words(pose, offset);
    raw * fix32::from_int(16)
}

fn cross(a: vec3, b: vec3) -> vec3 {
    vec3::new(
        a.y() * b.z() - a.z() * b.y(),
        a.z() * b.x() - a.x() * b.z(),
        a.x() * b.y() - a.y() * b.x(),
    )
}

fn publish_view(output: Array<u16>, pose: Array<u16>) {
    // The asset/world coordinates use the source Z axis. The render View
    // looks down -Z, so use back and up exactly as the capture packer does.
    let forward = direction(pose, 18);
    let back = -(forward * frsqrt(fdot(forward, forward)));
    let right = cross(direction(pose, 12), back);
    let right = right * frsqrt(fdot(right, right));
    let up = cross(back, right);
    let eye = vec3::new(
        live_pose::quad_position(pose, 0, 0),
        live_pose::quad_position(pose, 2, 2),
        live_pose::quad_position(pose, 4, 4),
    );
    store_row(output, 0, right, eye);
    store_row(output, 8, up, eye);
    store_row(output, 16, back, eye);
}

fn store_row(output: Array<u16>, at: u16, axis: vec3, eye: vec3) {
    vec3::store_words(output, at, axis);
    fix32::store_words(output, at + 6, -fdot(axis, eye));
}
