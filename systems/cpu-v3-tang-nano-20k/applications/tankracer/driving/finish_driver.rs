//! ENGLAND finish AITank stages around the existing ordered Tank update.
#![link_cseg = "world"]
use super::*;
fn ptr(word: u16) -> Array<u16> {
    unsafe { Ptr::from_addr(word).as_u16_array() }
}
#[inline]
fn g(data: Array<u16>, column: u16) -> fix32 {
    attitude::get(data, column)
}
#[inline]
fn p(data: Array<u16>, column: u16, value: fix32) {
    attitude::put(data, column, value);
}
#[inline]
fn n(value: i16) -> fix32 {
    integer::from_i16(value)
}
fn ai() -> Array<u16> {
    ptr(0xc000 + car_runtime::FINISH_AI_WORD)
}
fn flags(ai: Array<u16>, mask: u16, set: u16) {
    let value = g(ai, 2);
    p(
        ai,
        2,
        fix32::from_words((value.lo_bits() & mask) | set, value.hi_bits()),
    );
}
// Caller holds ACTORS in DSEG2 and the shared effects in DSEG3.
fn routes(collision_page: u16) -> finish_drive::Routes {
    let h = ptr(0x8000 + finish_world::WORD);
    finish_drive::Routes {
        indices: at(h, h[5u16] as i16),
        points: at(h, h[6u16] as i16),
        count: h[3u16],
        point_count: h[4u16],
        collider_page: collision_page,
    }
}
pub struct Driver {
    pub owner: u16,
    pub frame: Array<u16>,
    pub ai: Array<u16>,
    pub tuning: Array<u16>,
    pub player_rank: u16,
    pub rank: u16,
    pub finishing: bool,
    // Optional destination for the active Tank tuning used by the full tick.
    pub tank_profile: Array<u16>,
}

impl Driver {
    pub fn finish(owner: u16, frame: Array<u16>) -> Self {
        Self {
            owner,
            frame,
            ai: ai(),
            tuning: ptr(0),
            player_rank: 0,
            rank: 0,
            finishing: true,
            tank_profile: ptr(0),
        }
    }

