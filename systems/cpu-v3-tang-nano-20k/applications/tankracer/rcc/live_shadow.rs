//! Batch terrain-conforming vehicle decals into one untextured draw.
use crate::dsl_rt::*;
use crate::{ground, integer, terrain};
mod dynamic;
mod gpu_api;
mod live_fx;
mod live_pose;
mod static_buffer;
use dynamic::ShadowDraw;
use gpu_api::*;
use static_buffer::StaticBuffer;

const CARS: u16 = 8;
const PACKET_WORDS: u16 = 128;
const PACKET_SECTORS: u16 = PACKET_WORDS / 64;
// The map and collision planes round independently. Lift in positive world Y.
const GROUND_LIFT: fix32 = fix32::from_words(64, 0);

// Both command slots share the directory and own eight meshlet packets each.
#[static_buffer]
const SHADOW_MESH: StaticBuffer = StaticBuffer::new(128 + 2 * 8 * 256, 8192);

// CPU-only face hints shared by the renderer's alternating command slots.
static RECEIVER_HINTS: Buf<u16, 80> = Buf::new([0; 80]);

pub fn reset_receivers() {
    let mut hints = RECEIVER_HINTS.as_array();
    let mut i = 0u16;
    while i < 80 {
        hints[i] = 0;
        i += 1;
    }
}

pub struct Shadows {
    mesh: Mesh,
    transform: Transform,
    state: RenderState,
}

impl Shadows {
    pub fn new() -> Self {
        let saved = read_dseg_page(3);
        let mut data = map();
        let mut i = 0u16;
        while i < 2 * CARS {
            data[i * 2] = SHADOW_MESH.first_sector() + 1 + i * PACKET_SECTORS;
            data[i * 2 + 1] = PACKET_SECTORS - 1;
            let at = 64 + i * PACKET_WORDS;
            // Five RGB vertices, four triangles, and two-sided rasterization.
            data[at] = 5 | (4 << 8);
            data[at + 1] = 20 | (8 << 8);
            data[at + 4] = 16;
            let mut vertex = 0u16;
            while vertex < 5 {
                let word = at + 64 + vertex * 6;
                data[word + 3] = 8176;
                // Original untextured 0x2108 converts to RGB 32, 32, 32.
                data[word + 4] = 0x2020;
                data[word + 5] = 0x0020;
                vertex += 1;
            }
            // Fan around the center. Three 18-bit triangles fit in each word64.
            data[at + 96] = 0x4040;
            data[at + 97] = 0x0204;
            data[at + 98] = 0x0c21;
            data[at + 99] = 0x0004;
            data[at + 100] = 0x4003;
            i += 1;
        }
        unsafe { write_dseg_page(3, saved) };
        Self {
            mesh: Mesh::from_native(MeshDesc::from_memory(
                GpuMemory::from_buffer(SHADOW_MESH),
                0,
                2 * CARS,
            )),
            transform: Transform::new(Pose::identity()),
            state: RenderState::new(
                RenderStateDesc::opaque(Lighting::ambient(fix32::one()))
                    .with_depth(DepthFunc::LessEqual, false)
                    .with_blend(BlendMode::SrcOver),
            ),
        }
    }

    pub fn prepare(&self, frame: &live_fx::Frame, odd: bool, drawable_cars: u16) -> ShadowDraw {
        let state = &frame.state[0u16];
        let mut terrain = state.map.height_sampler();
        let positions: Buf<u16, 30> = Buf::new([0; 30]);
        let raw = positions.as_array();
        let first = if odd { CARS } else { 0 };
        let mut owner = 0u16;
        let mut count = 0u16;
        while owner < state.car_count && count < CARS {
            let car = &state.cars[owner];
            if drawable_cars & (1u16 << owner) != 0
                && car.hull[36u16] != 0
                && project(
                    &mut terrain,
                    car.hull.as_array(),
                    raw,
                    unsafe {
                        RECEIVER_HINTS
                            .as_ptr()
                            .add((owner * 10) as i16)
                            .as_array::<terrain::ContactHint>()
                    },
                )
            {
                let saved = read_dseg_page(3);
                write_packet(map(), 64 + (first + count) * PACKET_WORDS, raw);
                unsafe { write_dseg_page(3, saved) };
                count += 1;
            }
            owner += 1;
        }
        let mesh = self.mesh.ptr();
        ShadowDraw {
            mesh: mesh.slice(first, count),
            transform: self.transform.ptr(),
            state: self.state.ptr(),
        }
    }
}

