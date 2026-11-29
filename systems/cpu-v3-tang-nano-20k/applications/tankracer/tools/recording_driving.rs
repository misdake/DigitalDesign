//! Recover real vehicle states by replaying and verifying every recorded update.
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};
use tankracer_assets::{archive::Archive, terrain::TerrainData};
use tankracer_game::{
    attitude, chase_camera, diagnostics, player_input, scenery,
    session::{self, Session, loading},
    vehicle_startup::Player,
};

pub struct Sample {
    pub sequence: u64,
    pub elapsed: i32,
    pub lap: i32,
    pub frame: u32,
    pub dt: i32,
    pub player: Player,
    pub noise: [u16; 16],
    pub seed: u32,
    pub contacts: Option<super::driving_ground::State>,
    pub numerics: attitude::Numerics,
}

pub struct Host<'a>(pub &'a scenery::Loaded);
impl tankracer_game::scene_objects::collision::Services for Host<'_> {
    fn auxiliary_model(
        &mut self,
        name: &str,
    ) -> Result<Option<Arc<tankracer_assets::model::Model>>, i32> {
        Ok(self.0.auxiliary_model(name))
    }
    fn sound(
        &mut self,
        _: tankracer_game::scene_objects::collision::Sound,
        _: &mut tankracer_game::scene_objects::collision::Collision<'_>,
        _: tankracer_game::obstacle_collision::Invocation<'_>,
    ) -> Result<(), i32> {
        Ok(())
    }
    fn feedback(
        &mut self,
        _: i32,
        _: &mut tankracer_game::scene_objects::collision::Collision<'_>,
        _: tankracer_game::obstacle_collision::Invocation<'_>,
    ) -> Result<(), i32> {
        Ok(())
    }
}
impl tankracer_game::vehicle_runtime::Devices for Host<'_> {
    fn surface_feedback(&mut self) -> Result<(), i32> {
        Ok(())
    }
    fn impact_feedback(&mut self, _: i32) -> Result<(), i32> {
        Ok(())
    }
}

fn verify(session: &Session, expected: &[i32], fields: &[String], sequence: u64) {
    let actual = diagnostics::capture(session);
    assert_eq!(actual.len(), expected.len());
    for i in 0..actual.len() {
        assert_eq!(
            actual[i], expected[i],
            "recording {sequence} field {}",
            fields[i]
        );
    }
}

pub fn load(root: &Path, out: &Path) -> Vec<Sample> {
    let Some(path) = std::env::var_os("TANKRACER_RECORDING") else {
        return Vec::new();
    };
    let path = Path::new(&path);
    let stride: u64 = std::env::var("TANKRACER_RECORDING_STRIDE")
        .unwrap_or("500".into())
        .parse()
        .unwrap();
    assert!(stride > 0);
    let mut samples = Vec::new();
    let mut skipped = Vec::new();
    let (updates, fields, numerics) = replay(root, path, |row, input, session, scenery| {
        let dt = tankracer_game::race_clock::physics_dt(input.dt);
        session.tick(input, &mut Host(scenery)).unwrap();
        let sequence = row["sequence"].as_u64().unwrap();
        if sequence % stride != 0 {
            return;
        }
        let world = session.world();
        let player = session.player();
        if !player.visible
            || player.physics.collision.disabled
            || player.physics.collision.deformable.is_some()
        {
            skipped.push(sequence);
            return;
        }
        samples.push(Sample {
            sequence,
            elapsed: player.race.elapsed,
            lap: player.route.completed + 1,
            frame: world.frame,
            dt,
            player: player.clone(),
            noise: world.shared.noise,
            seed: world.shared.random,
            contacts: Some(super::driving_ground::State::recorded(world)),
            numerics: session.numerics(),
        });
    });
    assert!(
        !samples.is_empty(),
        "recording has no qualified vehicle states"
    );
    fs::write(out.join("recording-provenance.json"), serde_json::to_vec_pretty(&json!({
        "recording":path,"verified_updates":updates,"verified_fields":fields,"stride":stride,
        "samples":samples.iter().map(|s|json!({"sequence":s.sequence,"frame":s.frame,"lap":s.lap,"elapsed":s.elapsed,"dt":s.dt})).collect::<Vec<_>>(),
        "skipped_hidden_disabled_or_deformable":skipped,
        "physics":numerics.name(),
        "scope":"Independent vehicle-core steps from verified race snapshots, retaining recorded controls, physical state, map, effects and RNG; scene/tank dispatch remains independently qualified."
    })).unwrap()).unwrap();
    samples
}

