//! Draw dynamic parts from the completed game frame alongside Prepared map ranges.
use crate::dsl_rt::*;
use crate::rcc_std::heap::{init_heap, swap_heap};
use crate::{attitude, finish_driver, integer, recorded_race, vehicle_pose, weapon_ufos};
mod boot_resources;
mod driving;
mod dynamic;
mod frame_present;
mod device_abi;
mod time;
mod gpu_api;
mod gpu_board;
mod gpu_layout;
mod gpu_window;
mod live_fx;
mod live_mesh;
mod live_pose;
mod live_scene;
mod live_shadow;
mod live_hud;
mod map_stage;
mod race_props;
mod range_map;
mod world;
use boot_resources::*;
use dynamic::{Models, UnitTargets, MAP_LINK_WORDS, SHELL_PART};
use gpu_api::*;
use gpu_board::*;
use gpu_window::gpu_window_asset_read;
use race_props::RaceProps;
use range_map::RangeMap;
use world::World;

pub struct Renderer {
    gpu: Gpu,
    color_a: ColorBuffer,
    color_b: ColorBuffer,
    depth: DepthBuffer,
    link_limit: u16,
    world: World,
    atlas: RangeMap,
    active: bool,
    present: frame_present::FramePresent,
    props_synced: u16,
    odd: bool,
    has_frame: bool,
    completed: ColorBufferPtr,
    props: RaceProps,
    _prop_commands: PreparedDraws,
    _prop_commands_b: PreparedDraws,
    models: Models,
    scene: live_scene::SceneModels,
    shadows: live_shadow::Shadows,
    hud_a: live_hud::Hud,
    hud_b: live_hud::Hud,
    particles: live_fx::Particles,
    player_mesh: live_mesh::PlayerMesh,
    opponent_guns: live_mesh::OpponentGuns,
    track_travel: Buf<u16, 36>,
    track_phase: Buf<u16, 9>,
    links: Array<u16>,
}

static RENDER_HEAP: Buf<u16, 6> = Buf::new([0; 6]);

fn enter_render_heap() -> u16 {
    let saved = map_stage::borrow_scratch();
    swap_heap(RENDER_HEAP.as_array());
    saved
}

fn leave_render_heap(saved: u16) {
    swap_heap(RENDER_HEAP.as_array());
    map_stage::release_scratch(saved);
}

// Reject the entire opponent before testing its seven parts. Keep a generous
// horizontal margin for the gun, track offsets and the decal. Never cull
// lights or particles with their owner, and do not stop track integration.
#[derive(Copy, Clone, PartialEq, Eq)]
#[repr(u16)]
enum VehicleDetail {
    Hidden,
    Distant,
    Medium,
    Full,
}

fn vehicle_detail(car: &driving::Car, view: &Mat3x4) -> VehicleDetail {
    if car.slot < 2 {
        return VehicleDetail::Full;
    }
    let point = live_pose::part_position(car.attitude, 36);
    let position = vec4::new(point.x(), point.y(), point.z(), fix32::one());
    let axes = unsafe { addr_of(&view.row0.x).as_u16_array() };
    let z = -fdot(vec4::load_words(axes, 16), position);
    let margin = fix!(16) * fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI);
    if z <= -margin || fdot(vec4::load_words(axes, 0), position).abs() >= z * fix!(0.8) + margin {
        return VehicleDetail::Hidden;
    }
    // Match the particle cutoff. At 256 px focal length one source unit
    // covers fewer than four pixels here. Keep both tracks at their base phase.
    if z >= fix!(65) * fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI) {
        return VehicleDetail::Distant;
    }
    // Below six pixels per source unit, omit only the attachments.
    // Keep the tracks, gun and ground shadow.
    if z >= fix!(44) * fix32::from_words(MAP_SCALE_LO, MAP_SCALE_HI) {
        return VehicleDetail::Medium;
    }
    VehicleDetail::Full
}

