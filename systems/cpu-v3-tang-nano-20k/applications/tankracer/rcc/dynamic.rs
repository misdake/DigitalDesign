//! Immutable models and sampled part records feed the ordinary SDK draw path.
use crate::dsl_rt::*;
mod boot_resources;
mod effects;
mod gpu_api;
mod gpu_board;
mod gpu_layout;
mod gpu_window;
mod playback;
mod prepared_map;
mod race_props;
mod range_map;
mod render_settings;
mod world;
use boot_resources::*;
use effects::Effects;
use gpu_api::*;
use gpu_board::*;
use gpu_layout::gpu_asset_bank_end;
use gpu_window::{gpu_memory_faulted, gpu_window_asset_read};
use playback::Playback;
use prepared_map::PreparedMap;
use race_props::RaceProps;
use range_map::RangeMap;
use render_settings::*;
use world::{DrawSpan, Selection, World};

// Use the wider table for packages with substantially more distinct models.
const MODEL_CACHE_ROWS: u16 = if DYN_MODEL_COUNT > 512 { 256 } else { 64 };
const MODEL_CACHE_MASK: u16 = if MODEL_CACHE_ROWS == 256 { 255 } else { 63 };
const MODEL_CACHE_FOLD_SHIFT: u16 = if MODEL_CACHE_ROWS == 256 { 5 } else { 6 };

struct Models {
    mesh: Mesh,
    parts: Ptr,
    model_cache: Ptr,
    // Each phase stores its count followed by part offsets with the half-color bit.
    phase_parts: Ptr,
    transform: Transform,
    opaque: RenderState,
    cutout: RenderState,
    alpha: RenderState,
    effects: Effects,
}

impl Models {
    fn new(mesh: Mesh, transform: Transform) -> Self {
        let state = RenderStateDesc::opaque(Lighting::ambient(fix32::one()))
            .with_depth(DepthFunc::LessEqual, true)
            .with_filter(TextureFilter::Trilinear);
        // Immutable model metadata stays hot while the posed parts change.
        let model_cache = malloc(MODEL_CACHE_ROWS * 10);
        let mut records = unsafe { model_cache.as_u16_array() };
        let mut index: u16 = 0;
        while index < MODEL_CACHE_ROWS {
            records[index * 10 + 8] = 65535;
            index += 1;
        }
        Self {
            mesh,
            model_cache,
            parts: malloc(DYN_INSTANCES * 32),
            phase_parts: malloc(3 * (DYN_INSTANCES + 1)),
            effects: Effects::new(),
            transform,
            opaque: RenderState::new(state),
            cutout: RenderState::new(state.with_blend(BlendMode::SrcOver)),
            alpha: RenderState::new(
                state
                    .with_depth(EFFECT_DEPTH, EFFECT_DEPTH_WRITE)
                    .with_blend(EFFECT_BLEND),
            ),
        }
    }

