//! Bounded CPU-owned external spans. No DSEG3 pointer leaves this module.
//! Scalar stores are published at submit; aligned line copies complete in DRAM here.
use crate::dsl_rt::*;
mod gpu_schema;
use gpu_schema::*;

fn gpu_storage_copy_owned(low: Array<u16>, sector: u16, word: u16, count: u16, read: bool) -> bool {
    if count == 0 {
        return true;
    }
    let address = low.as_ptr().addr();
    if count > GPU_API_PUSH_CHUNK_WORDS
        || address >= 0xc000
        || count > 0xc000 - address
        || word >> 6 > 65535 - sector
    {
        return false;
    }
    let first = sector + (word >> 6);
    if ((word & 63) + count - 1) >> 6 > 65535 - first {
        return false;
    }
    let saved = read_dseg_page(3);
    let mut page = first >> 8;
    let mut offset = ((first & 255) << 6) | (word & 63);
    let mut done: u16 = 0;
    while done < count {
        // Complete any previous local-copy operation before changing its window.
        dcache_wait();
        unsafe {
            write_dseg_page(3, page);
        }
        if read_dseg_page(3) != page {
            unsafe {
                write_dseg_page(3, saved);
            }
            return false;
        }
        let window = Ptr::from_addr(0xc000 | offset);
        let local = low.as_ptr().add(done as i16);
        let mut chunk = count - done;
        if chunk > 16384 - offset {
            chunk = 16384 - offset;
        }
        let mut n: u16 = 0;
        while n < chunk {
            let from_low = local.add(n as i16);
            let external = window.add(n as i16);
            if (from_low.addr() | external.addr()) & 15 == 0 && chunk - n >= 16 {
                // Both complete lines are CPU-owned. LCOPY reads the newest
                // source cache value, writes DRAM and discards an old target alias.
                let mut source = from_low;
                let mut destination = external;
                if read {
                    source = external;
                    destination = from_low;
                }
                unsafe {
                    dcache_line_copy(source, destination);
                }
                dcache_wait();
                n += 16;
            } else if chunk - n >= 8 {
                if read {
                    vec4::export(vec4::import(external), from_low);
                } else {
                    vec4::export(vec4::import(from_low), external);
                }
                n += 8;
            } else {
                unsafe {
                    if read {
                        from_low.write(0, external.read(0));
                    } else {
                        external.write(0, from_low.read(0));
                    }
                }
                n += 1;
            }
        }
        dcache_wait();
        done += chunk;
        page += 1;
        offset = 0;
    }
    unsafe {
        write_dseg_page(3, saved);
    }
    read_dseg_page(3) == saved
}
// A zero count succeeds without inspecting addresses or changing the mapping.
fn gpu_window_read_words(sector: u16, word: u16, dst: Array<u16>, count: u16) -> bool {
    gpu_storage_copy_owned(dst, sector, word, count, true)
}
fn gpu_window_write_words(sector: u16, word: u16, src: Array<u16>, count: u16) -> bool {
    gpu_storage_copy_owned(src, sector, word, count, false)
}

// A short command run uses only ordinary cache stores. Their physical
// addresses latch before DSEG3 is restored, and submit publishes dirty lines.
// Longer runs still use complete LCOPY lines when their alignment allows it.
fn gpu_window_write_commands(sector: u16, word: u16, source: Array<u16>, count: u16) -> bool {
    let src = source.as_ptr();
    let address = src.addr();
    if count == 0 {
        return true;
    }
    if count >= 16
        || count & 1 != 0
        || address >= 0xc000
        || count > 0xc000 - address
        || word >> 6 > 65535 - sector
    {
        return gpu_window_write_words(sector, word, source, count);
    }
    let first = sector + (word >> 6);
    let offset = ((first & 255) << 6) | (word & 63);
    if count > 16384 - offset {
        return gpu_window_write_words(sector, word, source, count);
    }
    let page = first >> 8;
    let saved = read_dseg_page(3);
    if saved != page {
        unsafe {
            write_dseg_page(3, page);
        }
        if read_dseg_page(3) != page {
            unsafe {
                write_dseg_page(3, saved);
            }
            return false;
        }
    }
    let dst = Ptr::from_addr(0xc000 | offset);
    let mut at: u16 = 0;
    if count >= 8 {
        vec4::export(vec4::import(src), dst);
        at = 8;
    }
    while at < count {
        unsafe {
            let i = at as i16;
            dst.write(i, src.read(i));
            dst.write(i + 1, src.read(i + 1));
        }
        at += 2;
    }
    if saved != page {
        unsafe {
            write_dseg_page(3, saved);
        }
        return read_dseg_page(3) == saved;
    }
    true
}