    fn config(&self, player: &player_world::Player) -> finish_drive::Config {
        let mut values = self.tuning;
        if self.finishing {
            let h = ptr(0x8000 + finish_world::WORD);
            values = at(h, h[7u16] as i16);
        }
        finish_drive::Config {
            values,
            angle: player.angle,
        }
    }
}
fn camera_distance(car: &driving::Car) -> fix32 {
    let camera = ptr(0xc000 + 10174);
    let eighth = fix32::from_words(8192, 0);
    let x = (fix32::load_words(car.motion, 18) * eighth - fix32::load_words(camera, 0)).abs();
    let z = (fix32::load_words(car.motion, 22) * eighth - fix32::load_words(camera, 4)).abs();
    if x > z { x } else { z }
}
fn pose(car: &driving::Car, player: &player_world::Player) -> fix32 {
    let b = car.effects;
    let travel: Buf<u16, 8> = Buf::new([0; 8]);
    let env = at(b, 902);
    let mut i = 0u16;
    while i < 4 {
        p(travel.as_array(), i, g(car.suspension, i * 6 + 3));
        i += 1;
    }
    vehicle_pose::update(
        &vehicle_pose::State {
            physical_position: at(car.motion, 6),
            reference: car.attitude,
            base_position: at(car.motion, 18),
            body_basis: at(car.attitude, 18),
            body_position: at(car.attitude, 36),
            tracks: car.tracks,
            turret: b,
            gun: at(b, 24),
            attachments: at(b, 48),
            bottom_position: at(b, 96),
            recoil: at(b, 102),
        },
        at(b, 848),
        travel.as_array(),
        &vehicle_pose::Environment {
            timer: env[0u16],
            values: env,
            recoil: g(car.articulation.as_array(), 0),
            pitch: g(car.articulation.as_array(), 2),
        },
        player.sine,
        player.angle,
    )
}
fn far(
    state: &scene_parent::State,
    world: &scene_world::World,
    player: &player_world::Player,
    route: &finish_drive::Routes,
    driver: &Driver,
    speed: fix32,
) -> fix32 {
    let row: Buf<u16, 6> = Buf::new([0; 6]);
    let status = finish_drive::load_rail_target(
        route, &state.lifetime.identities, world, driver.ai, row.as_array(),
    );
    if status != n(0) {
        return status;
    }
    let car = &state.cars[driver.owner];
    let direction: Buf<u16, 6> = Buf::new([0; 6]);
    let d = direction.as_array();
    vec3::store_words(d, 0, vec3::load_words(row.as_array(), 0) - vec3::load_words(car.motion, 18));
    collision::normalize(d);
    let mut speed = speed;
    if !driver.finishing {
        speed = finish_drive::rank_speed(driver.rank, driver.player_rank, driver.tuning, speed);
    }
    speed = speed * fix32::from_words(16, 0);
    let mut i = 0u16;
    while i < 3 {
        p(car.motion, i, integer::mul(g(d, i), speed));
        i += 1;
    }
    let basis = at(car.attitude, 18);
    // All three basis rows use the same arithmetic-shifted velocity.
    let q8 = fix32::from_words(256, 0);
    let x = fix32::load_words(car.motion, 0) * q8;
    let y = fix32::load_words(car.motion, 2) * q8;
    let z = fix32::load_words(car.motion, 4) * q8;
    let mut axis = 0u16;
    while axis < 3 {
        let at = axis * 6;
        let dot = fmul_lo32(x, fix32::load_words(basis, at))
            + fmul_lo32(y, fix32::load_words(basis, at + 2))
            + fmul_lo32(z, fix32::load_words(basis, at + 4));
        fix32::store_words(d, axis * 2, dot * fix32::from_words(4096, 0));
        axis += 1;
    }
    // A half step is an arithmetic right shift in every signed lane.
    // Even a full 32-bit starting value fits the angle range within 16 steps.
    let mut local = vec3::load_words(d, 0);
    let limit = fix32::from_words(32768, 0);
    loop {
        let magnitude = local.abs();
        if magnitude.x() <= limit && magnitude.y() <= limit && magnitude.z() <= limit { break; }
        local = local * fix!(0.5);
    }
    let yaw = attitude::angle(player.angle, local.x(), local.z());
    if yaw == n(-1) {
        return n(-2);
    }
    attitude::rotate(car.attitude, 9, 1, -yaw, player.sine);
    n(0)
}
fn rail_speed(driver: &Driver, player: &player_world::Player) -> fix32 {
    let config = driver.config(player);
    let values = config.values;
    let mut speed = n(0);
    if driver.finishing {
        let h = ptr(0x8000 + finish_world::WORD);
        speed = fix32::from_words(h[11u16], h[12u16]);
    } else {
        speed = g(driver.tuning, 64);
    }
    let spacing = g(driver.ai, 3);
    if spacing == n(1) || spacing == n(2) {
        let mut offset = 58u16;
        if spacing == n(2) {
            offset = 60;
        }
        speed = integer::sar(
            integer::mul(speed, g(values, offset)),
            g(values, offset + 1).lo_bits(),
        );
    }
    speed
}