fn drawable_cars(scene: &live_fx::Frame) -> u16 {
    let state = &scene.state[0u16];
    let saved = read_dseg_page(3);
    unsafe { write_dseg_page(3, scene.effects_page) };
    let effects = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    let mut members = 0u16;
    let mut entry = 0u16;
    while entry < effects[weapon_ufos::COUNT_WORD + 1] {
        let owner = effects[weapon_ufos::VISIBLE_WORD + 2 * entry];
        if owner < state.car_count {
            members |= 1u16 << owner;
        }
        entry += 1;
    }
    unsafe { write_dseg_page(3, saved) };
    let mut mask = 0u16;
    let mut owner = 0u16;
    while owner < state.car_count {
        let car = &state.cars[owner];
        // UFO transfer changes display membership independently of collisions.
        let mut active = members & (1u16 << owner) != 0;
        if active && car.slot >= 2 && (crate::DRIVING_LIVE_OPPONENTS || crate::DRIVING_RACE) {
            // The reference renders roster entries until the AI takes the rails.
            // The nearer physics visibility flag gates collision, horn and combat.
            active = state.slots[car.slot] == owner;
            if active {
                if crate::DRIVING_LIVE_OPPONENTS {
                    let ai = finish_driver::opponent_row(scene.player[0u16].opponent_state, owner);
                    active = ai[4u16] & 1 == 0;
                } else {
                    active = scene.car_decisions[owner * recorded_race::DECISION_WORDS] & 1 == 0;
                }
            }
        }
        if active { mask |= 1u16 << owner; }
        owner += 1;
    }
    mask
}

// One half of the board's default 128 KiB slot. Prepared terrain and props
// own their command storage separately. Keep the upper 64 KiB unreferenced.
fn race_slot(first: u16) -> CommandMemory {
    let command_sectors = 128u16;
    let push_sectors = 384u16;
    CommandMemory::new(
        unsafe { GpuMemory::from_sectors(first, command_sectors) },
        unsafe { GpuMemory::from_sectors(first + command_sectors, push_sectors) },
    )
}

impl Renderer {
    pub fn new(arena_bytes: u16) -> Self {
        let first = RENDER_HEAP[1u16] == 0;
        let saved = enter_render_heap();
        if first {
            init_heap(map_stage::HEAP_BASE, map_stage::HEAP_WORDS);
        }
        let mut config = GpuConfig::double(
            race_slot(gpu_layout::GPU_COMMAND_FIRST_SECTOR),
            race_slot(gpu_layout::GPU_SLOT1_COMMAND_FIRST_SECTOR),
        );
        config.object_arena_bytes = arena_bytes;
        let mut gpu = Gpu::init(config);
        if LIVE_RESIDENT {
            unsafe { gpu.install_resident_program(LIVE_GEOMETRY); }
        }
        let color_a = board_color_a();
        let color_b = board_color_b();
        let depth = board_depth();
        let present = frame_present::FramePresent::open();
        let mut world = World::new();
        let atlas = RangeMap::new(&mut world);
        let prop_commands = PreparedDraws::new(race_props::backing(false));
        let prop_commands_b = PreparedDraws::new(race_props::backing(true));
        let mut props = RaceProps::prepare(prop_commands.ptr());
        props.prepare_second(prop_commands_b.ptr());
        let mesh = Mesh::from_native(DYN_MESH);
        let transform = Transform::new(Pose::identity());
        let models = Models::new(mesh, transform);
        let completed = color_b.ptr();
        let mut renderer = Self {
            gpu,
            color_a,
            color_b,
            depth,
            link_limit: 65535,
            world,
            atlas,
            active: false,
            present,
            props_synced: 0,
            odd: false,
            has_frame: false,
            completed,
            _prop_commands: prop_commands,
            _prop_commands_b: prop_commands_b,
            props,
            models,
            scene: live_scene::SceneModels::new(),
            shadows: live_shadow::Shadows::new(),
            hud_a: live_hud::Hud::new(false),
            hud_b: live_hud::Hud::new(true),
            particles: live_fx::Particles::new(),
            player_mesh: live_mesh::PlayerMesh::new(),
            opponent_guns: live_mesh::OpponentGuns::new(),
            track_travel: Buf::new([0; 36]),
            track_phase: Buf::new([0; 9]),
            links: unsafe { malloc(MAP_LINK_WORDS).as_u16_array() },
        };
        renderer.reset_tracks();
        leave_render_heap(saved);
        renderer
    }

