mod boot_resources;
mod gpu_api;
mod pacing;
mod pcm;
use crate::boot_resources::{
    CUE_OFF, CUE_ON, DYNAMIC_LAST, DYNAMIC_SECTOR, END_RUN, INTRO_PAGE, INTRO_PAGES, POSE_STRIDE,
    RUN, SCORE_PAGE, SCORE_PAGES, SILENT_PAGE, STATIC_LAST, STATIC_SECTOR, STATIC_STRIDE, WALK,
};
use crate::dsl_rt::*;
use crate::pacing::{pacing_start, present_next};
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
    let rx = dev_recv(5, 6);
    let ry = dev_recv(5, 7);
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
        if rx < 88 {
            result |= 16;
        }
        if rx > 168 {
            result |= 32;
        }
        if ry < 88 {
            result |= 512;
        }
        if ry > 168 {
            result |= 1024;
        }
        if x < 88 {
            result += 4;
        }
        if x > 168 {
            result += 8;
        }
    }
    if lo & 1 == 0 {
        result |= 256;
    }
    if lo & 8 == 0 {
        result |= 128;
    }
    if hi & 16 == 0 {
        result |= 64;
    }
    result
}

// One data page holds the camera uniform, yaw table and the three 512-byte
// digit copy descriptors. The GPU is idle before the CPU edits this page.
fn camera(yaw: u16, x: u16, z: u16) {
    let rot = Ptr::from_addr(0xd000 + (yaw << 3));
    let uni = Ptr::from_addr(0xc800);
    unsafe {
        uni.write(22, rot.read(0));
        uni.write(23, rot.read(1));
        uni.write(26, rot.read(2));
        uni.write(27, rot.read(3));
        uni.write(30, rot.read(4));
        uni.write(31, rot.read(5));
        // Q4.12 to Q16.16. The yard origin is at x=4 metres.
        uni.write(34, z << 4);
        uni.write(35, z >> 12);
        uni.write(38, x << 4);
        uni.write(
            39,
            if x < 16384 {
                (x >> 12) + 65532
            } else {
                (x >> 12) - 4
            },
        );
        dcache_clean_line(Ptr::from_addr(0xc810));
        dcache_clean_line(Ptr::from_addr(0xc820));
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

// Positions use 4096 units per metre. Yaw is relative to the 52 degree
// presentation angle already in the bone palette.
struct Walker {
    x: u16,
    z: u16,
    yaw: u16,
    goal: u16,
    pose: u16,
    remaining: u16,
    seed: u16,
    run: bool,
}

fn spawn(x: u16, z: u16, yaw: u16, pose: u16, seed: u16) -> Walker {
    Walker {
        x,
        z,
        yaw,
        goal: yaw,
        pose,
        remaining: 52,
        seed,
        run: pose >= RUN,
    }
}

fn distance(a: u16, b: u16) -> u16 {
    if a > b {
        a - b
    } else {
        b - a
    }
}

// Octagonal clearance keeps the centres at least 0.85 m apart.
fn clear(x: u16, z: u16, other: &Walker) -> bool {
    let dx = distance(x, other.x);
    let dz = distance(z, other.z);
    dx >= 3520 || dz >= 3520 || dx + dz >= 5000
}

fn open(x: u16, z: u16, b: &Walker, c: &Walker) -> bool {
    x >= 3469 && x <= 29299 && z >= 20972 && z <= 33842 && clear(x, z, b) && clear(x, z, c)
}

fn wrap(angle: u16) -> u16 {
    if angle >= 360 {
        angle - 360
    } else {
        angle
    }
}

fn turn(yaw: u16, goal: u16) -> u16 {
    let arc = wrap(yaw + 360 - goal);
    if arc <= 5 || arc >= 355 {
        goal
    } else if arc < 180 {
        wrap(yaw + 355)
    } else {
        wrap(yaw + 5)
    }
}

// Pick a direction with about 0.7 m of clear ground ahead. Retry on
// the next tick if boxed in. Each actor has its own reproducible random stream.
fn choose(a: &mut Walker, b: &Walker, c: &Walker) {
    let mut seed = a.seed;
    seed ^= seed << 7;
    seed ^= seed >> 9;
    seed ^= seed << 8;
    a.seed = seed;
    let yaw = (seed & 63) * 5 + ((seed >> 6) & 31);
    let step = Ptr::from_addr(0xfa00 + (yaw << 2));
    let x = a.x + unsafe { step.read(0) } * 24 - 12288;
    let z = a.z + unsafe { step.read(1) } * 24 - 12288;
    if open(x, z, b, c) {
        a.goal = yaw;
        a.run = seed & 0x3000 == 0;
        a.remaining = 84 + (seed >> 9);
    }
}

fn advance(a: &mut Walker, b: &Walker, c: &Walker) {
    if a.remaining == 0 {
        choose(a, b, c);
    }
    a.yaw = turn(a.yaw, a.goal);
    if a.remaining != 0 && a.yaw == a.goal {
        let offset: u16 = if a.run { 2 } else { 0 };
        let step = Ptr::from_addr(0xfa00 + (a.yaw << 2) + offset);
        let x = a.x + unsafe { step.read(0) } - 512;
        let z = a.z + unsafe { step.read(1) } - 512;
        if open(x, z, b, c) {
            a.x = x;
            a.z = z;
            a.remaining -= 1;
            let begin = if a.run { RUN } else { WALK };
            let end = if a.run { END_RUN } else { RUN };
            if a.pose < begin || a.pose + 1 >= end {
                a.pose = begin;
            } else {
                a.pose += 1;
            }
            return;
        }
        a.remaining = 0;
    }
    if a.pose + 1 >= WALK {
        a.pose = 0;
    } else {
        a.pose += 1;
    }
}

// Round Q16.16 to the signed Q2.14 direction in Global64.
fn light_word(value: fix32) -> u16 {
    let rounded = value + fix32::from_words(2, 0);
    (rounded.lo_bits() >> 2) | (rounded.hi_bits() << 14)
}

// One tiled 32x32 ball, shared by both display buffers. Only redraw when
// the light changes. The previous submission has drained before this call.
fn compass(lx: u16, ly: u16, lz: u16) {
    let x = (lx as i16) >> 7;
    let y = (ly as i16) >> 7;
    let z = (lz as i16) >> 7;
    dcache_wait();
    unsafe {
        write_dseg_page(3, 123);
        let mut i: u16 = 0;
        while i < 1024 {
            let cell = Ptr::from_addr(0xc400 + (i << 2));
            let nz = cell.read(2) as i16;
            if nz == 0 {
                Ptr::from_addr(0xc000 + i).write(0, cell.read(3));
            } else {
                // Q6 unit normal dot Q7 direction. The ramp maps the high byte.
                let dot = x * (cell.read(0) as i16) + y * (cell.read(1) as i16) + z * nz;
                let shade = Ptr::from_addr(0xd400 + ((dot as u16) >> 8));
                Ptr::from_addr(0xc000 + i).write(0, shade.read(0));
            }
            i += 1;
        }
        let u = ((x + 132) >> 3) as u16;
        let v = ((y + 132) >> 3) as u16;
        let angle = Ptr::from_addr(0xd500 + v * 33 + u).read(0);
        let arrow = 0xda00 + (angle << 6);
        let end = Ptr::from_addr(arrow).read(0);
        i = 0;
        while i < end {
            let pair = Ptr::from_addr(arrow + i);
            Ptr::from_addr(0xc000 + pair.read(1)).write(0, pair.read(2));
            i += 2;
        }
        i = 0;
        while i < 1024 {
            dcache_clean_line(Ptr::from_addr(0xc000 + i));
            i += 16;
        }
        dcache_wait();
        write_dseg_page(3, 32);
    }
}

fn light(slot: u16, azimuth: u16, elevation: u16, changed: bool) {
    let a = Ptr::from_addr(0xd000 + (azimuth << 3));
    // Elevation 0..160 encodes -80..80 degrees. Y points down in view space.
    let p = Ptr::from_addr(0xd000 + (wrap(elevation + 280) << 3));
    let global = Ptr::from_addr(0xc020);
    unsafe {
        let radius = fix32::from_words(p.read(0), p.read(1));
        let x = fix32::from_words(a.read(4), a.read(5)) * radius;
        let y = fix32::from_words(p.read(2), p.read(3));
        let z = -fix32::from_words(a.read(0), a.read(1)) * radius;
        let lx = light_word(x);
        let ly = light_word(y);
        let lz = light_word(z);
        // The two framebuffer bases differ by 512 sectors. Depth is
        // aligned such that its two low sector bits in this word are zero.
        let target = Ptr::from_addr(0xc000);
        target.write(0, 0x2000 + (slot << 9));
        dcache_clean_line(target);
        global.write(2, lx);
        global.write(3, ly);
        global.write(4, lz);
        dcache_clean_line(global);
        // Label columns use tile row 1, which sets destination bit 14.
        let label: u16 = if (lz as i16) <= 0 { 0x5ef0 } else { 0x5ef4 };
        let desc = 0xcd20 + (slot << 6);
        let left = Ptr::from_addr(desc);
        let right = Ptr::from_addr(desc + 16);
        left.write(0, label);
        right.write(0, label + 2);
        dcache_clean_line(left);
        dcache_clean_line(right);
        if changed {
            compass(lx, ly, lz);
        };
    }
}

fn draw_actor(pose: u16, yaw: u16, x: u16, z: u16) {
    camera(yaw, x, z);
    dcache_wait();
    submit(DYNAMIC_SECTOR + pose * POSE_STRIDE, DYNAMIC_LAST);
}

fn main() {
    let mut sound = pcm_start(INTRO_PAGE, SILENT_PAGE);
    let mut trio = false;
    let mut a = spawn(6264, 22532, 62, RUN, 173);
    let mut b = spawn(16384, 33062, 334, WALK + 14, 2003);
    let mut c = spawn(27064, 23702, 191, WALK, 5713);
    let mut action: u16 = 2;
    let mut pose: u16 = RUN;
    let mut slot: u16 = 1;
    let mut previous: u16 = 0;
    let mut yaw: u16 = 0;
    let mut elapsed: u16 = 65535;
    let mut last_refresh: u16 = 0;
    let mut started = false;
    // SELECT replays once, any manual input takes over immediately.
    let mut reel: u16 = 0;
    let mut azimuth: u16 = 325;
    let mut elevation: u16 = 110;
    loop {
        dev_send(0, 11, 1);
        // One sample per presentation. Bound catch-up after a long pause.
        let refresh = pacing_start();
        let old_azimuth = azimuth;
        let old_elevation = elevation;
        let first_frame = !started;
        let mut ticks: u16 = 0;
        if started {
            ticks = if refresh >= last_refresh {
                refresh - last_refresh
            } else {
                (65535 - last_refresh) + refresh + 1
            };
            if ticks > 4 {
                ticks = 4;
            }
        }
        last_refresh = refresh;
        started = true;
        let was_trio = trio;
        if !was_trio {
            let mut steps = ticks;
            while steps != 0 {
                pose += 1;
                if pose == WALK || pose == RUN || pose == END_RUN {
                    pose = first(action);
                }
                steps -= 1;
            }
        }
        let mut input = controls();
        if input == 65535 {
            input = previous;
        }
        if input & 256 != 0 && previous & 256 == 0 {
            reel = 0;
        } else if input & 0x6ff != 0 {
            reel = 2160;
        } else if reel < 2160 {
            reel += ticks;
        }
        if input & 64 != 0 {
            azimuth = 325;
            elevation = 110;
        } else {
            if input & 16 != 0 {
                azimuth = wrap(azimuth + 360 - ticks);
            } else if input & 32 != 0 {
                azimuth = wrap(azimuth + ticks);
            }
            if input & 512 != 0 {
                elevation += ticks;
                if elevation > 160 {
                    elevation = 160;
                }
            } else if input & 1024 != 0 {
                elevation = if elevation < ticks {
                    0
                } else {
                    elevation - ticks
                };
            }
        }
        let now = input & 3;
        if input & 128 != 0 && previous & 128 == 0 {
            trio = !trio;
        }
        if !trio && input & 4 != 0 {
            if yaw == 0 {
                yaw = 360;
            }
            yaw -= 1;
        }
        if !trio && input & 8 != 0 {
            yaw += 1;
            if yaw == 360 {
                yaw = 0;
            }
        }
        if !trio && input & 64 != 0 {
            yaw = 0;
        }
        let edge = now & (previous ^ 65535);
        previous = input;
        if !trio && now != 3 && edge != 0 {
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
            if trio {
                0
            } else if edge == 1 {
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
        if reel < 2160 {
            // Page 32, byte offset 0x3700. Each word holds two refreshes.
            let cue = unsafe { Ptr::from_addr(0xdb80 + (reel >> 1)).read(0) };
            let clip = (cue >> 9) & 3;
            if clip == 0 {
                let key = unsafe { Ptr::from_addr(0xc480 + (reel - 660)).read(0) };
                azimuth = wrap((key & 255) + 270);
                elevation = key >> 8;
            } else {
                azimuth = 325;
                elevation = 110;
            }
            trio = clip == 3;
            if trio {
                if !was_trio {
                    a = spawn(6264, 22532, 62, RUN, 173);
                    b = spawn(16384, 33062, 334, WALK + 14, 2003);
                    c = spawn(27064, 23702, 191, WALK, 5713);
                }
            } else {
                if reel == 0 || clip != action || was_trio {
                    action = clip;
                    pose = first(action);
                }
                yaw = cue & 511;
                if reel & 1 != 0 {
                    yaw = wrap(yaw + 359 + (cue >> 11));
                    yaw = wrap(yaw);
                }
            }
        }
        let plate = if trio { 3 } else { action };
        light(
            slot,
            azimuth,
            elevation,
            first_frame || old_azimuth != azimuth || old_elevation != elevation,
        );
        overlay(slot, elapsed);
        dcache_wait();
        submit(
            STATIC_SECTOR + ((plate << 1) + slot) * STATIC_STRIDE,
            STATIC_LAST,
        );
        if trio {
            while was_trio && ticks != 0 {
                advance(&mut a, &b, &c);
                advance(&mut b, &c, &a);
                advance(&mut c, &a, &b);
                ticks -= 1;
            }
            draw_actor(a.pose, a.yaw, a.x, a.z);
            draw_actor(b.pose, b.yaw, b.x, b.z);
            draw_actor(c.pose, c.yaw, c.x, c.z);
        } else {
            draw_actor(pose, yaw, 16384, 10752);
        }
        unsafe {
            write_dseg_page(3, saved);
        }
        elapsed = dev_recv(0, 11);
        present_next(slot);
        slot ^= 1;
    }
}