fn wake(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    owner: u16,
    frame: Array<u16>,
) -> fix32 {
    let collision_page = DRIVING_WORLD.first_sector() >> 8;
    let seed = random::next(g(state.runtime.seed, 0));
    p(state.runtime.seed, 0, seed);
    let number = g(frame, 26);
    if number.hi_bits() == 0 && number.lo_bits() <= 499 {
        return n(0);
    }
    let h = ptr(0x8000 + finish_world::WORD);
    let mut period = 7u16;
    if h[9u16] == 1 {
        period = 5;
    } else if h[9u16] == 2 {
        period = 4;
    }
    let word = (seed.lo_bits() >> 4) | (seed.hi_bits() << 12);
    let car = &state.cars[owner];
    let pose_input = at(car.effects, 902);
    if word % period == 0 && g(pose_input, 4) != n(1) {
        if g(car.articulation.as_array(), 0) != n(0) {
            return n(0);
        }
        let event: Buf<u16, 4> = Buf::new([7, 0, owner, 0]);
        let mut e = event.as_array();
        if (word & 7) == 0 && h[9u16] != 0 {
            e[3u16] = 1;
        }
        let saved = read_dseg_page(2);
        unsafe {
            write_dseg_page(2, collision_page);
        }
        let status = weapon_mines::place(scene, state, world, player, frame, e);
        effect_pool::restore(saved);
        if status != n(0) {
            return status;
        }
    } else if g(car.articulation.as_array(), 0) != n(0) {
        return n(0);
    }
    p(pose_input, 4, n(1));
    n(0)
}
fn visibility(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    complete: &car_runtime::State,
    driver: &Driver,
) -> fix32 {
    let owner = driver.owner;
    let ai = driver.ai;
    let collision_page = DRIVING_WORLD.first_sector() >> 8;
    let mut cars = state.cars;
    let distance = camera_distance(&cars[owner]);
    let old = g(ai, 2).lo_bits();
    let rail_distance = fix32::from_words(19200, 0);
    // Established rail ticks use opponent tuning only. Load the tank profile
    // before a transition can change its shared drive fields.
    if driver.tank_profile.as_ptr().addr() != 0
        && (distance < rail_distance || old & 2 == 0 || owner == driver.frame[55u16])
    {
        recorded_race::load_profile(driver.tank_profile, owner);
    }
    if distance < fix32::from_words(8320, 0) {
        if !cars[owner].visible {
            cars[owner].visible = true;
            let status = wake(scene, state, world, player, owner, driver.frame);
            if status != n(0) {
                return status;
            }
            let status = pose(&cars[owner], player);
            if status != n(0) {
                return status;
            }
            flags(ai, 65535, 32);
        }
        flags(ai, 65534, 0);
        return n(0);
    }
    cars[owner].visible = false;
    if distance >= rail_distance {
        flags(ai, 65535, 1);
        if old & 2 == 0 {
            p(ai, 9, g(ai, 7));
            p(ai, 10, g(ai, 8));
            flags(ai, 65535, 3);
            p(ai, 12, n(0));
            p(ai, 11, n(0));
            let route = routes(collision_page);
            let status = far(
                state,
                world,
                player,
                &route,
                driver,
                rail_speed(driver, player),
            );
            if status != n(0) {
                return status;
            }
            let core = at(player.prefixes, (owner * 50) as i16);
            if g(core, 4) != n(0) {
                p(core, 4, n(0));
                p(core, 8, g(core, 6));
                p(core, 9, g(core, 7));
                p(player.drive, 18, g(core, 6));
                p(player.drive, 19, g(core, 7));
                let status = temporary::expire(
                    &complete.shared.temporary,
                    g(core, 5).lo_bits() as i16,
                    &temporary::Context {
                        pool: complete.prepared[0u16].pool,
                        seed: state.runtime.seed,
                        sine: player.sine,
                    },
                );
                if status != n(0) {
                    return status;
                }
            }
            let spin = at(core, 20);
            if g(spin, 7) > n(0) {
                p(spin, 8, n(0));
                p(spin, 7, n(0));
            }
            let boost = at(core, 38);
            if g(boost, 3) != n(0) {
                p(cars[owner].boost, 0, n(0));
                p(cars[owner].boost, 3, n(0));
                p(cars[owner].boost, 1, n(0));
                p(boost, 3, n(0));
            }
        }
    } else if old & 2 != 0 {
        p(ai, 11, n(0));
        flags(ai, 65532, 0);
        p(ai, 12, n(0));
        p(at(cars[owner].effects, 902), 5, n(0));
        copy(at(cars[owner].motion, 6), at(cars[owner].motion, 18), 6);
        copy(at(cars[owner].attitude, 36), at(cars[owner].motion, 18), 6);
        copy(at(ai, 8), at(cars[owner].motion, 18), 6);
        p(ai, 7, g(ai, 9));
        p(ai, 8, g(ai, 10));
        copy(cars[owner].attitude, at(cars[owner].attitude, 18), 18);
        let status = wake(scene, state, world, player, owner, driver.frame);
        if status != n(0) {
            return status;
        }
    } else if old & 32 != 0 {
        flags(ai, 65503, 0);
        p(at(player.inventory, (owner * 4) as i16), 0, n(0));
    }
    n(0)
}
pub fn before(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    complete: &car_runtime::State,
    frame: Array<u16>,
) -> fix32 {
    if state.car_count != 3 || state.slots[0u16] != 2 {
        return n(-1);
    }
    if g(at(player.fields, 60), 13) != n(0) {
        player.finish_rank = rank(state, player, 2);
        if player.finish_rank == 0 {
            return n(-1);
        }
    }
    let driver = Driver::finish(2, frame);
    before_driver(scene, state, world, player, complete, &driver)
}