    fn reset_tracks(&mut self) {
        if !gpu_window_asset_read(
            self.track_travel.as_array(), LIVE_TRACK_DATA.first_sector, 0, 36,
        ) {
            halt(0x7e59);
        }
    }

    /// Carry the frame's Display frame-edge present target to the swap stage.
    pub fn plan(&mut self, deadline: u16) {
        self.present.plan(deadline);
    }

    pub fn reset(&mut self) {
        let saved = enter_render_heap();
        self.present_pending();
        self.has_frame = false;
        self.props_synced = 0;
        self.scene.reset();
        live_shadow::reset_receivers();
        self.player_mesh.reset();
        self.opponent_guns.reset();
        self.hud_a.reset();
        self.hud_b.reset();
        self.reset_tracks();
        leave_render_heap(saved);
    }

    pub fn draw(&mut self, scene: &live_fx::Frame, view: Ptr,
                dirty: Array<u16>, sparks: Array<u16>) -> fix32 {
        let saved = enter_render_heap();
        let pose_view = world::view_matrix(unsafe { view.as_u16_array() });
        let mask = self.world.select_prepared_view(pose_view);
        self.props.select(self.world.route_segment());
        let changed = self.atlas.select(mask, &self.world);
        let map_limit = dynamic::map_link_limit(self.props.segment_count());
        if changed || self.world.refine_range_depths || map_limit != self.link_limit {
            self.atlas.resolve_links(self.links, &self.world, map_limit);
            self.link_limit = map_limit;
        }
        let mut back = self.color_b.ptr();
        if self.odd { back = self.color_a.ptr(); }
        let targets = UnitTargets { links: self.links, color: back, depth: self.depth.ptr() };
        let mut cb = self.gpu.command_buffer();
        let second_slot = cb.slot_index() != 0;
        let slot_bit = 1u16 << cb.slot_index();
        let drawable_cars = drawable_cars(scene);
        let car_phases: Buf<u16, 8> = Buf::new([65535; 8]);
        let track_parts: Buf<u16, 16> = Buf::new([65535; 16]);
        self.models.clear();
        self.models.select_recording_slot(second_slot);
        let shadow_cars = self.publish_cars(scene, &pose_view, car_phases.as_array(), track_parts.as_array(), drawable_cars);
        self.select_tracks(scene, car_phases.as_array(), track_parts.as_array());
        let flocks = live_scene::publish(
            &mut self.scene, &mut self.models, scene, &pose_view,
        );
        live_fx::publish(&mut self.particles, &mut self.models, scene, &pose_view, drawable_cars);
        live_scene::publish_flocks(&mut self.scene, &mut self.models, flocks, &pose_view);
        self.publish_sparks(sparks, &pose_view);
        self.models.sort_live_depth_writers(&pose_view);
        self.models.sort_live_alpha(&pose_view);
        // Publication and sorting have finished with the shared scratch.
        // The owned slot can now receive its mesh and map work in one phase.
        let shadows = self.shadows.prepare(scene, second_slot, shadow_cars);
        let mesh_scratch = unsafe { map_stage::groups_scratch().as_u16_array() };
        self.update_car_meshes(scene, mesh_scratch, car_phases.as_array(), second_slot);
        let state = &scene.state[0u16];
        let slot_dirty = unsafe { dirty.as_ptr().add((cb.slot_index() * 15) as i16).as_u16_array() };
        let prop_updates = race_props::apply_live(
            &self.props, second_slot, scene.world_page, slot_dirty,
            state.lifetime.records, self.props_synced & slot_bit == 0,
        );
        self.props_synced |= slot_bit;
        dynamic::record_map_prefix(
            &mut cb, &mut self.world, &self.atlas, &self.props, &targets,
        );
        // Finish recording before retiring the previous frame. Both CPU and
        // GPU work must fit this tick to make its scheduled display edge.
        let mut tail = dynamic::record_units(
            cb, &mut self.world, &self.atlas, &mut self.models, &targets, &shadows,
        );
        if crate::DRIVING_LIVE_INPUT {
            if second_slot {
                self.hud_b.record(&mut tail, scene);
            } else {
                self.hud_a.record(&mut tail, scene);
            }
        }
        let list = tail.finish_list();
        if self.active {
            self.gpu.wait_list();
            crate::vblank_stats::record_work(time::time_microseconds());
            self.present.present(self.completed);
        }
        time::time_clear_microseconds();
        self.gpu.submit_list(list);
        self.active = true;
        self.odd = !self.odd;
        self.has_frame = true;
        self.completed = back;
        let overflow = self.models.live_overflow();
        leave_render_heap(saved);
        fix32::from_words(overflow, prop_updates)
    }

