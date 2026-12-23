//! Continuous scene with world-space camera, bodies and armatures.
mod boot_resources;
mod device_abi;
mod gamepad;
mod gpu_api;
mod gpu_board;
mod pacing;
mod pcm;
mod time;
mod ui_text;
use crate::boot_resources::{
    AIRMAPS, ARM1, ARM2, ARM3, ARM4, ARM5, ARM6, ARM7, ARM8, AXES, CALENDAR, CASE, CHASEUP, CLOUDS,
    CUES, CUE_ON, CUE_PAUSE, CUE_RESET, CUE_RESUME, DOME, EARTHHI, EARTHLO, FACE, FELT, GEAR,
    GIANTS, HEIGHTS, HUD_ATLAS, HUD_ROWS, ICE, JUPITERHI, JUPITERLO, LIVE, MARSLO, MERCURYLO,
    MOONARM, MOONLO, MUSIC_BANK, MUSIC_LENGTH, MUSIC_LUT, NEPTUNEHI, NEPTUNELO, ONBOARD, OPTICS,
    PLAYBACK_PAGE, PROBE, RINGS, ROCK, SATURNHI, SATURNLO, SCANNER, SILENT_PAGE, SKY, SMALL_SET,
    START_PHASE, SUNHI, SUNLO, TABLE, TERRAINS, URANUSHI, URANUSLO, USE_VISIBILITY, VENUSLO,
    VISIBLE_SET, WHEEL,
};
use crate::device_abi::{SYSCTL_BUTTONS, SYSTEM_CONTROL_DEVICE};
use crate::dsl_rt::*;
use crate::gamepad::{
    gamepad_capture, gamepad_init, gamepad_take_frame, DS2_CIRCLE, DS2_CROSS, DS2_LEFT, DS2_RIGHT,
    DS2_SELECT, DS2_SQUARE, DS2_START, DS2_TRIANGLE,
};
use crate::gpu_api::{
    Camera, ColorBufferPtr, ColorLoad, DepthLoad, Display, Gpu, Material, Mesh, MeshPtr,
    RenderState, Texture, Transform, UiAtlas, UiGrid,
};
use crate::gpu_board::{
    board_color_a, board_color_b, board_depth, board_gpu_config, board_ui_memory,
};
use crate::pacing::{pacing_start, wait_30};
use crate::pcm::{pcm_enqueue, pcm_play_cue, pcm_ready, pcm_start};
use crate::time::{time_clear_microseconds, time_elapsed_ms, time_microseconds, time_milliseconds};
use crate::ui_text::text_u16;

// The current row is one frame behind the timer. Keep the ring on the CPU,
// independent of display buffer ownership and the flash-resident route tables.
static LATE_FRAME: Buf<u16, 1600> = Buf::new([0; 1600]);
static LATE_US: Buf<u16, 1600> = Buf::new([0; 1600]);

fn draw_log(grid: &mut UiGrid, total: u16, count: u16, next: u16, age: u16) {
    grid.write_text(0, 13, b" OVER       LOG      /             F           US ");
    text_u16(grid, 6, 13, total);
    text_u16(grid, 16, 13, count - age);
    text_u16(grid, 23, 13, count);
    if count == 0 {
        grid.write_text(28, 13, b"-----  F---- -----");
    } else {
        let slot = if next > age {
            next - 1 - age
        } else {
            next + 1599 - age
        };
        let key = LATE_FRAME.as_array()[slot];
        if key & 32768 != 0 {
            grid.write_text(28, 13, b"ONBRD");
        } else {
            grid.write_text(28, 13, b"CHASE");
        }
        text_u16(grid, 36, 13, key & 32767);
        text_u16(grid, 41, 13, LATE_US.as_array()[slot]);
    }
}

fn q(a: Array<u16>, i: u16) -> fix32 {
    let w = a[i];
    fix32::from_words(w << 6, ((w as i16) >> 10) as u16)
}
fn vec(a: Array<u16>, i: u16) -> Vec3 {
    Vec3::new(q(a, i), q(a, i + 1), q(a, i + 2))
}
// A row stores thirteen contiguous ranges in the native mesh directories.
fn span(mesh: MeshPtr, range: u16) -> MeshPtr {
    if USE_VISIBILITY != 0 {
        mesh.slice(range & 1023, range >> 10)
    } else {
        mesh
    }
}
// Arithmetic mean without overflowing the 16-bit integer unit.
fn mean(a: u16, b: u16) -> u16 {
    (a & b) + ((((a ^ b) as i16) >> 1) as u16)
}