pub fn rank(state: &scene_parent::State, player: &player_world::Player, owner: u16) -> u16 {
    let score = g(at(player.fields, (owner * 30) as i16), 7);
    let mut rank = 1u16;
    let mut slot = 0u16;
    while slot < 9 {
        let peer = state.slots[slot];
        if peer != 65535 && peer != owner {
            if peer >= state.car_count {
                return 0;
            }
            if score < g(at(player.fields, (peer * 30) as i16), 7) {
                rank += 1;
            }
        }
        slot += 1;
    }
    rank
}

pub const AI_WORDS: u16 = 428;
const TUNING_STRIDE: u16 = 160;
pub const HOT_TUNING_OFFSET: u16 = 7 * TUNING_STRIDE;
pub const HOT_TUNING_WORDS: u16 = 60;
const OPPONENT_WORDS: u16 = 60;
const RANKS_WORD: u16 = 7 * OPPONENT_WORDS;

// Boundary reflection uses the look route's successor and the physical position.
pub fn realign_inactive(
    live: &vehicle_inactive::State, owner: u16, race: &car_runtime::InactiveFrame,
    world: &scene_world::World, context: &impact::Context,
) -> fix32 {
    let ids = &race.identities[0u16];
    let primary = race.primary;
    let finishing = race.finishing;
    if !finishing && (!DRIVING_LIVE_OPPONENTS || owner == primary || owner == 0) {
        return n(-1);
    }
    let saved2 = read_dseg_page(2);
    let saved3 = read_dseg_page(3);
    unsafe {
        write_dseg_page(2, DRIVING_ACTORS.first_sector() >> 8);
        write_dseg_page(3, race.effects_page);
    }
    let row = if finishing { ai() } else { opponent_row(race.opponent_rows, owner) };
    let route = routes(saved2);
    let entity = finish_drive::successor(&route, ids, row, true);
    let id = if entity >= n(0) { finish_drive::point(&route, ids, entity) } else { entity };
    unsafe {
        write_dseg_page(2, saved2);
        write_dseg_page(3, saved3);
    }
    if id < n(0) { return id; }
    let point: Buf<u16, 7> = Buf::new([0; 7]);
    let p = point.as_array();
    if !scene_world::load_collider_placement(world, id.lo_bits(), p) { return n(-4); }
    let body = live.poses.body_basis;
    let own = live.poses.physical_position;
    finish_drive::xz(p, body, g(p, 0) - g(own, 0), g(p, 2) - g(own, 2), true);
    let status = finish_drive::angle(p, context.angle, g(p, 0), g(p, 1));
    if status != n(0) { return status; }
    attitude::rotate(body, 0, 1, -g(p, 0), context.sine);
    collision::transform(p, live.poses.reference, at(live.sample, 24), true);
    attitude::put(p, 2, n(0));
    collision::transform(p, live.poses.reference, p, false);
    let push = fix32::from_words(32, 0);
    attitude::put(live.velocity, 0, g(live.velocity, 0) + fmul_lo32(g(p, 0), push));
    attitude::put(live.velocity, 2, g(live.velocity, 2) + fmul_lo32(g(p, 2), push));
    n(0)
}

