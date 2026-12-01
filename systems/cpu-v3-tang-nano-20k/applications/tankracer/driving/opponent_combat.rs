//! AITank awareness and weapon decisions between physics and control publication.
#![link_cseg = "vehicle"]
use super::*;

fn n(value: i16) -> fix32 {
    integer::from_i16(value)
}

fn g(data: Array<u16>, column: u16) -> fix32 {
    attitude::get(data, column)
}

fn p(data: Array<u16>, column: u16, value: fix32) {
    attitude::put(data, column, value);
}

fn range(weapon: fix32) -> fix32 {
    if weapon == n(3) {
        return fix32::from_words(6144, 1);
    }
    if weapon == n(5) {
        return fix32::from_words(61440, 0);
    }
    if weapon == n(0) || weapon == n(4) || weapon == n(10) {
        return fix32::from_words(40960, 0);
    }
    fix32::from_words(51200, 0)
}

fn slot_at(index: u16) -> u16 {
    let mut slot = index + 2;
    if slot >= 9 {
        slot -= 9;
    }
    slot
}

fn available(
    state: &scene_parent::State,
    player: &player_world::Player,
    slot: u16,
    owner: u16,
) -> bool {
    let peer = state.slots[slot];
    if peer >= state.car_count || peer == owner {
        return false;
    }
    slot < 2 || g(finish_driver::opponent_row(player.opponent_state, peer), 2).lo_bits() & 1 == 0
}

fn target(
    state: &scene_parent::State,
    player: &player_world::Player,
    driver: &finish_driver::Driver,
    weapon: fix32,
) {
    let position = at(state.cars[driver.owner].motion, 18);
    let radius = range(weapon);
    let mut best = fix32::from_words(40960, 15);
    let mut selected = n(0);
    let mut found = n(0);
    let mut i = 0u16;
    while i < 9 {
        let slot = slot_at(i);
        if available(state, player, slot, driver.owner) {
            let peer = state.slots[slot];
            let other = at(state.cars[peer].motion, 18);
            let x = g(position, 0) - g(other, 0);
            let z = g(position, 2) - g(other, 2);
            if x.abs() < radius && z.abs() < radius {
                let distance = attitude::length2(x, z);
                if distance < best {
                    best = distance;
                    selected = fix32::from_words(peer, 0);
                    found = n(1);
                }
            }
        }
        i += 1;
    }
    p(driver.ai, 20, found);
    p(driver.ai, 21, selected);
}

fn awareness(
    state: &scene_parent::State,
    player: &player_world::Player,
    driver: &finish_driver::Driver,
) -> fix32 {
    let car = &state.cars[driver.owner];
    if (car.entity.lo_bits() ^ g(driver.frame, 26).lo_bits()) & 4 != 0 {
        return n(0);
    }
    let position = at(car.motion, 18);
    let dt = g(driver.frame, 0);
    let radius = g(driver.tuning, 66);
    let maximum = g(driver.tuning, 71);
    let mut value = g(driver.ai, 22);
    let mut observed = false;
    let mut i = 0u16;
    while i < 9 {
        let slot = slot_at(i);
        if available(state, player, slot, driver.owner) {
            let other = at(state.cars[state.slots[slot]].motion, 18);
            let x = g(position, 0) - g(other, 0);
            let z = g(position, 2) - g(other, 2);
            if x.abs() < radius && z.abs() < radius {
                let mut distance = attitude::length2(x, z);
                if distance > radius {
                    distance = radius;
                }
                let fraction = integer::div(integer::mul(radius - distance, dt), radius);
                let mut amount = integer::mul(g(driver.tuning, 67), n(4));
                if integer::mul(g(car.attitude, 6), x) + integer::mul(g(car.attitude, 8), z) < n(0)
                {
                    amount = integer::sar(
                        integer::mul(amount, g(driver.tuning, 69)),
                        g(driver.tuning, 70).lo_bits(),
                    );
                }
                value = value + integer::mul(amount, fraction);
                if value > maximum {
                    value = maximum;
                }
                observed = true;
            }
        }
        i += 1;
    }
    if !observed {
        value = value - integer::mul(integer::mul(g(driver.tuning, 68), dt), n(4));
        if value < n(0) {
            value = n(0);
        }
    }
    p(driver.ai, 22, value);
    n(0)
}