// The caller reserves the complete draw, including its 0-, 2- or 8-word
// World binding. Emit the six meshlet words into the mapped command buffer.
fn gpu_window_write_world_meshlet(
    sector: u16,
    word: u16,
    mut binding: Array<u16>,
    prefix: u16,
    entry: Array<u16>,
) -> bool {
    let first = sector + (word >> 6);
    let offset = ((first & 255) << 6) | (word & 63);
    let count = prefix + 6;
    if count > 16384 - offset {
        binding[prefix] = entry[0u16];
        binding[prefix + 1] = entry[1u16];
        binding[prefix + 2] = 1;
        binding[prefix + 3] = 0x4000;
        binding[prefix + 4] = gpu_unlit_flags();
        binding[prefix + 5] = 0x3000;
        return gpu_window_write_commands(sector, word, binding, count);
    }
    let page = first >> 8;
    let saved = read_dseg_page(3);
    if saved != page {
        unsafe { write_dseg_page(3, page) };
        if read_dseg_page(3) != page {
            unsafe { write_dseg_page(3, saved) };
            return false;
        }
    }
    let dst = Ptr::from_addr(0xc000 | offset);
    if prefix == 8 {
        vec4::export(vec4::import(binding.as_ptr()), dst);
    } else if prefix == 2 {
        unsafe {
            dst.write(0, binding[0u16]);
            dst.write(1, binding[1u16]);
        }
    }
    let body = dst.add(prefix as i16);
    unsafe {
        body.write(0, entry[0u16]);
        body.write(1, entry[1u16]);
        body.write(2, 1);
        body.write(3, 0x4000);
        body.write(4, gpu_unlit_flags());
        body.write(5, 0x3000);
    }
    if saved != page {
        unsafe { write_dseg_page(3, saved) };
        return read_dseg_page(3) == saved;
    }
    true
}

// The recorder reserves a complete World sector inside its validated push
// extent. The World packet starts on a cache-line boundary in native scratch.
fn gpu_window_write_world(first: u16, src: Ptr) -> bool {
    let page = first >> 8;
    let saved = read_dseg_page(3);
    dcache_wait();
    if saved != page {
        unsafe {
            write_dseg_page(3, page);
        }
        if read_dseg_page(3) != page {
            unsafe {
                write_dseg_page(3, saved);
            }
            return false;
        }
    }
    let dst = Ptr::from_addr(0xc000 | ((first & 255) << 6));
    // Prepare the next operands while the current line is in flight.
    // Each DWAIT still observes its own copy's completion and error.
    unsafe {
        dcache_line_copy(src, dst);
        let line_source = src.add(16);
        let line_target = dst.add(16);
        dcache_wait();
        dcache_line_copy(line_source, line_target);
        let line_source = src.add(32);
        let line_target = dst.add(32);
        dcache_wait();
        dcache_line_copy(line_source, line_target);
        let line_source = src.add(48);
        let line_target = dst.add(48);
        dcache_wait();
        dcache_line_copy(line_source, line_target);
    }
    // LCOPY captures both physical line addresses on acceptance.
    let restored = if saved != page {
        unsafe {
            write_dseg_page(3, saved);
        }
        read_dseg_page(3) == saved
    } else {
        true
    };
    dcache_wait();
    restored
}

// Same-position native World packets, each with a different tint. The
// recorder has reserved every sector within the same CPU-owned push page.
fn gpu_window_write_tint_worlds(first: u16, src: Ptr, rows: Array<u16>, count: u16) -> bool {
    let page = first >> 8;
    let saved = read_dseg_page(3);
    dcache_wait();
    if saved != page {
        unsafe { write_dseg_page(3, page) };
        if read_dseg_page(3) != page {
            unsafe { write_dseg_page(3, saved) };
            return false;
        }
    }
    let mut dst = Ptr::from_addr(0xc000 | ((first & 255) << 6));
    let mut row = 0u16;
    while row < count {
        let at = row * 4;
        let rg = rows[at + 2];
        let ba = rows[at + 3];
        unsafe {
            src.write(60, rg);
            src.write(61, ba);
            dcache_line_copy(src, dst);
            let line_source = src.add(16);
            let line_target = dst.add(16);
            dcache_wait();
            dcache_line_copy(line_source, line_target);
            let line_source = src.add(32);
            let line_target = dst.add(32);
            dcache_wait();
            dcache_line_copy(line_source, line_target);
            let line_source = src.add(48);
            let line_target = dst.add(48);
            dcache_wait();
            dcache_line_copy(line_source, line_target);
        }
        dst = dst.add(64);
        row += 1;
        dcache_wait();
    }
    if saved != page {
        unsafe { write_dseg_page(3, saved) };
        return read_dseg_page(3) == saved;
    }
    true
}

