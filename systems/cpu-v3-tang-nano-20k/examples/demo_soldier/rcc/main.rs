mod boot_resources;
mod gpu_api;
mod pacing;
mod pcm;
use crate::boot_resources::{
    CUE_OFF, CUE_ON, DYNAMIC_LAST, DYNAMIC_SECTOR, END_RUN, INTRO_PAGE, INTRO_PAGES, POSE_STRIDE,
    RUN, SCORE_PAGE, SCORE_PAGES, SILENT_PAGE, STATIC_LAST, STATIC_SECTOR, STATIC_STRIDE, WALK,
};
use crate::dsl_rt::*;
use crate::pacing::{pacing_present, pacing_start};
use crate::pcm::{pcm_play_cue, pcm_start, pcm_stream, Score};

// The latest DS2 packet stays latched until replaced. Discard a torn sample.
fn controls() -> u16 {
    if dev_recv(5, 8) & 1 == 0 {
        return 0;
    }
    dev_send(5, 8, 0);
    let lo = dev_recv(5, 4);
    let hi = dev_recv(5, 5);
    let x = dev_recv(5, 0);
    if dev_recv(5, 8) & 3 != 1 {
        return 65535;
    }
    let mut result: u16 = 0;
    if lo & 128 == 0 || hi & 4 == 0 {
        result = 1;
    }
    if lo & 32 == 0 || hi & 8 == 0 {
        result += 2;
    }
    if dev_recv(5, 2) & 0xf0 == 0x70 {
        if x < 88 {
            result += 4;
        }
        if x > 168 {
            result += 8;
        }
    }
    if hi & 16 == 0 {
        result |= 64;
    }
    result
}

// One data page holds the camera uniform, yaw table and the three 512-byte
// digit copy descriptors. The GPU is idle before the CPU edits this page.
fn camera(yaw: u16) {
    let rot = Ptr::from_addr(0xd000 + (yaw << 3));
    let uni = Ptr::from_addr(0xc800);
    unsafe {
        uni.write(22, rot.read(0));
        uni.write(23, rot.read(1));
        uni.write(26, rot.read(2));
        uni.write(27, rot.read(3));
        uni.write(30, rot.read(4));
        uni.write(31, rot.read(5));
        dcache_clean_line(Ptr::from_addr(0xc810));
    }
}

// Sector bits 13:0 select the glyph. Destination tile row 13 supplies bit 14.
fn digit(address: u16, value: u16) {
    unsafe {
        let dest = Ptr::from_addr(address);
        dest.write(0, 0x4820 + value);
        dcache_clean_line(dest);
    }
}

fn overlay(slot: u16, elapsed: u16) {
    let base = 0xc880 + (slot << 6);
    if elapsed == 65535 || elapsed == 0 {
        digit(base, 10);
        digit(base + 16, 22);
        digit(base + 32, 10);
    } else {
        let value = (elapsed + 50) / 100;
        let tens = value / 100;
        let units = value / 10;
        digit(base, if tens == 0 { 11 } else { tens });
        digit(base + 16, 12 + units - tens * 10);
        digit(base + 32, value - units * 10);
    }
}

fn submit(sector: u16, last: u16) {
    dev_send(4, 0, last);
    dev_send(4, 1, sector);
    while dev_recv(4, 2) & 1 != 0 {}
    if dev_recv(4, 2) & 2 != 0 {
        halt(0xbad1);
    }
}

fn first(action: u16) -> u16 {
    if action == 2 {
        return RUN;
    }
    if action == 1 {
        return WALK;
    }
    0
}

fn main() {
    let mut sound = pcm_start(INTRO_PAGE, SILENT_PAGE);
    let mut action: u16 = 2;
    let mut pose: u16 = RUN;
    let mut slot: u16 = 1;
    let mut previous: u16 = 0;
    let mut yaw: u16 = 0;
    let mut elapsed: u16 = 65535;
    loop {
        dev_send(0, 11, 1);
        let start = pacing_start();
        let mut input = controls();
        if input == 65535 {
            input = previous;
        }
        let now = input & 3;
        if input & 4 != 0 {
            if yaw == 0 {
                yaw = 360;
            }
            yaw -= 2;
        }
        if input & 8 != 0 {
            yaw += 2;
            if yaw == 360 {
                yaw = 0;
            }
        }
        if input & 64 != 0 {
            yaw = 0;
        }
        let edge = now & (previous ^ 65535);
        previous = now;
        if now != 3 && edge != 0 {
            if edge == 1 {
                if action == 0 {
                    action = 3;
                }
                action -= 1;
            } else {
                action += 1;
                if action == 3 {
                    action = 0;
                }
            }
            pose = first(action);
        }
        pcm_play_cue(
            &mut sound,
            if edge == 1 {
                CUE_OFF
            } else if edge == 2 {
                CUE_ON
            } else {
                0
            },
        );
        pcm_stream(&mut sound, INTRO_PAGE, INTRO_PAGES, SCORE_PAGE, SCORE_PAGES);
        let saved = read_dseg_page(3);
        dcache_wait();
        unsafe {
            write_dseg_page(3, 32);
        }
        camera(yaw);
        overlay(slot, elapsed);
        dcache_wait();
        unsafe {
            write_dseg_page(3, saved);
        }
        submit(
            STATIC_SECTOR + ((action << 1) + slot) * STATIC_STRIDE,
            STATIC_LAST,
        );
        submit(
            DYNAMIC_SECTOR + ((pose << 1) + slot) * POSE_STRIDE,
            DYNAMIC_LAST,
        );
        elapsed = dev_recv(0, 11);
        pacing_present(slot, start);
        slot ^= 1;
        pose += 1;
        if pose == WALK || pose == RUN || pose == END_RUN {
            pose = first(action);
        }
    }
}
