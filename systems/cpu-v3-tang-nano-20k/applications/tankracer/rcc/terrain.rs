//! Ordered terrain queries over immutable cell records in mapped 32-KiB pages.
use crate::dsl_rt::*;
use crate::integer;
use crate::static_assets::AssetBytes;

pub struct Hit {
    pub height: fix32,
    pub node: fix32,
    pub face: fix32,
    pub nx: fix32,
    pub ny: fix32,
    pub nz: fix32,
    pub surface: fix32,
    pub special: fix32,
    pub extra0: fix32,
    pub extra1: fix32,
    pub extra2: fix32,
    pub extra3: fix32,
    pub flags: fix32,
}
#[derive(Copy, Clone)]
pub struct ContactHint {
    node: u16,
    // Map-local cell in the upper byte, original face index in the lower.
    key: u16,
}
pub fn no_contact_hint() -> ContactHint {
    ContactHint { node: 0, key: 0 }
}
pub struct Contact {
    pub status: u16,
    pub height: fix32,
    pub node: fix32,
    pub surface: u16,
    pub flags: u16,
    pub special: bool,
    pub extra: Array<u16>,
}
pub fn empty_contact() -> Contact {
    Contact {
        status: 0,
        height: fix32::zero(),
        node: fix32::zero(),
        surface: 0,
        flags: 0,
        special: false,
        extra: unsafe { Ptr::from_addr(0).as_u16_array() },
    }
}
pub struct Normal {
    pub x: fix32,
    pub y: fix32,
    pub z: fix32,
}
struct Selection {
    status: u16,
    node: u16,
    mesh: u16,
    face: u16,
    index: u16,
    local_x: fix32,
    local_z: fix32,
}
#[inline]
fn empty_selection() -> Selection {
    Selection {
        status: 0, node: 0, mesh: 0, face: 0, index: 0,
        local_x: fix32::zero(), local_z: fix32::zero(),
    }
}

pub struct Plane {
    pub status: u16,
    pub height: fix32,
}
pub struct Surface {
    pub status: u16,
    pub height: fix32,
    pub material: u16,
}
#[derive(Copy, Clone)]
pub struct Terrain {
    saved: u16,
    sector: u16,
    data: Array<u16>,
    pub cell: u16,
    origin_x: fix32,
    origin_z: fix32,
    shift_x: u16,
    shift_z: u16,
    pub switches: u16,
}

fn i32_at(data: Array<u16>, at: u16) -> fix32 {
    fix32::load_words(data, at)
}
fn signed(value: u16) -> fix32 {
    fix32::from_words(value, ((value as i16) >> 15) as u16)
}
fn byte(data: Array<u16>, at: u16, index: u16) -> u16 {
    (data[at + (index >> 1)] >> ((index & 1) << 3)) & 255
}
fn miss_height() -> fix32 {
    fix32::from_words(1, 32768)
}
fn inside(x: fix32, z: fix32, data: Array<u16>, vertices: u16, face: u16) -> bool {
    let indices = data[face + 3];
    let a = vertices + (indices & 255) * 3;
    let b = vertices + (indices >> 8) * 3;
    let ax = integer::from_i16(data[a] as i16);
    let az = integer::from_i16(data[a + 2] as i16);
    let bx = integer::from_i16(data[b] as i16);
    let bz = integer::from_i16(data[b + 2] as i16);
    if fmul_lo32(x - ax, bz - az) > fmul_lo32(z - az, bx - ax) {
        return false;
    }
    // Only decode C after AB accepts. Reuse the same signed coordinates on
    // BC and CA, keeping the original wrapped products and short-circuit order.
    let c = vertices + data[face + 4] * 3;
    let cx = integer::from_i16(data[c] as i16);
    let cz = integer::from_i16(data[c + 2] as i16);
    fmul_lo32(x - bx, cz - bz) <= fmul_lo32(z - bz, cx - bx)
        && fmul_lo32(x - cx, az - cz) <= fmul_lo32(z - cz, ax - cx)
}