// Two input codes produce eight successive samples. Maintain continuity
// across page boundaries and never touch the currently playing page.
fn decode_music(block: u16, page: u16, mut last: u16) -> u16 {
    let lut = MUSIC_LUT.as_array();
    let source = read_dseg_page(1);
    let target = read_dseg_page(3);
    dcache_wait();
    unsafe {
        write_dseg_page(1, MUSIC_BANK + (block >> 5));
        write_dseg_page(3, page >> 2);
    }
    let src = 0x4000 + ((block & 31) << 9);
    let base = 0xc000 + ((page & 3) << 12);
    let mut i: u16 = 0;
    while i < 512 {
        let pair = unsafe { Ptr::from_addr(src + i).read(0) };
        let a = lut[pair & 255];
        let b = lut[pair >> 8];
        let m = mean(last, a);
        let n = mean(a, b);
        let out = Ptr::from_addr(base + (i << 3));
        unsafe {
            out.write(0, mean(last, m));
            out.write(1, m);
            out.write(2, mean(m, a));
            out.write(3, a);
            out.write(4, mean(a, n));
            out.write(5, n);
            out.write(6, mean(n, b));
            out.write(7, b);
            dcache_clean_line(out);
        }
        last = b;
        i += 1;
    }
    dcache_wait();
    unsafe {
        write_dseg_page(3, target);
        write_dseg_page(1, source);
    }
    last
}