// Both signed inputs are bounded by a full turn plus the gun's lead offset.
fn wrap(mut angle: fix32) -> fix32 {
    let circle = fix32::from_words(65520, 0);
    if angle > n(32760) {
        angle = angle - circle;
    }
    if angle < n(-32760) {
        angle = angle + circle;
    }
    angle
}

fn approach(yaw: Array<u16>, target: fix32, rate: fix32, dt: fix32) {
    let value = n(g(yaw, 0).lo_bits() as i16);
    let delta = wrap(value - target);
    if delta == n(0) {
        return;
    }
    let step = integer::mul(rate, n(dt.lo_bits() as i16));
    let mut next = value - step;
    if delta < n(0) {
        next = value + step;
    }
    next = n(next.lo_bits() as i16);
    let remaining = wrap(next - target);
    if (delta < n(0) && remaining > n(0)) || (delta > n(0) && remaining < n(0)) {
        next = n(target.lo_bits() as i16);
    }
    p(yaw, 0, next);
}

fn aim(
    state: &scene_parent::State,
    player: &mut player_world::Player,
    driver: &finish_driver::Driver,
    weapon: fix32,
    peer: u16,
) -> fix32 {
    let car = &state.cars[driver.owner];
    let position = at(car.motion, 18);
    let other = at(state.cars[peer].motion, 18);
    let x = g(other, 0) - g(position, 0);
    let z = g(other, 2) - g(position, 2);
    let radius = range(weapon);
    if x.abs() >= radius || z.abs() >= radius {
        p(driver.ai, 20, n(0));
        p(driver.ai, 21, n(0));
        return n(0);
    }
    let v: Buf<u16, 4> = Buf::new([0; 4]);
    finish_drive::xz(v.as_array(), car.attitude, x, z, true);
    let mut lx = g(v.as_array(), 0);
    let mut lz = g(v.as_array(), 1);
    while lx > n(32767) || lz > n(32767) {
        lx = integer::sar(lx, 1);
        lz = integer::sar(lz, 1);
    }
    let target = attitude::angle(player.angle, -lx, lz);
    if target == n(-1) {
        return n(-2);
    }
    let mut offset = g(driver.ai, 29);
    if weapon == n(3) {
        offset = n(3640);
    } else if weapon == n(5) {
        offset = n(5460);
    }
    let dt = g(driver.frame, 0);
    let yaw = at(car.effects, 912);
    approach(yaw, target + offset, g(driver.tuning, 73), dt);
    let delta = wrap(n(g(yaw, 0).lo_bits() as i16) - target).abs();
    if delta < g(driver.tuning, 74) {
        let time = g(driver.ai, 23) + dt;
        p(driver.ai, 23, time);
        if time <= g(driver.ai, 26) {
            return n(0);
        }
        if delta >= g(driver.tuning, 75) + offset {
            p(driver.ai, 24, n(0));
            return n(0);
        }
        if g(at(car.suspension, 66), 0) < n(1) {
            finish_drive::xz(v.as_array(), car.effects, x, z, true);
            let allowed = peer == state.slots[0u16]
                && (weapon == n(3)
                    || weapon == n(5)
                    || (weapon == n(0)
                        && g(v.as_array(), 0).abs() < n(2048)
                        && g(v.as_array(), 1).abs() < fix32::from_words(40960, 0)));
            if !allowed {
                if g(driver.ai, 24) == n(0) {
                    return n(1);
                }
                return n(0);
            }
            let warning = g(driver.ai, 24) + dt;
            p(driver.ai, 24, warning);
            if warning <= g(driver.tuning, 72) {
                player.threatened = true;
                return n(0);
            }
            return n(1);
        }
    } else {
        let mut time = g(driver.ai, 23) - dt;
        if time < n(0) {
            time = n(0);
        }
        p(driver.ai, 23, time);
    }
    p(driver.ai, 24, n(0));
    n(0)
}