    fn begin_frame(&mut self, frame: u16, camera: CameraPtr) {
        let directory: Buf<u16, 2> = Buf::new([0; 2]);
        let index = directory.as_array();
        if !gpu_window_asset_read(index, DYN_FRAME_INDEX.first_sector, frame * 2, 2) {
            halt(0x7c13);
        }
        let part_count = index[1u16];
        let mut visible = unsafe { self.phase_parts.as_u16_array() };
        let stride = DYN_INSTANCES + 1;
        visible[0u16] = 0;
        visible[stride] = 0;
        visible[stride * 2] = 0;
        if part_count > DYN_INSTANCES {
            halt(0x7c14);
        }
        if part_count == 0 {
            return;
        }
        let asset = DYN_FRAME_BLOCKS[frame >> 5];
        let word = index[0u16];
        let span = part_count * 16;
        let bank_end = gpu_asset_bank_end(asset.first_sector);
        let first_sector = word >> 6;
        if gpu_memory_faulted()
            || word & 15 != 0
            || span - 1 > 65535 - word
            || bank_end == 0
            || asset.sector_count > bank_end - asset.first_sector
            || first_sector >= asset.sector_count
            || ((word & 63) + (span - 1)) >> 6 >= asset.sector_count - first_sector
        {
            halt(0x7c10);
        }
        let mut records = unsafe { self.parts.as_u16_array() };
        let cache = self.model_cache;
        let view = camera.view();
        // The homogeneous lane folds the Q16.16 translation into the dot.
        let row0 = vec4::new(view.row0.x, view.row0.y, view.row0.z, view.row0.w);
        let row1 = vec4::new(view.row1.x, view.row1.y, view.row1.z, view.row1.w);
        let row2 = vec4::new(view.row2.x, view.row2.y, view.row2.z, view.row2.w);
        let saved = read_dseg_page(3);
        let mut mapped = saved;
        let mut first: u16 = 0;
        while first < part_count {
            let at = word + first * 16;
            let sector = asset.first_sector + (at >> 6);
            let page = sector >> 8;
            let offset = ((sector & 255) << 6) | (at & 63);
            let mut count = (16384 - offset) >> 4;
            if count > part_count - first {
                count = part_count - first;
            }
            if mapped != page {
                unsafe { write_dseg_page(3, page) };
                if read_dseg_page(3) != page {
                    halt(0x7c10);
                }
                mapped = page;
            }
            // The nested model-cache read restores this same aperture.
            let input = Ptr::from_addr(0xc000 | offset);
            let mut item: u16 = 0;
            while item < count {
                let rows = unsafe { input.add((item * 16) as i16).as_u16_array() };
                let at = (first + item) * 32;
                let token = rows[0u16];
                if token != 65535 {
                    let id = token & 16383;
                    if id >= DYN_MODEL_COUNT {
                        halt(0x7c11);
                    }
                    let key = (id ^ (id >> MODEL_CACHE_FOLD_SHIFT)) & MODEL_CACHE_MASK;
                    let mut model = unsafe { cache.add((key * 10) as i16).as_u16_array() };
                    if model[8u16] != id {
                        if DYN_MODEL_COUNT <= 8192 {
                            if !gpu_window_asset_read(model, DYN_MODELS.first_sector, id * 8, 8) {
                                halt(0x7c15);
                            }
                        } else {
                            let sector = DYN_MODELS.first_sector + (id >> 3);
                            let offset = (id & 7) * 8;
                            if !gpu_window_asset_read(model, sector, offset, 8) {
                                halt(0x7c15);
                            }
                        }
                        model[8u16] = id;
                    }
                    let radius_q8 = model[6u16];
                    let distance_q8 = model[7u16];
                    let radius =
                        fix32::from_words(radius_q8 << 8, ((radius_q8 as i16) >> 8) as u16);
                    let distance =
                        fix32::from_words(distance_q8 << 8, ((distance_q8 as i16) >> 8) as u16);
                    let position = vec4::new(
                        fix32::from_words(rows[10u16], rows[11u16]),
                        fix32::from_words(rows[12u16], rows[13u16]),
                        fix32::from_words(rows[14u16], rows[15u16]),
                        fix32::one(),
                    );
                    let z = -fdot(row2, position);
                    if z > -radius
                        && z < distance + radius
                        && fdot(row0, position).abs() < z * fix!(0.8) + radius
                        && fdot(row1, position).abs() < z * fix!(0.5) + radius
                    {
                        records[at] = model[0u16];
                        records[at + 1] = model[1u16];
                        records[at + 2] = model[2u16];
                        let opaque = model[3u16];
                        let cutout = model[4u16];
                        let alpha = model[5u16];
                        records[at + 3] = opaque;
                        records[at + 4] = cutout;
                        records[at + 5] = alpha;
                        let part = at | (token & 0x8000);
                        if opaque != 0 {
                            let n = visible[0u16] + 1;
                            visible[n] = part;
                            visible[0u16] = n;
                        }
                        if cutout != 0 {
                            let n = visible[stride] + 1;
                            visible[stride + n] = part;
                            visible[stride] = n;
                        }
                        if alpha != 0 {
                            let n = visible[stride * 2] + 1;
                            visible[stride * 2 + n] = part;
                            visible[stride * 2] = n;
                        }
                        // Publish position-only affine rows directly into the GPU upload words.
                        let mut basis = rows.as_ptr().add(1);
                        let mut translation = rows.as_ptr().add(10);
                        let mut output = self.parts.add((at + 6) as i16);
                        let mut axis: u16 = 0;
                        while axis < 3 {
                            unsafe {
                                let x = basis.read(0);
                                let y = basis.read(3);
                                let z = basis.read(6);
                                output.write(0, x << 4);
                                output.write(1, ((x as i16) >> 12) as u16);
                                output.write(2, y << 4);
                                output.write(3, ((y as i16) >> 12) as u16);
                                output.write(4, z << 4);
                                output.write(5, ((z as i16) >> 12) as u16);
                                output.write(6, translation.read(0));
                                output.write(7, translation.read(1));
                            }
                            basis = basis.add(1);
                            translation = translation.add(2);
                            output = output.add(8);
                            axis += 1;
                        }
                        fix32::store_words(records, at + 30, z);
                    }
                }
                item += 1;
            }
            first += count;
        }
        if mapped != saved {
            unsafe { write_dseg_page(3, saved) };
            if read_dseg_page(3) != saved {
                halt(0x7c10);
            }
        }
    }

