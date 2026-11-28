//! Read-only visual capture after the reference Session runs each recorded input.
use std::{
    error::Error,
    fs,
    io::{self, BufRead},
    path::PathBuf,
    sync::Arc,
};
use tankracer_assets::{archive::Archive, terrain::TerrainData};
use tankracer_game::{
    diagnostics, player_input, scenery,
    scenery_modules::Config,
    session::{self, Session, loading},
};
mod replay_state;
mod common {
    use std::sync::Arc;
    use tankracer_game::{
        obstacle_collision::Invocation,
        scene_objects::collision::{Collision, Services, Sound},
        scenery,
        vehicle_runtime::Devices,
    };
    pub struct Host<'a>(pub &'a scenery::Loaded);
    impl Services for Host<'_> {
        fn auxiliary_model(
            &mut self,
            n: &str,
        ) -> Result<Option<Arc<tankracer_assets::model::Model>>, i32> {
            Ok(self.0.auxiliary_model(n))
        }
        fn sound(&mut self, _: Sound, _: &mut Collision<'_>, _: Invocation<'_>) -> Result<(), i32> {
            Ok(())
        }
        fn feedback(
            &mut self,
            _: i32,
            _: &mut Collision<'_>,
            _: Invocation<'_>,
        ) -> Result<(), i32> {
            Ok(())
        }
    }
    impl Devices for Host<'_> {
        fn surface_feedback(&mut self) -> Result<(), i32> {
            Ok(())
        }
        fn impact_feedback(&mut self, _: i32) -> Result<(), i32> {
            Ok(())
        }
    }
}
struct Files {
    scene_revision: u32,
    data: Vec<u8>,
    tanks: Vec<u8>,
    shared: Vec<u8>,
    level: Vec<u8>,
}
fn config(flags: u32) -> Result<Config, Box<dyn Error>> {
    Config::from_recorded_flags(flags).ok_or_else(|| "Invalid scenery flags".into())
}
impl Files {
    fn start(
        &self,
        flags: u32,
        numerics: tankracer_game::attitude::Numerics,
    ) -> Result<(Session, scenery::Loaded), Box<dyn Error>> {
        let archive = Archive::parse(&self.level)?;
        let name = archive
            .entries()
            .iter()
            .find(|e| e.name.ends_with(".BSM"))
            .ok_or("Missing terrain")?
            .name;
        let terrain = Arc::new(TerrainData::decode_bsm(archive.get(name).unwrap())?);
        let prepared = loading::Prepared::load_recording(
            terrain,
            loading::Files {
                data: &self.data,
                vehicles: &[&self.tanks],
                shared: &self.shared,
                level: &self.level,
            },
            loading::Selection::default_cup(0, 1)?,
            self.scene_revision,
        )?;
        let (mut session, scenery) = if self.scene_revision == 5 {
            tankracer_game::world_startup::Constructed::from_prepared(
                prepared,
                loading::Selection::default_cup(0, 1)?,
            )?
            .into_session()?
        } else {
            let loaded = prepared.finish()?;
            (
                Session::new(loaded.world, loaded.camera)?,
                loaded.scenery.ok_or("Missing scenery")?,
            )
        };
        session.set_numerics(numerics)?;
        session.configure_scenery(config(flags)?);
        session.begin_race()?;
        Ok((session, scenery))
    }
}
fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().collect();
    let root = PathBuf::from(args.get(1).ok_or("Resource directory required")?);
    let flags: u32 = args.get(2).ok_or("Scenery flags required")?.parse()?;
    let numerics =
        tankracer_game::attitude::Numerics::parse(args.get(3).map_or("original", String::as_str))
            .ok_or("Unknown recording physics policy")?;
    let files = Files {
        scene_revision: args.get(4).map_or(Ok(1), |v| v.parse())?,
        data: fs::read(root.join("DATA/FASTFILE.DAT"))?,
        tanks: fs::read(root.join("TANKS/BRONZE/FASTFILE.DAT"))?,
        shared: fs::read(root.join("INGAME/FASTFILE.DAT"))?,
        level: fs::read(root.join("LEVELS/ENGLAND/FASTFILE.DAT"))?,
    };
    let (mut session, mut scenery) = files.start(flags, numerics)?;
    let selected: Vec<u64> = serde_json::from_slice(&fs::read(
        args.get(5).ok_or("Capture sequence file required")?,
    )?)?;
    let mut capture = replay_state::Capture::default();
    println!(
        "{}",
        serde_json::json!({"fields":diagnostics::fields(&session),"materials":scenery.materials})
    );
    publish(&session, &scenery, &mut capture, &selected, 0);
    let mut exited = false;
    for (operation, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        let mut words = line.split_whitespace();
        match words.next().ok_or("Empty operation")? {
            "tick" => {
                let dt = words.next().ok_or("Missing dt")?.parse()?;
                let bits: u32 = words.next().ok_or("Missing inputs")?.parse()?;
                if bits >= 2048 {
                    return Err("Invalid inputs".into());
                }
                let key = |i: u32| bits & (1_u32 << i) != 0;
                let result = session.tick(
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
                        camera: tankracer_game::chase_camera::Keys {
                            cycle: key(8),
                            rear: key(9),
                        },
                    },
                    &mut common::Host(&scenery),
                );
                if let Err(error) = result {
                    eprintln!("REPLAY_ERROR {} {error}", operation + 1);
                }
            }
            "pause" => {
                let paused = words.next().ok_or("Missing pause value")? == "1";
                if !exited {
                    session.pause(paused);
                }
            }
            "config" => {
                session.configure_scenery(config(words.next().ok_or("Missing flags")?.parse()?)?)
            }
            "restart" => {
                (session, scenery) =
                    files.start(words.next().ok_or("Missing flags")?.parse()?, numerics)?;
                capture = replay_state::Capture::default();
                exited = false;
            }
            "exit" => {
                exited = true;
            } // Retain the last live snapshot, as the browser codec does.
            "error" => {}
            _ => return Err("Unknown recording operation".into()),
        }
        if words.next().is_some() {
            return Err("Unexpected operation argument".into());
        }
        publish(
            &session,
            &scenery,
            &mut capture,
            &selected,
            (operation + 1) as u64,
        );
    }
    Ok(())
}

fn publish(
    session: &Session,
    scenery: &scenery::Loaded,
    capture: &mut replay_state::Capture,
    selected: &[u64],
    sequence: u64,
) {
    let before = diagnostics::capture(session);
    let state = if selected.binary_search(&sequence).is_ok() {
        Some(capture.frame(session, scenery))
    } else {
        None
    };
    assert_eq!(
        before,
        diagnostics::capture(session),
        "Visual extraction changed the reference world"
    );
    println!(
        "{}",
        serde_json::json!({"sequence":sequence,"diagnostics":before,"state":state})
    );
}
