//! Draw the authored shield faces with the reference straight-alpha palette.
use crate::dsl_rt::*;
mod boot_resources;
mod dynamic;
mod gpu_window;
mod live_pose;
use boot_resources::*;
use dynamic::{shield_fold_coverage, Models};
use gpu_window::gpu_window_asset_read;

// round(15 * (1 - (1 - a/15)^2)), indexed by the source alpha nibble.
static FOLDED_ALPHA: Buf<u16, 16> = Buf::new([0, 2, 4, 5, 7, 8, 10, 11, 12, 13, 13, 14, 14, 15, 15, 15]);

pub struct Shield {
    packed: Buf<u16, 8>,
    tiles: Buf<u16, 8>,
}

impl Shield {
    pub fn new() -> Self {
        if LIVE_SHIELD_OWNERS > 8 || LIVE_SHIELD_SOURCE_FACES > 40 { halt(0x7e39); }
        let saved = read_dseg_page(2);
        unsafe { write_dseg_page(2, LIVE_SHIELD_BANK.first_sector() >> 8) };
        let tables = unsafe { Ptr::from_addr(0x9000).as_u16_array() };
        if !gpu_window_asset_read(tables, LIVE_SHIELD_TABLES.first_sector, 0, LIVE_SHIELD_TABLE_WORDS) {
            halt(0x7e39);
        }
        unsafe { write_dseg_page(2, saved) };
        Self {
            packed: Buf::new([0; 8]),
            tiles: Buf::new([0; 8]),
        }
    }

    pub fn publish(
        &mut self, models: &mut Models, pose: Array<u16>, view: &Mat3x4, owner: u16, packed: u16,
    ) {
        let saved = read_dseg_page(3);
        unsafe { write_dseg_page(3, LIVE_SHIELD_BANK.first_sector() >> 8) };
        let bank = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
        if self.packed[owner] != packed {
            let heap_page = read_dseg_page(2);
            let tiles = if owner == 0 {
                unsafe { write_dseg_page(2, LIVE_SHIELD_FOLDED_BANK.first_sector() >> 8) };
                let folded = unsafe { Ptr::from_addr(0x8000).as_u16_array() };
                recolor(bank, bank, folded, packed)
            } else {
                let first = live_shield_sectors(owner);
                unsafe { write_dseg_page(2, first >> 8) };
                let normal = unsafe { Ptr::from_addr(0x8000 | ((first & 255) << 6)).as_u16_array() };
                let folded = at(normal, 4096);
                recolor(bank, normal, folded, packed)
            };
            unsafe { write_dseg_page(2, heap_page) };
            self.tiles[owner] = tiles;
            self.packed[owner] = packed;
            if tiles != 0 {
                models.live_texture_changed();
            }
        }
        publish_faces(models, bank, pose, view, owner, self.tiles[owner]);
        unsafe { write_dseg_page(3, saved) };
    }
}

fn at(words: Array<u16>, offset: u16) -> Array<u16> {
    unsafe { words.as_ptr().add(offset as i16).as_u16_array() }
}

fn byte(words: Array<u16>, offset: u16) -> u16 {
    let v = words[offset >> 1];
    if offset & 1 == 0 {
        return v & 255;
    }
    v >> 8
}

fn recolor(bank: Array<u16>, mut normal: Array<u16>, mut folded: Array<u16>, packed: u16) -> u16 {
    let mut red = (packed >> 1) & 15;
    let mut green = ((packed >> 6) & 15) + 17;
    let mut blue = ((packed >> 11) & 15) + 34;
    if packed == 0x7bde {
        red = 16;
        green = 33;
        blue = 50;
    }
    let responses = at(bank, LIVE_SHIELD_RESPONSES);
    let quantized = at(bank, LIVE_SHIELD_QUANTIZED);
    let mut colors = at(bank, LIVE_SHIELD_CACHE);
    let mut color = 0u16;
    while color < LIVE_SHIELD_COLOR_COUNT {
        let row = color * 52;
        let r = byte(responses, row + red);
        let g = byte(responses, row + green);
        let b = byte(responses, row + blue);
        let mut peak = r;
        if g > peak {
            peak = g;
        }
        if b > peak {
            peak = b;
        }
        let base = (peak * (peak + 1)) >> 1;
        colors[color] = ((byte(quantized, base + r) & 240) << 8)
            | ((byte(quantized, base + g) & 240) << 4)
            | (byte(quantized, base + b) & 240)
            | (byte(quantized, base) & 15);
        color += 1;
    }
    let mut active = 0u16;
    let mut tile = 0u16;
    while tile < LIVE_SHIELD_TILE_COUNT {
        let info = LIVE_SHIELD_TILES + tile * 4;
        let mut start = bank[info + 1];
        if colors[bank[info]] & 15 == 0 {
            start = bank[info + 3];
            if colors[bank[info + 2]] & 15 == 0 {
                start = 0;
            }
        }
        if start != 0 {
            let mut i = 0u16;
            while i < 256 {
                let id = bank[start + i];
                let mut value = colors[id & 32767];
                if id & 32768 != 0 {
                    value &= 65520;
                }
                let offset = (tile << 8) + i;
                normal[offset] = value;
                folded[offset] = (value & 65520) | FOLDED_ALPHA[value & 15];
                i += 1;
            }
            active |= 1u16 << tile;
        }
        tile += 1;
    }
    active
}

