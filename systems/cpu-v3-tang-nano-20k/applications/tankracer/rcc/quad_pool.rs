//! Shared quad records, including the original line/quad exhaustion aliases.
use crate::dsl_rt::*;
use crate::{attitude, effect_pool, integer};

pub struct Pool {
    // Quads 0..158 and the first ten i32 values of quad 159: 5108 words.
    // Its remaining six values live in lines.exhausted, followed by two colors.
    pub records: Array<u16>,
    pub exhausted: Array<u16>,
    pub count: fix32,
    active_end: Array<u16>,
}

impl Pool {
    pub fn new(records: Array<u16>, exhausted: Array<u16>, count: fix32) -> Self {
        Self {
            records,
            exhausted,
            count,
            active_end: unsafe { Ptr::from_addr(0).as_u16_array() },
        }
    }

    // Call after loading any raw pool data into the level's backing page.
    pub fn track_active_end(&mut self, mut bound: Array<u16>) {
        bound[0u16] = 160;
        self.active_end = bound;
    }

    pub fn active_end(&self) -> u16 {
        if self.active_end.as_ptr().addr() == 0 {
            return 160;
        }
        self.active_end[0u16]
    }

    pub fn set_active_end(&self, end: u16) {
        let mut bound = self.active_end;
        if bound.as_ptr().addr() != 0 {
            bound[0u16] = end;
        }
    }

    fn include(&self, slot: u16) {
        let mut bound = self.active_end;
        if bound.as_ptr().addr() != 0 && bound[0u16] <= slot {
            bound[0u16] = slot + 1;
        }
    }
}

fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
pub fn released() -> fix32 {
    fix32::from_words(589, 65204)
}
fn valid(handle: fix32) -> bool {
    (handle >= n(0) && handle <= n(160)) || handle == n(-1)
}
pub fn get(pool: &Pool, lines: &effect_pool::Pool, handle: fix32, index: u16) -> fix32 {
    if handle == n(-1) {
        return attitude::get(pool.exhausted, index);
    }
    if handle == n(160) {
        if index < 2 {
            return attitude::get(lines.exhausted, index + 6);
        }
        return effect_pool::get(lines, index - 2);
    }
    if handle == n(159) && index >= 10 {
        return attitude::get(lines.exhausted, index - 10);
    }
    attitude::get(pool.records, handle.lo_bits() * 16 + index)
}
pub fn put(pool: &Pool, lines: &effect_pool::Pool, handle: fix32, index: u16, value: fix32) {
    if handle == n(-1) {
        attitude::put(pool.exhausted, index, value);
        return;
    }
    if handle == n(160) {
        if index < 2 {
            attitude::put(lines.exhausted, index + 6, value);
            return;
        }
        effect_pool::put(lines, index - 2, value);
        return;
    }
    if handle == n(159) && index >= 10 {
        attitude::put(lines.exhausted, index - 10, value);
        return;
    }
    attitude::put(pool.records, handle.lo_bits() * 16 + index, value);
    if index == 1 && value.hi_bits() != 57344 && handle.hi_bits() == 0 && handle.lo_bits() < 160 {
        pool.include(handle.lo_bits());
    }
}
pub fn reset(pool: &mut Pool, _lines: &effect_pool::Pool) {
    let mut i = 0u16;
    while i < 160 {
        attitude::put(pool.records, i * 16 + 1, effect_pool::free());
        i += 1;
    }
    pool.count = n(0);
    pool.set_active_end(0);
}
pub fn replace(pool: &Pool, lines: &effect_pool::Pool, handle: fix32, quad: Array<u16>) -> u16 {
    if !valid(handle) {
        return 1;
    }
    if handle.hi_bits() == 0 && handle.lo_bits() < 159 {
        let row = unsafe {
            pool.records
                .as_ptr()
                .add((handle.lo_bits() * 32) as i16)
                .as_u16_array()
        };
        // A signed Q16 multiply by 1/8 is the pool's arithmetic Q10 -> Q7 shift.
        let scale = fix32::from_words(8192, 0);
        vec3::store_words(row, 0, vec3::load_words(quad, 0) * scale);
        vec3::store_words(row, 6, vec3::load_words(quad, 6) * scale);
        vec3::store_words(row, 12, vec3::load_words(quad, 12) * scale);
        vec3::store_words(row, 18, vec3::load_words(quad, 18) * scale);
        vec3::store_words(row, 24, vec3::load_words(quad, 24));
        fix32::store_words(row, 30, fix32::load_words(quad, 30));
        pool.include(handle.lo_bits());
        return 0;
    }
    // Quad 159's tail and the -1/160 exhaustion aliases retain their split views.
    let mut i = 0u16;
    while i < 16 {
        let mut value = attitude::get(quad, i);
        if i < 12 {
            value = integer::sar(value, 3);
        }
        put(pool, lines, handle, i, value);
        i += 1;
    }
    0
}
pub fn allocate(pool: &mut Pool, lines: &effect_pool::Pool, quad: Array<u16>) -> fix32 {
    allocate_from(pool, lines, quad, 0)
}
// A batch with no intervening releases can resume at its last returned slot.
// Recheck that slot because its packed Y value can itself be the free marker.
pub fn allocate_from(pool: &mut Pool, lines: &effect_pool::Pool, quad: Array<u16>, i: u16) -> fix32 {
    let handle = claim_from(pool, i);
    if handle.lo_bits() < 160 {
        replace(pool, lines, handle, quad);
    }
    handle
}

