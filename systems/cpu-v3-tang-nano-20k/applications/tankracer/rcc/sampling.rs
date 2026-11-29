//! Auxiliary suspension contacts. Transform first, commit classification after query success.
use crate::dsl_rt::*;
use crate::integer;
use crate::terrain::Terrain;

pub struct Auxiliary {
    pub x: fix32,
    pub y: fix32,
    pub z: fix32,
    pub kind: fix32,
    pub surface: fix32,
    pub cached: fix32,
}

pub fn raw(data: Array<u16>, index: u16) -> fix32 {
    fix32::load_words(data, index * 2)
}

// Column-major Q12 basis at 0..9 followed by raw integer origin at 9..12.
pub fn axis(data: Array<u16>, index: u16, x: fix32, y: fix32, z: fix32) -> fix32 {
    let word = index * 2;
    let dot = fmul_lo32(fix32::load_words(data, word), x)
        + fmul_lo32(fix32::load_words(data, word + 6), y)
        + fmul_lo32(fix32::load_words(data, word + 12), z);
    dot * fix32::from_words(16, 0) + fix32::load_words(data, word + 18)
}

pub fn position(data: Array<u16>, x: fix32, y: fix32, z: fix32) -> vec3 {
    if integer::fits_i16(x) && integer::fits_i16(y) && integer::fits_i16(z) {
        let sx = fix32::from_words(0, x.lo_bits());
        let sy = fix32::from_words(0, y.lo_bits());
        let sz = fix32::from_words(0, z.lo_bits());
        let v = vec3::load_words(data, 0) * sx
            + vec3::load_words(data, 6) * sy
            + vec3::load_words(data, 12) * sz;
        return v * fix32::from_words(16, 0) + vec3::load_words(data, 18);
    }
    vec3::new(
        axis(data, 0, x, y, z),
        axis(data, 1, x, y, z),
        axis(data, 2, x, y, z),
    )
}

impl Auxiliary {
    /// The caller binds the page containing the transformed X/Z before sampling.
    /// Statuses use Terrain's contract; errors retain kind, surface and cache.
    pub fn sample(
        &mut self,
        terrain: &mut Terrain,
        transform: Array<u16>,
        local: Array<u16>,
        force_surface: bool,
    ) -> u16 {
        let x = raw(local, 0);
        let y = raw(local, 1);
        let z = raw(local, 2);
        let world = position(transform, x, y, z);
        self.x = world.x();
        self.y = world.y();
        self.z = world.z();
        let cell = terrain.cell_at(self.x, self.z);
        self.classify(terrain, cell, force_surface)
    }
    pub fn classify(&mut self, terrain: &Terrain, cell: u16, force_surface: bool) -> u16 {
        let mut material = 0u16;
        let plane = terrain.surface_cell(cell, self.x, self.z, &mut material);
        self.classify_height(plane.status, plane.height, material, force_surface)
    }

    pub fn classify_height(
        &mut self,
        status: u16,
        height: fix32,
        material: u16,
        force_surface: bool,
    ) -> u16 {
        if status >= 2 {
            return status;
        }
        if status == 1 {
            let gap = self.y - height;
            self.kind = integer::from_i16(2);
            if gap < integer::from_i16(-75) {
                self.kind = fix32::zero();
            } else if gap < integer::from_i16(75) {
                self.kind = integer::from_i16(1);
            }
            self.surface = fix32::from_words(material, 0);
        } else {
            self.kind = integer::from_i16(3);
            self.surface = fix32::zero();
        }
        if force_surface {
            self.surface = integer::from_i16(1);
        }
        self.cached = integer::from_i16(1);
        status
    }
}

pub fn put(data: Array<u16>, index: u16, value: fix32) {
    fix32::store_words(data, index * 2, value);
}