// A strict interior keeps the cached face. Return the first crossed edge
// in the same order used by the authored neighbor table.
fn outside_edge(x: fix32, z: fix32, data: Array<u16>, mesh: u16, face: u16) -> u16 {
    let vertices = data[mesh + 9];
    let indices = data[face + 3];
    let a = vertices + (indices & 255) * 3;
    let b = vertices + (indices >> 8) * 3;
    let ax = integer::from_i16(data[a] as i16);
    let az = integer::from_i16(data[a + 2] as i16);
    let bx = integer::from_i16(data[b] as i16);
    let bz = integer::from_i16(data[b + 2] as i16);
    if fmul_lo32(x - ax, bz - az) >= fmul_lo32(z - az, bx - ax) {
        return 1;
    }
    let c = vertices + data[face + 4] * 3;
    let cx = integer::from_i16(data[c] as i16);
    let cz = integer::from_i16(data[c + 2] as i16);
    if fmul_lo32(x - bx, cz - bz) >= fmul_lo32(z - bz, cx - bx) {
        return 2;
    }
    if fmul_lo32(x - cx, az - cz) >= fmul_lo32(z - cz, ax - cx) {
        return 3;
    }
    0
}

impl Terrain {
    pub fn begin(first: AssetBytes) -> Self {
        let mut terrain = Self {
            saved: read_dseg_page(3),
            sector: 65535,
            data: unsafe { Ptr::from_addr(0).as_u16_array() },
            cell: 65535,
            origin_x: fix32::zero(),
            origin_z: fix32::zero(),
            shift_x: 0,
            shift_z: 0,
            switches: 0,
        };
        terrain.bind(first);
        let data = terrain.data;
        terrain.origin_x = i32_at(data, 4);
        terrain.origin_z = i32_at(data, 6);
        terrain.shift_x = data[8u16] & 255;
        terrain.shift_z = data[8u16] >> 8;
        terrain
    }

    pub fn bind(&mut self, asset: AssetBytes) {
        let remaining = 256 - (asset.first_sector & 255);
        if asset.sector_count == 0
            || asset.sector_count > remaining
            || asset.byte_len_lo != asset.sector_count << 7
            || asset.byte_len_hi != 0
        {
            halt(0x7c01);
        }
        let page = asset.first_sector >> 8;
        if self.sector == asset.first_sector {
            // The immutable header was checked when this sector was selected.
            self.rebind();
            return;
        }
        if read_dseg_page(3) != page {
            unsafe {
                write_dseg_page(3, page);
            }
            self.switches += 1;
        }
        if read_dseg_page(3) != page {
            halt(0x7c02);
        }
        let data =
            unsafe { Ptr::from_addr(0xc000 + ((asset.first_sector & 255) << 6)).as_u16_array() };
        if data[0u16] != 0x5443
            || data[1u16] != 1
            || data[3u16] < 16
            || data[3u16] > asset.sector_count << 6
        {
            halt(0x7c03);
        }
        // Older cell images leave the optional primary directory at zero.
        let primary = data[13u16];
        if primary != 0 && (primary >= data[3u16] || data[3u16] - primary < 64) {
            halt(0x7c03);
        }
        self.sector = asset.first_sector;
        self.data = data;
        self.cell = data[2u16];
    }

    // Re-select a previously validated cell after another stage borrowed DSEG3.
    pub fn rebind(&mut self) {
        if self.sector == 65535 {
            halt(0x7c04);
        }
        let page = self.sector >> 8;
        if read_dseg_page(3) != page {
            unsafe {
                write_dseg_page(3, page);
            }
            self.switches += 1;
        }
    }
    pub fn finish(&mut self) {
        unsafe {
            write_dseg_page(3, self.saved);
        }
        self.sector = 65535;
        self.cell = 65535;
    }