    fn record(&mut self, pass: &mut Pass, phase: u16, camera: CameraPtr, effects: MeshPtr) {
        let records = unsafe { self.parts.as_u16_array() };
        let materials = dynamic_materials();
        let transform = &mut self.transform;
        let mut batch = UnlitAssetDraws {
            asset: DYN_DRAWS,
            word: 0,
            count: 0,
            half_color: false,
        };
        pass.set_camera(camera);
        let mut state = self.opaque.ptr();
        if phase == 1 {
            state = self.cutout.ptr();
        }
        if phase == 2 {
            state = self.alpha.ptr();
        }
        pass.set_state(state);
        let phase_start = self.phase_parts.add((phase * (DYN_INSTANCES + 1)) as i16);
        let visible = unsafe { phase_start.as_u16_array() };
        let count_visible = visible[0u16];
        let mut instance: u16 = 1;
        while instance <= count_visible {
            let part = visible[instance];
            let at = part & 0x7fff;
            let mut word = records[at + phase];
            let count = records[at + phase + 3];
            if phase == 2 {
                let z = fix32::load_words(records, at + 30);
                if self.effects.record_until(pass, z, effects) {
                    pass.set_state(state);
                }
            }
            let position = self.parts.add((at + 6) as i16);
            let position = unsafe { position.as_u16_array() };
            batch.half_color = part & 32768 != 0;
            let mut pending = count;
            while pending != 0 {
                let mut chunk = pending;
                if chunk > 8 {
                    chunk = 8;
                }
                batch.word = word;
                batch.count = chunk;
                // The linker validates the asset records and their material indices.
                unsafe {
                    pass.draw_unlit_asset_batch_at_world(
                        transform, &self.mesh, materials, &batch, position,
                    );
                }
                word += chunk * 5;
                pending -= chunk;
            }
            instance += 1;
        }
    }
}

fn record_frame(
    world: &mut World,
    models: &mut Models,
    commands: &mut CommandBuffer,
    frame: u16,
    color: ColorBufferPtr,
    depth: DepthBufferPtr,
) {
    let selected = world.select_frame(frame);
    models.begin_frame(frame, world.camera());
    world.record_opaque(commands, &selected, color, depth);
    record_tail(world, models, commands, &selected, color, depth);
}

fn record_tail(
    world: &mut World,
    models: &mut Models,
    commands: &mut CommandBuffer,
    selected: &Selection,
    color: ColorBufferPtr,
    depth: DepthBufferPtr,
) {
    // Register only the current meshlet directory span; payloads remain resident.
    let effect_mesh = Mesh::from_native(models.effects.mesh_desc());
    let effects = effect_mesh.ptr();
    {
        let mut pass = commands.pass(color, depth, ColorLoad::load(), DepthLoad::load());
        models.record(&mut pass, 0, world.camera(), effects);
        models.record(&mut pass, 1, world.camera(), effects);
    }
    world.record_alpha(commands, selected, color, depth);
    let mut pass = commands.pass(color, depth, ColorLoad::load(), DepthLoad::load());
    models.record(&mut pass, 2, world.camera(), effects);
    models
        .effects
        .record_until(&mut pass, fix!(-32768), effects);
}

