//! Immutable AssetBytes backend for the same raw signed-integer lookup contract.
//! The argument points to an ordinary low-memory AssetBytes root, never a window.
use crate::dsl_rt::*;
use crate::integer;
mod gpu_window;
use gpu_window::*;

// The driving packer enables the 16-KiB format after verifying every source word.
const PACKED_SINE: bool = false;
const PACKED_SINE_BYTES: u16 = 16384;

#[inline]
fn unpack_sine(word: u16, index: u16) -> u16 {
    let base = word & 8191;
    if index < 8192 {
        return base;
    }
    if index < 16384 {
        return 0u16 - base + ((word >> 13) & 1) - ((word >> 14) & 1);
    }
    base + (word >> 15)
}

fn sine_pair(root: Array<u16>, first: u16, second: u16) -> fix32 {
    if first >= 20480 {
        halt(0x7d01);
    }
    let start = root[0u16];
    if start & 127 != 0 || gpu_memory_faulted() {
        halt(0x7d02);
    }
    if second >= 20480 {
        halt(0x7d01);
    }
    let page = start >> 8;
    let saved = read_dseg_page(3);
    if saved != page {
        unsafe {
            write_dseg_page(3, page);
        }
    }
    let words = unsafe { Ptr::from_addr(0xc000 + ((start & 255) << 6)).as_u16_array() };
    let low = unpack_sine(words[first & 8191], first);
    let mut high = low;
    if first != second {
        high = unpack_sine(words[second & 8191], second);
    }
    if saved != page {
        unsafe {
            write_dseg_page(3, saved);
        }
    }
    fix32::from_words(low, high)
}

pub fn index(table: Array<i16>, index: u16) -> fix32 {
    let root = unsafe { table.as_ptr().as_u16_array() };
    if PACKED_SINE && root[2u16] == PACKED_SINE_BYTES && root[3u16] == 0 {
        return integer::from_i16(sine_pair(root, index, index).lo_bits() as i16);
    }
    // These exact tables are below 64KiB; preserve the root's exact byte length.
    if root[3u16] != 0 || index >= root[2u16] >> 1 {
        halt(0x7d01);
    }
    let first = root[0u16];
    if gpu_memory_faulted() || (index >> 6) > 65535 - first {
        halt(0x7d02);
    }
    // One immutable word: physical_word = first_sector * 64 + index.
    // The page/offset split is exact and leaves the incoming window intact.
    let sector = first + (index >> 6);
    let page = sector >> 8;
    let offset = ((sector & 255) << 6) + (index & 63);
    let saved = read_dseg_page(3);
    if saved != page {
        unsafe {
            write_dseg_page(3, page);
        }
    }
    let value = unsafe { Ptr::from_addr(0xc000 + offset).read(0) };
    if saved != page {
        unsafe {
            write_dseg_page(3, saved);
        }
    }
    // Raw i32 carrier: explicit i16 sign extension, never ordinary I16TOF scaling.
    integer::from_i16(value as i16)
}

// Read both original words under one borrowed DSEG3 mapping.
pub fn pair(table: Array<i16>, first: u16, second: u16) -> fix32 {
    let root = unsafe { table.as_ptr().as_u16_array() };
    if PACKED_SINE && root[2u16] == PACKED_SINE_BYTES && root[3u16] == 0 {
        return sine_pair(root, first, second);
    }
    let count = root[2u16] >> 1;
    if root[3u16] != 0 || first >= count {
        halt(0x7d01);
    }
    let start = root[0u16];
    if gpu_memory_faulted() || (first >> 6) > 65535 - start {
        halt(0x7d02);
    }
    if second >= count {
        halt(0x7d01);
    }
    if (second >> 6) > 65535 - start {
        halt(0x7d02);
    }
    let a = start + (first >> 6);
    let b = start + (second >> 6);
    let page_a = a >> 8;
    let page_b = b >> 8;
    let saved = read_dseg_page(3);
    if saved != page_a {
        unsafe {
            write_dseg_page(3, page_a);
        }
    }
    let low = unsafe { Ptr::from_addr(0xc000 + ((a & 255) << 6) + (first & 63)).read(0) };
    if page_a != page_b {
        unsafe {
            write_dseg_page(3, page_b);
        }
    }
    let high = unsafe { Ptr::from_addr(0xc000 + ((b & 255) << 6) + (second & 63)).read(0) };
    if saved != page_b {
        unsafe {
            write_dseg_page(3, saved);
        }
    }
    fix32::from_words(low, high)
}

// Two sine/cosine pairs share the same immutable packed table page.
pub fn quarter_pairs(table: Array<i16>, a: u16, b: u16) -> vec2 {
    let packed = quarter_turns(table, a, b, 0, false);
    vec2::new(packed.x(), packed.y())
}

// One borrowed page covers all six coefficients of a three-axis rotation.
pub fn quarter_triple(table: Array<i16>, a: u16, b: u16, c: u16) -> vec3 {
    quarter_turns(table, a, b, c, true)
}

#[inline]
fn quarter_turns(table: Array<i16>, a: u16, b: u16, c: u16, third: bool) -> vec3 {
    let root = unsafe { table.as_ptr().as_u16_array() };
    if !PACKED_SINE || root[2u16] != PACKED_SINE_BYTES || root[3u16] != 0 {
        let last = if third { pair(table, c, c + 4096) } else { fix32::zero() };
        return vec3::new(pair(table, a, a + 4096), pair(table, b, b + 4096), last);
    }
    if a >= 16384 || b >= 16384 || c >= 16384 {
        halt(0x7d01);
    }
    let start = root[0u16];
    if start & 127 != 0 || gpu_memory_faulted() {
        halt(0x7d02);
    }
    let page = start >> 8;
    let saved = read_dseg_page(3);
    if saved != page {
        unsafe { write_dseg_page(3, page); }
    }
    let words = unsafe { Ptr::from_addr(0xc000 + ((start & 255) << 6)).as_u16_array() };
    let a_next = a + 4096;
    let b_next = b + 4096;
    let lo_a = unpack_sine(words[a & 8191], a);
    let hi_a = unpack_sine(words[a_next & 8191], a_next);
    let lo_b = unpack_sine(words[b & 8191], b);
    let hi_b = unpack_sine(words[b_next & 8191], b_next);
    let last = if third {
        let lo = unpack_sine(words[c & 8191], c);
        let hi = unpack_sine(words[(c + 4096) & 8191], c + 4096);
        fix32::from_words(lo, hi)
    } else { fix32::zero() };
    if saved != page {
        unsafe { write_dseg_page(3, saved); }
    }
    vec3::new(fix32::from_words(lo_a, hi_a), fix32::from_words(lo_b, hi_b), last)
}

// Filled only by the driving packer after checking the canonical table.
const STEEP_ANGLE_LIMIT: u16 = 0;
pub fn steep_angle_limit(table: Array<i16>) -> u16 {
    if STEEP_ANGLE_LIMIT == 0 {
        return 0;
    }
    let root = unsafe { table.as_ptr().as_u16_array() };
    if root[3u16] != 0 || root[2u16] != 514 || root[0u16] > 65532 || gpu_memory_faulted() {
        return 0;
    }
    STEEP_ANGLE_LIMIT
}