pub fn opponent_row(rows: Array<u16>, owner: u16) -> Array<u16> {
    at(rows, ((owner - 1) * OPPONENT_WORDS) as i16)
}

pub fn load_opponent_tuning() {
    // The scene and car constructors have finished using this scratch range.
    // The opponent passes already map the actor bank to DSEG2.
    if HOT_TUNING_OFFSET > scene_boot::SCRATCH_END - scene_boot::SCRATCH_START
        || DRIVING_OPPONENT_TUNING.byte_len_hi != 0
        || DRIVING_OPPONENT_TUNING.byte_len_lo != (HOT_TUNING_OFFSET + HOT_TUNING_WORDS) * 2
    {
        halt(0x7fb3);
    }
    let saved = read_dseg_page(2);
    unsafe { write_dseg_page(2, DRIVING_ACTORS.first_sector() >> 8) };
    read(
        ptr(0x8000 + scene_boot::SCRATCH_START),
        DRIVING_OPPONENT_TUNING,
        fix32::zero(),
        HOT_TUNING_OFFSET,
    );
    effect_pool::restore(saved);
}

pub fn opponent(player: &player_world::Player, primary: u16, owner: u16, frame: Array<u16>) -> Driver {
    let rows = player.opponent_state;
    Driver {
        owner,
        frame,
        ai: opponent_row(rows, owner),
        tuning: ptr(0x8000 + scene_boot::SCRATCH_START + (owner - 1) * TUNING_STRIDE),
        player_rank: rows[RANKS_WORD + primary],
        rank: rows[RANKS_WORD + owner],
        finishing: false,
        tank_profile: ptr(0),
    }
}

pub fn primary_rank(state: &scene_parent::State, player: &player_world::Player, owner: u16) -> u16 {
    if DRIVING_LIVE_OPPONENTS { return player.opponent_state[RANKS_WORD + owner]; }
    rank(state, player, owner)
}

pub fn publish_primary_rank(state: &scene_parent::State, player: &player_world::Player) {
    let owner = state.slots[0u16];
    let mut rows = player.opponent_state;
    rows[RANKS_WORD + owner] = rank(state, player, owner);
}

#[link_cseg = "frame"]
pub fn check_opponents(state: &scene_parent::State, player: &player_world::Player) {
    let mut asset = reference(DRIVING_OPPONENT_EXPECTED, fix32::zero(), 7 * 67);
    let saved = read_dseg_page(3);
    unsafe { write_dseg_page(3, player.weapons.effect_page) };
    let mut owner = 1u16;
    while owner < state.car_count {
        let start = (owner - 1) * 67;
        mark(0x5200 | owner);
        expect_block(
            opponent_row(player.opponent_state, owner),
            &mut asset,
            start,
            60,
        );
        expect_block(at(state.cars[owner].metadata, 2), &mut asset, start + 60, 6);
        expect_word(
            player.opponent_state[RANKS_WORD + owner],
            &mut asset,
            start + 66,
        );
        owner += 1;
    }
    unsafe { write_dseg_page(3, saved) };
}

pub fn update_rank(state: &scene_parent::State, player: &player_world::Player, owner: u16) -> u16 {
    let mut rows = player.opponent_state;
    let mut value = rows[RANKS_WORD + owner];
    if g(at(player.fields, (owner * 30) as i16), 13) != n(0) {
        value = rank(state, player, owner);
        rows[RANKS_WORD + owner] = value;
    }
    value
}

