//! Authored pickup bindings and live flight, inventory and shared light state.
use super::pickup_snapshot;
use serde_json::{Value, json};
use tankracer_game::{
    actor_startup::{Actor, pickup::Pickup},
    object_query::ObstacleId,
    powerup,
    vehicle_runtime::SinglePlayer,
};

pub fn airborne(world: &SinglePlayer) -> Vec<u8> {
    // The directory has one (object, first record) pair per pickup, padded
    // to one sector. Each trajectory starts with its required basis and
    // separation and ends with a zero record.
    const DIRECTORY_RECORDS: usize = 8;
    let geometry = *world.objects.components.actors.pickup_geometry();
    let mut records = vec![[0u16; 8]; DIRECTORY_RECORDS];
    let mut profiles = Vec::<(Vec<[u16; 8]>, u16)>::new();
    let pickups = (0..world.objects.world.colliders.len()).filter_map(|id| {
        let Actor::Powerup(pickup) = world.objects.components.actors.get(ObstacleId(id))? else {
            return None;
        };
        Some((id, pickup))
    });
    for (index, (id, source)) in pickups.enumerate() {
        assert!(index < 30);
        let mut pose = world.objects.world.colliders[id].pose;
        let mut first = 0;
        if source.flight.angular == [0; 3]
            && pose.matrix.0.iter().all(|&v| i16::try_from(v).is_ok())
        {
            let mut header = [0; 16];
            for (word, value) in header.iter_mut().zip(pose.matrix.0) {
                *word = value as u16;
            }
            header[9] = geometry.separation as u16;
            header[10] = (geometry.separation >> 16) as u16;
            let mut profile = vec![
                header[..8].try_into().unwrap(),
                header[8..].try_into().unwrap(),
            ];
            let mut pickup = Pickup {
                flight: powerup::Flight::default(),
                kind: source.kind,
                model: source.model.clone(),
                parachute: source.parachute.clone(),
                parachute_mesh: source.parachute_mesh,
                ground: source.ground,
                fall_range: source.fall_range,
                phase: source.phase,
                added_lap: source.added_lap,
                regeneration: source.regeneration,
                restitution: source.restitution,
                auxiliary: source.auxiliary,
                mass: source.mass,
            };
            let mut flags = 1;
            let mut frame = powerup::Frame {
                dt: 50,
                number: 0,
                entity: 0,
                player: pose.position,
                camera: [0; 3],
                visibility: 0,
                auxiliary_active: false,
                separation: geometry.separation,
                diameter: geometry.diameter,
            };
            while pickup.ground.wrapping_add(geometry.diameter as i32) < pose.position[1] {
                assert!(
                    profile.len() <= 128,
                    "pickup flight exceeds the authored horizon"
                );
                let before = pose;
                let angular = pickup.flight.angular;
                assert_eq!(
                    pickup.phase(&mut pose, &mut flags, frame, world.terrain()),
                    Ok(powerup::Action::None),
                );
                assert_eq!(flags, 1);
                let mut row = [0u16; 8];
                let mut signs = 0u16;
                for (axis, (before, after)) in
                    before.matrix.0.into_iter().zip(pose.matrix.0).enumerate()
                {
                    let delta = after.wrapping_sub(before);
                    assert!((-256..=255).contains(&delta));
                    row[axis / 2] |= (delta as u16 & 255) << (8 * (axis % 2));
                    signs |= u16::from(delta < 0) << axis;
                }
                row[4] |= (signs & 255) << 8;
                row[5] = (signs >> 8) | 8;
                for (axis, bit) in [(0, 2), (2, 4)] {
                    let delta = pickup.flight.angular[axis].wrapping_sub(angular[axis]);
                    assert!(delta == 25 || delta == -25);
                    if delta > 0 {
                        row[5] |= bit;
                    }
                }
                let [x, y, z] =
                    std::array::from_fn(|i| pose.position[i].wrapping_sub(before.position[i]));
                assert!((-512..=511).contains(&x) && (-512..=511).contains(&z));
                let y = i8::try_from(y + 256).unwrap() as u8;
                row[6] = (x as u16 & 1023) | (z as u16 & 63) << 10;
                row[7] = ((z as u16 & 1023) >> 6) | (u16::from(y) << 8);
                profile.push(row);
                frame.number += 1;
            }
            if profile.len() > 2 {
                profile.push([0; 8]);
                first = if let Some((_, first)) = profiles.iter().find(|(p, _)| *p == profile) {
                    *first
                } else {
                    // The two-record header must stay within one sector.
                    if records.len() % 2 != 0 {
                        records.push([0; 8]);
                    }
                    let first = u16::try_from(records.len() + 2).unwrap();
                    records.extend_from_slice(&profile);
                    profiles.push((profile, first));
                    first
                };
            }
        }
        records[index / 4][(index % 4) * 2] = u16::try_from(id).unwrap();
        records[index / 4][(index % 4) * 2 + 1] = first;
    }
    assert!(records.len() * 16 <= usize::from(u16::MAX));
    records
        .into_iter()
        .flatten()
        .flat_map(u16::to_le_bytes)
        .collect()
}
pub fn configuration(world: &SinglePlayer) -> Vec<Value> {
    let mut out = Vec::new();
    for id in 0..world.objects.world.colliders.len() {
        let Some(Actor::Powerup(_)) = world.objects.components.actors.get(ObstacleId(id)) else {
            continue;
        };
        let o = world.objects.components.objects[id].as_ref().unwrap();
        let config = o.data.auxiliary.as_ref().unwrap();
        let mut gains = Vec::new();
        for g in [
            config.bounce,
            config.friction,
            config.push,
            config.velocity,
            config.spin,
        ] {
            gains.extend([g.multiplier, u16::from(g.shift)]);
        }
        out.push(json!({"object":id,"kind":3,"name":config.shape_name,"gravity":config.gravity,"gains":gains,
            "current_mesh":o.data.mesh.map_or(-1,|m|m.index() as i32),"private_mesh":o.auxiliary_mesh.map_or(-1,|m|m.index() as i32),
            "active":o.auxiliary_active,"motion_count":o.auxiliary_motion.as_ref().map_or(0,|m|m.faces.len()),"visibility":o.data.visibility.distance,"reference_alias":false,"attached_count":0}));
    }
    out
}
pub fn flights(world: &SinglePlayer) -> Vec<i32> {
    let out: Vec<_> = flight_rows(world)
        .into_iter()
        .flat_map(|(_, row)| row)
        .collect();
    assert_eq!(out.len(), 810);
    out
}
pub fn flight_rows(world: &SinglePlayer) -> Vec<(usize, Vec<i32>)> {
    let mut rows = Vec::new();
    for id in 0..world.objects.world.colliders.len() {
        let Some(Actor::Powerup(p)) = world.objects.components.actors.get(ObstacleId(id)) else {
            continue;
        };
        let f = &p.flight;
        let mut out = Vec::with_capacity(27);
        out.extend(f.angular);
        out.extend(f.normal);
        out.extend([
            f.blink_time,
            f.blink_count as i32,
            f.delay,
            i32::from(f.disabled),
            i32::from(f.parachute.is_some()),
            p.ground,
            p.fall_range,
            p.regeneration,
        ]);
        if let Some(q) = f.parachute {
            out.extend(q.matrix.0);
            out.extend(q.position);
        } else {
            out.extend([0; 12]);
        }
        out.push(p.kind as i32);
        rows.push((id, out));
    }
    rows
}
pub fn capture(world: &SinglePlayer) -> Vec<u16> {
    let mut values = flights(world);
    for entry in &world.vehicles.entries[..2] {
        let p = entry.as_ref().unwrap();
        values.extend([
            p.inventory.weapon as i32,
            i32::from(p.inventory.ammo),
            p.physics.contact.response.timer,
        ]);
    }
    values.extend(pickup_snapshot::values(
        &world.shared.pickup,
        &world.shared.pool,
    ));
    values
        .into_iter()
        .flat_map(|v| [v as u16, (v >> 16) as u16])
        .collect()
}