    pub fn cell_at(&self, x: fix32, z: fix32) -> u16 {
        let world_to_mesh = fix32::from_words(8192, 0);
        self.cell_scaled(x * world_to_mesh, z * world_to_mesh)
    }

    pub fn cell_scaled(&self, sx: fix32, sz: fix32) -> u16 {
        let x = sx - self.origin_x;
        let z = sz - self.origin_z;
        if self.shift_x == 14 && self.shift_z == 14 {
            // Eight 2^14-wide cells occupy the low seventeen bits.
            let x_hi = x.hi_bits();
            let z_hi = z.hi_bits();
            if x_hi > 1 || z_hi > 1 {
                return 65535;
            }
            let gx = (x_hi << 2) | (x.lo_bits() >> 14);
            let gz = (z_hi << 2) | (z.lo_bits() >> 14);
            return gx + (gz << 3);
        }
        let gx = integer::sar(x, self.shift_x);
        let gz = integer::sar(z, self.shift_z);
        if gx < fix32::zero()
            || gx >= fix32::from_words(8, 0)
            || gz < fix32::zero()
            || gz >= fix32::from_words(8, 0)
        {
            return 65535;
        }
        gx.lo_bits() + (gz.lo_bits() << 3)
    }

    fn select(&self, cell: u16, sx: fix32, sz: fix32, selected: &mut Selection) {
        selected.status = 0;
        if cell == 65535 {
            return;
        }
        if cell != self.cell || self.sector == 65535 {
            selected.status = 4;
            return;
        }
        let data = self.data;
        let table = data[13u16];
        let mut count = data[9u16];
        let mut list = data[10u16];
        if table != 0 {
            let sub = if self.shift_x == 14 && self.shift_z == 14 {
                // The subdirectory reads bits 11..13 of each raw offset.
                let x = sx.lo_bits() - self.origin_x.lo_bits();
                let z = sz.lo_bits() - self.origin_z.lo_bits();
                ((x >> 11) & 7) | ((z >> 8) & 56)
            } else {
                let x = integer::sar(sx - self.origin_x, self.shift_x - 3).lo_bits() & 7;
                let z = integer::sar(sz - self.origin_z, self.shift_z - 3).lo_bits() & 7;
                x | (z << 3)
            };
            let span = data[table + sub];
            count = data[span];
            list = span + 1;
        }
        let mut index = 0u16;
        while index < count {
            let node = data[list + index];
            let mesh = data[node];
            let dx = sx - i32_at(data, mesh);
            let dz = sz - i32_at(data, mesh + 4);
            if dx.abs() <= signed(data[node + 5]) && dz.abs() <= signed(data[node + 6]) {
                let shifts = data[node + 4];
                // For s in 0..7 the Q16 coefficient 8 << s gives ASR(13-s).
                let bucket = if shifts & 0xf8f8 == 0 {
                    let x = dx * fix32::from_words(8u16 << (shifts & 7), 0);
                    let z = dz * fix32::from_words(8u16 << (shifts >> 8), 0);
                    x - z * fix!(8) + fix32::from_words(28, 0)
                } else {
                    integer::sar(dx, 13 - (shifts & 255))
                        - integer::shl(integer::sar(dz, 13 - (shifts >> 8)), 3)
                        + fix32::from_words(28, 0)
                };
                if bucket < fix32::zero() || bucket >= fix32::from_words(64, 0) {
                    selected.status = 3;
                    return;
                }
                let list = data[data[node + 1] + bucket.lo_bits()];
                if list != 65535 {
                    let end = data[node + 3];
                    let bucket_faces = data[node + 2];
                    let faces = data[mesh + 11];
                    let vertices = data[mesh + 9];
                    let mut offset = list;
                    while offset < end {
                        let face_index = byte(data, bucket_faces, offset);
                        if face_index == 255 {
                            break;
                        }
                        let face = faces + face_index * 6;
                        if inside(dx, dz, data, vertices, face) {
                            selected.status = 1;
                            selected.node = node;
                            selected.mesh = mesh;
                            selected.face = face;
                            selected.index = face_index;
                            selected.local_x = dx;
                            selected.local_z = dz;
                            return;
                        }
                        offset += 1;
                    }
                }
            }
            index += 1;
        }
    }