fn main() {
    let mut gpu = Gpu::init(board_gpu_config());
    let mut cb = gpu.command_buffer();
    let mut scb = gpu.command_buffer();
    let a = board_color_a();
    let b = board_color_b();
    let z = board_depth();
    let mut display = Display::open();
    let lens = if ONBOARD != 0 { fix!(288) } else { fix!(320) };
    let mut camera = Camera::new(CameraDesc::new(
        Vec3::zero(),
        Vec3::zero(),
        Projection::from_focal_pixels(lens, fix!(100)),
    ));
    let mut state = RenderState::new(RenderStateDesc::opaque(Lighting::directional(
        Vec3::new(fix!(-0.19), fix!(1), fix!(0.38)),
        fix!(1),
        fix!(1),
    )));
    // A side lamp on the display brings out the southern cloud bands.
    let mut jupiter_light = RenderState::new(RenderStateDesc::opaque(Lighting::directional(
        Vec3::new(fix!(0.58), fix!(1), fix!(0.09)),
        fix!(1),
        fix!(1),
    )));
    let field = RenderState::new(
        RenderStateDesc::opaque(Lighting::ambient(fix!(1)))
            .with_filter(TextureFilter::Bilinear)
            .with_depth(DepthFunc::Less, false),
    );
    let blend = RenderState::new(
        RenderStateDesc::transparent(Lighting::ambient(fix!(1)))
            .with_filter(TextureFilter::Bilinear),
    );
    let unlit = Material::new(MaterialDesc::diffuse(Rgba8::white()).with_unlit(true));
    let bronze = Material::new(
        MaterialDesc::lit(Rgba8::white(), Rgb8::new(245, 194, 104), Shininess::S24)
            .with_response(fix!(0.41), fix!(0.88)),
    );
    let brass = Material::new(
        MaterialDesc::lit(
            Rgba8::rgb(255, 216, 123),
            Rgb8::new(255, 247, 171),
            Shininess::S24,
        )
        .with_response(fix!(0.46), fix!(0.85)),
    );
    // A compact, nearly neutral highlight moves with the view. Pale maps
    // need more headroom than Neptune to keep the cloud bands visible.
    let enamel = Material::new(
        MaterialDesc::lit(Rgba8::white(), Rgb8::new(255, 252, 248), Shininess::S64)
            .with_response(fix!(0.30), fix!(0.83)),
    );
    let cloud_enamel = Material::new(
        MaterialDesc::lit(Rgba8::white(), Rgb8::new(239, 236, 231), Shininess::S64)
            .with_response(fix!(0.32), fix!(0.71)),
    );
    let ivory = Material::new(
        MaterialDesc::lit(Rgba8::white(), Rgb8::new(207, 204, 200), Shininess::S64)
            .with_response(fix!(0.29), fix!(0.61)),
    );
    let terrains = Texture::from_native(TERRAINS);
    let mut terrains_view = terrains.view();
    terrains_view.set_atlas_grid(1);
    let clouds = Texture::from_native(CLOUDS);
    let mut clouds_view = clouds.view();
    clouds_view.set_atlas_grid(1);
    let rock = Texture::from_native(ROCK);
    let mut rock_view = rock.view();
    rock_view.set_atlas_grid(1);
    let airmaps = Texture::from_native(AIRMAPS);
    let mut airmaps_view = airmaps.view();
    airmaps_view.set_atlas_grid(1);
    let giants = Texture::from_native(GIANTS);
    let mut giants_view = giants.view();
    giants_view.set_atlas_grid(1);
    let sky = Texture::from_native(SKY);
    let sky_view = sky.view();

    let ice = Texture::from_native(ICE);
    let ice_view = ice.view();
    let calendar = Texture::from_native(CALENDAR);
    let calendar_view = calendar.view();
    let felt = Texture::from_native(FELT);
    let felt_view = felt.view();
    let sunhi = Mesh::from_native(SUNHI);
    let sunlo = Mesh::from_native(SUNLO);

    // Neither camera selects a high mesh for Mercury, Venus, Mars or the Moon.
    let mercurylo = Mesh::from_native(MERCURYLO);

    let venuslo = Mesh::from_native(VENUSLO);
    let earthhi = Mesh::from_native(EARTHHI);
    let earthlo = Mesh::from_native(EARTHLO);

    let marslo = Mesh::from_native(MARSLO);
    let jupiterhi = Mesh::from_native(JUPITERHI);
    let jupiterlo = Mesh::from_native(JUPITERLO);
    let saturnhi = Mesh::from_native(SATURNHI);
    let saturnlo = Mesh::from_native(SATURNLO);
    let uranushi = Mesh::from_native(URANUSHI);
    let uranuslo = Mesh::from_native(URANUSLO);
    let neptunehi = Mesh::from_native(NEPTUNEHI);
    let neptunelo = Mesh::from_native(NEPTUNELO);

    let moonlo = Mesh::from_native(MOONLO);
    let dome = Mesh::from_native(DOME);
    let rings = Mesh::from_native(RINGS);

    let case = Mesh::from_native(CASE);
    let face = Mesh::from_native(FACE);
    let table = Mesh::from_native(TABLE);
    let gear = Mesh::from_native(GEAR);
    let wheel = Mesh::from_native(WHEEL);
    let arm1 = Mesh::from_native(ARM1);
    let arm2 = Mesh::from_native(ARM2);
    let arm3 = Mesh::from_native(ARM3);
    let arm4 = Mesh::from_native(ARM4);
    let arm5 = Mesh::from_native(ARM5);
    let arm6 = Mesh::from_native(ARM6);
    let arm7 = Mesh::from_native(ARM7);
    let arm8 = Mesh::from_native(ARM8);
    let moonarm = Mesh::from_native(MOONARM);

    let scan = Mesh::from_native(SCANNER);
    let mut head = Transform::new(Pose::identity());
    let optics = unsafe { GpuMemory::from_asset(OPTICS) };
    let roll = unsafe { GpuMemory::from_asset(CHASEUP) };
    let rotation_data = unsafe { GpuMemory::from_asset(AXES) };
    let height_data = unsafe { GpuMemory::from_asset(HEIGHTS) };
    let angles: Buf<u16, 30> = Buf::new([0; 30]);
    let heights: Buf<u16, 20> = Buf::new([0; 20]);
    let bank: Buf<u16, 3> = Buf::new([0; 3]);
    let aux: Buf<u16, 32> = Buf::new([0; 32]);
    let probe = Mesh::from_native(PROBE);
    let metal = Material::new(
        MaterialDesc::lit(Rgba8::white(), Rgb8::new(76, 72, 59), Shininess::S24)
            .with_response(fix!(0.50), fix!(0.57)),
    );
    let mut ship = Transform::new(Pose::identity());
    let fixed = Transform::new(Pose::identity());
    let mut bg = Transform::new(Pose::identity());
    let mut cg = Transform::new(Pose::identity());
    let mut wg = Transform::new(Pose::identity());

    let mut moon_axle = Transform::new(Pose::identity());
    let mut sun_p = Transform::new(Pose::identity());
    let mut mercury_p = Transform::new(Pose::identity());
    let mut venus_p = Transform::new(Pose::identity());
    let mut earth_p = Transform::new(Pose::identity());
    let mut mars_p = Transform::new(Pose::identity());
    let mut jupiter_p = Transform::new(Pose::identity());
    let mut saturn_p = Transform::new(Pose::identity());
    let mut uranus_p = Transform::new(Pose::identity());
    let mut neptune_p = Transform::new(Pose::identity());
    let mut moon_p = Transform::new(Pose::identity());
    let mut mercury_a = Transform::new(Pose::identity());
    let mut venus_a = Transform::new(Pose::identity());
    let mut earth_a = Transform::new(Pose::identity());
    let mut mars_a = Transform::new(Pose::identity());
    let mut jupiter_a = Transform::new(Pose::identity());
    let mut saturn_a = Transform::new(Pose::identity());
    let mut uranus_a = Transform::new(Pose::identity());
    let mut neptune_a = Transform::new(Pose::identity());
    let memory = unsafe { GpuMemory::from_asset(CUES) };
    let buf: Buf<u16, 32> = Buf::new([0; 32]);

    cb.invalidate_textures();
    gpu.submit(cb);
    cb = gpu.wait();
    // Retain surface detail without selecting the finest image at all distances.
    jupiter_light.set_lod_bias(fix!(-0.375));
    state.set_lod_bias(fix!(-0.375));

    let minor = unsafe { GpuMemory::from_asset(SMALL_SET) };
    let local: Buf<u16, 18> = Buf::new([65535; 18]);
    let selection = unsafe { GpuMemory::from_asset(VISIBLE_SET) };
    let plan: Buf<u16, 15> = Buf::new([65535; 15]);
    let mut f = START_PHASE;
    // Display ownership is independent of the animation index during pause.
    let mut swap: u16 = 0;
    let hud_data = unsafe { GpuMemory::from_asset(HUD_ROWS) };
    let hud_row: Buf<u16, 25> = Buf::new([0; 25]);
    let atlas = UiAtlas::from_desc(HUD_ATLAS);
    let ui = board_ui_memory(false);
    let mut grid = UiGrid::from_memory(ui, &atlas);
    let mut show_log = false;
    let mut over: u16 = 0;
    let mut count: u16 = 0;
    let mut next: u16 = 0;
    let mut age: u16 = 0;
    let mut show_hud = LIVE != 0;
    let mut onboard = ONBOARD;
    let mut paused = false;
    let mut last_sample = decode_music(0, PLAYBACK_PAGE, 0);
    let mut block: u16 = 1;
    let mut page = PLAYBACK_PAGE + 1;
    let mut music = pcm_start(PLAYBACK_PAGE, SILENT_PAGE);
    let mut candidate: u16 = 0;
    let mut stable: u16 = 0;
    let mut changed: u16 = 0;
    if LIVE != 0 {
        gamepad_init();
        candidate = dev_recv(SYSTEM_CONTROL_DEVICE, SYSCTL_BUTTONS) & 3;
        stable = candidate;
        changed = time_milliseconds();
    }
    loop {
        let frame_start = pacing_start();
        if LIVE != 0 {
            time_clear_microseconds();
            let now = time_milliseconds();
            let mut effect: u16 = 0;
            let buttons = dev_recv(SYSTEM_CONTROL_DEVICE, SYSCTL_BUTTONS) & 3;
            let mut edges: u16 = 0;
            if buttons != candidate {
                candidate = buttons;
                changed = now;
            } else if stable != candidate && time_elapsed_ms(changed, now) >= 20 {
                edges = candidate & (stable ^ candidate);
                stable = candidate;
            }
            gamepad_capture();
            let pad = gamepad_take_frame();
            if pad.pressed & DS2_SQUARE != 0 {
                show_log = !show_log;
                age = 0;
            }
            if pad.pressed & (DS2_CIRCLE | DS2_SELECT) != 0 {
                over = 0;
                count = 0;
                next = 0;
                age = 0;
            }
            if show_log && count != 0 {
                if pad.pressed & DS2_LEFT != 0 {
                    age = if age + 1 == count { 0 } else { age + 1 };
                } else if pad.pressed & DS2_RIGHT != 0 {
                    age = if age == 0 { count - 1 } else { age - 1 };
                }
            }
            if pad.pressed & DS2_TRIANGLE != 0 {
                show_hud = !show_hud;
            }
            if edges & 1 != 0 || pad.pressed & DS2_CROSS != 0 {
                onboard ^= 1;
                effect = CUE_ON;
                let next_lens = if onboard != 0 { fix!(288) } else { fix!(320) };
                camera.set_projection(Projection::from_focal_pixels(next_lens, fix!(100)));
            }
            if edges & 2 != 0 || pad.pressed & DS2_START != 0 {
                paused = !paused;
                effect = if paused { CUE_PAUSE } else { CUE_RESUME };
            }
            if pad.pressed & DS2_SELECT != 0 {
                f = 0;
                effect = CUE_RESET;
            }
            pcm_play_cue(&mut music, effect);
        }
        let back: ColorBufferPtr = if swap == 0 { b.ptr() } else { a.ptr() };
        let cue = buf.as_array();
        let optic = aux.as_array();
        let spin = angles.as_array();
        let h = heights.as_array();
        let up = bank.as_array();
        unsafe {
            rotation_data.read_words(f * 30, spin, 30);
            height_data.read_words(f * 20, h, 20);
            memory.read_words(f * 32, cue, 32);
            optics.read_words(f * 32, optic, 32);
        }
        let mut eye = vec(cue, 0);
        let mut hi = optic[30u16];
        let mut visible = hi | optic[31u16];
        let mount = vec(optic, 0);

        if onboard != 0 {
            eye = mount;
            hi = optic[22u16];
            visible = hi | optic[23u16];
            camera.set_look_at(mount, vec(optic, 6), vec(optic, 9));
        } else {
            unsafe {
                roll.read_words(f * 3, up, 3);
            }
            camera.set_look_at(eye, vec(cue, 3), vec(up, 0));
        }
        // Reject completely hidden opaque parts before pose setup. Saturn
        // remains eligible even if only its transparent rings are in view.
        let ranges = plan.as_array();
        if USE_VISIBILITY != 0 {
            unsafe {
                selection.read_words(f * 30 + onboard * 15, ranges, 15);
            }
            visible &= ranges[1u16];
        }
        let parts = ranges[0u16];
        let phase = q(optic, 29);
        bg.set_pose(Pose::translation(eye));
        // Submit the room and plinth first. Each slot owns its own push data.
        scb.reset();
        {
            let mut pass = scb.pass(back, z.ptr(), ColorLoad::load(), DepthLoad::clear_far());
            pass.set_camera(camera.ptr());
            pass.set_state(field.ptr());
            if ranges[2u16] >> 10 != 0 {
                pass.draw(
                    bg.ptr(),
                    span(dome.ptr(), ranges[2u16]),
                    unlit.ptr(),
                    &sky_view,
                );
            }
            pass.set_state(state.ptr());
            {
                if ranges[3u16] >> 10 != 0 {
                    pass.draw(
                        fixed.ptr(),
                        span(table.ptr(), ranges[3u16]),
                        unlit.ptr(),
                        &felt_view,
                    );
                }
                if ranges[4u16] >> 10 != 0 {
                    pass.draw(
                        fixed.ptr(),
                        span(face.ptr(), ranges[4u16]),
                        unlit.ptr(),
                        &calendar_view,
                    );
                }
                if ranges[5u16] >> 10 != 0 {
                    pass.draw_colored(fixed.ptr(), span(case.ptr(), ranges[5u16]), bronze.ptr());
                }
            }
        }
        gpu.submit(scb);
        // Share the static pass's wall time. Rotate the two pages independently
        // of the loop index because the score has an odd number of blocks.
        if pcm_ready() {
            last_sample = decode_music(block, page, last_sample);
            pcm_enqueue(page);
            page ^= 1;
            block += 1;
            if block == MUSIC_LENGTH {
                block = 0;
            }
        }
        let detail = local.as_array();
        if USE_VISIBILITY != 0 {
            unsafe {
                minor.read_words((f >> 4) * 36 + onboard * 18, detail, 18);
            }
        }
        if onboard == 0 {
            head.set_pose(Pose::translation(mount).with_rotation(vec(optic, 3)));
        }
        // Record the moving parts while the static pass runs.
        if parts & 256 != 0 {
            cg.set_pose(
                Pose::translation(Vec3::new(fix!(0), fix!(-3.72), fix!(0)))
                    .with_rotation(Vec3::new(fix!(-1.5708), phase, fix!(0))),
            );
        }
        if parts & 512 != 0 {
            wg.set_pose(
                Pose::translation(Vec3::new(fix!(1.783), fix!(-3.72), fix!(0))).with_rotation(
                    Vec3::new(fix!(-1.5708), fix!(0.31416) - phase * fix!(1.4), fix!(0)),
                ),
            );
        }
        if parts & 1024 != 0 {
            let loc15 = Vec3::new(q(cue, 15), q(h, 2), q(cue, 16));
            moon_axle.set_pose(
                Pose::translation(loc15)
                    .with_rotation(Vec3::new(q(h, 18), q(optic, 27), q(h, 19)))
                    .with_scale(Vec3::new(q(h, 17), fix!(1), fix!(1))),
            );
        }
        if visible & 1 != 0 {
            let loc6 = Vec3::zero();
            sun_p.set_pose(Pose::translation(loc6).with_rotation(vec(spin, 0)));
        }

        // Keep each brass post at the exact planet position. Only the
        // link back to the central pivot needs the quantized yaw and stretch.
        if visible & 2 != 0 {
            mercury_p.set_pose(
                Pose::translation(Vec3::new(q(cue, 9), q(h, 0), q(cue, 10)))
                    .with_rotation(vec(spin, 3)),
            );
        }
        if parts & 1 != 0 {
            mercury_a.set_pose(
                Pose::translation(Vec3::new(q(cue, 9), q(h, 0), q(cue, 10)))
                    .with_rotation(Vec3::new(fix!(0), q(cue, 11), fix!(0)))
                    .with_scale(Vec3::new(q(optic, 12), q(h, 9), fix!(1))),
            );
        }
        if visible & 4 != 0 {
            venus_p.set_pose(
                Pose::translation(Vec3::new(q(cue, 12), q(h, 1), q(cue, 13)))
                    .with_rotation(vec(spin, 6)),
            );
        }
        if parts & 2 != 0 {
            venus_a.set_pose(
                Pose::translation(Vec3::new(q(cue, 12), q(h, 1), q(cue, 13)))
                    .with_rotation(Vec3::new(fix!(0), q(cue, 14), fix!(0)))
                    .with_scale(Vec3::new(q(optic, 13), q(h, 10), fix!(1))),
            );
        }
        if visible & 8 != 0 {
            earth_p.set_pose(
                Pose::translation(Vec3::new(q(cue, 15), q(h, 2), q(cue, 16)))
                    .with_rotation(vec(spin, 9)),
            );
        }
        if parts & 4 != 0 {
            earth_a.set_pose(
                Pose::translation(Vec3::new(q(cue, 15), q(h, 2), q(cue, 16)))
                    .with_rotation(Vec3::new(fix!(0), q(cue, 17), fix!(0)))
                    .with_scale(Vec3::new(q(optic, 14), q(h, 11), fix!(1))),
            );
        }
        if visible & 16 != 0 {
            mars_p.set_pose(
                Pose::translation(Vec3::new(q(cue, 18), q(h, 3), q(cue, 19)))
                    .with_rotation(vec(spin, 12)),
            );
        }
        if parts & 8 != 0 {
            mars_a.set_pose(
                Pose::translation(Vec3::new(q(cue, 18), q(h, 3), q(cue, 19)))
                    .with_rotation(Vec3::new(fix!(0), q(cue, 20), fix!(0)))
                    .with_scale(Vec3::new(q(optic, 15), q(h, 12), fix!(1))),
            );
        }
        if visible & 32 != 0 {
            jupiter_p.set_pose(
                Pose::translation(Vec3::new(q(cue, 21), q(h, 4), q(cue, 22)))
                    .with_rotation(vec(spin, 15)),
            );
        }
        if parts & 16 != 0 {
            jupiter_a.set_pose(
                Pose::translation(Vec3::new(q(cue, 21), q(h, 4), q(cue, 22)))
                    .with_rotation(Vec3::new(fix!(0), q(cue, 23), fix!(0)))
                    .with_scale(Vec3::new(q(optic, 16), q(h, 13), fix!(1))),
            );
        }
        if visible & 64 != 0 {
            saturn_p.set_pose(
                Pose::translation(Vec3::new(q(cue, 24), q(h, 5), q(cue, 25)))
                    .with_rotation(vec(spin, 18)),
            );
        }
        if parts & 32 != 0 {
            saturn_a.set_pose(
                Pose::translation(Vec3::new(q(cue, 24), q(h, 5), q(cue, 25)))
                    .with_rotation(Vec3::new(fix!(0), q(cue, 26), fix!(0)))
                    .with_scale(Vec3::new(q(optic, 17), q(h, 14), fix!(1))),
            );
        }
        if visible & 128 != 0 {
            uranus_p.set_pose(
                Pose::translation(Vec3::new(q(cue, 27), q(h, 6), q(cue, 28)))
                    .with_rotation(vec(spin, 21)),
            );
        }
        if parts & 64 != 0 {
            uranus_a.set_pose(
                Pose::translation(Vec3::new(q(cue, 27), q(h, 6), q(cue, 28)))
                    .with_rotation(Vec3::new(fix!(0), q(cue, 29), fix!(0)))
                    .with_scale(Vec3::new(q(optic, 18), q(h, 15), fix!(1))),
            );
        }
        if visible & 256 != 0 {
            neptune_p.set_pose(
                Pose::translation(Vec3::new(q(cue, 30), q(h, 7), q(cue, 31)))
                    .with_rotation(vec(spin, 24)),
            );
        }
        if parts & 128 != 0 {
            neptune_a.set_pose(
                Pose::translation(Vec3::new(q(cue, 30), q(h, 7), q(cue, 31)))
                    .with_rotation(Vec3::new(fix!(0), q(optic, 24), fix!(0)))
                    .with_scale(Vec3::new(q(optic, 19), q(h, 16), fix!(1))),
            );
        }
        if visible & 512 != 0 {
            moon_p.set_pose(
                Pose::translation(Vec3::new(q(optic, 25), q(h, 8), q(optic, 26)))
                    .with_rotation(vec(spin, 27)),
            );
        }

        ship.set_pose(Pose::translation(vec(cue, 6)).with_rotation(Vec3::new(
            q(optic, 20),
            q(optic, 28),
            q(optic, 21),
        )));
        // One native 50-cell row. The previous GPU pass has retired before reuse.
        if show_log {
            draw_log(&mut grid, over, count, next, age);
        } else if show_hud {
            let row = hud_row.as_array();
            unsafe {
                hud_data.read_words(f * 25, row, 25);
                ui.write_words(25 * 13, row, 25);
            }
            if paused {
                grid.write_text(13, 13, b"PAUSED  ");
            }
        }
        cb.reset();
        {
            let mut pass = cb.pass(back, z.ptr(), ColorLoad::load(), DepthLoad::load());
            pass.set_camera(camera.ptr());
            pass.set_state(state.ptr());
            {
                if parts & 256 != 0 {
                    pass.draw_colored(cg.ptr(), span(gear.ptr(), ranges[8u16]), bronze.ptr());
                }
                if parts & 512 != 0 {
                    pass.draw_colored(wg.ptr(), span(wheel.ptr(), ranges[9u16]), bronze.ptr());
                }
                if parts & 1 != 0 {
                    pass.draw_colored(
                        mercury_a.ptr(),
                        span(arm1.ptr(), detail[0u16]),
                        bronze.ptr(),
                    );
                }
                if parts & 2 != 0 {
                    pass.draw_colored(venus_a.ptr(), span(arm2.ptr(), detail[1u16]), bronze.ptr());
                }
                if parts & 4 != 0 {
                    pass.draw_colored(earth_a.ptr(), span(arm3.ptr(), detail[2u16]), bronze.ptr());
                }
                if parts & 8 != 0 {
                    pass.draw_colored(mars_a.ptr(), span(arm4.ptr(), detail[3u16]), bronze.ptr());
                }
                if parts & 16 != 0 {
                    pass.draw_colored(
                        jupiter_a.ptr(),
                        span(arm5.ptr(), detail[4u16]),
                        bronze.ptr(),
                    );
                }
                if parts & 32 != 0 {
                    pass.draw_colored(saturn_a.ptr(), span(arm6.ptr(), detail[5u16]), bronze.ptr());
                }
                if parts & 64 != 0 {
                    pass.draw_colored(uranus_a.ptr(), span(arm7.ptr(), detail[6u16]), bronze.ptr());
                }
                if parts & 128 != 0 {
                    pass.draw_colored(
                        neptune_a.ptr(),
                        span(arm8.ptr(), detail[7u16]),
                        bronze.ptr(),
                    );
                }
                if parts & 1024 != 0 {
                    pass.draw_colored(moon_axle.ptr(), moonarm.ptr(), bronze.ptr());
                }
            }
            if visible & 1 != 0 {
                let mat = brass.ptr();
                if hi & 1 != 0 {
                    pass.draw(
                        sun_p.ptr(),
                        span(sunhi.ptr(), ranges[12u16]),
                        mat,
                        &clouds_view,
                    );
                } else {
                    pass.draw(
                        sun_p.ptr(),
                        span(sunlo.ptr(), detail[8u16]),
                        mat,
                        &clouds_view,
                    );
                }
            }
            if visible & 2 != 0 {
                let mat = enamel.ptr();
                pass.draw(
                    mercury_p.ptr(),
                    span(mercurylo.ptr(), detail[9u16]),
                    mat,
                    &terrains_view,
                );
            }
            if visible & 4 != 0 {
                let mat = ivory.ptr();
                pass.draw(
                    venus_p.ptr(),
                    span(venuslo.ptr(), detail[10u16]),
                    mat,
                    &airmaps_view,
                );
            }
            if visible & 8 != 0 {
                let mat = cloud_enamel.ptr();
                if hi & 8 != 0 {
                    pass.draw(earth_p.ptr(), earthhi.ptr(), mat, &terrains_view);
                } else {
                    pass.draw(
                        earth_p.ptr(),
                        span(earthlo.ptr(), detail[11u16]),
                        mat,
                        &terrains_view,
                    );
                }
            }
            if visible & 16 != 0 {
                let mat = cloud_enamel.ptr();
                pass.draw(
                    mars_p.ptr(),
                    span(marslo.ptr(), detail[12u16]),
                    mat,
                    &rock_view,
                );
            }
            if visible & 32 != 0 {
                pass.set_state(jupiter_light.ptr());
                let mat = cloud_enamel.ptr();
                if hi & 32 != 0 {
                    pass.draw(
                        jupiter_p.ptr(),
                        span(jupiterhi.ptr(), ranges[10u16]),
                        mat,
                        &clouds_view,
                    );
                } else {
                    pass.draw(
                        jupiter_p.ptr(),
                        span(jupiterlo.ptr(), detail[13u16]),
                        mat,
                        &clouds_view,
                    );
                }
                pass.set_state(state.ptr());
            }
            if visible & 64 != 0 {
                let mat = ivory.ptr();
                if hi & 64 != 0 {
                    pass.draw(
                        saturn_p.ptr(),
                        span(saturnhi.ptr(), ranges[11u16]),
                        mat,
                        &giants_view,
                    );
                } else {
                    pass.draw(
                        saturn_p.ptr(),
                        span(saturnlo.ptr(), detail[14u16]),
                        mat,
                        &giants_view,
                    );
                }
            }
            if visible & 128 != 0 {
                let mat = ivory.ptr();
                if hi & 128 != 0 {
                    pass.draw(
                        uranus_p.ptr(),
                        span(uranushi.ptr(), ranges[13u16]),
                        mat,
                        &giants_view,
                    );
                } else {
                    pass.draw(
                        uranus_p.ptr(),
                        span(uranuslo.ptr(), detail[15u16]),
                        mat,
                        &giants_view,
                    );
                }
            }
            if visible & 256 != 0 {
                let mat = enamel.ptr();
                if hi & 256 != 0 {
                    pass.draw(
                        neptune_p.ptr(),
                        span(neptunehi.ptr(), ranges[14u16]),
                        mat,
                        &airmaps_view,
                    );
                } else {
                    pass.draw(
                        neptune_p.ptr(),
                        span(neptunelo.ptr(), detail[16u16]),
                        mat,
                        &airmaps_view,
                    );
                }
            }
            if visible & 512 != 0 {
                let mat = enamel.ptr();
                pass.draw(
                    moon_p.ptr(),
                    span(moonlo.ptr(), detail[17u16]),
                    mat,
                    &rock_view,
                );
            }
            if onboard == 0 {
                if parts & 4096 != 0 {
                    pass.draw_colored(ship.ptr(), span(probe.ptr(), ranges[6u16]), metal.ptr());
                }
                if parts & 2048 != 0 {
                    pass.draw_colored(head.ptr(), span(scan.ptr(), ranges[7u16]), metal.ptr());
                }
            }
            pass.set_state(blend.ptr());

            if visible & 64 != 0 {
                pass.draw(saturn_p.ptr(), rings.ptr(), unlit.ptr(), &ice_view);
            }
            if show_hud || show_log {
                pass.draw_ui(grid.ptr(), CellRect::new(0, 13, 50, 1));
            }
        }
        scb = gpu.wait();
        gpu.submit(cb);
        cb = gpu.wait();
        // Exclude any intentional wait from the render timer.
        if LIVE != 0 && !paused {
            let us = time_microseconds();
            if us > 33330 {
                let mut frames = LATE_FRAME.as_array();
                let mut durations = LATE_US.as_array();
                frames[next] = f | (onboard << 15);
                durations[next] = us;
                next = if next == 1599 { 0 } else { next + 1 };
                if count < 1600 {
                    count += 1;
                }
                if over < 65535 {
                    over += 1;
                }
                // Age zero follows the latest sample. Otherwise keep the
                // selected event until it leaves the ring.
                if age != 0 && age < 1599 {
                    age += 1;
                }
            }
        }
        wait_30(frame_start);
        display.set_next_swap(back);
        display.wait_vblank();
        swap ^= 1;
        if !paused {
            f = f + 1;
            if f == 1600 {
                f = 0;
            }
        }
    }
}