fn claim_from(pool: &mut Pool, mut i: u16) -> fix32 {
    if pool.count == n(160) {
        return n(-1);
    }
    while i < 160 {
        let handle = fix32::from_words(i, 0);
        // The free marker of every ordinary slot, including 159, is resident.
        if fix32::load_words(pool.records, i * 32 + 2) == effect_pool::free() {
            pool.count = pool.count + n(1);
            return handle;
        }
        i += 1;
    }
    n(160)
}
// Before writing, locate exactly the first twelve ordinary free records.
// An aliased tail, repeated free-marker value or exhaustion stays on the
// generic geometry path. Each successful claim uses the original order.
pub fn reserve_projected_band(
    pool: &mut Pool,
    heights: Array<u16>,
    appearance: Array<u16>,
    mut handles: Array<u16>,
) -> bool {
    if pool.count < n(0) || n(148) < pool.count {
        return false;
    }
    let slots: Buf<u16, 12> = Buf::new([0; 12]);
    let mut handles_pending = slots.as_array();
    let free = effect_pool::free();
    let mut i = 0u16;
    let mut found = 0u16;
    while i < 159 && found < 12 {
        if fix32::load_words(pool.records, i * 32 + 2) == free {
            handles_pending[found] = i;
            found += 1;
        }
        i += 1;
    }
    if found != 12 {
        return false;
    }
    let attributes = vec4::import(appearance.as_ptr());
    i = 0;
    while i < 12 {
        let slot = handles_pending[i];
        let record = pool.records.as_ptr().add((slot * 32) as i16);
        let height = fix32::load_words(heights, i * 2);
        unsafe {
            record.write(2, height.lo_bits());
            record.write(3, height.hi_bits());
        }
        vec4::export(attributes, record.add(24));
        handles[i * 2] = slot;
        handles[i * 2 + 1] = 0;
        i += 1;
    }
    pool.include(handles_pending[11u16]);
    pool.count = pool.count + n(12);
    true
}

// The strip alternates inner and outer points, already in the pool's Q7.
// The last two corners are swapped to keep the original winding.
pub fn allocate_strip_quad(
    pool: &mut Pool, lines: &effect_pool::Pool, points: Array<u16>, appearance: Array<u16>, first: u16,
) -> fix32 {
    let handle = claim_from(pool, first);
    let i = handle.lo_bits();
    if i < 159 {
        let ptr = pool.records.as_ptr().add((i * 32) as i16);
        let row = unsafe { ptr.as_u16_array() };
        vec3::store_words(row, 0, vec3::load_words(points, 0));
        vec3::store_words(row, 6, vec3::load_words(points, 6));
        vec3::store_words(row, 12, vec3::load_words(points, 18));
        vec3::store_words(row, 18, vec3::load_words(points, 12));
        vec4::export(vec4::import(appearance.as_ptr()), ptr.add(24));
        pool.include(i);
    } else if i == 159 {
        // The last slot is physically split across the quad and line pools.
        let mut corner = 0u16;
        while corner < 4 {
            let source = (if corner >= 2 { corner ^ 1 } else { corner }) * 6;
            let mut axis = 0u16;
            while axis < 3 {
                put(pool, lines, handle, corner * 3 + axis,
                    fix32::load_words(points, source + axis * 2));
                axis += 1;
            }
            corner += 1;
        }
        let mut word = 0u16;
        while word < 4 {
            put(pool, lines, handle, 12 + word, fix32::load_words(appearance, word * 2));
            word += 1;
        }
    }
    handle
}

pub fn release(pool: &mut Pool, lines: &effect_pool::Pool, handle: fix32) -> u16 {
    if !valid(handle) {
        return 1;
    }
    if get(pool, lines, handle, 1) != effect_pool::free() {
        put(pool, lines, handle, 1, effect_pool::free());
        pool.count = pool.count - n(1);
    }
    0
}
