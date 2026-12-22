mod boot_resources;
mod gpu_api;
use crate::boot_resources::{
    CUE_OFF, CUE_ON, CUE_PAUSE, CUE_RESET, CUE_RESUME, FRAMES, INTRO_PAGE, INTRO_PAGES, SCORE_PAGE,
    SCORE_PAGES, SILENT_PAGE,
};
use crate::dsl_rt::*;

// Return active-high DS2 buttons. A torn packet keeps the previous state.
fn buttons(previous: u16) -> u16 {
    if dev_recv(5, 8) & 1 == 0 {
        return 0;
    }
    dev_send(5, 8, 0);
    let lo = dev_recv(5, 4);
    let hi = dev_recv(5, 5);
    if dev_recv(5, 8) & 3 != 1 {
        return previous;
    }
    ((lo & 255) | (hi << 8)) ^ 65535
}

// Each aligned 128-byte source sector occupies bits 27:12 of DMA.
fn source(base: u16, index: u16, sector: u16, row: u16) {
    let p = Ptr::from_addr(base + index * 2);
    unsafe {
        p.write(0, (sector << 12) | (row << 1) | 4);
        p.write(1, 4096 | (sector >> 4));
    }
}

struct Menu {
    open: bool,
    paused: bool,
    mask: u16,
    level: u16,
    origin: u16,
    age: u16,
    pines: u16,
    growth: Buf<u16, 9>,
    rocks: u16,
    ripples: u16,
    clouds: u16,
    shadows: u16,
}

fn approach(current: u16, on: bool, limit: u16) -> u16 {
    if on && current < limit {
        return current + 1;
    }
    if !on && current > 0 {
        return current - 1;
    }
    current
}

fn update(m: &mut Menu, edge: u16) {
    let old = m.mask;
    if edge & 8 != 0 {
        m.open = !m.open;
    }
    // Buttons have the same effect with or without the on-screen legend.
    if edge & 0x2000 != 0 {
        m.mask ^= 1;
    }
    if edge & 128 != 0 {
        m.mask ^= 2;
    }
    if edge & 32 != 0 {
        m.mask ^= 4;
    }
    if edge & 0x8000 != 0 {
        m.mask ^= 8;
    }
    if edge & 16 != 0 {
        m.mask ^= 16;
    }
    if edge & 64 != 0 {
        m.mask ^= 32;
    }
    if edge & 0x4000 != 0 {
        m.paused = !m.paused;
    }
    if edge & 0x1000 != 0 {
        m.mask = 63;
        m.paused = false;
    }
    if (old ^ m.mask) & 1 != 0 {
        m.age = 0;
        m.origin = m.level;
    }

    m.pines = approach(m.pines, m.mask & 2 != 0, 12);
    m.rocks = approach(m.rocks, m.mask & 4 != 0, 12);
    m.ripples = approach(m.ripples, m.mask & 8 != 0, 12);
    m.clouds = approach(m.clouds, m.mask & 16 != 0, 12);
    m.shadows = approach(m.shadows, m.mask & 32 != 0, 12);
}

// DSEG3 maps the scene directory. Sample one shared 3 s response at 30 Hz.
fn spring(m: &mut Menu) {
    if m.age >= 90 {
        return;
    }
    m.age += 1;
    let target: u16 = if m.mask & 1 != 0 { 180 } else { 20 };
    let sample = unsafe { Ptr::from_addr(0xe400 + m.age).read(0) };
    if target >= m.origin {
        let next = m.origin + (((target - m.origin) * sample + 128) >> 8);
        m.level = if next > 200 { 200 } else { next };
    } else {
        let dec = ((m.origin - target) * sample + 128) >> 8;
        m.level = if dec > m.origin { 0 } else { m.origin - dec };
    }
}

fn patch(base: u16, data: u16) {
    let p = Ptr::from_addr(base);
    unsafe {
        p.write(0, data);
        dcache_clean_line(p);
    }
}

// One 16x16 icon consists of two adjacent native 8x16 cells.
// The action icon is two cells to the right of its permanent button.
fn icon(index: u16, glyph: u16) {
    let word = 0xe800 + 384 + 13 * 25 + 2 + index * 3;
    patch(word, glyph | ((glyph + 1) << 8));
}

fn panel(m: &Menu) {
    if !m.open {
        return;
    }
    let relief: u16 = if m.level <= 20 {
        0
    } else if m.level >= 180 {
        12
    } else {
        ((m.level - 20) * 77 + 512) >> 10
    };
    icon(0, 16 + relief * 2);
    icon(1, 42 + m.pines * 2);
    icon(2, 68 + m.rocks * 2);
    icon(3, 94 + m.ripples * 2);
    icon(4, 120 + m.clouds * 2);
    icon(5, 146 + m.shadows * 2);
    icon(6, if m.paused { 174 } else { 172 });
}

