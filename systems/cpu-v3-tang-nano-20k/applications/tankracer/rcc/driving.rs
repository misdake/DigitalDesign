//! Single-car physical tick with real ground queries and persistent track poses.
use crate::dsl_rt::*;
use crate::{attitude, body, deformation, ground, integer, sampling, suspension, vehicle};
pub struct Car {
    pub entity: fix32,
    // Dense vehicle storage index; a finish clone retains its original racer slot.
    pub owner: u16,
    // Immutable resource profile; a finish clone shares its source profile.
    pub profile: u16,
    pub slot: u16,
    pub player: bool,
    pub visible: bool,
    pub blast: Array<u16>,
    pub marker: Array<u16>,
    pub effects: Array<u16>,
    pub metadata: Array<u16>,
    pub input: Array<u16>,
    pub collision_profile: Array<u16>,
    pub body_mesh: Array<u16>,
    pub body_selection: Array<u16>,
    pub turret_mesh: Array<u16>,
    pub body_vertices: u16,
    pub body_faces: u16,
    pub body_page: u16,
    pub attitude: Array<u16>,
    pub suspension: Array<u16>,
    pub drive: Array<u16>,
    pub motion: Array<u16>,
    pub boost: Array<u16>,
    pub tracks: Array<u16>,
    pub ground: ground::State,
    pub articulation: Buf<u16, 8>,
    pub lean: Buf<u16, 8>,
    pub hull: Buf<u16, 37>,
    pub ready: bool,
    pub turret_z: fix32,
    pub gun: Array<i16>,
    pub gun_binding: Array<u16>,
}
pub struct Config {
    pub spring: Array<u16>,
    pub drive: Array<u16>,
    pub attitude: Array<u16>,
    // travel gain/shift, track length, two track offsets.
    pub pose: Array<u16>,
    pub sampling: Array<u16>,
    pub auxiliary: Array<u16>,
    pub environment: Array<u16>,
    pub body: Array<u16>,
    pub sine: Array<i16>,
    pub angle: Array<i16>,
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
fn copy(mut to: Array<u16>, from: Array<u16>, count: u16) {
    let mut i = 0u16;
    while i < count {
        to[i] = from[i];
        i += 1;
    }
}
fn core_at(data: Array<u16>, offset: u16) -> Array<u16> {
    unsafe { data.as_ptr().add(offset as i16).as_u16_array() }
}
pub fn bind_core(state: Array<u16>, gun: Array<i16>, binding: Array<u16>, owner: u16) -> Car {
    Car {
        entity: fix32::zero(),
        owner,
        profile: owner,
        slot: 0,
        player: false,
        visible: true,
        blast: unsafe { Ptr::from_addr(0).as_u16_array() },
        marker: unsafe { Ptr::from_addr(0).as_u16_array() },
        effects: unsafe { Ptr::from_addr(0).as_u16_array() },
        metadata: unsafe { Ptr::from_addr(0).as_u16_array() },
        input: unsafe { Ptr::from_addr(0).as_u16_array() },
        collision_profile: unsafe { Ptr::from_addr(0).as_u16_array() },
        body_mesh: unsafe { Ptr::from_addr(0).as_u16_array() },
        body_selection: unsafe { Ptr::from_addr(0).as_u16_array() },
        turret_mesh: unsafe { Ptr::from_addr(0).as_u16_array() },
        body_vertices: 0,
        body_faces: 0,
        body_page: 65535,
        attitude: state,
        suspension: core_at(state, 58),
        drive: core_at(state, 146),
        motion: core_at(state, 178),
        boost: core_at(state, 210),
        tracks: core_at(state, 218),
        ground: ground::zero(),
        articulation: Buf::new([0; 8]),
        lean: Buf::new([0; 8]),
        hull: Buf::new([0; 37]),
        ready: false,
        turret_z: fix32::zero(),
        gun: gun,
        gun_binding: binding,
    }
}
pub fn load_core(car: &mut Car, init: Array<u16>, gun_words: u16) {
    copy(car.attitude, init, 58);
    copy(car.suspension, core_at(init, 58), 88);
    copy(car.drive, core_at(init, 146), 32);
    copy(car.motion, core_at(init, 178), 32);
    copy(car.boost, core_at(init, 210), 8);
    copy(car.tracks, core_at(init, 218), 48);
    copy(
        unsafe { view_of(&mut car.ground).as_ptr().as_u16_array() },
        core_at(init, 266),
        206,
    );
    copy(car.articulation.as_array(), core_at(init, 472), 8);
    copy(car.lean.as_array(), core_at(init, 480), 8);
    copy(car.hull.as_array(), core_at(init, 488), 24);
    let mut hull = car.hull.as_array();
    let mut i = 0u16;
    while i < 12 {
        hull[24 + i] = attitude::get(init, 256 + i).lo_bits();
        i += 1;
    }
    hull[36u16] = attitude::get(init, 268).lo_bits();
    car.ready = attitude::get(init, 269) != fix32::zero();
    car.turret_z = attitude::get(init, 270);
    let mut gun = car.gun;
    i = 0;
    while i < gun_words {
        gun[i] = attitude::get(init, 271 + i).lo_bits() as i16;
        i += 1;
    }
}
pub fn tracks(car: &mut Car, c: &Config) -> u16 {
    let mut side = 0u16;
    while side < 2 {
        let t = unsafe { car.tracks.as_ptr().add((side * 24) as i16).as_u16_array() };
        let shift = attitude::get(c.pose, 1).lo_bits();
        let front = integer::trunc_shift(attitude::get(car.suspension, side * 12 + 3), shift);
        let rear = integer::trunc_shift(attitude::get(car.suspension, side * 12 + 9), shift);
        let mut difference = front - rear;
        if difference < n(0) {
            difference = -difference;
        }
        let mut angle = attitude::angle(c.angle, difference, attitude::get(c.pose, 2));
        if angle < n(0) {
            return 6;
        }
        if front < rear {
            angle = -angle;
        }
        let mut i = 0u16;
        while i < 9 {
            attitude::put(t, i, attitude::get(car.attitude, 9 + i));
            i += 1;
        }
        i = 9;
        while i < 12 {
            attitude::put(t, i, n(0));
            i += 1;
        }
        let x = attitude::get(c.pose, 3 + side * 3);
        let y = attitude::get(c.pose, 4 + side * 3) + integer::sar(front + rear, 1);
        let z = attitude::get(c.pose, 5 + side * 3);
        // Position uses the unrotated body basis; pitch rotates the track afterwards.
        let wx = sampling::axis(t, 0, x, y, z) + attitude::get(car.motion, 3);
        let wy = sampling::axis(t, 1, x, y, z) + attitude::get(car.motion, 4);
        let wz = sampling::axis(t, 2, x, y, z) + attitude::get(car.motion, 5);
        attitude::put(t, 9, wx);
        attitude::put(t, 10, wy);
        attitude::put(t, 11, wz);
        attitude::rotate(t, 0, 0, angle, c.sine);
        side += 1;
    }
    0
}
pub fn tick(
    car: &mut Car,
    c: &Config,
    world: &mut ground::World,
    f: Array<u16>,
    events: Array<u16>,
    surface: &mut deformation::Surface,
) -> u16 {
    vehicle::boost(car.boost, c.drive, f);
    let status = contact_and_power(car, c, world, f, events, surface);
    if status != 0 {
        return status;
    }
    let status = integrate_and_pose(car, c, f);
    if status != 0 {
        return status;
    }
    finish(car, f);
    0
}
pub fn contact_and_power(
    car: &mut Car,
    c: &Config,
    world: &mut ground::World,
    f: Array<u16>,
    events: Array<u16>,
    surface: &mut deformation::Surface,
) -> u16 {
    if world.contact_geometry_proven
        && (world.shield_page == 65535
            || attitude::get(f, 2).lo_bits() & 255 < 2
            || attitude::get(car.ground.effect.as_array(), 0) <= n(0))
    {
        return apply_contacts(car, c, world, f, events, surface);
    }
    contacts_with_undo(car, c, world, f, events, surface)
}
#[inline(never)]
fn contacts_with_undo(
    car: &mut Car,
    c: &Config,
    world: &mut ground::World,
    f: Array<u16>,
    events: Array<u16>,
    surface: &mut deformation::Surface,
) -> u16 {
    // Update the authoritative rows directly. A bounded undo image retains the
    // source's failure boundary without copying successful results back.
    let undo: Buf<u16, 294> = Buf::new([0; 294]);
    let backup = undo.as_array();
    let saved = unsafe { view_of(&mut car.ground).as_ptr().as_u16_array() };
    copy(backup, saved, 206);
    copy(
        unsafe { backup.as_ptr().add(206).as_u16_array() },
        car.suspension,
        88,
    );
    let seed = world.seed;
    let status = apply_contacts(car, c, world, f, events, surface);
    if status > 0 && status < 16 {
        world.seed = seed;
        copy(saved, backup, 206);
        copy(
            car.suspension,
            unsafe { backup.as_ptr().add(206).as_u16_array() },
            88,
        );
    }
    status
}
fn apply_contacts(
    car: &mut Car,
    c: &Config,
    world: &mut ground::World,
    f: Array<u16>,
    mut events: Array<u16>,
    surface: &mut deformation::Surface,
) -> u16 {
    let pending = &mut car.ground;
    fix32::store_words(
        pending.effect.as_array(),
        8,
        fix32::load_words(car.articulation.as_array(), 2),
    );
    fix32::store_words(
        pending.effect.as_array(),
        10,
        fix32::load_words(car.articulation.as_array(), 6),
    );
    fix32::store_words(pending.effect.as_array(), 12, car.turret_z);
    let s = car.suspension;
    let dt = fix32::load_words(f, 0);
    let sample_frame = ground::SampleFrame {
        dt,
        number: f[52u16],
        player: fix32::load_words(f, 4),
        force_surface: fix32::load_words(f, 58) != fix32::zero(),
        auxiliary: c.auxiliary,
    };
    let mut i = 0u16;
    while i < 4 {
        pending.points[i].travel = fix32::load_words(s, (i * 6 + 3) * 2);
        i += 1;
    }
    let mut status = ground::sample(
        pending,
        world,
        car.tracks,
        c.sampling,
        &sample_frame,
        surface,
    );
    if status != 0 {
        return status;
    }
    let mut contact_mask = 0u16;
    i = 0;
    while i < 4 {
        let point = &pending.points[i];
        vec2::store_words(s, i * 12, vec2::new(point.kind, point.gap));
        if point.kind == fix32::zero() || point.kind == fix32::from_words(1, 0) {
            contact_mask |= 1u16 << i;
        }
        i += 1;
    }
    i = 0;
    while i < 2 {
        fix32::store_words(s, (34 + i) * 2, pending.auxiliary[i].kind);
        fix32::store_words(s, (36 + i) * 2, pending.auxiliary[i].cached);
        i += 1;
    }
    fix32::store_words(s, 48, fix32::load_words(car.attitude, 42));
    fix32::store_words(s, 50, fix32::load_words(car.attitude, 46));
    fix32::store_words(s, 62, fix32::load_words(car.motion, 2));
    fix32::store_words(s, 64, fix32::load_words(car.motion, 8));
    // Both computations use the original spring travel before response.
    // The authored profiles duplicate the four load coefficients.
    if fix32::load_words(c.sampling, 22) == fix32::load_words(c.spring, 34)
        && fix32::load_words(c.sampling, 24) == fix32::load_words(c.spring, 36)
        && fix32::load_words(c.sampling, 26) == fix32::load_words(c.spring, 38)
        && fix32::load_words(c.sampling, 28) == fix32::load_words(c.spring, 40)
    {
        suspension::prepare_contacts(s, c.spring, events, contact_mask, pending.load);
    } else {
        suspension::prepare(s, c.spring, events);
    }
    let response = suspension::response(
        c.spring,
        c.environment,
        f,
        core_at(car.motion, 18),
        pending.airborne != fix32::zero(),
    );
    let mut travel_sum = fix32::zero();
    i = 0;
    while i < 4 {
        let force = suspension::force(s, &response, i, events);
        let side = i / 2;
        if force <= fix32::zero() && fix32::load_words(s, (36 + side) * 2) == fix32::zero() {
            status = ground::auxiliary(pending, world, car.tracks, &sample_frame, side);
            if status >= 2 {
                return status;
            }
            fix32::store_words(s, (34 + side) * 2, pending.auxiliary[side].kind);
            fix32::store_words(s, (36 + side) * 2, fix32::from_words(1, 0));
            events[0u16] |= 1u16 << side;
        }
        let travel = suspension::contact(
            s,
            i * 6,
            c.spring,
            force,
            &response,
            fix32::load_words(s, (34 + side) * 2),
        );
        travel_sum = travel_sum + travel;
        pending.points[i].travel = travel;
        i += 1;
    }
    fix32::store_words(s, 58, travel_sum);
    suspension::complete(s, dt, events);
    i = 0;
    while i < 2 {
        pending.auxiliary[i].kind = fix32::load_words(s, (34 + i) * 2);
        pending.auxiliary[i].cached = fix32::load_words(s, (36 + i) * 2);
        i += 1;
    }
    fix32::store_words(
        car.articulation.as_array(),
        2,
        fix32::load_words(car.ground.effect.as_array(), 8),
    );
    fix32::store_words(
        car.articulation.as_array(),
        6,
        fix32::load_words(car.ground.effect.as_array(), 10),
    );
    car.turret_z = fix32::load_words(car.ground.effect.as_array(), 12);
    fix32::store_words(car.attitude, 42, fix32::load_words(s, 48));
    fix32::store_words(car.attitude, 46, fix32::load_words(s, 50));
    fix32::store_words(car.motion, 2, fix32::load_words(s, 62));
    fix32::store_words(car.motion, 8, fix32::load_words(s, 64));
    vec3::store_words(car.attitude, 52, vec3::load_words(s, 82));
    fix32::store_words(car.motion, 24, fix32::load_words(s, 58));
    fix32::store_words(car.motion, 26, fix32::load_words(s, 56));
    fix32::store_words(car.drive, 30, car.ground.load);
    fix32::store_words(f, 10, car.ground.material0);
    fix32::store_words(f, 12, car.ground.material1);
    fix32::store_words(f, 30, car.ground.airborne);
    i = 0;
    while i < 4 {
        fix32::store_words(f, (7 + i) * 2, car.ground.points[i].kind);
        fix32::store_words(f, (11 + i) * 2, car.ground.points[i].y);
        i += 1;
    }
    status = vehicle::power_stage(
        car.attitude,
        car.drive,
        car.motion,
        c.drive,
        f,
        fix32::load_words(car.suspension, 60),
    );
    if status != 0 {
        return 16 + status;
    }
    0
}
pub fn integrate_and_pose(car: &mut Car, c: &Config, f: Array<u16>) -> u16 {
    vehicle::integrate_position(car.motion, f);
    if !vehicle::attitude_stage(car.attitude, car.drive, c.attitude, f, c.sine, c.angle) {
        return 7;
    }
    let dt = attitude::get(f, 0);
    let status = body::articulate(car.articulation.as_array(), c.body, car.gun, car.gun_binding, dt);
    if status != 0 {
        return 32 + status;
    }
    if attitude::get(f, 2) != n(0) && attitude::get(f, 1) != n(2) && attitude::get(f, 1) != n(3) {
        body::lean(
            car.lean.as_array(),
            unsafe { car.drive.as_ptr().add(26).as_u16_array() },
            c.body,
            dt,
        );
    }
    let status = tracks(car, c);
    if status != 0 {
        return status;
    }
    vehicle::publish_pose(car.suspension, car.attitude, car.motion, c.pose);
    0
}
pub fn finish(car: &mut Car, f: Array<u16>) {
    let current = unsafe { car.motion.as_ptr().add(6).as_u16_array() };
    let previous = unsafe { car.motion.as_ptr().add(12).as_u16_array() };
    let contacts = unsafe { car.ground.points.as_array().as_ptr().add(6).as_u16_array() };
    body::hull_points(car.hull.as_array(), current, previous, contacts, 17, 4);
    car.ready = true;
    vehicle::finish_rates(core_at(car.motion, 24), attitude::get(f, 0));
}
