//! Moving-car sweeps in original racer-slot order, retaining local/world hits.
use crate::dsl_rt::*;
use crate::{attitude, collision, driving, integer, object_query};
pub struct Car {
    pub entity: fix32,
    pub present: bool,
    pub disabled: bool,
    pub visible: bool,
    pub ai_disabled: bool,
    pub position: Array<u16>,
    pub basis: Array<u16>,
    pub turret: Array<u16>,
    pub velocity: Array<u16>,
    pub bounds: Array<u16>,
    pub radius: fix32,
}
pub struct Cars {
    pub records: Array<Car>,
    // Gameplay borrows the authoritative cars. Detached fixtures keep records.
    // An in-range live candidate borrows the vehicle effects bank for its
    // collision state, then returns to the projectile's DSEG3 component.
    pub live: Array<driving::Car>,
    pub bounds: Array<u16>,
    pub effects_page: u16,
    pub count: u16,
    pub slots: Array<u16>,
    pub present: bool,
}
impl Cars {
    pub fn has(&self, id: u16) -> bool {
        id < self.count && (self.live.as_ptr().addr() != 0 || self.records[id].present)
    }

    pub fn position(&self, id: u16) -> Array<u16> {
        if self.live.as_ptr().addr() != 0 {
            return at(self.live[id].motion, 18);
        }
        self.records[id].position
    }

    pub fn entity(&self, id: u16) -> fix32 {
        if self.live.as_ptr().addr() != 0 {
            return self.live[id].entity;
        }
        self.records[id].entity
    }

    pub fn row(&self, id: u16) -> Car {
        if self.live.as_ptr().addr() == 0 {
            return self.records[id];
        }
        let car = &self.live[id];
        let bounds = at(self.bounds, car.profile * 14);
        let previous = read_dseg_page(3);
        if previous != self.effects_page {
            unsafe {
                write_dseg_page(3, self.effects_page);
            }
        }
        let disabled = fix32::load_words(car.effects, 950) != fix32::zero();
        if previous != self.effects_page {
            unsafe {
                write_dseg_page(3, previous);
            }
        }
        Car {
            entity: car.entity,
            present: true,
            disabled,
            visible: car.visible,
            ai_disabled: false,
            position: at(car.motion, 18),
            basis: car.attitude,
            turret: car.effects,
            velocity: car.motion,
            bounds,
            radius: g(bounds, 6),
        }
    }
}

