//! Completed-frame memory checks for the board qualification scene.
use crate::dsl_rt::*;
mod gpu_layout;
use gpu_layout::*;
mod device_abi;
use device_abi::*;
mod timing_reference;
use timing_reference::*;

pub const TIMING_POSES: u16 = 8;
pub const TIMING_REPEATS: u16 = 3;
pub const TIMING_FRAMES: u16 = TIMING_POSES * TIMING_REPEATS;

// Fletcher32 over the full 200-KiB physical plane, including cleared padding.
// Read each mapped page directly; only the two sums live in CPU registers.
fn hash_plane(sector: u16, mut out: Array<u16>) {
    let saved = read_dseg_page(3);
    let mut page = sector >> 8;
    let mut left: u16 = GPU_FRAMEBUFFER_PHYSICAL_SECTORS;
    let mut a: u16 = 0;
    let mut b: u16 = 0;
    while left != 0 {
        let mut sectors = left;
        if sectors > 256 {
            sectors = 256;
        }
        dcache_wait();
        unsafe {
            write_dseg_page(3, page);
        }
        let ptr = Ptr::from_addr(0xc000);
        let words = sectors << 6;
        let mut i: u16 = 0;
        while i < words {
            let value = unsafe { ptr.read(i as i16) };
            let old = a;
            a += value;
            if a < old {
                a += 1;
            }
            let old_b = b;
            b += a;
            if b < old_b {
                b += 1;
            }
            i += 1;
        }
        left -= sectors;
        page += 1;
    }
    dcache_wait();
    unsafe {
        write_dseg_page(3, saved);
    }
    if a == 65535 {
        a = 0;
    }
    if b == 65535 {
        b = 0;
    }
    out[0u16] = a;
    out[1u16] = b;
}

pub fn timing_check_frame(pose: u16, color: u16) -> bool {
    // GPU retirement precedes this call. CPU has not touched either GPU plane.
    if dcache_invalidate_all() != CACHE_MAINTENANCE_STATUS_SUCCESS {
        return false;
    }
    let mut got: Buf<u16, 4> = Buf::new([0; 4]);
    hash_plane(color, got.as_array());
    let depth_hash = unsafe { got.as_ptr().add(2).as_u16_array() };
    hash_plane(GPU_DEPTH_SECTOR, depth_hash);
    let mut i: u16 = 0;
    let mut same = true;
    while i < 4 {
        if got[i] != TIMING_EXPECTED[pose * 4 + i] {
            same = false;
        }
        i += 1;
    }
    same
}

pub fn timing_color_sector(frame: u16) -> u16 {
    if frame & 1 != 0 {
        GPU_COLOR_A_SECTOR
    } else {
        GPU_COLOR_B_SECTOR
    }
}