    fn publish_sparks(&mut self, sparks: Array<u16>, view: &Mat3x4) {
        let pose: Buf<u16, 16> = Buf::new([0; 16]);
        let output = pose.as_array();
        let mut slot = 0u16;
        while slot < 4 {
            let row = unsafe { sparks.as_ptr().add((slot * 16) as i16).as_u16_array() };
            let shape = row[0u16];
            if shape != 65535 {
                live_pose::spark_words(output, row, LIVE_SPARK + shape);
                self.models.publish_live(output, view);
            }
            slot += 1;
        }
    }

    fn publish_cars(
        &mut self, scene: &live_fx::Frame, view: &Mat3x4,
        mut phases: Array<u16>, mut track_parts: Array<u16>, drawable_cars: u16,
    ) -> u16 {
        let mut shadows = 0u16;
        let state = &scene.state[0u16];
        let cars = state.cars;
        let sine = scene.player[0u16].sine;
        let saved = read_dseg_page(3);
        unsafe { write_dseg_page(3, scene.effects_page) };
        let mut owner = 0u16;
        while owner < state.car_count {
            let car = &cars[owner];
            // The game sends one frame after each fixed update. Track travel
            // continues for racers outside this view's visible set.
            self.advance_tracks(car);
            if drawable_cars & (1u16 << owner) != 0 {
                let detail = vehicle_detail(car, view);
                if detail == VehicleDetail::Hidden {
                    owner += 1;
                    continue;
                }
                let special = (car.ground.special.lo_bits() << 8) as i16;
                let shade = if special > 256 { 0x8000 } else { 0 };
                let shell = fix32::load_words(scene.prefixes[owner].spin, 16) != fix32::zero();
                let first = self.models.part_count();
                let styling = shade | if shell { SHELL_PART } else { 0 };
                // The linked row follows body, turret, gun, tracks, attachments.
                // Keep the original publication order for equal-depth ties.
                let parts = unsafe { LIVE_CAR_PARTS.as_ptr().add((car.slot * 7) as i16).as_u16_array() };
                let body = unsafe { car.attitude.as_ptr().add(18).as_u16_array() };
                let effects = car.effects.as_ptr();
                self.models.publish_vehicle_part(body, parts[0u16] | styling, view);
                self.models.publish_vehicle_part(car.effects, parts[1u16] | styling, view);
                let right = unsafe { car.tracks.as_ptr().add(24).as_u16_array() };
                if detail == VehicleDetail::Distant && !shell {
                    // Phase zero is the base draw. Inactive cars already have
                    // rigid track transforms, so no suspension or patch work.
                    self.models.publish_vehicle_part(car.tracks, parts[3u16] | styling, view);
                    self.models.publish_vehicle_part(right, parts[4u16] | styling, view);
                } else {
                    let gun = unsafe { effects.add(24).as_u16_array() };
                    let attachment0 = unsafe { effects.add(48).as_u16_array() };
                    let attachment1 = unsafe { effects.add(72).as_u16_array() };
                    self.models.publish_vehicle_part(gun, parts[2u16] | styling, view);
                    track_parts[owner * 2] = self.models.publish_vehicle_part(car.tracks, parts[3u16] | styling, view);
                    track_parts[owner * 2 + 1] = self.models.publish_vehicle_part(right, parts[4u16] | styling, view);
                    if detail == VehicleDetail::Full || shell {
                        if crate::LIVE_RACE_EFFECTS {
                            // Packed pose config follows the effects rows, as in car_runtime.
                            let config = unsafe { effects.add(848).as_u16_array() };
                            let origin = unsafe { body.as_ptr().add(18).as_u16_array() };
                            vehicle_pose::place_attachments(attachment0, body, origin, config);
                        }
                        self.models.publish_vehicle_part(attachment0, parts[5u16] | styling, view);
                        self.models.publish_vehicle_part(attachment1, parts[6u16] | styling, view);
                    }
                    if LIVE_PLAYER_AERIAL != 65535 && car.slot == 0 {
                        self.publish_player_aerial(car, LIVE_PLAYER_AERIAL | styling, sine, view);
                    }
                    // Keep shared player-slot writes ordered through the finish handoff.
                    // Other racers need these mesh patches only when a part was submitted.
                    if car.slot < 2 || first != self.models.part_count() {
                        shadows |= 1u16 << owner;
                        let travel = car.slot * 4;
                        let left = (self.track_travel[travel + 1] >> 1) % 40;
                        let right = (self.track_travel[travel + 3] >> 1) % 40;
                        phases[owner] = left | (right << 6);
                    }
                }
                if shell {
                    self.models.add_vehicle_shell(first, live_pose::part_position(body, 18), view);
                }
            }
            owner += 1;
        }
        unsafe { write_dseg_page(3, saved) };
        shadows
    }