pub fn decide(
    state: &scene_parent::State,
    player: &mut player_world::Player,
    driver: &finish_driver::Driver,
) -> fix32 {
    let car = &state.cars[driver.owner];
    let mut flags = g(driver.ai, 2);
    let mut low = flags.lo_bits() & 65519;
    if g(at(car.metadata, 2), 2).abs() > g(driver.tuning, 65) {
        low |= 16;
    }
    flags = fix32::from_words(low, flags.hi_bits());
    p(driver.ai, 2, flags);
    let status = awareness(state, player, driver);
    if status != n(0) {
        return status;
    }
    let weapon = g(at(player.inventory, (driver.owner * 4) as i16), 0);
    let dt = g(driver.frame, 0);
    if weapon == n(1) || weapon == n(2) {
        let warning = g(driver.ai, 24);
        if warning >= n(1) {
            p(driver.ai, 24, warning + dt);
            player.threatened = true;
            if warning + dt > g(driver.tuning, 72) {
                return n(1);
            }
        } else if low & 16 != 0 {
            p(driver.ai, 24, warning + dt);
        } else {
            let mine_time = g(driver.ai, 25) + dt;
            p(driver.ai, 25, mine_time);
            if mine_time > n(5000) {
                p(driver.ai, 24, warning + dt);
            }
        }
        return n(0);
    }
    if weapon == n(7) {
        return n(1);
    }
    if weapon == n(8) {
        if integer::sar(integer::mul(g(driver.tuning, 71), n(7)), 3) <= g(driver.ai, 22) {
            return n(1);
        }
        return n(0);
    }
    if g(driver.ai, 22) >= g(driver.tuning, 71) {
        if g(driver.ai, 20) == n(0) {
            target(state, player, driver, weapon);
            approach(at(car.effects, 912), n(0), g(driver.tuning, 73), dt);
            return n(0);
        }
        if weapon == n(0) || weapon == n(4) || weapon == n(10) || weapon == n(3) || weapon == n(5) {
            let peer = g(driver.ai, 21);
            if peer.hi_bits() != 0 || peer.lo_bits() >= state.car_count {
                return n(-4);
            }
            return aim(state, player, driver, weapon, peer.lo_bits());
        }
        return n(0);
    }
    p(driver.ai, 20, n(0));
    p(driver.ai, 21, n(0));
    n(0)
}

pub fn prepare_shot(
    state: &scene_parent::State,
    player: &player_world::Player,
    driver: &finish_driver::Driver,
) -> fix32 {
    let seed = random::next(g(state.runtime.seed, 0));
    p(state.runtime.seed, 0, seed);
    p(driver.ai, 23, n(0));
    p(driver.ai, 24, n(0));
    let index = (seed.lo_bits() >> 4) & 7;
    let mut error = g(player.opponent_tuning.as_array(), 1 + index);
    if index & 1 != 0 {
        error = -error;
    }
    p(driver.ai, 29, error);
    let own = g(at(player.fields, (driver.owner * 30) as i16), 7);
    let primary = g(at(player.fields, (state.slots[0u16] * 30) as i16), 7);
    let mut span = g(driver.ai, 27);
    let mut base = g(driver.tuning, 77);
    if own < primary {
        span = g(driver.ai, 28);
        base = g(driver.tuning, 76);
    }
    let seed = random::next(g(state.runtime.seed, 0));
    p(state.runtime.seed, 0, seed);
    if span == n(0) {
        return n(-2);
    }
    let roll = fix32::from_words((seed.lo_bits() >> 4) | (seed.hi_bits() << 12), 0);
    p(
        driver.ai,
        26,
        roll - integer::mul(integer::div(roll, span), span) + base,
    );
    n(0)
}

pub fn blast(
    state: &scene_parent::State,
    player: &player_world::Player,
    origin: Array<u16>,
    owner: fix32,
) {
    let mut slot = 2u16;
    while slot < 9 {
        let peer = state.slots[slot];
        if peer < state.car_count && state.cars[peer].entity != owner {
            let ai = finish_driver::opponent_row(player.opponent_state, peer);
            if g(ai, 2).lo_bits() & 1 == 0 {
                let tuning = player.opponent_tuning.as_array();
                let columns = 9 + (peer - 1) * 3;
                let position = at(state.cars[peer].motion, 18);
                let x = g(origin, 0) - g(position, 0);
                let z = g(origin, 2) - g(position, 2);
                let radius = g(tuning, columns + 1);
                if x.abs() < radius && z.abs() < radius {
                    let mut distance = attitude::length2(x, z);
                    if distance > radius {
                        distance = radius;
                    }
                    let gain = integer::div(
                        integer::mul(integer::sar(radius - distance, 12), g(tuning, columns + 2)),
                        radius,
                    );
                    let mut value = g(ai, 22) + integer::mul(gain, n(4096));
                    let maximum = g(tuning, columns);
                    if value > maximum {
                        value = maximum;
                    }
                    p(ai, 22, value);
                }
            }
        }
        slot += 1;
    }
}