fn opacity(cb: u16, index: u16, fade: u16) {
    source(cb, index, 0x2c40 + fade, 328);
    unsafe {
        dcache_clean_line(Ptr::from_addr(cb + index * 2));
    }
}

// Each tree band owns a spring. Crossing the tree line triggers growth
// independently of the camera, including when a band is out of view.
fn forest(cb: u16, valley: u16, m: &mut Menu) {
    let row = cb + 1032 + m.level * 4;
    let mut i: u16 = 0;
    while i < 9 {
        let mut dest = valley;
        let mut cover: u16 = 12;
        if i < 8 {
            let pair = unsafe { Ptr::from_addr(row + (i >> 1)).read(0) };
            cover = if i & 1 == 0 { pair & 255 } else { pair >> 8 };
            dest = unsafe { Ptr::from_addr(cb + 1024 + i).read(0) };
        }
        let band = 8 - i;
        let mut age = m.growth[band];
        if m.pines > (band >> 1) && cover >= 3 {
            if age < 30 {
                age += 1;
            }
        } else if cover == 0 {
            age = 0;
        } else if age > 8 {
            age = 8;
        } else if age > 0 {
            age -= 1;
        }
        m.growth[band] = age;
        source(cb, dest, 0x2c60 + age, 328);
        unsafe {
            dcache_clean_line(Ptr::from_addr(cb + dest * 2));
        }
        i += 1;
    }
}

fn draw(frame: u16, slot: u16, menu: &mut Menu, wind: u16, sound: &mut Score) {
    let saved = read_dseg_page(3);
    dcache_wait();
    unsafe {
        write_dseg_page(3, 32);
    }
    spring(menu);
    panel(menu);
    let info = Ptr::from_addr(0xc000 + frame * 2);
    let band = unsafe { info.read(0) };
    let last = unsafe { info.read(1) };
    let indices = Ptr::from_addr(0xe200 + band * 8);
    let pines = unsafe { indices.read(0) };
    let rocks = unsafe { indices.read(1) };
    let ripples = unsafe { indices.read(2) };
    let clouds = unsafe { indices.read(3) };
    let shadows = unsafe { indices.read(4) };
    let ui = unsafe { indices.read(5) };
    let motion_at = unsafe { indices.read(6) };
    dcache_wait();
    unsafe {
        write_dseg_page(3, 33 + (band >> 3));
    }
    let cb = 0xc000 + ((band & 7) << 11);
    let motion = 0x4a00 + frame * 3;
    source(cb, 1, 0x2400 + slot, 264);
    source(cb, 2, motion, 320);
    let cliffs = 0x3e00 + menu.level * 3;
    source(cb, 3, cliffs, 400);
    source(cb, 4, motion + 2, 448);
    let table = 0x2440 + menu.level * 3;
    source(cb, 5, table, 352);
    source(cb, 6, table + 1, 368);
    source(cb, 7, table + 2, 384);
    source(cb, 8, cliffs + 1, 416);
    source(cb, 9, cliffs + 2, 432);
    // Reuse the extra terrain palettes for motion once the land has drained.
    let field = 0x4380 + wind * 2;
    source(cb, motion_at, field, 400);
    source(cb, motion_at + 1, field + 1, 416);
    source(cb, motion_at + 2, motion + 1, 432);
    source(cb, motion_at + 3, 0x44c0 + menu.level, 352);
    source(cb, motion_at + 4, 0x2ca0 + wind, 368);
    unsafe {
        dcache_clean_line(Ptr::from_addr(cb + motion_at * 2));
        dcache_clean_line(Ptr::from_addr(cb + motion_at * 2 + 8));
    }
    forest(cb, pines, menu);
    opacity(cb, rocks, menu.rocks);
    opacity(cb, ripples, menu.ripples);
    opacity(cb, clouds, menu.clouds);
    opacity(cb, shadows, menu.shadows);
    source(cb, ui, if menu.open { 0x2431 } else { 0x2430 }, 264);
    unsafe {
        dcache_clean_line(Ptr::from_addr(cb + ui * 2));
        dcache_clean_line(Ptr::from_addr(cb));
        dcache_clean_line(Ptr::from_addr(cb + 16));
    }
    dcache_wait();
    unsafe {
        write_dseg_page(3, saved);
    }
    dev_send(4, 0, last);
    dev_send(4, 1, 0x2100 + (band << 5));
    queue_page(sound);
    while dev_recv(4, 2) & 1 != 0 {}
    if dev_recv(4, 2) & 2 != 0 {
        halt(0xbad1);
    }
}