    pub fn query(&self, x: fix32, z: fix32, out: &mut Hit) -> u16 {
        self.query_cell(self.cell_at(x, z), x, z, out)
    }

    pub fn query_cell(&self, cell: u16, x: fix32, z: fix32, out: &mut Hit) -> u16 {
        let scale = fix32::from_words(8192, 0);
        let sx = x * scale;
        let sz = z * scale;
        let mut selected = empty_selection();
        self.select(cell, sx, sz, &mut selected);
        let status = self.contact_plane(&selected, out);
        if status != 1 {
            return status;
        }
        let data = self.data;
        let node = selected.node;
        let mesh = selected.mesh;
        let face = selected.face;
        out.node = i32_at(data, node + 13);
        out.face = i32_at(data, mesh + 14) + fix32::from_words(selected.index * 24, 0);
        out.surface = fix32::from_words(data[node + 7], 0);
        let mut flags = (data[face + 5] & 0x2000) | data[mesh + 6];
        if data[node + 12] != 0 {
            flags |= 0x20;
        }
        out.flags = fix32::from_words(flags, out.flags.hi_bits());
        if data[mesh + 6] & 0x10 != 0 {
            out.extra0 = signed(data[node + 8]);
            out.extra1 = signed(data[node + 9]);
            out.extra2 = signed(data[node + 10]);
            out.extra3 = signed(data[node + 11]);
        }
        1
    }

    fn select_contact(&self, cell: u16, sx: fix32, sz: fix32,
                      hint: &mut ContactHint, selected: &mut Selection) {
        let data = self.data;
        if hint.node != 0 && hint.key >> 8 == cell && cell == self.cell {
            let node = hint.node;
            let mesh = data[node];
            let mut index = hint.key & 255;
            let faces = data[mesh + 11];
            let mut face = faces + index * 6;
            let x = sx - i32_at(data, mesh);
            let z = sz - i32_at(data, mesh + 4);
            // These face keys were installed from the authored bitmap. Its
            // strict interior has the same first node and face in every bin.
            if x.abs() <= signed(data[node + 5]) && z.abs() <= signed(data[node + 6]) {
                let mut edge = outside_edge(x, z, data, mesh, face);
                if edge != 0 && data[14u16] == 0x4841 {
                    let bits = data[node + 15];
                    let mut table = 0u16;
                    if bits != 0 && data[bits + (index >> 4)] & (1u16 << (index & 15)) != 0 {
                        table = data[bits - 1];
                    }
                    if table != 0 {
                        let neighbor = byte(data, table, index * 3 + edge - 1);
                        if neighbor != 255 {
                            let previous = index;
                            index = neighbor;
                            face = faces + index * 6;
                            edge = outside_edge(x, z, data, mesh, face);
                            // The same authored certificate covers every strict
                            // neighbor interior. Stop on a back edge or a miss.
                            if edge != 0 {
                                let next = byte(data, table, index * 3 + edge - 1);
                                if next != 255 && next != previous {
                                    index = next;
                                    face = faces + index * 6;
                                    edge = outside_edge(x, z, data, mesh, face);
                                }
                            }
                            if edge == 0 {
                                hint.key = (cell << 8) | index;
                            }
                        }
                    }
                }
                if edge == 0 {
                    selected.status = 1;
                    selected.node = node;
                    selected.mesh = mesh;
                    selected.face = face;
                    selected.index = index;
                    selected.local_x = x;
                    selected.local_z = z;
                    return;
                }
            }
        }
        self.select(cell, sx, sz, selected);
        hint.node = 0;
        if selected.status == 1 {
            let bits = data[selected.node + 15];
            let index = selected.index;
            if bits != 0 && data[bits + (index >> 4)] & (1u16 << (index & 15)) != 0 {
                hint.node = selected.node;
                hint.key = (cell << 8) | index;
            }
        }
    }
    // A distant car consumes only the contact height, normal and special bit.
    // Reuse the certified face search, including its ordered fallback.
    pub fn chassis_contact(&self, cell: u16, x: fix32, z: fix32, hint: &mut ContactHint, out: &mut Hit) -> u16 {
        let scale = fix32::from_words(8192, 0);
        let mut selected = empty_selection();
        self.select_contact(cell, x * scale, z * scale, hint, &mut selected);
        self.contact_plane(&selected, out)
    }