    fn select_tracks(&mut self, scene: &live_fx::Frame, phases: Array<u16>, parts: Array<u16>) {
        let state = &scene.state[0u16];
        let cars = state.cars;
        let mut owner = 0u16;
        // During the finish handoff two owners may publish the same slot.
        // Its last published phase applies to both, as with the mutable mesh.
        while owner < state.car_count {
            let phase = phases[owner];
            if phase != 65535 {
                self.track_phase[cars[owner].slot] = phase;
            }
            owner += 1;
        }
        owner = 0;
        while owner < state.car_count {
            let left = parts[owner * 2];
            let right = parts[owner * 2 + 1];
            if left != 65535 || right != 65535 {
                let slot = cars[owner].slot;
                let phase = self.track_phase[slot];
                if left != 65535 {
                    self.models.select_track_draw(left, (phase & 63) * LIVE_TRACK_STRIDES[slot * 2]);
                }
                if right != 65535 {
                    self.models.select_track_draw(right, (phase >> 6) * LIVE_TRACK_STRIDES[slot * 2 + 1]);
                }
            }
            owner += 1;
        }
    }

    fn update_car_meshes(
        &mut self, scene: &live_fx::Frame, remap: Array<u16>, phases: Array<u16>, second: bool,
    ) {
        let state = &scene.state[0u16];
        let cars = state.cars;
        let saved = read_dseg_page(3);
        unsafe { write_dseg_page(3, scene.effects_page) };
        let mut owner = 0u16;
        while owner < state.car_count {
            let phase = phases[owner];
            if phase != 65535 {
                let car = &cars[owner];
                if LIVE_PLAYER_MESH != 65535 && car.slot == 0 {
                    let mut revision = Ptr::from_addr(0);
                    if crate::DRIVING_LIVE_INPUT && crate::DRIVING_LIVE_OPPONENTS
                        && !crate::DRIVING_HOST_REPLAY && owner == 0 && car.player
                    {
                        let player = &scene.player[0u16];
                        if player.hit_model[0u16] != 0 && player.hit_model[2u16] != 0 {
                            revision = player.hit_fields.as_array().as_ptr().add(12);
                        }
                    }
                    self.player_mesh.update(car, remap, second, unsafe { revision.as_u16_array() });
                } else if car.slot != 0 {
                    self.opponent_guns.update(car, remap, second);
                }
            }
            owner += 1;
        }
        unsafe { write_dseg_page(3, saved) };
    }

