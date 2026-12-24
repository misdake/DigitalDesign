//! Persistent real-map single-car qualification through the normal application installer.
use crate::applications::{Assets, BuildOption, Definition, OptionValues, ResourceNames, DEFAULT};
pub const APPLICATION: Definition = Definition {
    name: "bench-tankracer-driving",
    selection: Some("tankracer_driving"),
    source: Some("applications/tankracer/driving/main.rs"),
    owner: "applications/tankracer/driving_application.rs",
    gpu_api: true,
    ordinary_sources: &["applications/tankracer/rcc", "applications/tankracer/tools"],
    options: &[
        BuildOption::environment("reference", "TANKRACER_REFERENCE", OptionValues::InputFile),
        BuildOption::environment(
            "rate-audio",
            "TANKRACER_RATE_AUDIO",
            OptionValues::Choices(&["engine", "engine-shield", "engine-sequence"]),
        ),
        BuildOption::environment(
            "live-opponents",
            "TANKRACER_LIVE_OPPONENTS",
            OptionValues::Choices(&["0", "1"]),
        ),
        BuildOption::integer_constant("steps", "DRIVING_STEPS", 14, 1, 96),
        BuildOption::environment("recording", "TANKRACER_RECORDING", OptionValues::InputFile),
        BuildOption::environment(
            "race-frame",
            "TANKRACER_RACE_SNAPSHOT",
            OptionValues::InputFile,
        ),
        BuildOption::environment(
            "spark-qualification",
            "TANKRACER_SPARK_QUALIFICATION",
            OptionValues::InputFile,
        ),
        BuildOption::environment(
            "sample-stride",
            "TANKRACER_RECORDING_STRIDE",
            OptionValues::Integer {
                minimum: 1,
                maximum: 65535,
            },
        ),
        BuildOption::environment(
            "case",
            "TANKRACER_DRIVING_CASE",
            OptionValues::Integer {
                minimum: 0,
                maximum: 65535,
            },
        ),
        BuildOption::environment(
            "scope",
            "TANKRACER_DRIVING_SCOPE",
            OptionValues::Choices(&[
                "full",
                "recording",
                "debris",
                "prefix",
                "pickup",
                "complete",
                "startup",
                "effect",
                "visibility",
                "controls",
                "fast-controls",
                "dynamic",
                "player",
                "clock",
                "tail",
                "flight",
                "impact",
                "contact",
                "mines",
                "ufos",
                "object-ufos",
                "world",
                "finish-transfer",
                "finish-tick",
                "finish-run",
                "finish-world",
                "finish-ufo",
                "emitters",
                "trains",
                "ambient",
                "flocks",
                "lap-surfaces",
            ]),
        ),
    ],
    inputs: |context| {
        if let Some(file) = std::env::var_os("TANKRACER_RACE_SNAPSHOT") {
            let file = std::path::PathBuf::from(file);
            (context.watch)(&file);
            for name in ["scene", "live", "lifetime", "identity"] {
                (context.watch)(&file.with_file_name(format!("recorded-frame-{name}.bin")));
            }
        }
        if let Some(file) = std::env::var_os("TANKRACER_SPARK_QUALIFICATION") {
            (context.watch)(&std::path::PathBuf::from(file));
        }
        context.inputs(&[
            "applications/tankracer/tools/race_preset.py",
            "applications/tankracer/presets/20fps/race_timing.rs",
            "applications/tankracer/presets/30fps/race_timing.rs",
            "applications/tankracer/driving/race_audio.rs",
            "applications/tankracer/driving/rate_control.rs",
            "applications/tankracer/tools/rate_audio.py",
            "applications/tankracer/tools/race_audio.py",
            "applications/tankracer/tools/spark_replay.py",
            "applications/tankracer/driving/recorded_race.rs",
            "applications/tankracer/tools/recorded_frame_pack.py",
            "applications/tankracer/driving/frame_check.rs",
            "applications/tankracer/driving/game_update.rs",
            "applications/tankracer/driving/parent_check.rs",
            "applications/tankracer/driving/pickup_check.rs",
            "applications/tankracer/driving/pickup_runtime.rs",
            "applications/tankracer/driving/level_io.rs",
            "applications/tankracer/driving/level_init.rs",
            "applications/tankracer/driving/level_run.rs",
            "applications/tankracer/driving/complete_check.rs",
            "applications/tankracer/driving/car_runtime.rs",
            "applications/tankracer/driving/vehicle_boot.rs",
            "applications/tankracer/driving/scene_boot.rs",
            "applications/tankracer/tools/scene_boot_assets.py",
            "applications/tankracer/tools/terrain_map_pack.py",
            "applications/tankracer/tools/route_hint_pack.py",
            "applications/tankracer/tools/scene_initial_assets.py",
            "applications/tankracer/tools/scene_initial_oracle.rs",
            "applications/tankracer/tools/scene_actor_initial_oracle.rs",
            "applications/tankracer/driving/player_input.rs",
            "applications/tankracer/driving/player_world.rs",
            "applications/tankracer/driving/weapon_world.rs",
            "applications/tankracer/driving/weapon_hits.rs",
            "applications/tankracer/driving/weapon_mines.rs",
            "applications/tankracer/driving/weapon_ufos.rs",
            "applications/tankracer/driving/weapon_emitters.rs",
            "applications/tankracer/driving/scene_trains.rs",
            "applications/tankracer/driving/scene_ambient_world.rs",
            "applications/tankracer/driving/scene_flock_world.rs",
            "applications/tankracer/tools/player_scene_assets.rs",
            "applications/tankracer/tools/projectile_snapshot.rs",
            "applications/tankracer/tools/reference_player.py",
            "applications/tankracer/tools/reference_player.rs",
            "applications/tankracer/tools/reference_scenery_player.rs",
            "applications/tankracer/tools/vehicle_startup_assets.rs",
            "applications/tankracer/tools/complete_scene_assets.rs",
            "applications/tankracer/tools/complete_driving_step.rs",
            "applications/tankracer/tools/pickup_scene_assets.rs",
            "applications/tankracer/tools/pickup_snapshot.rs",
            "applications/tankracer/tools/mesh_store_assets.py",
            "applications/tankracer/tools/mesh_store_oracle.rs",
            "applications/tankracer/tools/mesh_store_snapshot.rs",
            "applications/tankracer/tools/mesh_catalog_assets.rs",
            "applications/tankracer/tools/reference_meshes.rs",
            "applications/tankracer/tools/driving_oracle.rs",
            "applications/tankracer/tools/driving_ground.rs",
            "applications/tankracer/tools/recording_driving.rs",
            "applications/tankracer/tools/driving_capture.rs",
            "applications/tankracer/tools/sampling_snapshot.rs",
            "applications/tankracer/tools/reference_contact.rs",
            "applications/tankracer/tools/driving_step.rs",
            "applications/tankracer/tools/driving_devices.rs",
            "applications/tankracer/tools/debris_scene_assets.rs",
            "applications/tankracer/tools/prefix_scene_assets.rs",
            "applications/tankracer/tools/reference_symbols.rs",
            "applications/tankracer/tools/parent_scene_assets.rs",
            "applications/tankracer/tools/paired_driving_oracle.rs",
            "applications/tankracer/tools/scene_export.rs",
            "applications/tankracer/tools/deform_assets.rs",
            "applications/tankracer/tools/scenery_assets.rs",
            "applications/tankracer/tools/scenery_frame.rs",
            "applications/tankracer/tools/identity_assets.rs",
            "applications/tankracer/tools/identity_capture.rs",
            "applications/tankracer/tools/reference_scene.rs",
            "applications/tankracer/tools/reference_world.rs",
            "applications/tankracer/tools/reference_bridge.py",
            "applications/tankracer/tools/reference_tanks.rs",
            "applications/tankracer/tools/reference_car.rs",
            "applications/tankracer/tools/impact_snapshot.rs",
            "applications/tankracer/tools/vehicle_oracle.rs",
            "applications/tankracer/tools/drive_oracle.rs",
            "applications/tankracer/tools/terrain_assets.rs",
            "applications/tankracer/tools/export_trig_assets.py",
            "applications/tankracer/rcc/trig_asset_lookup.rs",
        ]);
        let path = std::path::PathBuf::from(
            std::env::var("TANKRACER_REFERENCE").expect("driving reference"),
        );
        (context.watch)(&path);
        let root = path.parent().unwrap();
        for name in [
            "crates/game/src",
            "crates/game/data/cosine-angle.bin",
            "crates/assets/src",
            "assets/game/DATA/FASTFILE.DAT",
            "assets/game/LEVELS/ENGLAND/FASTFILE.DAT",
            "assets/game/TANKS/BRONZE/FASTFILE.DAT",
            "assets/game/TANKS/SILVER/FASTFILE.DAT",
            "assets/game/TANKS/GOLD/FASTFILE.DAT",
            "assets/game/INGAME/FASTFILE.DAT",
        ] {
            (context.watch)(&root.join(name));
        }
    },
    assets: Some(Assets {
        script: "applications/tankracer/tools/driving_assets.py",
        directory: "tankracer-driving-assets",
        constants: "driving_assets.rs",
        repack: "driving-repack.conf",
        names: ResourceNames::File("DRIVING_"),
        inputs: &[],
        production_surface: false,
        manifest_sources: false,
    }),
    configure: |context, application, _| {
        // DSEG2/3 hold the collision stage. Heap, stack and hot car state stay
        // in the lower 64 KiB; the source installs mappings after its prologue.
        application.source.stack_top = Some(0x8000);
        application.source.heap_begin =
            Some(if std::env::var_os("TANKRACER_RACE_SNAPSHOT").is_some() {
                0x200
            } else {
                0x400
            });
        application.source.heap_words = Some(0x400);
        application.source.ordinary_dirs.insert(
            0,
            context.output.join("tankracer-driving-assets/rcc-modules"),
        );
    },
    ..DEFAULT
};

