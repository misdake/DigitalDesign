//! Reproducible static-map rendering on the production 20K SDK.
use crate::applications::{
    Assets, BuildOption, Context, DEFAULT, Definition, OptionValues, Prepared, RENDERER_ASSETS,
};
use serde_json::Value;
use std::path::Path;

const CAMERA_INPUT: &str = "TANKRACER_CAMERA_INPUT";
const MAP_INPUT: &str = "TANKRACER_MAP_INPUT";
const ROUTE_INPUT: &str = "TANKRACER_ROUTE_INPUT";
const DYNAMIC_INPUT: &str = "TANKRACER_DYNAMIC_INPUT";
const PROP_RING_INPUT: &str = "TANKRACER_PROP_RING_INPUT";

fn inputs(context: &mut Context<'_>) {
    let repository = context.root.join("../..").canonicalize().unwrap();
    if std::env::var_os(CAMERA_INPUT).is_none() {
        std::env::set_var(
            CAMERA_INPUT,
            context.root.join(
                if std::env::var("TANKRACER_DYNAMIC").as_deref() == Ok("scene") {
                    "applications/tankracer/assets/england/cameras-effects.json.gz"
                } else {
                    "applications/tankracer/assets/england/cameras-replay.json.gz"
                },
            ),
        );
    }
    if std::env::var_os(MAP_INPUT).is_none() {
        std::env::set_var(
            MAP_INPUT,
            context
                .root
                .join("applications/tankracer/assets/england/scene-grid-atlas.zip"),
        );
    }
    if std::env::var_os(ROUTE_INPUT).is_none() {
        std::env::set_var(
            ROUTE_INPUT,
            context
                .root
                .join("applications/tankracer/assets/england/route.json"),
        );
    }
    for (flag, variable) in [
        ("map", MAP_INPUT),
        ("camera", CAMERA_INPUT),
        ("route", ROUTE_INPUT),
    ] {
        let path = std::env::var_os(variable).unwrap_or_else(|| panic!("missing --{flag}"));
        let path = Path::new(&path).canonicalize().unwrap();
        assert!(
            path.starts_with(&repository),
            "--{flag} must be staged within the repository"
        );
        (context.watch)(&path);
    }
    if matches!(
        std::env::var("TANKRACER_DYNAMIC").as_deref(),
        Ok("vehicles" | "scene")
    ) {
        let path = std::env::var_os(DYNAMIC_INPUT)
            .map_or_else(
                || {
                    context.root.join(
                        if std::env::var("TANKRACER_DYNAMIC").as_deref() == Ok("scene") {
                            "applications/tankracer/assets/england/dynamic-scene.zip"
                        } else {
                            "applications/tankracer/assets/england/vehicles.zip"
                        },
                    )
                },
                Into::into,
            )
            .canonicalize()
            .expect("dynamic input must exist");
        assert!(
            path.starts_with(&repository),
            "--dynamic-input must be staged within the repository"
        );
        std::env::set_var(DYNAMIC_INPUT, &path);
        (context.watch)(&path);
    }
    if std::env::var("TANKRACER_PROP_RING").as_deref() == Ok("mock") {
        let path = context
            .root
            .join("applications/tankracer/assets/england/opaque-props.zip")
            .canonicalize()
            .expect("ENGLAND prop asset must exist");
        std::env::set_var(PROP_RING_INPUT, &path);
        (context.watch)(&path);
    }
}

fn configure(context: &mut Context<'_>, application: &mut Prepared, manifest: &Value) {
    application
        .source
        .ordinary_dirs
        .insert(0, context.output.join("tankracer-static-assets"));
    application
        .extra_assets
        .push("tankracer-static-assets/map_stage.rs".into());
    if manifest["render_stage"]["bytes"].as_u64().unwrap_or(0) != 0 {
        // DSEG2 belongs to selection; the stack and ordinary heap stay below it.
        application.source.stack_top = Some(0x8000);
        application.source.heap_words = Some(0x2800);
    }
    for (key, filename) in [("route", "route.json"), ("route_ring", "route-ring.json")] {
        if let Some(file) = manifest[key]["file"].as_str() {
            assert_eq!(file, filename, "unexpected route sidecar name");
            application
                .extra_assets
                .push(format!("tankracer-static-assets/{file}"));
        }
    }
}