pub struct Hit {
    pub vehicle: fix32,
    pub world: object_query::SegmentHit,
    pub local: object_query::SegmentHit,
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
fn at(words: Array<u16>, off: u16) -> Array<u16> {
    unsafe { words.as_ptr().add(off as i16).as_u16_array() }
}
pub fn zero() -> Hit {
    Hit {
        vehicle: n(-1),
        world: object_query::SegmentHit {
            point: Buf::new([0; 6]),
            normal: Buf::new([0; 6]),
        },
        local: object_query::SegmentHit {
            point: Buf::new([0; 6]),
            normal: Buf::new([0; 6]),
        },
    }
}
pub fn find(cars: &Cars, entity: fix32) -> u16 {
    if !cars.present {
        return 65535;
    }
    let mut i = 0u16;
    while i < cars.count {
        if cars.has(i) && cars.entity(i) == entity {
            return i;
        }
        i += 1;
    }
    65535
}
struct Segment {
    old: Array<u16>,
    current: Array<u16>,
}
fn query_live(segment: &Segment, dt: fix32, cars: &Cars, id: u16, hit: &mut Hit) -> fix32 {
    let row = cars.row(id);
    if row.disabled {
        return fix32::zero();
    }
    query(segment, dt, &row, hit)
}
fn query(segment: &Segment, dt: fix32, car: &Car, out: &mut Hit) -> fix32 {
    let old = segment.old;
    let current = segment.current;
    let mut i = 0u16;
    let a: Buf<u16, 6> = Buf::new([0; 6]);
    let b: Buf<u16, 6> = Buf::new([0; 6]);
    let relative: Buf<u16, 6> = Buf::new([0; 6]);
    while i < 3 {
        p(relative.as_array(), i, g(old, i) - g(car.position, i));
        i += 1;
    }
    collision::transform(a.as_array(), car.basis, relative.as_array(), true);
    i = 0;
    while i < 3 {
        p(
            relative.as_array(),
            i,
            g(current, i)
                - integer::sar(fmul_lo32(g(car.velocity, i), dt), 14)
                - g(car.position, i),
        );
        i += 1;
    }
    collision::transform(b.as_array(), car.basis, relative.as_array(), true);
    let mut hit = object_query::SegmentHit {
        point: Buf::new([0; 6]),
        normal: Buf::new([0; 6]),
    };
    let mut code = object_query::segment_box(a.as_array(), b.as_array(), car.bounds, &mut hit);
    if code == 3 {
        return n(-2);
    }
    if code == 2 {
        let direction: Buf<u16, 6> = Buf::new([0; 6]);
        i = 0;
        while i < 3 {
            p(
                direction.as_array(),
                i,
                g(b.as_array(), i) - g(a.as_array(), i),
            );
            i += 1;
        }
        if collision::distance(direction.as_array()) > n(2) {
            collision::normalize(direction.as_array());
            let behind: Buf<u16, 6> = Buf::new([0; 6]);
            i = 0;
            while i < 3 {
                p(
                    behind.as_array(),
                    i,
                    g(a.as_array(), i)
                        - fmul_lo32(g(direction.as_array(), i), integer::sar(car.radius, 11)),
                );
                i += 1;
            }
            code = object_query::segment_box(behind.as_array(), a.as_array(), car.bounds, &mut hit);
            if code == 3 {
                return n(-2);
            }
        }
    }
    if code != 1 {
        return n(0);
    }
    let normal: Buf<u16, 6> = Buf::new([0; 6]);
    collision::transform(normal.as_array(), car.basis, hit.normal.as_array(), false);
    let normalized: Buf<u16, 6> = Buf::new([0; 6]);
    vec3::store_words(
        normalized.as_array(),
        0,
        vec3::load_words(current, 0) - vec3::load_words(old, 0),
    );
    collision::normalize(normalized.as_array());
    let mut dot = n(0);
    i = 0;
    while i < 3 {
        dot = dot
            + integer::trunc_shift(
                fmul_lo32(g(normalized.as_array(), i), g(normal.as_array(), i)),
                12,
            );
        i += 1;
    }
    if dot >= n(0) {
        return n(0);
    }
    collision::transform(
        out.world.point.as_array(),
        car.basis,
        hit.point.as_array(),
        false,
    );
    i = 0;
    while i < 3 {
        p(
            out.world.point.as_array(),
            i,
            g(out.world.point.as_array(), i) + g(car.position, i),
        );
        p(out.world.normal.as_array(), i, g(normal.as_array(), i));
        p(out.local.point.as_array(), i, g(hit.point.as_array(), i));
        p(out.local.normal.as_array(), i, g(hit.normal.as_array(), i));
        i += 1;
    }
    n(1)
}
// The owner is optional; owner ID zero is a valid distinct value when present.
pub fn cars(
    cars: &Cars,
    owner: fix32,
    has_owner: bool,
    old: Array<u16>,
    current: Array<u16>,
    frame: &mut Frame,
) -> fix32 {
    let zero = fix32::zero();
    if !cars.present {
        return zero;
    }
    // Reuse the origin and length for all ordered broad tests. Only a box hit
    // needs to materialize the displacement for normalization.
    let start = vec3::load_words(old, 0);
    let movement = vec3::load_words(current, 0) - start;
    let length = integer::distance_xyz(movement.x(), movement.y(), movement.z());
    let segment = Segment { old, current };
    let live = cars.live.as_ptr().addr() != 0;
    let mut slot = cars.slots.as_ptr();
    let end = slot.add(9).addr();
    while slot.addr() != end {
        let id = unsafe { slot.read(0) };
        slot = slot.add(1);
        if id == 65535 {
            continue;
        }
        if id >= cars.count {
            return n(-4);
        }
        let mut position = unsafe { Ptr::from_addr(0).as_u16_array() };
        let mut radius = fix32::zero();
        if live {
            let car = &cars.live[id];
            if has_owner && car.entity == owner {
                continue;
            }
            position = at(car.motion, 18);
            radius = fix32::load_words(cars.bounds, car.profile * 14 + 12);
        } else {
            let car = &cars.records[id];
            if !car.present {
                return n(-4);
            }
            if car.disabled || (has_owner && car.entity == owner) {
                continue;
            }
            position = car.position;
            radius = car.radius;
        }
        // Most candidates end here. Materialize a live collision row and
        // borrow its effects page only for the narrow phase.
        if (fix32::load_words(position, 0) - start.x()).abs() - length >= radius
            || (fix32::load_words(position, 4) - start.z()).abs() - length >= radius
            || (fix32::load_words(position, 2) - start.y()).abs() - length >= radius
        {
            continue;
        }
        let hit = &mut frame.hit[0u16];
        let status = if live {
            query_live(&segment, frame.dt, cars, id, hit)
        } else {
            query(&segment, frame.dt, &cars.records[id], hit)
        };
        if status != zero {
            if status == fix32::from_words(1, 0) {
                hit.vehicle = fix32::from_words(id, 0);
            }
            return status;
        }
    }
    zero
}
pub struct Frame {
    pub dt: fix32,
    pub hit: Array<Hit>,
}
