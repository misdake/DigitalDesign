//! Indexed vertex reads with an application-owned animation and command stream.
use crate::applications::{Assets, Definition, ResourceNames, DEFAULT, RENDERER_ASSETS};

pub const APPLICATIONS: &[Definition] = &[Definition {
    name: "demo-valley",
    selection: Some("valley"),
    source: Some("examples/demo_valley/rcc/main.rs"),
    gpu_api: true,
    owner: "examples/demo_valley/application.rs",
    assets: Some(Assets {
        script: "examples/demo_valley/tools/assets.py",
        directory: "valley-assets",
        constants: "layout.rs",
        repack: "valley-repack.conf",
        names: ResourceNames::File("VALLEY_"),
        manifest_sources: true,
        ..RENDERER_ASSETS
    }),
    ..DEFAULT
}];