// Only the spacing tick uses this scratch. Visit each unordered pair
// once, in ascending peer order for both endpoints, preserving ties.
fn neighbors(state: &scene_parent::State, player: &player_world::Player) {
    let range = g(player.opponent_tuning.as_array(), 0);
    let scratch: Buf<u16, 42> = Buf::new([0; 42]);
    let best = scratch.as_array();
    let mut i = 0u16;
    while i < 7 {
        p(best, i * 3, fix32::from_words(32768, 1562));
        i += 1;
    }
    i = 0;
    while i < 7 {
        let owner = state.slots[i + 2];
        if owner < state.car_count {
            let car = &state.cars[owner];
            let pos = at(car.motion, 18);
            let x = g(pos, 0);
            let z = g(pos, 2);
            let row = i * 3;
            let mut j = i + 1;
            while j < 7 {
                let peer = state.slots[j + 2];
                if peer < state.car_count && peer != owner {
                    let other = at(state.cars[peer].motion, 18);
                    let dx = x - g(other, 0);
                    let dz = z - g(other, 2);
                    let ax = dx.abs();
                    let az = dz.abs();
                    if ax < range && az < range {
                        let mut distance = ax + az - integer::sar(az, 1);
                        if ax < az {
                            distance = az + ax - integer::sar(ax, 1);
                        }
                        if distance < g(best, row) {
                            p(best, row, distance);
                            p(best, row + 1, dx);
                            p(best, row + 2, dz);
                        }
                        let next = j * 3;
                        if distance < g(best, next) {
                            p(best, next, distance);
                            p(best, next + 1, -dx);
                            p(best, next + 2, -dz);
                        }
                    }
                }
                j += 1;
            }
            let mut spacing = n(0);
            if g(best, row) < fix32::from_words(32768, 1562) {
                let basis = at(car.attitude, 18);
                let dot = integer::mul(g(best, row + 2), g(basis, 8))
                    + integer::mul(g(best, row + 1), g(basis, 6));
                spacing = if dot <= n(0) { n(2) } else { n(1) };
            }
            let ai = opponent_row(player.opponent_state, owner);
            p(ai, 3, spacing);
            flags(ai, 65535, 8);
        }
        i += 1;
    }
}

pub fn global_opponents(
    state: &scene_parent::State,
    world: &scene_world::World,
    player: &player_world::Player,
    number: fix32,
) -> fix32 {
    let ramp = number < n(200);
    let space = number > n(200) && number.lo_bits() & 31 == 0;
    if space {
        neighbors(state, player);
    }
    if !ramp {
        return n(0);
    }
    let saved2 = read_dseg_page(2);
    let mut status = n(0);
    let mut slot = 2u16;
    while slot < 9 && status == n(0) {
        let owner = state.slots[slot];
        if owner < state.car_count {
            let driver = opponent(player, state.slots[0u16], owner, ptr(0));
            if g(driver.ai, 2).lo_bits() & 1 != 0 {
                unsafe { write_dseg_page(2, DRIVING_ACTORS.first_sector() >> 8) };
                let route = routes(DRIVING_WORLD.first_sector() >> 8);
                let speed = integer::div_with_word_reciprocal(
                    integer::mul(number, g(driver.tuning, 64)), 200, 327,
                );
                status = far(state, world, player, &route, &driver, speed);
                effect_pool::restore(saved2);
            }
        }
        slot += 1;
    }
    status
}

