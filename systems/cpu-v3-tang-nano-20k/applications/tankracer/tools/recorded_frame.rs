//! Before and after states for one real eight-car Session tick.
use std::{collections::BTreeSet, fs, path::Path};

use serde_json::{json, Value};
use tankracer_assets::config::Part;
use tankracer_game::{
    diagnostics, drive, rcc_recorded_frame as trace,
    session::{Phase, Session},
    vehicle_runtime::SinglePlayer,
};

use super::{
    complete_scene_assets, deform_assets, driving_capture, identity_assets, impact_snapshot,
    parent_scene_assets, pickup_scene_assets, player_scene_assets, prefix_scene_assets,
    projectile_snapshot, recorded_vehicle_assets, recording_driving, scene_export, scenery_frame,
};

fn input(d: drive::Input) -> [i32; 7] {
    [
        d.throttle,
        d.brake,
        d.steering,
        d.action_flags as i32,
        i32::from(d.alternate),
        i32::from(d.alternate_lateral),
        i32::from(d.alternate_rotation),
    ]
}

fn vehicles(world: &SinglePlayer) -> Vec<Value> {
    let mut rows = Vec::new();
    for (slot, racer) in world.vehicles.racers.iter().enumerate() {
        let Some(id) = racer else { continue };
        let car = world.vehicles.entries[id.0].as_ref().unwrap();
        assert_eq!(usize::from(car.slot), slot);
        let v = &car.physics;
        let mut core = driving_capture::state(
            &v.motion,
            &v.powertrain,
            &car.prefix.boost,
            &v.contact,
            world.terrain(),
        );
        let gun = car.model.parts[Part::Gun.slot()].as_ref().unwrap();
        core.extend(driving_capture::body_state(
            &v.motion,
            &v.pose,
            &gun.geometry().vertices,
        ));
        let mut meshes = Vec::new();
        for part in [Part::Body, Part::Turret, Part::Gun] {
            let mesh = car.model.parts[part.slot()].as_ref().unwrap();
            let geometry = mesh.geometry();
            meshes.push(json!({
                "radius": mesh.radius,
                "source_bounds": mesh.source.bounds,
                "private": mesh.is_private(),
                "vertices": geometry.vertices,
                "normals": geometry.triangles.iter().map(|t| t.normal).collect::<Vec<_>>(),
                "indices": geometry.triangles.iter().map(|t| t.indices).collect::<Vec<_>>(),
                "revision": mesh.revision(),
            }));
        }
        let mut prefix = Vec::new();
        prefix_scene_assets::car(&mut prefix, car);
        rows.push(json!({
            "id": id.0, "slot": slot, "entity": v.entity.0, "player": v.player,
            "model": car.ai.map_or(1, |a| a.vehicle), "visible": car.visible,
            "far": car.ai.is_some_and(|a| a.flags & 1 != 0),
            "ai_flags": car.ai.map(|a| a.flags),
            "ai": car.ai.map(|_| super::finish_scene_assets::state(car)),
            "rank": car.rank,
            "driving": car.race.driving, "controls": input(car.input.drive),
            "core": core,
            "physics_profile": recorded_vehicle_assets::profile(world, car),
            "collision": {
                "disabled": v.collision.disabled, "material": v.collision.material,
                "deformable": v.collision.deformable.map(|e| e.0),
                "timer": v.collision.timer, "size": v.collision.collision_size,
                "ground_delta":v.collision.ground_delta, "tank_delta":v.collision.tank_delta,
                "obstacle_impulse":v.collision.obstacle_impulse,
                "impact_accumulator": v.collision.impact_accumulator,
                "impact_cooldown":v.impact_cooldown,
                "bounds": [car.model.collision_bounds.min, car.model.collision_bounds.max],
                "overlap": [car.model.geometry_bounds.min, car.model.geometry_bounds.max],
                "projectile_bounds":[car.model.query_bounds[0].min, car.model.query_bounds[0].max],
            },
            "blast": [
                v.blast.health,i32::from(v.blast.health_timer),i32::from(v.blast.health_color),
                v.blast.protection_timer,i32::from(v.blast.angular_enabled),
                i32::from(v.blast.hit_axes[0]),i32::from(v.blast.hit_axes[1])
            ],
            "effects": complete_scene_assets::car(world, id.0),
            "metadata":complete_scene_assets::metadata(car),
            "input_state":complete_scene_assets::input(car),
            "turret_yaw":v.pose_input.turret_yaw,
            "prefix": prefix, "racer":player_scene_assets::car_fields(car),
            "weapon": [car.inventory.weapon, u32::from(car.inventory.ammo)],
            "track_travel": car.tracks.travel,
            "damage": [car.damage.body.as_slice(),car.damage.turret.as_slice(),car.damage.tracks.as_slice()],
            "damage_vertices":car.model.damage_vertices, "hit_counts": car.hit_counts,
            "meshes": meshes,
        }));
    }
    assert_eq!(rows.len(), 8);
    rows
}