fn present(slot: u16, start: u16) {
    while dev_recv(3, 0) == start {}
    dev_send(3, 1, 0);
    dev_send(3, 2, 32 + (slot << 1));
    dev_send(3, 4, 0);
    dev_send(3, 3, 1);
    while dev_recv(3, 3) & 3 != 0 {}
    if dev_recv(3, 3) & 28 != 0 {
        halt(0xbad2);
    }
}

// Display channel 5 is a one-command mailbox across the two clock domains.
fn gain(track: u16, left: u16, right: u16) {
    while dev_recv(3, 7) & 1 != 0 {}
    dev_send(3, 5, (track << 12) | (right << 6) | left);
}

// All four voices issue DMA even at zero gain. Share one read-only silent page.
fn start_sound() {
    dev_send(3, 6, INTRO_PAGE);
    gain(0, 63, 63);
    let mut voice = 1u16;
    while voice < 4 {
        dev_send(3, 6, (voice << 10) | SILENT_PAGE);
        gain(voice, 63, 63);
        voice += 1;
    }
    while dev_recv(3, 7) & 1 != 0 {}
    dev_send(3, 7, 1);
}

struct Score {
    next: u16,
    effects: u16,
}

// Voice zero has one pending slot. Keep the cursor until that slot is free.
fn queue_page(sound: &mut Score) {
    if dev_recv(3, 7) & 4 != 0 {
        return;
    }
    let page = if sound.next < INTRO_PAGES {
        INTRO_PAGE + sound.next
    } else {
        SCORE_PAGE + (sound.next - INTRO_PAGES)
    };
    dev_send(3, 6, page);
    sound.next += 1;
    if sound.next == SCORE_PAGES {
        sound.next = 0;
    }
}

// One cue per input edge group. Ignore actions which have hit a speed limit.
fn feedback(m: &Menu, edge: u16, old: u16, speed: u16, before: u16) -> u16 {
    if edge & 0x1000 != 0 {
        return CUE_RESET;
    }
    if edge & 0x4000 != 0 {
        return if m.paused { CUE_PAUSE } else { CUE_RESUME };
    }
    if edge & 8 != 0 {
        return if m.open { CUE_ON } else { CUE_OFF };
    }
    if m.mask != old {
        return if m.mask & (m.mask ^ old) != 0 {
            CUE_ON
        } else {
            CUE_OFF
        };
    }
    if speed != before {
        return if speed > before { CUE_ON } else { CUE_OFF };
    }
    0
}

// Each free slot either accepts a new strike or silences a finished one.
// Never wait for a page boundary on the input path.
fn play_cue(sound: &mut Score, mut cue: u16) {
    if cue == 0 && sound.effects == 0 {
        return;
    }
    let busy = dev_recv(3, 7);
    let mut voice = 1u16;
    while voice < 4 {
        let bit = 4 << voice;
        if busy & bit == 0 {
            if cue != 0 {
                dev_send(3, 6, (voice << 10) | cue);
                sound.effects |= bit;
                cue = 0;
            } else if sound.effects & bit != 0 {
                dev_send(3, 6, (voice << 10) | SILENT_PAGE);
                sound.effects &= 65535 ^ bit;
            }
        }
        voice += 1;
    }
}

fn main() {
    let mut sound = Score {
        next: 1,
        effects: 0,
    };
    start_sound();
    queue_page(&mut sound);
    let mut phase: u16 = 0;
    let mut slot: u16 = 1;
    let mut previous: u16 = 0;
    let mut menu = Menu {
        open: true,
        paused: false,
        mask: 63,
        level: 180,
        origin: 180,
        age: 90,
        pines: 12,
        growth: Buf::new([30, 30, 30, 30, 0, 0, 0, 0, 0]),
        rocks: 12,
        ripples: 12,
        clouds: 12,
        shadows: 12,
    };
    let mut speed: u16 = 2;

    let mut wind: u16 = 0;
    loop {
        let start = dev_recv(3, 0);
        let keys = buttons(previous);
        let edge = keys & (previous ^ 65535);
        previous = keys;
        let old_mask = menu.mask;
        let before = speed;
        update(&mut menu, edge);
        if edge & 0x400 != 0 && speed > 1 {
            speed >>= 1;
        }
        if edge & 0x800 != 0 && speed < 4 {
            speed <<= 1;
        }

        if edge & 0x1000 != 0 {
            speed = 2;
        }
        let cue = feedback(&menu, edge, old_mask, speed, before);
        play_cue(&mut sound, cue);
        draw(phase >> 1, slot, &mut menu, wind, &mut sound);
        wind += 1;
        if wind == 150 {
            wind = 0;
        }
        present(slot, start);
        slot ^= 1;
        if !menu.paused {
            phase += speed;
            if phase >= FRAMES * 2 {
                phase -= FRAMES * 2;
            }
        }
    }
}