// Complete, disjoint lines within two physical pages. Neither pointer escapes.
fn gpu_window_copy_lines(
    source: u16,
    source_word: u16,
    target: u16,
    target_word: u16,
    count: u16,
) -> bool {
    if count == 0 {
        return true;
    }
    if (source_word | target_word | count) & 15 != 0 || source_word > 16384 || target_word > 16384 {
        return false;
    }
    let from = ((source & 255) << 6) + source_word;
    let to = ((target & 255) << 6) + target_word;
    if from < source_word
        || to < target_word
        || from >= 16384
        || to >= 16384
        || count > 16384 - from
        || count > 16384 - to
    {
        return false;
    }
    if source >> 8 != target >> 8 {
        return gpu_storage_copy_pages(source >> 8, from, target >> 8, to, count);
    }
    if (from <= to && count > to - from) || (to < from && count > from - to) {
        return false;
    }
    let saved = read_dseg_page(3);
    dcache_wait();
    unsafe {
        write_dseg_page(3, source >> 8);
    }
    if read_dseg_page(3) != source >> 8 {
        unsafe {
            write_dseg_page(3, saved);
        }
        return false;
    }
    let mut at: u16 = 0;
    while at < count {
        unsafe {
            dcache_line_copy(
                Ptr::from_addr(0xc000 | (from + at)),
                Ptr::from_addr(0xc000 | (to + at)),
            );
        }
        dcache_wait();
        at += 16;
    }
    unsafe {
        write_dseg_page(3, saved);
    }
    read_dseg_page(3) == saved
}

// Prepared allocations and frame CBs need not share a DSEG3 page. Retain the
// direct LCOPY path when possible; otherwise bounce bounded aligned CPU lines.
fn gpu_window_copy_span(
    source: u16,
    source_word: u16,
    target: u16,
    target_word: u16,
    count: u16,
    staging: Array<u16>,
) -> bool {
    if count == 0 {
        return true;
    }
    if (source_word | target_word | count) & 15 != 0
        || source_word > 32768
        || target_word > 32768
        || count > 32768 - source_word
        || count > 32768 - target_word
    {
        return false;
    }
    let from = (source & 255) << 6;
    let to = (target & 255) << 6;
    if source_word <= 16384 - from
        && target_word <= 16384 - to
        && count <= 16384 - from - source_word
        && count <= 16384 - to - target_word
    {
        return gpu_window_copy_lines(source, source_word, target, target_word, count);
    }
    let mut at: u16 = 0;
    while at < count {
        let mut words = count - at;
        if words > 64 {
            words = 64;
        }
        if !gpu_window_read_words(source, source_word + at, staging, words)
            || !gpu_window_write_words(target, target_word + at, staging, words)
        {
            return false;
        }
        at += words;
    }
    true
}

// Leaf scope: the caller validated both spans. While DSEG1 is borrowed, only
// scalar locals, the DSEG2 stack, mapping intrinsics and LCOPY may be accessed.
// Static data stays in DSEG0; no heap pointer is dereferenced in this scope.
fn gpu_storage_copy_pages(source: u16, from: u16, target: u16, to: u16, count: u16) -> bool {
    let saved_source = read_dseg_page(1);
    let saved_target = read_dseg_page(3);
    dcache_wait();
    unsafe {
        write_dseg_page(1, source);
        write_dseg_page(3, target);
    }
    if read_dseg_page(1) != source || read_dseg_page(3) != target {
        unsafe {
            write_dseg_page(3, saved_target);
            write_dseg_page(1, saved_source);
        }
        return false;
    }
    let mut at: u16 = 0;
    while at < count {
        unsafe {
            dcache_line_copy(
                Ptr::from_addr(0x4000 | (from + at)),
                Ptr::from_addr(0xc000 | (to + at)),
            );
        }
        dcache_wait();
        at += 16;
    }
    unsafe {
        write_dseg_page(3, saved_target);
        write_dseg_page(1, saved_source);
    }
    read_dseg_page(1) == saved_source && read_dseg_page(3) == saved_target
}