/// Recorded I/O uses the same instance lifetime and update body as qualification.
pub const REPLAY_APPLICATION: Definition = Definition {
    name: "tankracer-replay",
    selection: Some("tankracer_replay"),
    assets: Some(Assets {
        script: "applications/tankracer/tools/runtime_assets.py",
        ..APPLICATION.assets.unwrap()
    }),
    ..APPLICATION
};

// Keep the sealed-list emitters and their SDK callees in the recording bank.
// Publication still owns the asset window, and present stays with the frame handoff.
fn combined_code_segment(source: &str, symbol: &str) -> Option<u16> {
    match source {
        "frame_output/live_renderer/live_hud.rs" => Some(1),
        "gpu_window.rs" if symbol.ends_with("gpu_window_asset_read_row8") => Some(6),
        "gpu_window.rs" | "gpu_layout.rs" | "gpu_present.rs" => None,
        module if module.starts_with("gpu_") => Some(1),
        "ordered.rs" | "level_io.rs" | "game_update.rs" | "lifecycle.rs" => Some(2),
        "pickup_runtime.rs" | "weapon_emitters.rs" => Some(2),
        "mine.rs" | "scene_mines.rs" | "weapon_mines.rs" => Some(4),
        "terrain.rs" => Some(5),
        _ => None,
    }
}