fn map() -> Array<u16> {
    let sector = SHADOW_MESH.first_sector();
    unsafe {
        write_dseg_page(3, sector >> 8);
        Ptr::from_addr(0xc000 + (sector & 255) * 64).as_u16_array()
    }
}

fn project(
    terrain: &mut ground::World,
    hull: Array<u16>,
    points: Array<u16>,
    receivers: Array<terrain::ContactHint>,
) -> bool {
    let origin = vec3::load_words(hull, 0);
    // Contact hulls use world axes; the reduced opponent update writes local
    // corners and its Q12 vehicle basis. Both pass through the same transform.
    let right = vec3::load_words(hull, 6);
    let up = vec3::load_words(hull, 12);
    let forward = vec3::load_words(hull, 18);
    let mut center = vec3::zero();
    let mut i = 0u16;
    while i < 4 {
        let at = 24 + i * 3;
        // A hull vertex spans eight physics units. Scaling its signed local
        // component by 128 makes the Q16 vector multiply apply 8 / 4096.
        let scale = fix32::from_words(128, 0);
        let x = fmul_lo32(integer::from_i16(hull[at] as i16), scale);
        let y = fmul_lo32(integer::from_i16(hull[at + 1] as i16), scale);
        let z = fmul_lo32(integer::from_i16(hull[at + 2] as i16), scale);
        let point = origin + right * x + up * y + forward * z;
        center = center + point;
        vec3::store_words(points, i * 6, point);
        i += 1;
    }
    vec3::store_words(points, 24, center * fix!(0.25));
    terrain.project_heights(points, 5, receivers)
}

fn write_packet(mut data: Array<u16>, start: u16, points: Array<u16>) {
    let mut i = 0u16;
    while i < 5 {
        let at = i * 6;
        let y = fix32::load_words(points, at + 2);
        fix32::store_words(points, at + 2, y + GROUND_LIFT);
        let mapped = live_pose::part_position(points, at);
        vec3::store_words(points, at, mapped);
        i += 1;
    }
    let mut low = vec3::load_words(points, 0);
    let mut high = low;
    i = 1;
    while i < 5 {
        let point = vec3::load_words(points, i * 6);
        low = vec3::new(
            min(low.x(), point.x()),
            min(low.y(), point.y()),
            min(low.z(), point.z()),
        );
        high = vec3::new(
            max(high.x(), point.x()),
            max(high.y(), point.y()),
            max(high.z(), point.z()),
        );
        i += 1;
    }
    let extent = high - low;
    let widest = max(max(extent.x(), extent.y()), extent.z());
    let mut shift = 6u16;
    while integer::sar(widest, shift) > fix32::from_words(1023, 0) {
        shift += 1;
    }
    vec3::store_words(data, start + 8, low);
    data[start + 14] = shift;

    i = 0;
    while i < 5 {
        let point = vec3::load_words(points, i * 6) - low;
        let x = integer::sar(point.x(), shift).lo_bits();
        let y = integer::sar(point.y(), shift).lo_bits();
        let z = integer::sar(point.z(), shift).lo_bits();
        let at = start + 64 + i * 6;
        data[at] = x | (y << 10);
        data[at + 1] = (y >> 6) | (z << 4);
        i += 1;
    }
}

fn min(a: fix32, b: fix32) -> fix32 {
    if a < b { a } else { b }
}

fn max(a: fix32, b: fix32) -> fix32 {
    if a > b { a } else { b }
}