fn fixed(value: u16) -> fix32 {
    fix32::from_words(value, ((value as i16) >> 15) as u16)
}

fn basis(words: Array<u16>, first: u16) -> vec3 {
    vec3::new(fixed(words[first]), fixed(words[first + 1]), fixed(words[first + 2]))
        * fix32::from_words(0, 16)
}

fn publish_faces(
    models: &mut Models, bank: Array<u16>, pose: Array<u16>, view: &Mat3x4, owner: u16, tiles: u16,
) {
    let scratch: Buf<u16, 16> = Buf::new([0; 16]);
    let row = scratch.as_array();
    live_pose::part_words(row, pose, LIVE_SHIELD);
    let center = vec3::new(
        fix32::load_words(row, 10), fix32::load_words(row, 12), fix32::load_words(row, 14),
    );
    let a = view.row0;
    let b = view.row1;
    let c = view.row2;
    let t = vec3::new(a.w, b.w, c.w);
    let eye = vec3::new(
        -fdot(vec3::new(a.x, b.x, c.x), t),
        -fdot(vec3::new(a.y, b.y, c.y), t),
        -fdot(vec3::new(a.z, b.z, c.z), t),
    ) - center;
    let x = basis(row, 1);
    let y = basis(row, 4);
    let z = basis(row, 7);
    let local_eye = vec3::new(fdot(x, eye), fdot(y, eye), fdot(z, eye));
    let depth = vec3::new(-c.x, -c.y, -c.z);
    let local_depth = vec3::new(fdot(x, depth), fdot(y, depth), fdot(z, depth));
    let right = vec3::new(a.x, a.y, a.z);
    let up = vec3::new(b.x, b.y, b.z);
    let local_right = vec3::new(fdot(x, right), fdot(y, right), fdot(z, right));
    let local_up = vec3::new(fdot(x, up), fdot(y, up), fdot(z, up));
    let view_x = fdot(right, center) + a.w;
    let view_y = fdot(up, center) + b.w;
    let view_z = fdot(depth, center) - c.w;
    // Match the authored shield models' center/radius test. Visible owners
    // still publish hidden faces for the shared transparent repeat budget.
    let radius = fix!(2);
    let visible = view_z > -radius && view_z < fix!(32) + radius
        && view_x.abs() < view_z * fix!(0.8) + radius
        && view_y.abs() < view_z * fix!(0.5) + radius;
    if owner != 0 && !visible { return; }
    let points: Buf<u16, 192> = Buf::new([0; 192]);
    let projected = points.as_array();
    let mut vertex = 0u16;
    while vertex < LIVE_SHIELD_VERTEX_COUNT {
        let local = basis(bank, LIVE_SHIELD_VERTICES + vertex * 3) * fix!(4);
        let d = fdot(local_depth, local) + view_z;
        let mut sx = fix32::zero();
        let mut sy = fix32::zero();
        if d > fix!(0.00390625) {
            let inverse = frcp(d);
            sx = (fdot(local_right, local) + view_x) * (inverse * fix!(1.28));
            sy = (fdot(local_up, local) + view_y) * (inverse * fix!(2.1333333333333333));
        }
        vec3::store_words(projected, vertex * 6, vec3::new(sx, sy, d));
        vertex += 1;
    }
    // Admit edge-on faces within the quantized plane's error. The rasterizer
    // still uses the authored winding to decide their final visibility.
    let error = fix!(0.000244140625);
    let tolerance = fdot(local_eye.abs(), vec3::new(error, error, error)) + fix!(0.000030517578125);
    let source: Buf<u16, 160> = Buf::new([0; 160]);
    let mut faces = source.as_array();
    let mut face = 0u16;
    while face < LIVE_SHIELD_SOURCE_FACES {
        let data = LIVE_SHIELD_FACES + face * 10;
        let mut meshlet = 65535u16;
        if visible && bank[data] & tiles != 0
            && fdot(basis(bank, data + 1), local_eye) - fixed(bank[data + 4]) <= tolerance
        {
            meshlet = LIVE_SHIELD_FIRST_MESHLET + bank[data + 8];
        }
        let ids = bank[data + 9];
        let p0 = vec3::load_words(projected, (ids & 31) * 6);
        let p1 = vec3::load_words(projected, ((ids >> 5) & 31) * 6);
        let p2 = vec3::load_words(projected, (ids >> 10) * 6);
        let cover = shield_fold_coverage(p0, p1, p2);
        let origin = vec3::new(fixed(bank[data + 5]), fixed(bank[data + 6]), fixed(bank[data + 7]));
        let at = face * 4;
        fix32::store_words(faces, at, fdot(local_depth, origin) + view_z);
        faces[at + 2] = cover;
        faces[at + 3] = meshlet;
        face += 1;
    }
    models.publish_shield(owner, row, faces);
}