pub fn before_driver(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    complete: &car_runtime::State,
    driver: &Driver,
) -> fix32 {
    let saved2 = read_dseg_page(2);
    let saved3 = read_dseg_page(3);
    unsafe {
        write_dseg_page(2, DRIVING_ACTORS.first_sector() >> 8);
        write_dseg_page(3, complete.page);
    }
    let mut status = visibility(scene, state, world, player, complete, driver);
    if status == n(0) && g(driver.ai, 2).lo_bits() & 1 != 0 {
        status = n(1);
    }
    effect_pool::restore(saved2);
    unsafe {
        write_dseg_page(3, saved3);
    }
    status
}
pub fn progress(
    state: &scene_parent::State,
    world: &scene_world::World,
    player: &player_world::Player,
    owner: u16,
    replay_checkpoint: bool,
) -> fix32 {
    let h = player.context_header.as_array();
    let saved = read_dseg_page(3);
    unsafe {
        write_dseg_page(3, world.grid.page);
    }
    let fields = at(player.fields, (owner * 30) as i16);
    let result: Buf<u16, 4> = Buf::new([0; 4]);
    let root = ptr(0xc000 + 10000);
    let route = player_route::Routes {
        header: at(root, h[8u16] as i16),
        points: at(root, h[10u16] as i16),
        count: h[11u16] / 14,
        ranges: at(root, h[12u16] as i16),
        items: at(root, h[14u16] as i16),
        packed_ranges: player.route_ranges_packed,
        hints: player.route_hints,
        hint_page: player.route_hint_page,
    };
    let position = at(state.cars[owner].motion, 18);
    let output = result.as_array();
    let mut status = n(-4);
    if g(fields, 0) != n(0) {
        status = n(0);
        if replay_checkpoint {
            let row = player_route::Car {
                route: fields,
                race: at(fields, 22),
                limit_laps: true,
            };
            status = player_route::cross(
                &route,
                world,
                &state.lifetime.identities,
                &row,
                position,
                output,
            );
        }
    }
    if status == n(0) {
        status = player_route::search(
            &route,
            world,
            &state.lifetime.identities,
            &player_route::Query {
                position,
                current: g(fields, 1),
                lap: g(fields, 12),
                limit: state.lifetime.limit,
                nearest: false,
                result: output,
            },
        );
        if status == n(0) {
            p(fields, 7, g(output, 1));
        }
    }
    unsafe {
        write_dseg_page(3, saved);
    }
    status
}
fn advance_rail(
    state: &scene_parent::State,
    world: &scene_world::World,
    player: &player_world::Player,
    route: &finish_drive::Routes,
    driver: &Driver,
    dt: fix32,
) -> fix32 {
    let car = &state.cars[driver.owner];
    let position = at(car.motion, 18);
    let mut status = n(0);
    finish_drive::advance_rail(position, car.motion, dt);
    if g(driver.ai, 2).lo_bits() & 8 != 0 {
        status = far(
            state,
            world,
            player,
            route,
            driver,
            rail_speed(driver, player),
        );
        if status == n(0) {
            flags(driver.ai, 65527, 0);
        }
    }
    status
}

fn advance_checkpoints(
    state: &scene_parent::State,
    world: &scene_world::World,
    player: &player_world::Player,
    route: &finish_drive::Routes,
    driver: &Driver,
) -> fix32 {
    let position = at(state.cars[driver.owner].motion, 18);
    let fields = at(player.fields, (driver.owner * 30) as i16);
    let mut status = finish_routes::advance_waypoints(
        &finish_routes::WaypointCar { ai: driver.ai, position },
        &player_route::Car {
            route: fields,
            race: at(fields, 22),
            limit_laps: true,
        },
        route,
        &state.lifetime.identities,
        world,
        state.runtime.seed,
    );
    if status == n(1) {
        status = far(
            state,
            world,
            player,
            route,
            driver,
            rail_speed(driver, player),
        );
    }
    status
}

fn update_turret(effects: Array<u16>, turret: Array<u16>, dt: fix32) {
    if g(turret, 9) > n(0) {
        let velocity = g(turret, 5);
        p(
            at(effects, 902),
            5,
            n(
                (g(at(effects, 902), 5) + integer::sar(integer::mul(dt, velocity), 6)).lo_bits()
                    as i16,
            ),
        );
        p(
            turret,
            5,
            integer::decay(integer::rate_step(velocity, n(1), dt), 7, dt),
        );
    }
}

// The ordered live tick calls this after visibility has selected the rail
// path. The incoming frame still holds the original timestep.
pub fn after_rail_driver(
    state: &scene_parent::State,
    world: &scene_world::World,
    player: &player_world::Player,
    driver: &Driver,
    active: bool,
) -> fix32 {
    let saved3 = read_dseg_page(3);
    unsafe { write_dseg_page(3, player.weapons.effect_page) };
    let dt = g(driver.frame, 0);
    let mut status = n(0);
    if active {
        let saved2 = read_dseg_page(2);
        unsafe { write_dseg_page(2, DRIVING_ACTORS.first_sector() >> 8) };
        let route = routes(saved2);
        status = advance_rail(state, world, player, &route, driver, dt);
        if status == n(0) {
            status = advance_checkpoints(state, world, player, &route, driver);
        }
        effect_pool::restore(saved2);
        if status == n(0) {
            status = progress(state, world, player, driver.owner, false);
        }
    }
    if status == n(0) {
        let car = &state.cars[driver.owner];
        update_turret(car.effects, car.input, dt);
    }
    unsafe { write_dseg_page(3, saved3) };
    status
}