fn snapshot(session: &Session, baseline: &[Vec<u16>]) -> Value {
    let world = session.world();
    let owners = [world.player.0, world.vehicles.racers[2].unwrap().0];
    let parents = parent_scene_assets::configuration(world);
    let weapon = &world.objects.components.projectiles;
    let mut projectiles = Vec::new();
    for (id, p) in weapon.entries() {
        let mut row = Vec::new();
        projectile_snapshot::state(&mut row, p);
        projectiles.push(json!([id.0, row]));
    }
    json!({
        "frame": world.frame,
        "rng": world.shared.random,
        "noise": world.shared.noise,
        "camera": [world.camera_position.as_slice(), world.camera_forward.as_slice(), world.camera_basis.0.as_slice()],
        "clock": player_scene_assets::clock(session.clock().unwrap()),
        "race_active": world.race_active,
        "vehicles": vehicles(world),
        "diagnostics": diagnostics::capture(session),
        "scenery": scenery_frame::capture(world, baseline),
        "parents": parent_scene_assets::capture(world, &parents),
        "deformable": deform_assets::capture(world),
        "pickup_flights": pickup_scene_assets::flight_rows(world),
        "effect_pool": complete_scene_assets::capture_for(world, owners),
        "impact_pool": impact_snapshot::snapshot(
            [0; 4], &world.shared.impacts, &session.player().physics, &world.shared.pool, world.shared.random,
        ),
        "prefix_shared": prefix_scene_assets::encode(world)[100..],
        "player": player_scene_assets::capture_for(world, owners),
        "projectiles": projectiles,
        "fragments": fragments(world),
    })
}

fn fragments(world: &SinglePlayer) -> Value {
    use tankracer_game::scene_meshes::rcc_probe as probe;

    let components = &world.objects.components;
    let meshes = &components.surfaces.meshes;
    let bindings = probe::bindings(meshes);
    let slots: Vec<_> = (0..meshes.len())
        .map(|index| {
            let (_, hint, _) = probe::metadata(meshes, probe::id(index));
            let (geometry, _, radius, revision) = probe::inspect(meshes, probe::id(index));
            json!([geometry.is_some(), hint, radius, revision])
        })
        .collect();
    let mut actors = Vec::new();
    for (object, owner) in components.objects.iter().enumerate() {
        let Some(owner) = owner else { continue };
        let (Some(mesh), Some(motion), Some(config)) = (
            owner.auxiliary_mesh,
            owner.auxiliary_motion.as_ref(),
            owner.data.auxiliary.as_ref(),
        ) else {
            continue;
        };
        let (geometry, centers, _, _) = probe::inspect(meshes, mesh);
        let Some(geometry) = geometry else { continue };
        let mut motion_words = Vec::new();
        projectile_snapshot::ints(
            &mut motion_words,
            [
                motion.retired as i32,
                motion.ground_height,
                i32::from(motion.prepared),
                motion.lifetime,
            ],
        );
        for face in &motion.faces {
            projectile_snapshot::ints(
                &mut motion_words,
                face.velocity
                    .into_iter()
                    .chain(face.angular)
                    .chain([face.life]),
            );
            motion_words.extend([face.extra_vertex as u16, face.mode]);
        }
        actors.push(json!({
            "object":object,"source":config.shape_name.to_ascii_lowercase(),
            "mesh":owner.data.mesh.map(|v| v.index()),"private":mesh.index(),
            "active":owner.auxiliary_active,"motion":motion_words,
            "vertices":geometry.vertices,
            "indices":geometry.triangles.iter().map(|t| t.indices).collect::<Vec<_>>(),
            "flags":geometry.triangles.iter().map(|t| t.flags).collect::<Vec<_>>(),
            "centers":centers,
        }));
    }
    json!({"slots":slots,"free":probe::free(meshes),"bindings":bindings,"actors":actors})
}