pub fn replay(
    root: &Path,
    path: &Path,
    mut tick: impl FnMut(&Value, session::Input, &mut Session, &scenery::Loaded),
) -> (u64, usize, attitude::Numerics) {
    let text = fs::read_to_string(path).expect("recording must be uncompressed TRR2 JSONL");
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().expect("recording header")).unwrap();
    assert_eq!(header["format"], "tankracer-recording");
    assert_eq!(header["version"], 2);
    assert_eq!(header["map"], 0);
    assert_eq!(header["cup"], 0);
    assert_eq!(header["vehicle"], 1);
    assert_eq!(header["scene_revision"], 5);
    let numerics = attitude::Numerics::parse(header["physics"].as_str().unwrap()).unwrap();
    let read =
        |name: &str| fs::read(root.join("assets/game").join(name).join("FASTFILE.DAT")).unwrap();
    let data = read("DATA");
    let tanks = read("TANKS/BRONZE");
    let shared = read("INGAME");
    let level = read("LEVELS/ENGLAND");
    let archive = Archive::parse(&level).unwrap();
    let terrain = Arc::new(TerrainData::decode_bsm(archive.get("ENGLAND.BSM").unwrap()).unwrap());
    let selection = loading::Selection::default_cup(0, 1).unwrap();
    let prepared = loading::Prepared::load_recording(
        terrain,
        loading::Files {
            data: &data,
            vehicles: &[&tanks],
            shared: &shared,
            level: &level,
        },
        selection,
        5,
    )
    .unwrap();
    let (mut session, scenery) =
        tankracer_game::world_startup::Constructed::from_prepared(prepared, selection)
            .unwrap()
            .into_session()
            .unwrap();
    session.set_numerics(numerics).unwrap();
    session.configure_scenery(
        tankracer_game::scenery_modules::Config::from_recorded_flags(
            header["scenery"].as_u64().unwrap() as u32,
        )
        .unwrap(),
    );
    session.begin_race().unwrap();
    let fields: Vec<String> = serde_json::from_value(header["fields"].clone()).unwrap();
    assert_eq!(diagnostics::fields(&session), fields);
    let mut expected: Vec<i32> = serde_json::from_value(header["initial"].clone()).unwrap();
    verify(&session, &expected, &fields, 0);
    let mut updates = 0u64;
    for line in lines {
        let row: Value = serde_json::from_str(line).unwrap();
        assert_eq!(
            row["type"], "tick",
            "recording physics supports tick recordings"
        );
        let sequence = row["sequence"].as_u64().unwrap();
        assert_eq!(sequence, updates + 1);
        let dt = row["dt"].as_i64().unwrap() as i32;
        assert!(dt > 0);
        assert_eq!(
            row["scenery"], header["scenery"],
            "scenery configuration changed"
        );
        let bits = row["inputs"].as_u64().unwrap() as u32;
        assert!(bits < 2048);
        let key = |i: u32| bits & (1u32 << i) != 0;
        tick(
            &row,
            session::Input {
                dt,
                controls: session::Controls::Keys(player_input::Keys {
                    left: key(0),
                    right: key(1),
                    throttle: key(2),
                    brake: key(3),
                    auxiliary: key(4),
                    turret_left: key(5),
                    turret_right: key(6),
                    fire: key(7),
                    horn: key(10),
                }),
                camera: chase_camera::Keys {
                    cycle: key(8),
                    rear: key(9),
                },
            },
            &mut session,
            &scenery,
        );
        let changes = row["changes"].as_array().unwrap();
        assert_eq!(changes.len() % 2, 0);
        for pair in changes.chunks_exact(2) {
            expected[pair[0].as_u64().unwrap() as usize] = pair[1].as_i64().unwrap() as i32;
        }
        verify(&session, &expected, &fields, sequence);
        updates = sequence;
    }
    (updates, fields.len(), numerics)
}