const STATIC_APPLICATION: Definition = Definition {
    name: "bench-tankracer-static",
    selection: Some("tankracer_static"),
    source: Some("applications/tankracer/rcc/main.rs"),
    gpu_api: true,
    owner: "applications/tankracer/application.rs",
    inputs,
    configure,
    options: &[
        BuildOption::environment(
            "policy",
            "TANKRACER_POLICY",
            OptionValues::Choices(&["full", "cull"]),
        ),
        BuildOption::environment(
            "candidates",
            "TANKRACER_CANDIDATES",
            OptionValues::Choices(&["clusters", "route"]),
        ),
        BuildOption::environment(
            "static-visibility",
            "TANKRACER_STATIC_VISIBILITY",
            OptionValues::Choices(&["precise", "pvs"]),
        ),
        BuildOption::environment("map", MAP_INPUT, OptionValues::InputFile),
        BuildOption::environment("camera", CAMERA_INPUT, OptionValues::InputFile),
        BuildOption::environment("route", ROUTE_INPUT, OptionValues::InputFile),
        BuildOption::environment(
            "dynamic",
            "TANKRACER_DYNAMIC",
            OptionValues::Choices(&["none", "vehicles", "scene"]),
        ),
        BuildOption::environment(
            "effects",
            "TANKRACER_EFFECTS",
            OptionValues::Choices(&["all", "none"]),
        ),
        BuildOption::environment(
            "prop-ring",
            "TANKRACER_PROP_RING",
            OptionValues::Choices(&["off", "mock"]),
        ),
        BuildOption::environment(
            "ambient",
            "TANKRACER_AMBIENT",
            OptionValues::Integer {
                minimum: 0,
                maximum: 7,
            },
        ),
        BuildOption::environment("dynamic-input", DYNAMIC_INPUT, OptionValues::InputFile),
        BuildOption::environment(
            "replay-frame",
            "TANKRACER_REPLAY_FRAME",
            OptionValues::Integer {
                minimum: 0,
                maximum: 2729,
            },
        ),
        BuildOption::environment(
            "recording",
            "TANKRACER_RECORDING",
            OptionValues::Choices(&["always", "reuse", "prepared"]),
        ),
        BuildOption::environment(
            "prepared-selection",
            "TANKRACER_PREPARED_SELECTION",
            OptionValues::Choices(&[
                "plans",
                "coarse-sphere",
                "coarse-sphere-shared",
                "coarse-sphere-incremental",
                "unit-pvs",
            ]),
        ),
        BuildOption::environment(
            "range-limit",
            "TANKRACER_RANGE_LIMIT",
            OptionValues::Choices(&["0", "4", "6", "8"]),
        ),
        BuildOption::environment(
            "range-layout",
            "TANKRACER_RANGE_LAYOUT",
            OptionValues::Choices(&["route", "lanes", "stable"]),
        ),
        BuildOption::environment(
            "range-cell",
            "TANKRACER_RANGE_CELL",
            OptionValues::Choices(&["16", "32"]),
        ),
    ],
    assets: Some(Assets {
        script: "applications/tankracer/tools/static_assets.py",
        directory: "tankracer-static-assets",
        constants: "tankracer_static.rs",
        repack: "tankracer-static-repack.conf",
        manifest_sources: true,
        ..RENDERER_ASSETS
    }),
    ..DEFAULT
};

#[path = "driving_application.rs"]
mod driving;
#[path = "fragments_application.rs"]
mod fragments;
#[path = "physics_application.rs"]
mod physics;
#[path = "retirement_application.rs"]
mod retirement;
#[path = "scene_application.rs"]
mod scene;
#[path = "terrain_application.rs"]
mod terrain;

pub const APPLICATIONS: &[Definition] = &[
    STATIC_APPLICATION,
    physics::APPLICATION,
    terrain::APPLICATION,
    driving::APPLICATION,
    driving::REPLAY_APPLICATION,
    driving::COMBINED_APPLICATION,
    scene::APPLICATION,
    retirement::APPLICATION,
    fragments::APPLICATION,
];