fn write_words(path: &Path, words: &[u16]) {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    fs::write(path, bytes).unwrap();
}

fn encode_trace(trace: Vec<trace::Event>, before: u32, after: u32) -> Vec<Value> {
    let mut scopes = Vec::new();
    let mut cars = BTreeSet::new();
    let mut opponents = BTreeSet::new();
    let mut seed = before;
    let mut events = Vec::new();
    for event in trace {
        events.push(match event {
            trace::Event::Enter(phase, owner, method) => {
                scopes.push(phase);
                json!({"event":"enter","phase":phase,"owner":owner,"method":method})
            }
            trace::Event::Leave => {
                assert!(scopes.pop().is_some());
                json!({"event":"leave"})
            }
            trace::Event::Tank(d) => {
                assert!(
                    cars.insert(d.id),
                    "duplicate Tank entry in the selected frame"
                );
                assert_eq!(d.seed, seed);
                json!({
                    "event":"tank","id":d.id,"entity":d.entity,"slot":d.slot,"visible":d.visible,
                    "active":d.active,"launch_eligible":d.launch_eligible,"input":input(d.input),
                    "position":d.position,"velocity":d.velocity,"rng":d.seed,
                })
            }
            trace::Event::Opponent {
                id,
                far,
                driving,
                visible,
                flags,
                position,
                velocity,
                input: controls,
                after,
            } => {
                assert!(opponents.insert((id, after)), "Duplicate opponent boundary");
                json!({
                    "event":if after {"opponent-after-decisions"} else {"opponent-path"},
                    "id":id,"far":far,"driving":driving,"visible":visible,"flags":flags,
                    "position":position,"velocity":velocity,"input":input(controls),
                })
            }
            trace::Event::Random {
                file,
                line,
                shared,
                before,
                after,
            } => {
                assert_eq!(after, before.wrapping_mul(1664525).wrapping_add(1013904223));
                if shared {
                    assert_eq!(before, seed, "shared RNG changed outside random::next");
                    seed = after;
                }
                let source = file.replace('\\', "/");
                let source = source
                    .rsplit_once("/src/")
                    .map_or(source.as_str(), |(_, part)| part);
                json!({
                    "event":"random","phase":scopes.last(),"shared":shared,
                    "source":source,"line":line,"from":before,"to":after,
                })
            }
        });
    }
    assert!(scopes.is_empty());
    assert_eq!(opponents.len(), 14, "All seven opponents must dispatch");
    assert_eq!(seed, after, "shared RNG changed outside random::next");
    events
}

fn opponent_tuning(world: &SinglePlayer) -> Vec<Vec<i32>> {
    world.vehicles.racers[2..]
        .iter()
        .map(|id| world.vehicles.entries[id.unwrap().0].as_ref().unwrap())
        .map(|car| super::finish_scene_assets::opponent_tuning(world, car))
        .collect()
}

