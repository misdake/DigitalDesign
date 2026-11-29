//! Passive trace compiled into the reference overlay for one recorded tick.
use std::{cell::RefCell, panic::Location};

use crate::{drive, object_query::TankId, session::Session, vehicle_startup::Player};

pub struct Driver {
    pub id: usize,
    pub entity: u32,
    pub slot: u8,
    pub visible: bool,
    pub active: bool,
    pub launch_eligible: bool,
    pub input: drive::Input,
    pub position: [i32; 3],
    pub velocity: [i32; 3],
    pub seed: u32,
}

pub enum Event {
    Enter(&'static str, u32, i32),
    Leave,
    Tank(Driver),
    Opponent {
        id: usize,
        far: bool,
        driving: bool,
        visible: bool,
        flags: u32,
        position: [i32; 3],
        velocity: [i32; 3],
        input: drive::Input,
        after: bool,
    },
    Random {
        file: &'static str,
        line: u32,
        shared: bool,
        before: u32,
        after: u32,
    },
}

struct Capture {
    shared: *const u32,
    events: Vec<Event>,
    world_end: Option<WorldEnd>,
    after_world: Option<Vec<u8>>,
}
type WorldEnd = Box<dyn FnOnce(&Session) -> Vec<u8>>;
thread_local! {
    static TRACE: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

pub fn begin(seed: &u32, world_end: impl FnOnce(&Session) -> Vec<u8> + 'static) {
    TRACE.with_borrow_mut(|trace| {
        assert!(trace.is_none());
        *trace = Some(Capture {
            shared: seed,
            events: Vec::new(),
            world_end: Some(Box::new(world_end)),
            after_world: None,
        });
    });
}

pub fn finish() -> (Vec<Event>, Vec<u8>) {
    TRACE.with_borrow_mut(|trace| {
        let capture = trace.take().expect("No frame trace");
        (
            capture.events,
            capture.after_world.expect("World update did not finish"),
        )
    })
}

pub fn world_end(session: &Session) {
    let capture = TRACE.with_borrow_mut(|trace| {
        trace
            .as_mut()
            .map(|trace| trace.world_end.take().expect("Duplicate world update"))
    });
    if let Some(capture) = capture {
        let snapshot = capture(session);
        TRACE.with_borrow_mut(|trace| trace.as_mut().unwrap().after_world = Some(snapshot));
    }
}

fn push(event: Event) -> bool {
    TRACE.with_borrow_mut(|trace| {
        let Some(trace) = trace else { return false };
        trace.events.push(event);
        true
    })
}

pub struct Scope(bool);
impl Drop for Scope {
    fn drop(&mut self) {
        if self.0 {
            push(Event::Leave);
        }
    }
}

pub fn enter(phase: &'static str, owner: u32, method: i32) -> Scope {
    Scope(push(Event::Enter(phase, owner, method)))
}

pub fn tank(id: TankId, car: &Player, frame: &crate::vehicle::Frame, seed: u32) {
    push(Event::Tank(Driver {
        id: id.0,
        entity: car.physics.entity.0,
        slot: car.slot,
        visible: car.visible,
        active: frame.drive.active,
        launch_eligible: frame.drive.launch_eligible,
        input: frame.input,
        position: car.physics.motion.poses.base_position,
        velocity: car.physics.motion.velocity,
        seed,
    }));
}

pub fn opponent(id: TankId, car: &Player, far: bool, after: bool) {
    push(Event::Opponent {
        id: id.0,
        far,
        driving: car.race.driving,
        visible: car.visible,
        flags: car.ai.unwrap().flags,
        position: car.physics.motion.poses.base_position,
        velocity: car.physics.motion.velocity,
        input: car.input.drive,
        after,
    });
}

pub fn random(seed: &u32, before: u32, caller: &'static Location<'static>) {
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace {
            trace.events.push(Event::Random {
                file: caller.file(),
                line: caller.line(),
                shared: std::ptr::eq(trace.shared, seed),
                before,
                after: *seed,
            });
        }
    });
}