    fn contact_plane(&self, selected: &Selection, out: &mut Hit) -> u16 {
        if selected.status == 0 {
            out.height = miss_height();
        }
        if selected.status != 1 {
            return selected.status;
        }
        let result = plane(selected, self.data, false);
        if result.status == 1 {
            let face = selected.face;
            out.height = result.height;
            out.nx = signed(self.data[face]);
            out.ny = signed(self.data[face + 1]);
            out.nz = signed(self.data[face + 2]);
            out.special = fix32::from_words((self.data[face + 5] >> 8) & 1, 0);
        }
        result.status
    }

    pub fn prime_contact(&self, cell: u16, x: fix32, z: fix32, hint: &mut ContactHint) {
        let scale = fix32::from_words(8192, 0);
        let mut selected = empty_selection();
        self.select_contact(cell, x * scale, z * scale, hint, &mut selected);
    }
    pub fn contact_scaled(&self, cell: u16, sx: fix32, sz: fix32, out: &mut Contact) {
        let mut selected = empty_selection();
        self.select(cell, sx, sz, &mut selected);
        self.contact_value(&selected, out);
    }
    pub fn contact_cached_scaled(
        &self,
        cell: u16,
        sx: fix32,
        sz: fix32,
        hint: &mut ContactHint,
        out: &mut Contact,
    ) {
        let mut selected = empty_selection();
        self.select_contact(cell, sx, sz, hint, &mut selected);
        self.contact_value(&selected, out);
    }
    fn contact_value(&self, selected: &Selection, out: &mut Contact) {
        out.status = selected.status;
        if selected.status != 1 {
            return;
        }
        let data = self.data;
        let result = plane(selected, data, false);
        out.status = result.status;
        if result.status != 1 {
            return;
        }
        let node = selected.node;
        let face_flags = data[selected.face + 5];
        out.height = result.height;
        out.node = i32_at(data, node + 13);
        out.surface = data[node + 7];
        out.special = face_flags & 256 != 0;
        out.flags = (face_flags & 0x2000) | data[selected.mesh + 6];
        if data[node + 12] != 0 {
            out.flags |= 0x20;
        }
        if out.flags & 0x10 != 0 {
            out.extra = unsafe { data.as_ptr().add((node + 8) as i16).as_u16_array() };
        }
    }

    // Auxiliary contacts only consume the height and material. Preserve the
    // solid query's zero-normal error and in-cell selection.
    pub fn surface_cell(&self, cell: u16, x: fix32, z: fix32, surface: &mut u16) -> Plane {
        let scale = fix32::from_words(8192, 0);
        let sx = x * scale;
        let sz = z * scale;
        let mut selected = empty_selection();
        self.select(cell, sx, sz, &mut selected);
        if selected.status != 1 {
            return Plane {
                status: selected.status,
                height: miss_height(),
            };
        }
        let result = plane(&selected, self.data, false);
        if result.status == 1 {
            *surface = self.data[selected.node + 7];
        }
        result
    }

    pub fn surface_cached_scaled(
        &self,
        cell: u16,
        sx: fix32,
        sz: fix32,
        hint: &mut ContactHint,
        surface: &mut Surface,
    ) {
        let mut selected = empty_selection();
        self.select_contact(cell, sx, sz, hint, &mut selected);
        surface.status = selected.status;
        if selected.status == 1 {
            let result = plane(&selected, self.data, false);
            surface.status = result.status;
            surface.height = result.height;
            if result.status == 1 {
                surface.material = self.data[selected.node + 7];
            }
        }
    }