pub fn export_start(root: &Path, out: &Path) {
    let (mut session, _) = super::reference_world::constructed_race(root).into_session().unwrap();
    session.begin_race().unwrap();
    let world = session.world();
    assert_eq!(world.frame, 0);
    let scene = &world.objects.world;
    let baseline: Vec<_> = (0..scene.objects.len())
        .map(|id| scene_export::record(scene, id))
        .collect();
    for (name, words) in [
        ("scene", scene_export::encode(scene).0),
        ("live", scenery_frame::initial(world)),
        ("identity", identity_assets::encode(&world.identity.entities)),
        ("lifetime", scenery_frame::initial_lists(world)),
    ] {
        write_words(&out.join(format!("race-start-{name}.bin")), &words);
    }
    let model = &session.player().model;
    let [x, y, z] = model.offsets[Part::Aerial.slot()];
    let player_mesh_vertices = [Part::Body, Part::Turret, Part::Gun].map(|part| {
        &model.parts[part.slot()].as_ref().unwrap().source.geometry.vertices
    });
    let value = json!({
        "version": 1,
        "opponent_tuning": opponent_tuning(world),
        "opponent_spacing_range": world.vehicles.ai_settings.debunch_distance,
        "opponent_shell_error": world.vehicles.ai_settings.shell_error[world.vehicles.cup],
        "before": snapshot(&session, &baseline),
        "projectile_parameters": player_scene_assets::projectile_parameters(world),
        "mine_parameters": player_scene_assets::mine_parameters(world),
        "homing_mesh": world.objects.components.projectiles.resources.unwrap().homing_mesh.index(),
        "explosion_parameters": player_scene_assets::explosion_parameters(world),
        "player_aerial": [x, y, z, model.aerial_height],
        "player_mesh_vertices": player_mesh_vertices,
    });
    fs::write(out.join("race-start.json"), serde_json::to_vec(&value).unwrap()).unwrap();
}

