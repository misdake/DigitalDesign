//! Per-car tuning for the recorded-frame target, using the driving config ABI.
use tankracer_game::{
    attitude, body, contact, drive, vehicle_runtime::SinglePlayer, vehicle_startup::Player,
};

fn wide(out: &mut Vec<u16>, values: impl IntoIterator<Item = i32>) {
    for value in values {
        out.extend([value as u16, (value >> 16) as u16]);
    }
}

pub fn profile(world: &SinglePlayer, car: &Player) -> Vec<u16> {
    let mut out = Vec::new();
    let t = &car.model.config.tank;
    let s = &t.suspension;
    let c = contact::Config::try_from(s).unwrap();
    wide(&mut out, [c.lower, c.upper]);
    for gain in [
        c.force_positive,
        c.force_negative,
        c.output_gain,
        c.tilt_gain,
    ] {
        wide(
            &mut out,
            [i32::from(gain.multiplier), i32::from(gain.shift)],
        );
    }
    wide(&mut out, [c.shape_shift as i32]);
    for gain in [c.restore_positive, c.restore_negative] {
        wide(
            &mut out,
            [i32::from(gain.multiplier), i32::from(gain.shift)],
        );
    }
    let load = [
        s.initial_weight,
        s.initial_pressure,
        i32::from(s.pressure_fraction.multiplier),
        i32::from(s.pressure_fraction.shift as u8),
    ];
    wide(
        &mut out,
        [i32::from(c.damping_shift), i32::from(c.travel_dead_step)],
    );
    wide(&mut out, load);
    let bounds = car.model.geometry_bounds;
    wide(
        &mut out,
        bounds.min.into_iter().chain([bounds.max[0], bounds.max[2]]),
    );
    assert_eq!(out.len(), 52);

    wide(
        &mut out,
        super::reference::drive_fixture::config(t, world.surfaces(), &drive::Tuning::default()),
    );
    let turbo = world.rcc_recorded_turbo();
    wide(
        &mut out,
        if car.physics.player {
            [turbo.player_power, turbo.player_loss]
        } else {
            [turbo.ai_power, turbo.ai_loss]
        },
    );
    assert_eq!(out.len(), 572);
    out.extend([
        s.accel_to_rot.multiplier as u16,
        u16::from(s.accel_to_rot.shift as u8),
        s.steer_to_rot.multiplier as u16,
        u16::from(s.steer_to_rot.shift as u8),
        u16::from(world.numerics() == attitude::Numerics::OrthogonalV1),
    ]);
    let pose = &car.physics.pose;
    wide(
        &mut out,
        [
            i32::from(pose.travel_gain.multiplier),
            i32::from(pose.travel_gain.shift),
            pose.track_length,
        ],
    );
    wide(&mut out, pose.track_offsets.into_iter().flatten());
    for s in world.surfaces().entries {
        out.extend([s.bump.multiplier as u16, u16::from(s.bump.shift as u8)]);
    }
    out.extend([3, 9]);
    wide(&mut out, load);
    assert_eq!(out.len(), 625);
    let settings = world.settings();
    let moon = car.model.moon;
    wide(
        &mut out,
        [
            0,
            settings.environment_flag,
            i32::from(car.physics.player),
            settings.map as i32,
            i32::from(car.physics.pose_input.session_active),
            0,
            0,
            0x4a77f,
            0xfffb4856_u32 as i32,
            0x813d2,
            0xffff80ec_u32 as i32,
            i32::from(moon.player.multiplier),
            i32::from(moon.player.shift as u8),
            i32::from(moon.other.multiplier),
            i32::from(moon.other.shift as u8),
            i32::from(s.susp_to_shape.shift as u8),
            0,
            0,
        ],
    );
    wide(&mut out, car.model.auxiliary_local.into_iter().flatten());
    let tuning = body::Tuning::default();
    wide(
        &mut out,
        [
            i32::from(tuning.recoil_decay),
            i32::from(tuning.recoil_step),
            i32::from(tuning.pitch_damping.step),
            i32::from(tuning.pitch_damping.fraction),
            i32::from(tuning.pitch_damping.shift),
            i32::from(tuning.lean_decay),
        ],
    );
    let gun = car.model.parts[tankracer_assets::config::Part::Gun.slot()]
        .as_ref()
        .unwrap();
    out.extend([
        u16::from(gun.is_private()),
        u16::try_from(gun.geometry().vertices.len()).unwrap(),
    ]);
    out.extend(car.model.gun_vertices.map(u16::from));
    out.extend(car.model.gun_original_z.map(|z| z as u16));
    assert_eq!(out.len(), 695);
    out
}