    pub fn height(&self, x: fix32, z: fix32) -> Plane {
        self.height_cell(self.cell_at(x, z), x, z)
    }

    pub fn height_cached_scaled(&self, cell: u16, sx: fix32, sz: fix32, hint: &mut ContactHint) -> Plane {
        let mut selected = empty_selection();
        self.select_contact(cell, sx, sz, hint, &mut selected);
        if selected.status != 1 {
            return Plane {
                status: selected.status,
                height: miss_height(),
            };
        }
        plane(&selected, self.data, true)
    }

    pub fn height_cell(&self, cell: u16, x: fix32, z: fix32) -> Plane {
        let scale = fix32::from_words(8192, 0);
        let sx = x * scale;
        let sz = z * scale;
        let mut selected = empty_selection();
        self.select(cell, sx, sz, &mut selected);
        if selected.status != 1 {
            return Plane {
                status: selected.status,
                height: miss_height(),
            };
        }
        plane(&selected, self.data, true)
    }

    pub fn normal_height(&self, x: fix32, z: fix32, normal: &mut Normal) -> Plane {
        self.normal_height_cell(self.cell_at(x, z), x, z, normal)
    }

    pub fn normal_height_cell(&self, cell: u16, x: fix32, z: fix32, normal: &mut Normal) -> Plane {
        let scale = fix32::from_words(8192, 0);
        let sx = x * scale;
        let sz = z * scale;
        let mut selected = empty_selection();
        self.select(cell, sx, sz, &mut selected);
        if selected.status != 1 {
            return Plane {
                status: selected.status,
                height: miss_height(),
            };
        }
        let data = self.data;
        normal.x = signed(data[selected.face]);
        normal.y = signed(data[selected.face + 1]);
        normal.z = signed(data[selected.face + 2]);
        plane(&selected, data, true)
    }

    pub fn fallback(&self, x: fix32, y: fix32, z: fix32, mode: u16, normal: &mut Normal) -> u16 {
        let cell = self.cell_at(x, z);
        if cell == 65535 {
            return 0;
        }
        if cell != self.cell || self.sector == 65535 {
            return 4;
        }
        let data = self.data;
        let scale = fix32::from_words(8192, 0);
        let sx = x * scale;
        let sy = y * scale;
        let sz = z * scale;
        let mut best = fix32::from_words(37856, 4);
        let mut selected: u16 = 0;
        let mut index: u16 = 0;
        while index < data[11u16] {
            let node = data[data[12u16] + index];
            let mesh = data[node];
            let flag = data[mesh + 6] & 4;
            if (mode != 1 || flag == 0) && (mode != 2 || flag != 0) {
                let dx = sx - i32_at(data, mesh);
                let dz = sz - i32_at(data, mesh + 4);
                let radius = fix32::from_words(data[mesh + 8] << 1, data[mesh + 8] >> 15);
                if dx.abs() <= radius && dz.abs() <= radius {
                    let lx = integer::sar(
                        fmul_lo32(signed(data[node + 4]), dz)
                            + fmul_lo32(signed(data[node + 3]), dx),
                        12,
                    );
                    let lz = integer::sar(
                        fmul_lo32(signed(data[node + 6]), dz)
                            + fmul_lo32(signed(data[node + 5]), dx),
                        12,
                    );
                    if lx >= signed(data[node + 7])
                        && lx <= signed(data[node + 8])
                        && lz >= signed(data[node + 9])
                        && lz <= signed(data[node + 10])
                    {
                        let dy = sy - i32_at(data, mesh + 2);
                        let mut at: u16 = 0;
                        while at < data[node + 2] {
                            let face_index = byte(data, data[node + 1], at);
                            if face_index == 255 {
                                break;
                            }
                            let center = data[mesh + 13] + face_index * 3;
                            let distance = approximate_distance(
                                dx - signed(data[center]),
                                dy - signed(data[center + 1]),
                                dz - signed(data[center + 2]),
                            );
                            if distance < best {
                                best = distance;
                                selected = data[mesh + 11] + face_index * 6;
                            }
                            at += 1;
                        }
                    }
                }
            }
            index += 1;
        }
        if selected == 0 {
            return 0;
        }
        normal.x = signed(data[selected]);
        normal.y = signed(data[selected + 1]);
        normal.z = signed(data[selected + 2]);
        1
    }
}