    fn advance_tracks(&mut self, car: &driving::Car) {
        if fix32::load_words(car.effects, 948) != fix32::zero() {
            return;
        }
        let limit = fix32::from_words(0x93e0, 4);
        let mut speed = fix32::load_words(car.drive, 12);
        if speed > limit {
            speed = limit;
        } else if speed < -limit {
            speed = -limit;
        }
        let yaw = fix32::load_words(car.attitude, 44);
        let turn = integer::trunc_shift(fmul_lo32(yaw, fix32::from_words(400, 0)), 10);
        let travel = self.track_travel.as_array();
        let at = car.slot * 4;
        let left = fix32::load_words(travel, at);
        let right = fix32::load_words(travel, at + 2);
        fix32::store_words(travel, at, left + speed - turn);
        fix32::store_words(travel, at + 2, right + speed + turn);
    }

    fn publish_player_aerial(
        &mut self, car: &driving::Car, model: u16,
        sine: Array<i16>, view: &Mat3x4,
    ) {
        let scratch: Buf<u16, 24> = Buf::new([0; 24]);
        let pose = scratch.as_array();
        let position = unsafe { pose.as_ptr().add(18).as_u16_array() };
        let turret = car.effects;
        let turret_position = unsafe { turret.as_ptr().add(18).as_u16_array() };
        let body_basis = unsafe { car.attitude.as_ptr().add(18).as_u16_array() };
        let socket = LIVE_AERIAL_SOCKET.as_array();
        vehicle_pose::translate(position, turret, socket, turret_position);
        vehicle_pose::copy_basis(pose, body_basis);
        let height = fix32::load_words(socket, 6);
        let lean = car.lean.as_array();
        let mut pitch = fix32::load_words(lean, 4);
        let mut roll = fix32::load_words(lean, 0);
        let decay = fix32::from_words(900, 0);
        let mut link = 0u16;
        while link < 4 {
            attitude::rotate(pose, 0, 0, pitch, sine);
            attitude::rotate(pose, 0, 2, roll, sine);
            self.models.publish_vehicle_part(pose, model, view);
            pitch = integer::trunc_shift(fmul_lo32(pitch, decay), 10);
            roll = integer::trunc_shift(fmul_lo32(roll, decay), 10);
            let mut axis = 0u16;
            while axis < 6 {
                let up = fix32::load_words(pose, 6 + axis);
                let step = integer::sar(fmul_lo32(height, up), 12);
                fix32::store_words(position, axis, fix32::load_words(position, axis) + step);
                axis += 2;
            }
            link += 1;
        }
    }

    fn present_pending(&mut self) {
        if self.active {
            self.gpu.wait_list();
            self.present.present(self.completed);
            self.active = false;
        }
    }

    pub fn checkpoint(&mut self) {
        let saved = enter_render_heap();
        self.present_pending();
        leave_render_heap(saved);
    }

    pub fn show_pause(&mut self) {
        let saved = enter_render_heap();
        self.present_pending();
        let mut back = self.color_b.ptr();
        if self.odd { back = self.color_a.ptr(); }
        let mut cb = self.gpu.command_buffer();
        let second_slot = cb.slot_index() != 0;
        cb.begin_list(1);
        let mut load = ColorLoad::clear(Rgb565::from_raw(0));
        if self.has_frame {
            cb.copy_color(self.completed, back);
            load = ColorLoad::load();
        }
        let mut pass = cb.pass(back, self.depth.ptr(), load, DepthLoad::load());
        if second_slot {
            self.hud_b.pause(&mut pass);
        } else {
            self.hud_a.pause(&mut pass);
        }
        pass.end_for_list();
        let list = cb.finish_list();
        self.gpu.submit_list(list);
        self.active = true;
        self.odd = !self.odd;
        self.completed = back;
        self.present_pending();
        leave_render_heap(saved);
    }

    pub fn close(mut self) {
        let saved = enter_render_heap();
        self.present_pending();
        drop(self);
        leave_render_heap(saved);
    }
}