pub fn run() {
    if TANKRACER_PREPARED != 0 {
        run_prepared();
        return;
    }
    let mut gpu = Gpu::init(board_gpu_config());
    let mut commands = gpu.command_buffer();
    let mut recording = gpu.command_buffer();
    let color_a = board_color_a();
    let color_b = board_color_b();
    let depth = board_depth();
    let mut display = Display::open();
    let mut last_present = display.frame_index();
    let mut world = World::new();
    let mesh = Mesh::from_native(DYN_MESH);
    let transform = Transform::new(Pose::identity());
    let mut models = Models::new(mesh, transform);
    let mut playback = Playback::new();
    let frame = playback.next();
    models.effects.prepare(frame);
    record_frame(
        &mut world,
        &mut models,
        &mut commands,
        frame,
        color_b.ptr(),
        depth.ptr(),
    );
    gpu.submit(commands);
    let mut completed_color = color_b.ptr();
    let mut odd = true;
    loop {
        let mut back = color_b.ptr();
        if odd {
            back = color_a.ptr();
        }
        let frame = playback.next();
        models.effects.prepare(frame);
        record_frame(
            &mut world,
            &mut models,
            &mut recording,
            frame,
            back,
            depth.ptr(),
        );
        let completed = gpu.wait();
        if display.frame_index() == last_present {
            display.wait_vblank();
        }
        display.set_next_swap(completed_color);
        display.wait_vblank();
        last_present = display.frame_index();
        gpu.submit(recording);
        recording = completed;
        completed_color = back;
        odd = !odd;
    }
}

fn run_prepared() {
    let mut gpu = Gpu::init(board_gpu_config());
    let color_a = board_color_a();
    let color_b = board_color_b();
    let depth = board_depth();
    let mut display = Display::open();
    let mut last_present = display.frame_index();
    let mut world = World::new();
    let atlas = PreparedMap::new(&mut world);
    let mesh = Mesh::from_native(DYN_MESH);
    let transform = Transform::new(Pose::identity());
    let mut models = Models::new(mesh, transform);
    let ranges: Buf<u16, 90> = Buf::new([0; 90]);
    let mut plan = prepared_map::Plan::empty();
    let mut playback = Playback::new();
    let mut odd = false;
    let mut active = false;
    let mut completed_color = color_b.ptr();
    loop {
        let frame = playback.next();
        let mut back = color_b.ptr();
        if odd {
            back = color_a.ptr();
        }
        models.effects.prepare(frame);
        let selected = world.select_frame(frame);
        models.begin_frame(frame, world.camera());
        if MAP_PVS_ONLY == 0 || !selected.reuse_opaque {
            plan = atlas.plan(&world, &selected, ranges.as_array());
        }
        let mut commands = gpu.command_buffer();
        let mut segments: u16 = 1;
        if plan.ranges != 0 {
            segments = plan.ranges + 2;
        }
        commands.begin_list(segments);
        let seed = Mesh::from_native(TRACK_MESH.subset(plan.seed.first, plan.seed.count));
        world.record_prefix(&mut commands, seed.ptr(), &plan.seed, back, depth.ptr());
        drop(seed);
        atlas.append(&mut commands, ranges.as_array(), plan.ranges);
        world.record_opaque_tail(&mut commands, &selected, plan.tail_span, back, depth.ptr());
        record_tail(
            &mut world,
            &mut models,
            &mut commands,
            &selected,
            back,
            depth.ptr(),
        );
        let list = commands.finish_list();
        if active {
            gpu.wait_list();
            last_present = prepared_map::present_frame(&mut display, last_present, completed_color);
        }
        gpu.submit_list(list);
        active = true;
        completed_color = back;
        odd = !odd;
    }
}