pub fn export(root: &Path, out: &Path, sequence: u64, count: u64) {
    assert!((1..=1024).contains(&count));
    let end = sequence.checked_add(count).unwrap();
    let recording = std::env::var_os("TANKRACER_RECORDING").expect("TANKRACER_RECORDING");
    let mut baseline = Vec::new();
    let mut selected = None;
    let mut continuation = Vec::new();
    let mut activity = Vec::new();
    let (updates, fields, numerics) = recording_driving::replay(
        root,
        Path::new(&recording),
        |row, command, session, scenery| {
            let current = row["sequence"].as_u64().unwrap();
            if current == 1 {
                let scene = &session.world().objects.world;
                let (image, _) = scene_export::encode(scene);
                write_words(&out.join("recorded-frame-scene-base.bin"), &image);
                baseline = (0..scene.objects.len())
                    .map(|id| scene_export::record(scene, id))
                    .collect();
            }
            let mut host = recording_driving::Host(scenery);
            if session.phase() == Phase::Racing && session.player().race.driving {
                let mut visible = 0u8;
                let mut near = 0u8;
                for (i, id) in session.world().vehicles.racers.iter().flatten().enumerate() {
                    let car = session.world().vehicles.entries[id.0].as_ref().unwrap();
                    visible |= u8::from(car.visible) << i;
                    near |= u8::from(!car.ai.is_some_and(|a| a.flags & 1 != 0)) << i;
                }
                activity.push([current, u64::from(visible), u64::from(near)]);
            }
            if current < sequence || current >= end {
                session.tick(command, &mut host).unwrap();
                return;
            }
            assert_eq!(session.phase(), Phase::Racing);
            assert!(session.player().race.driving);
            if current != sequence {
                let before = snapshot(session, &baseline);
                let seed = session.world().shared.random;
                trace::begin(&session.world().shared.random, |session| {
                    session.world().frame.to_le_bytes().to_vec()
                });
                session.tick(command, &mut host).unwrap();
                let (events, _) = trace::finish();
                continuation.push(json!({
                    "sequence":current,"raw_dt":row["dt"],"input_bits":row["inputs"],
                    "elapsed":session.player().race.elapsed,
                    "before":{"frame":before["frame"],"camera":before["camera"],
                        "vehicles":before["vehicles"].as_array().unwrap().iter().map(|car| {
                            json!({"id":car["id"],"slot":car["slot"],"visible":car["visible"],
                                "far":car["far"],"turret_yaw":car["turret_yaw"]})
                        }).collect::<Vec<_>>()},
                    "trace":encode_trace(events, seed, session.world().shared.random),
                }));
                return;
            }
            let before = snapshot(session, &baseline);
            let world = session.world();
            let projectile_parameters = player_scene_assets::projectile_parameters(world);
            let explosion_parameters = player_scene_assets::explosion_parameters(world);
            let mine_parameters = player_scene_assets::mine_parameters(world);
            let homing_mesh = world.objects.components.projectiles.resources.unwrap().homing_mesh.index();
            let tuning = opponent_tuning(world);
            let spacing_range = world.vehicles.ai_settings.debunch_distance;
            let shell_error = world.vehicles.ai_settings.shell_error[world.vehicles.cup];
            write_words(
                &out.join("recorded-frame-scene.bin"),
                &scene_export::encode(&world.objects.world).0,
            );
            write_words(
                &out.join("recorded-frame-live.bin"),
                &scenery_frame::initial(world),
            );
            write_words(
                &out.join("recorded-frame-identity.bin"),
                &identity_assets::encode(&world.identity.entities),
            );
            write_words(
                &out.join("recorded-frame-lifetime.bin"),
                &scenery_frame::initial_lists(world),
            );
            let seed = session.world().shared.random;
            let scene_baseline = baseline.clone();
            trace::begin(&session.world().shared.random, move |session| {
                serde_json::to_vec(&snapshot(session, &scene_baseline)).unwrap()
            });
            session.tick(command, &mut host).unwrap();
            let (events, after_world) = trace::finish();
            let events = encode_trace(events, seed, session.world().shared.random);
            let after = snapshot(session, &baseline);
            let after_world: Value = serde_json::from_slice(&after_world).unwrap();
            let model = &session.player().model;
            let [x, y, z] = model.offsets[Part::Aerial.slot()];
            let player_mesh_vertices = [Part::Body, Part::Turret, Part::Gun].map(|part| {
                &model.parts[part.slot()].as_ref().unwrap().source.geometry.vertices
            });
            selected = Some(json!({
                "sequence":current,"raw_dt":row["dt"],"input_bits":row["inputs"],
                "scenery_config":row["scenery"],"elapsed":session.player().race.elapsed,
                "lap":session.player().route.completed + 1,
                "before":before,"after_world":after_world,"after":after,"trace":events,
                "projectile_parameters":projectile_parameters,"explosion_parameters":explosion_parameters,
                "mine_parameters":mine_parameters,"homing_mesh":homing_mesh,
                "opponent_tuning":tuning,"opponent_spacing_range":spacing_range,
                "opponent_shell_error":shell_error,
                "player_aerial":[x,y,z,model.aerial_height],
                "player_mesh_vertices":player_mesh_vertices,
            }));
        },
    );
    let mut result = selected.expect("Requested racing frame was absent");
    result["version"] = json!(1);
    result["verified_updates"] = json!(updates);
    result["verified_fields"] = json!(fields);
    result["physics"] = json!(numerics.name());
    result["activity_before_tick"] = json!(activity);
    assert_eq!(
        continuation.len() as u64 + 1,
        count,
        "Recording ends during the requested clip"
    );
    if count > 1 {
        result["continuation"] = json!(continuation);
    }
    fs::write(
        out.join("recorded-frame.json"),
        serde_json::to_vec(&result).unwrap(),
    )
    .unwrap();
}
