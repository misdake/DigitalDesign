//! Solar flyby, built as a standalone application.
use crate::applications::{Assets, BuildOption, Definition, DEFAULT, RENDERER_ASSETS};

pub const APPLICATIONS: &[Definition] = &[Definition {
    name: "demo-exhibit",
    selection: Some("exhibit"),
    source: Some("examples/demo_exhibit/rcc/main.rs"),
    gpu_api: true,
    owner: "examples/demo_exhibit/application.rs",
    options: &[
        BuildOption::integer_constant("live", "LIVE", 0, 0, 1),
        BuildOption::integer_constant("phase", "START_PHASE", 0, 0, 1599),
        BuildOption::integer_constant("onboard", "ONBOARD", 0, 0, 1),
    ],
    assets: Some(Assets {
        script: "examples/demo_exhibit/tools/assets.py",
        directory: "flight-assets",
        constants: "flight_assets.rs",
        repack: "flight-repack.conf",
        manifest_sources: true,
        ..RENDERER_ASSETS
    }),
    ..DEFAULT
}];
