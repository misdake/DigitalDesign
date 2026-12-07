//! Selected appearance for the 20K straight-alpha rendering path.
//! Finished light tiles include source gradients and animated color samples.
//! The first three constants configure runtime state. The remaining values
//! record inputs for the offline light bake. Fixed-point values use Q16.16.
use crate::dsl_rt::*;
mod gpu_api;
use gpu_api::*;

// Compensate for the texture derivative footprint on mipmapped scene
// materials. The analytic LOD estimator keeps a conservative half-level
// footprint (ip/gpu-v2/docs/geometry.md), and every mipmapped material
// compensates it. Oblique glancing surfaces additionally keep one finer mip
// level for detail along their depth-compressed screen axis: this covers the
// opaque map (terrain and map geometry) and the shared scene materials that
// draw the wooden pickup crates and bridge decks. Both constants are the
// -0.5 footprint compensation plus a -1.0 oblique allowance.
pub const OPAQUE_MAP_LOD_BIAS: fix32 = fix!(-1.5);
pub const SCENE_LOD_BIAS: fix32 = fix!(-1.5);

pub const EFFECT_BLEND: BlendMode = BlendMode::SrcOver;
pub const EFFECT_DEPTH: DepthFunc = DepthFunc::LessEqual;
pub const EFFECT_DEPTH_WRITE: bool = false;
pub const EFFECT_NEAR_DEPTH: fix32 = fix!(0.03125);
pub const SCREEN_FLASH: bool = false;
pub const VEHICLE_OPACITY: fix32 = fix!(0.6);

// RGB is supplied by the original animated shield state.
pub const SHIELD_GAIN: fix32 = fix!(2.8);
pub const SHIELD_WHITE_CORE: fix32 = fix!(0);
pub const SHIELD_TINT_R: fix32 = fix!(1);
pub const SHIELD_TINT_G: fix32 = fix!(1);
pub const SHIELD_TINT_B: fix32 = fix!(1);
pub const SHIELD_ALPHA_CAP: fix32 = fix!(0.5333333333333333);

// Pickup wave and ray share the same selected material settings.
pub const PICKUP_GAIN: fix32 = fix!(2.15);
pub const PICKUP_WHITE_CORE: fix32 = fix!(0.37);
pub const PICKUP_NEUTRAL_RGB: fix32 = fix!(0);
pub const PICKUP_TINT_R: fix32 = fix!(1);
pub const PICKUP_TINT_G: fix32 = fix!(1);
pub const PICKUP_TINT_B: fix32 = fix!(1);
pub const PICKUP_ALPHA: fix32 = fix!(0.73);
pub const PICKUP_CAP_OPACITY: bool = false;

pub const RING_GAIN: fix32 = fix!(1.1);
pub const RING_WHITE_CORE: fix32 = fix!(0);
pub const RING_NEUTRAL_RGB: fix32 = fix!(0.45);
pub const RING_TINT_R: fix32 = fix!(1);
pub const RING_TINT_G: fix32 = fix!(1);
pub const RING_TINT_B: fix32 = fix!(1);
pub const RING_ALPHA: fix32 = fix!(1);
pub const RING_CAP_OPACITY: bool = false;

// Blue-white outer glow and white core are folded into one RGBA4444 texture.
// Its low optical strength is carried in material/vertex alpha.
pub const BOOST_CROSS_GAIN: fix32 = fix!(1.8);
pub const BOOST_CROSS_TINT_R: fix32 = fix!(0.85);
pub const BOOST_CROSS_TINT_G: fix32 = fix!(0.97);
pub const BOOST_CROSS_TINT_B: fix32 = fix!(1);
pub const BOOST_CROSS_OUTER_ALPHA: fix32 = fix!(0.12);
pub const BOOST_CROSS_CORE_ALPHA: fix32 = fix!(0.4);
pub const BOOST_CROSS_OUTER_POWER: fix32 = fix!(0.5);
pub const BOOST_CROSS_CORE_POWER: fix32 = fix!(1.2);

pub const FLAME_GAIN: fix32 = fix!(1.8);
pub const FLAME_NEUTRAL_RGB: fix32 = fix!(1);
pub const FLAME_EDGE_R: fix32 = fix!(0.65);
pub const FLAME_EDGE_G: fix32 = fix!(0.85);
pub const FLAME_EDGE_B: fix32 = fix!(1);

pub const SMALL_SMOKE_MAX_GAIN: fix32 = fix!(1.5);
pub const SMALL_SMOKE_WHITE_CORE: fix32 = fix!(0);
pub const SMALL_SMOKE_TINT_R: fix32 = fix!(1);
pub const SMALL_SMOKE_TINT_G: fix32 = fix!(1);
pub const SMALL_SMOKE_TINT_B: fix32 = fix!(1);

// Shared light settings used where a material has no explicit override.
pub const LIGHT_GAIN: fix32 = fix!(1.1);
pub const SMALL_LIGHT_GAIN: fix32 = fix!(1.8);
pub const SMALL_LIGHT_WHITE_CORE: fix32 = fix!(0.85);
pub const SMALL_LIGHT_AREA: u16 = 4096;