pub fn after_driver(
    scene: &scene_query::Scene,
    state: &mut scene_parent::State,
    world: &mut scene_world::World,
    player: &mut player_world::Player,
    complete: &car_runtime::State,
    driver: &Driver,
) -> fix32 {
    let saved2 = read_dseg_page(2);
    let saved3 = read_dseg_page(3);
    unsafe {
        write_dseg_page(2, DRIVING_ACTORS.first_sector() >> 8);
        write_dseg_page(3, player.weapons.effect_page);
    }
    let frame = driver.frame;
    let dt = g(frame, 0);
    let owner = driver.owner;
    let car = &state.cars[owner];
    let effects = car.effects;
    let turret = car.input;
    let visible = car.visible;
    let fields = at(player.fields, (owner * 30) as i16);
    let route = routes(saved2);
    let position = at(car.motion, 18);
    let mut status = n(0);
    if g(frame, 3) != n(0) {
        if g(driver.ai, 2).lo_bits() & 1 == 0 {
            let c = driver.config(player);
            let horn: Buf<u16, 2> = Buf::new([0; 2]);
            let mut tail = horn.as_array();
            if driver.finishing {
                tail = ptr(0xc000 + player_world::TAIL_WORD + owner * 7);
            }
            let view = finish_drive::Car {
                present: true,
                state: driver.ai,
                controls: at(car.metadata, 2),
                horn: tail,
                position,
                velocity: car.motion,
                reference: car.attitude,
                local_speed: g(car.drive, 2),
                laps: g(fields, 12).lo_bits() as i16,
                visible,
                boost_timer: g(car.boost, 0),
                rank: driver.rank,
                player_rank: driver.player_rank,
                finish_owner: driver.finishing,
            };
            let f = finish_drive::Frame {
                dt,
                seed: state.runtime.seed,
            };
            status = finish_drive::steer_and_recover(
                &view,
                &route,
                &state.lifetime.identities,
                world,
                &c,
                &f,
            );
            if status == n(0) && !driver.finishing && visible {
                status = opponent_combat::decide(state, player, driver);
                if status == n(1) {
                    status = opponent_combat::prepare_shot(state, player, driver);
                    if status == n(0) {
                        effect_pool::restore(saved2);
                        status =
                            player_world::prepare(scene, state, world, complete, player, frame);
                        unsafe { write_dseg_page(2, DRIVING_ACTORS.first_sector() >> 8) };
                    }
                }
            }
            if status == n(0) {
                finish_drive::publish_controls(&view, &c, &f);
            }
        } else {
            status = advance_rail(state, world, player, &route, driver, dt);
        }
        if status == n(0) {
            status = advance_checkpoints(state, world, player, &route, driver);
        }
    }
    effect_pool::restore(saved2);
    if status == n(0) && g(frame, 3) != n(0) {
        status = progress(state, world, player, owner, false);
    }
    if status == n(0) {
        update_turret(effects, turret, dt);
        if driver.finishing && visible {
            let mut bytes = ptr(0xc000 + player_world::TAIL_WORD + owner * 7);
            bytes[0u16] = 0;
            bytes[1u16] = 0;
            let timer = bytes[2u16];
            if timer != 0 {
                if dt < n(timer as i16) {
                    bytes[2u16] = timer - dt.lo_bits();
                } else {
                    bytes[2u16] = 0;
                }
            }
        }
    }
    unsafe {
        write_dseg_page(3, saved3);
    }
    status
}