/// Real ordered physics overlaps the previous static view's GPU submission.
pub const COMBINED_APPLICATION: Definition = Definition {
    name: "bench-tankracer-combined",
    selection: Some("tankracer_combined"),
    options: &[
        BuildOption::environment(
            "geometry",
            "TANKRACER_GEOMETRY",
            OptionValues::Choices(&["stock", "resident", "shared"]),
        ),
        BuildOption::environment(
            "preset",
            "TANKRACER_PRESET",
            OptionValues::Choices(&["20fps", "30fps"]),
        ),
        BuildOption::environment("reference", "TANKRACER_REFERENCE", OptionValues::InputFile),
        BuildOption::environment(
            "rate-audio",
            "TANKRACER_RATE_AUDIO",
            OptionValues::Choices(&["engine", "engine-shield", "engine-sequence"]),
        ),
        BuildOption::environment(
            "live-input",
            "TANKRACER_LIVE_INPUT",
            OptionValues::Choices(&["0", "1"]),
        ),
        BuildOption::environment(
            "live-opponents",
            "TANKRACER_LIVE_OPPONENTS",
            OptionValues::Choices(&["0", "1"]),
        ),
        BuildOption::integer_constant("steps", "DRIVING_STEPS", 8, 1, 96),
        BuildOption::environment(
            "case",
            "TANKRACER_DRIVING_CASE",
            OptionValues::Integer {
                minimum: 0,
                maximum: 65535,
            },
        ),
        BuildOption::environment(
            "scope",
            "TANKRACER_DRIVING_SCOPE",
            OptionValues::Choices(&[
                "world",
                "finish-world",
                "emitters",
                "mines",
                "impact",
                "contact",
            ]),
        ),
        BuildOption::environment("camera", "TANKRACER_CAMERA_INPUT", OptionValues::InputFile),
        BuildOption::environment(
            "static-visibility",
            "TANKRACER_STATIC_VISIBILITY",
            OptionValues::Choices(&["precise", "pvs"]),
        ),
        BuildOption::environment(
            "host-replay",
            "TANKRACER_HOST_REPLAY",
            OptionValues::Choices(&["0", "1"]),
        ),
        BuildOption::environment(
            "race-frame",
            "TANKRACER_RACE_SNAPSHOT",
            OptionValues::InputFile,
        ),
    ],
    inputs: |context| {
        (APPLICATION.inputs)(context);
        (context.watch)(&context.root.join("applications/tankracer/assets/audio"));
        for name in [
            "world",
            "range_map",
            "prepared_map",
            "unlit_world",
            "pvs",
            "playback",
            "impact",
            "tank_response",
            "ground",
            "scene_query",
            "ground_response",
            "deform_contact",
            "projectile_trail",
            "dynamic",
            "effects",
            "race_props",
            "render_settings",
            "live_pose",
            "live_renderer",
            "frame_present",
            "live_mesh",
            "live_fragments",
            "live_scene",
            "live_fx",
            "live_flame",
            "live_camera",
            "pickup_mesh",
            "mesh_break",
            "particle_sprite",
            "quad_pool",
            "live_hud",
        ] {
            (context.watch)(
                &context
                    .root
                    .join(format!("applications/tankracer/rcc/{name}.rs")),
            );
        }
        (context.watch)(
            &context
                .root
                .join("applications/tankracer/assets/hud/race-hud.png"),
        );
        if std::env::var_os("TANKRACER_CAMERA_INPUT").is_none() {
            std::env::set_var(
                "TANKRACER_CAMERA_INPUT",
                context
                    .root
                    .join("applications/tankracer/assets/england/cameras-quick.json"),
            );
        }
        super::inputs(context);
    },
    configure: |context, application, manifest| {
        (APPLICATION.configure)(context, application, manifest);
        // DSEG2 holds the renderer heap. Keep the deformation heap below the
        // deepest live physics call frames in the resident stack.
        application.source.heap_begin = Some(0x9e0);
        application.source.function_code_segment = Some(combined_code_segment);
        // For ENGLAND the deformation tables use 924 words and two heap blocks.
        application.source.heap_words = Some(944);
        application
            .extra_assets
            .push("tankracer-driving-assets/render/assets.json".into());
    },
    assets: Some(Assets {
        script: "applications/tankracer/tools/combined_assets.py",
        ..APPLICATION.assets.unwrap()
    }),
    ..APPLICATION
};
