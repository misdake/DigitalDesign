//! Place the two authored FLAME4 cones with a shared World transform.
use crate::dsl_rt::*;
use crate::integer;
mod boot_resources;
mod dynamic;
mod live_pose;
use boot_resources::*;
use dynamic::Models;

pub fn publish(
    models: &mut Models, pose: Array<u16>, mut row: Array<u16>, view: &Mat3x4,
    delta: u16, variant: u16,
) {
    let style = (delta >> 4) * 4 + variant;
    live_pose::part_words(row, pose, LIVE_FLAME_MODEL + style);
    let ratio = integer::from_i16(LIVE_FLAME_RATIO[delta] as i16);
    row[7u16] = scaled(row[7u16], ratio);
    row[8u16] = scaled(row[8u16], ratio);
    row[9u16] = scaled(row[9u16], ratio);
    models.publish_light_model(row, view);
}

fn scaled(word: u16, ratio: fix32) -> u16 {
    let value = integer::from_i16(word as i16);
    integer::sar(fmul_lo32(value, ratio) + integer::from_i16(2048), 12).lo_bits()
}
