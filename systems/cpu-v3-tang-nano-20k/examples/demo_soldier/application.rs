//! Indexed vertex reads with an application-owned animation and command stream.
use crate::applications::{Assets, Definition, ResourceNames, DEFAULT, RENDERER_ASSETS};

pub const APPLICATIONS: &[Definition] = &[Definition {
    name: "demo-soldier",
    selection: Some("soldier"),
    source: Some("examples/demo_soldier/rcc/main.rs"),
    gpu_api: true,
    owner: "examples/demo_soldier/application.rs",
    assets: Some(Assets {
        script: "examples/demo_soldier/tools/assets.py",
        directory: "soldier-assets",
        constants: "layout.rs",
        repack: "soldier-repack.conf",
        names: ResourceNames::File("SOLDIER_"),
        manifest_sources: true,
        ..RENDERER_ASSETS
    }),
    ..DEFAULT
}];
