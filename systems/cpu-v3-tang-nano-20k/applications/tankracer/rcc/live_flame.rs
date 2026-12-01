//! Publish the two authored FLAME4 cones in the shared light sorting pass.
use crate::dsl_rt::*;
use crate::integer;
mod boot_resources;
mod dynamic;
mod gpu_window;
mod live_pose;
use boot_resources::*;
use dynamic::{Models, LIGHT_TEXTURE_TILE};
use gpu_window::gpu_window_asset_read;

const FACES: u16 = 18;
const CENTER_WORDS: u16 = FACES * 3;
const RATIO_FIRST: u16 = CENTER_WORDS + 16 * FACES;

pub fn publish(
    models: &mut Models, pose: Array<u16>, mut row: Array<u16>, view: &Mat3x4,
    delta: u16, variant: u16,
) {
    let centers: Buf<u16, 54> = Buf::new([0; 54]);
    let face_models: Buf<u16, 18> = Buf::new([0; 18]);
    let ratios: Buf<u16, 2> = Buf::new([0; 2]);
    let style = (delta >> 4) * 4 + variant;
    let asset = LIVE_FLAME_FACES.first_sector;
    if !gpu_window_asset_read(centers.as_array(), asset, 0, CENTER_WORDS)
        || !gpu_window_asset_read(face_models.as_array(), asset, CENTER_WORDS + style * FACES, FACES)
        || !gpu_window_asset_read(ratios.as_array(), asset, RATIO_FIRST + delta * 2, 2)
    {
        halt(0x7e5a);
    }
    live_pose::part_words(row, pose, 0);
    let v = view.row2;
    let depth = vec3::new(-v.x, -v.y, -v.z);
    let position = vec3::new(fix32::load_words(row, 10), fix32::load_words(row, 12),
                             fix32::load_words(row, 14));
    let origin_depth = fdot(depth, position) - v.w;
    let scale = fix!(16);
    let x = fdot(depth, vec3::new(signed(row[1u16]), signed(row[2u16]), signed(row[3u16])) * scale);
    let y = fdot(depth, vec3::new(signed(row[4u16]), signed(row[5u16]), signed(row[6u16])) * scale);
    let z0 = row[7u16];
    let z1 = row[8u16];
    let z2 = row[9u16];
    let mut cone = 0u16;
    while cone < 2 {
        let ratio = integer::from_i16(ratios[cone] as i16);
        row[7u16] = scaled(z0, ratio);
        row[8u16] = scaled(z1, ratio);
        row[9u16] = scaled(z2, ratio);
        let z = fdot(depth, vec3::new(signed(row[7u16]), signed(row[8u16]), signed(row[9u16])) * scale);
        let local_depth = vec3::new(x, y, z);
        let mut face = cone * 9;
        while face < (cone + 1) * 9 {
            let at = face * 3;
            let center = vec3::new(signed(centers[at]), signed(centers[at + 1]), signed(centers[at + 2]));
            let atlas = face_models[face];
            row[0u16] = atlas & 1023;
            let sector = LIVE_FLAME_ATLAS_SECTORS[atlas >> 10];
            models.publish_effect_triangle(row, view, fix32::from_words(sector, 5), LIGHT_TEXTURE_TILE,
                                          origin_depth + fdot(local_depth, center));
            face += 1;
        }
        cone += 1;
    }
}

fn signed(word: u16) -> fix32 {
    fix32::from_words(word, ((word as i16) >> 15) as u16)
}

fn scaled(word: u16, ratio: fix32) -> u16 {
    let value = integer::from_i16(word as i16);
    integer::sar(fmul_lo32(value, ratio) + integer::from_i16(2048), 12).lo_bits()
}