pub fn run_prepared_units() {
    let mut gpu = Gpu::init(board_gpu_config());
    if RACE_PROP_COUNT != 0 {
        let commands = PreparedDraws::new(race_props::backing());
        replay_units(&mut gpu, RaceProps::prepare(commands.ptr()));
    } else {
        replay_units(&mut gpu, RaceProps::empty());
    }
}

fn replay_units(gpu: &mut Gpu, mut props: RaceProps) {
    let color_a = board_color_a();
    let color_b = board_color_b();
    let depth = board_depth();
    let mut display = Display::open();
    let mut last_present = display.frame_index();
    let mut world = World::new();
    let mut atlas = RangeMap::new(&mut world);
    let links: Buf<u16, 60> = Buf::new([0; 60]);
    let mesh = Mesh::from_native(DYN_MESH);
    let transform = Transform::new(Pose::identity());
    let mut models = Models::new(mesh, transform);
    let mut playback = Playback::new();
    let mut odd = false;
    let mut active = false;
    let mut completed_color = color_b.ptr();
    loop {
        let frame = playback.next();
        let mut back = color_b.ptr();
        if odd {
            back = color_a.ptr();
        }
        models.effects.prepare(frame);
        if atlas.select(world.select_prepared_frame(frame)) {
            atlas.resolve_links(links.as_array());
        }
        let mut change_prop = false;
        let mut prop_segments = 0u16;
        if RACE_PROP_COUNT != 0 {
            props.select(world.route_segment());
            change_prop = props.pending(frame);
            prop_segments = props.segment_count();
        }
        let camera = world.camera();
        models.begin_frame(frame, camera);
        let mut commands = gpu.command_buffer();
        let count = links[0u16];
        let opaque = links[1u16];
        let mut segments = count + prop_segments + 1;
        if opaque != 0 || prop_segments != 0 {
            segments += 1;
        }
        if prop_segments != 0 {
            segments += 1;
        }
        if count > opaque {
            segments += 1;
        }
        commands.begin_list(segments);
        let seed = atlas.seed_span();
        let seed_mesh = Mesh::from_native(TRACK_MESH.subset(seed.first, seed.count));
        let cutout_seed = seed.count != 0 && seed.item >= OPAQUE_COUNT;
        if cutout_seed {
            let empty = DrawSpan {
                first: 0,
                count: 0,
                material: 0,
                item: 0,
                page: 0,
            };
            world.record_prefix(&mut commands, seed_mesh.ptr(), &empty, back, depth.ptr());
        } else {
            world.record_prefix(&mut commands, seed_mesh.ptr(), &seed, back, depth.ptr());
        }
        atlas.link_ranges(&mut commands, links.as_array(), 0, opaque);
        if RACE_PROP_COUNT != 0 {
            props.link(&mut commands);
        }
        // Prepared ranges and dynamic passes share the target set in the prefix.
        {
            let mut pass = commands.continue_list_pass();
            let mesh_input = models.mesh.ptr();
            models.record(&mut pass, 0, camera, mesh_input);
            models.record(&mut pass, 1, camera, mesh_input);
        }
        if cutout_seed {
            world.record_cutout_seed(&mut commands, seed_mesh.ptr(), &seed, back, depth.ptr());
        }
        drop(seed_mesh);
        atlas.link_ranges(&mut commands, links.as_array(), opaque, count);
        {
            let effect_mesh = Mesh::from_native(models.effects.mesh_desc());
            let effects = effect_mesh.ptr();
            let mut pass = commands.continue_list_pass();
            models.record(&mut pass, 2, camera, effects);
            models
                .effects
                .record_until(&mut pass, fix!(-32768), effects);
        }
        let list = commands.finish_list();
        if active {
            gpu.wait_list();
            last_present = prepared_map::present_frame(&mut display, last_present, completed_color);
        }
        if change_prop {
            props.apply_mock(gpu, frame);
        }
        gpu.submit_list(list);
        active = true;
        completed_color = back;
        odd = !odd;
    }
}
