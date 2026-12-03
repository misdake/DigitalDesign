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
    displacement: Array<u16>,
}

impl Chase {
    pub fn new(displacement: Array<u16>) -> Self {
        if crate::DRIVING_LIVE_INPUT && !crate::DRIVING_HOST_REPLAY {
            attitude::put(displacement, 0, tuning(3));
            attitude::put(displacement, 1, tuning(1));
            attitude::put(displacement, 2, tuning(2));
        }
        Self {
            pitch: fix32::zero(),
            yaw: fix32::zero(),
            initialized: false,
            displacement,
        }
    }

    /// The first 24 words are the Q16 View. The next 24 are the published
    /// camera position and original Q12 basis consumed by effect geometry.
    /// Control bits request rear view (0) and hold boost displacement (1).
    pub fn advance(
        &mut self,
        car: &driving::Car,
        config: &driving::Config,
        dt: fix32,
        controls: u16,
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
        let mut camera_pitch = pitch_bias;
        let mut height = tuning(1);
        let mut distance = tuning(2);
        if crate::DRIVING_LIVE_INPUT {
            camera_pitch = attitude::get(self.displacement, 0);
            height = attitude::get(self.displacement, 1);
            distance = attitude::get(self.displacement, 2);
        }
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
        let mut view_pitch = self.pitch + camera_pitch;
        let mut view_yaw = self.yaw;
        if controls & 1 != 0 {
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
                + fmul_lo32(attitude::get(pose, 6 + i), height)
                + fmul_lo32(attitude::get(pose, 9 + i), distance);
            let base = attitude::get(car.motion, 9 + i);
            attitude::put(pose, i, integer::sar(base + integer::sar(offset, 12), 3));
            i += 1;
        }
        publish_view(output, pose);
        if crate::DRIVING_LIVE_INPUT && controls & 2 == 0 {
            // The current View still uses the offsets from the completed entity tick.
            // Restore the authored offsets for the next tick once boost is inactive.
            attitude::put(self.displacement, 0, restore(camera_pitch, pitch_bias, dt));
            attitude::put(self.displacement, 1, restore(height, tuning(1), dt));
            attitude::put(self.displacement, 2, restore(distance, tuning(2), dt));
        }
    }
}

fn restore(value: fix32, goal: fix32, dt: fix32) -> fix32 {
    let amount = n(dt.lo_bits() as i16);
    let delta = value - goal;
    if delta >= -amount && delta <= amount {
        return goal;
    }
    let remaining = if delta > amount {
        delta - amount
    } else {
        delta + amount
    };
    let factor = fix32::from_words(dt.lo_bits() & 255, 0);
    goal + remaining - integer::trunc_shift(fmul_lo32(remaining, factor), 9)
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
    let eye = live_pose::quad_position(pose, 0);
    store_row(output, 0, right, eye);
    store_row(output, 8, up, eye);
    store_row(output, 16, back, eye);
}

fn store_row(output: Array<u16>, at: u16, axis: vec3, eye: vec3) {
    vec3::store_words(output, at, axis);
    fix32::store_words(output, at + 6, -fdot(axis, eye));
}
