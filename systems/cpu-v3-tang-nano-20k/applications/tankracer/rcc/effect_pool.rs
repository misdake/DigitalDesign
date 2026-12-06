//! Fixed line pool with source exhaustion aliases supplied by the shared owner.
use crate::dsl_rt::*;
use crate::{attitude, integer};
pub struct Line {
    pub points: Buf<u16, 12>,
    pub colors: Buf<u16, 4>,
}
pub struct Pool {
    pub lines: Array<u16>,
    // 65535 retains the incoming mapping. Other values select DSEG2 only for
    // the line records; the descriptor and exhaustion aliases stay resident.
    pub page: u16,
    pub count: fix32,
    pub overflow: Line,
    // Quad 159's final Y/Z, material/style and the two trailing packed colors.
    // This live view preserves the line -1 alias when the pool is exhausted.
    pub exhausted: Array<u16>,
}
fn n(v: i16) -> fix32 {
    integer::from_i16(v)
}
pub fn line_zero() -> Line {
    Line {
        points: Buf::new([0; 12]),
        colors: Buf::new([0; 4]),
    }
}
#[inline]
pub fn released() -> fix32 {
    fix32::from_words(48658, 65116)
}
#[inline]
pub fn free() -> fix32 {
    fix32::from_words(0, 57344)
}
pub fn select(pool: &Pool) -> u16 {
    let saved = read_dseg_page(2);
    if pool.page != 65535 && pool.page != saved {
        unsafe {
            write_dseg_page(2, pool.page);
        }
    }
    saved
}
pub fn restore(page: u16) {
    if read_dseg_page(2) != page {
        unsafe {
            write_dseg_page(2, page);
        }
    }
}
// Raw i32 access preserves quad 160's alias into the leading line records.
pub fn get(pool: &Pool, index: u16) -> fix32 {
    let saved = select(pool);
    let value = attitude::get(pool.lines, index);
    restore(saved);
    value
}
pub fn put(pool: &Pool, index: u16, value: fix32) {
    let saved = select(pool);
    attitude::put(pool.lines, index, value);
    restore(saved);
}
pub fn reset(pool: &mut Pool) {
    let saved = select(pool);
    let mut i = 0u16;
    while i < 100 {
        let out = record(pool, fix32::from_words(i, 0));
        attitude::put(out, 1, free());
        i += 1;
    }
    pool.count = n(0);
    restore(saved);
}
fn valid(handle: fix32) -> bool {
    (handle >= n(0) && handle <= n(100)) || handle == n(-1)
}
fn record(pool: &mut Pool, handle: fix32) -> Array<u16> {
    if handle == n(-1) {
        return pool.exhausted;
    }
    if handle == n(100) {
        return unsafe { view_of(&mut pool.overflow).as_ptr().as_u16_array() };
    }
    unsafe {
        pool.lines
            .as_ptr()
            .add((handle.lo_bits() * 16) as i16)
            .as_u16_array()
    }
}
fn write(mut out: Array<u16>, points: Array<u16>, colors: Array<u16>) {
    let scale = fix32::from_words(8192, 0);
    vec3::store_words(out, 0, vec3::load_words(points, 0) * scale);
    vec3::store_words(out, 6, vec3::load_words(points, 6) * scale);
    let mut i = 0u16;
    while i < 4 {
        out[12 + i] = colors[i];
        i += 1;
    }
}
// Only inputs in the window being replaced need staging. CPU and DSEG3
// inputs keep their original aliases and are read directly by write().
fn retain_source(pool: &Pool, source: Array<u16>, count: u16, scratch: Array<u16>) -> Array<u16> {
    if pool.page != 65535 && pool.page != read_dseg_page(2) {
        let address = source.as_ptr().addr();
        if address < 0xc000 && address > 0x8000 - count {
            let mut destination = scratch;
            let mut i = 0u16;
            while i < count {
                destination[i] = source[i];
                i += 1;
            }
            return scratch;
        }
    }
    source
}
// Search the mapped ordinary slots. Handle 100 is the source overflow alias.
fn first_free_line(pool: &Pool, first: u16) -> u16 {
    let mut i = first;
    while i < 100 {
        if fix32::load_words(pool.lines, i * 16 + 2) == free() { break; }
        i += 1;
    }
    i
}
pub fn allocate(pool: &mut Pool, points: Array<u16>, colors: Array<u16>) -> fix32 {
    if pool.count == n(100) { return n(-1); }
    let coordinates: Buf<u16, 12> = Buf::new([0; 12]);
    let shades: Buf<u16, 4> = Buf::new([0; 4]);
    let points = retain_source(pool, points, 12, coordinates.as_array());
    let colors = retain_source(pool, colors, 4, shades.as_array());
    let saved = select(pool);
    let i = first_free_line(pool, 0);
    if i < 100 {
        pool.count = pool.count + n(1);
        let out = unsafe { pool.lines.as_ptr().add((i * 16) as i16).as_u16_array() };
        write(out, points, colors);
    }
    restore(saved);
    fix32::from_words(i, 0)
}
// Inputs are register values, so selecting the pool bank cannot hide a source.
pub fn allocate_endpoints(pool: &mut Pool, first: u16, start: vec3, end: vec3, colors: vec2) -> fix32 {
    if pool.count == n(100) { return n(-1); }
    let saved = select(pool);
    let i = first_free_line(pool, first);
    if i < 100 {
        pool.count = pool.count + n(1);
        update_mapped_endpoints(pool, i, start, end, colors);
    }
    restore(saved);
    fix32::from_words(i, 0)
}
pub fn update(pool: &mut Pool, handle: fix32, points: Array<u16>, colors: Array<u16>) -> u16 {
    if !valid(handle) {
        return 1;
    }
    let coordinates: Buf<u16, 12> = Buf::new([0; 12]);
    let shades: Buf<u16, 4> = Buf::new([0; 4]);
    let points = retain_source(pool, points, 12, coordinates.as_array());
    let colors = retain_source(pool, colors, 4, shades.as_array());
    let saved = select(pool);
    let out = record(pool, handle);
    write(out, points, colors);
    restore(saved);
    0
}
// Values are captured before selecting the mapped destination page.
pub fn update_endpoints(pool: &mut Pool, handle: fix32, start: vec3, end: vec3, colors: vec2) -> u16 {
    if !valid(handle) {
        return 1;
    }
    let saved = select(pool);
    let out = record(pool, handle);
    write_endpoints(out, start, end, colors);
    restore(saved);
    0
}
#[inline]
fn write_endpoints(out: Array<u16>, start: vec3, end: vec3, colors: vec2) {
    let scale = fix32::from_words(8192, 0);
    vec3::store_words(out, 0, start * scale);
    vec3::store_words(out, 6, end * scale);
    vec2::store_words(out, 12, colors);
}
// The impact batch selected the pool page and owns this ordinary line.
#[inline]
pub fn update_mapped_endpoints(pool: &Pool, index: u16, start: vec3, end: vec3, colors: vec2) {
    let out = unsafe { pool.lines.as_ptr().add((index * 16) as i16).as_u16_array() };
    write_endpoints(out, start, end, colors);
}
pub fn release(pool: &mut Pool, handle: fix32) -> u16 {
    if !valid(handle) {
        return 1;
    }
    let saved = select(pool);
    release_mapped(pool, handle);
    restore(saved);
    0
}

#[inline]
fn release_mapped(pool: &mut Pool, handle: fix32) {
    let mut out = record(pool, handle);
    let marker = free();
    if fix32::load_words(out, 2) != marker {
        fix32::store_words(out, 2, marker);
        pool.count = pool.count - n(1);
    }
}

/// Release handles in order and return the successful prefix.
///
/// # Safety
/// The caller provides two readable words per handle outside the DSEG2 page
/// that the pool replaces. The pool and the exhaustion aliases remain valid.
pub unsafe fn release_many(pool: &mut Pool, handles: Array<u16>, count: u16) -> u16 {
    let saved = select(pool);
    let mut done = 0u16;
    while done < count {
        let handle = fix32::load_words(handles, done * 2);
        if handle != released() {
            if !valid(handle) { break; }
            release_mapped(pool, handle);
        }
        done += 1;
    }
    restore(saved);
    done
}