// The selected face already has the query in mesh-local coordinates.
fn plane(selection: &Selection, data: Array<u16>, vertical: bool) -> Plane {
    let mesh = selection.mesh;
    let face = selection.face;
    let ny = data[face + 1];
    if ny == 0 && !vertical {
        return Plane {
            status: 2,
            height: fix32::zero(),
        };
    }
    let packed = data[15u16] == 0x504c;
    let mut vertex = 0u16;
    let mut coefficients = 0u16;
    if packed {
        coefficients = data[data[selection.node + 15] - 2] + selection.index * 4;
    } else {
        vertex = data[mesh + 9] + (data[face + 3] & 255) * 3;
    }

    // Keep the base height out of the slope calculation and signed division.
    let mut correction = fix32::zero();
    if ny != 0 {
        let bx = data[face];
        let bz = data[face + 2];
        if bx | bz != 0 {
            let nx = fix32::from_words(bx, ((bx as i16) >> 15) as u16);
            let nz = fix32::from_words(bz, ((bz as i16) >> 15) as u16);
            let scale = fix32::from_words(8, 0);
            let numerator = if coefficients != 0 {
                // Distribute the products in the original wrapping i32 arithmetic.
                fix32::load_words(data, coefficients + 2)
                    - fmul_lo32(
                        fmul_lo32(selection.local_x, nx) + fmul_lo32(selection.local_z, nz),
                        scale,
                    )
            } else {
                let vx = data[vertex];
                let vz = data[vertex + 2];
                let vx = fix32::from_words(vx, ((vx as i16) >> 15) as u16);
                let vz = fix32::from_words(vz, ((vz as i16) >> 15) as u16);
                fmul_lo32(
                    fmul_lo32(vz - selection.local_z, nz) + fmul_lo32(vx - selection.local_x, nx),
                    scale,
                )
            };
            if numerator == fix32::from_words(0, 32768) && ny == 65535 {
                return Plane {
                    status: 2,
                    height: fix32::zero(),
                };
            }
            correction = slope_quotient(numerator, ny);
        }
    }
    let height = if packed {
        fix32::load_words(data, coefficients)
    } else {
        let value = if ny == 0 { data[vertex] } else { data[vertex + 1] };
        let vertex_height = fix32::from_words(value, ((value as i16) >> 15) as u16);
        fmul_lo32(
            fix32::load_words(data, mesh + 2) + vertex_height,
            fix32::from_words(8, 0),
        )
    };
    Plane { status: 1, height: correction + height }
}

fn slope_quotient(numerator: fix32, ny: u16) -> fix32 {
    let divisor = signed(ny);
    if ny >= 256 && ny <= 4096 && numerator.hi_bits() != 32768 {
        let magnitude = numerator.abs();
        let q = fmul_shr24(magnitude, frcp(divisor)) * fix32::from_words(256, 0);
        if q.hi_bits() == 0 {
            // 65535*4096 fits i32. Check the exact remainder before accepting.
            let r = magnitude - fmul_lo32(q, divisor);
            if r >= fix32::zero() && r < divisor {
                return if numerator < fix32::zero() { -q } else { q };
            }
        }
    }
    integer::div(numerator, divisor)
}

fn approximate_distance(x: fix32, y: fix32, z: fix32) -> fix32 {
    integer::distance_xyz(x, y, z)
}
