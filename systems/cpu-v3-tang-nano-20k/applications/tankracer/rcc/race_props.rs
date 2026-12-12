//! A route-indexed command ring over resident, independently posed opaque props.
use crate::dsl_rt::*;
mod boot_resources;
mod gpu_api;
mod gpu_window;
use boot_resources::*;
use gpu_api::*;
use gpu_window::gpu_window_asset_read;
mod live_pose;
mod render_settings;

const POSE_ROW: u16 = 26;
const WORLD_DIRECTORY: u16 = RACE_PROP_COUNT + 1;
// The asset builder reserves two push sectors per draw. A draw can identify
// at most one distinct World.
const WORLD_CACHE_WORDS: u16 = WORLD_DIRECTORY + PROP_PUSH_SECTORS / 2;

pub struct RaceProps {
    part: PreparedDrawsPtr,
    second_part: PreparedDrawsPtr,
    offsets: Ptr,
    world_sectors: Ptr,
    first: u16,
    count: u16,
    commands: Buf<u16, 3>,
    segments: u16,
    mock_worlds: Buf<u16, 8>,
    mock_world_count: u16,
    moved: bool,
}

pub fn backing(second: bool) -> PreparedMemory {
    let start = race_prop_sector(second);
    let codes = unsafe { GpuMemory::from_sectors(start, PROP_COMMAND_SECTORS) };
    let push = unsafe { GpuMemory::from_sectors(start + PROP_COMMAND_SECTORS, PROP_PUSH_SECTORS) };
    PreparedMemory::new(codes, push)
}

impl RaceProps {
    pub fn empty() -> Self {
        Self {
            part: PreparedDrawsPtr::unbound(),
            second_part: PreparedDrawsPtr::unbound(),
            offsets: Ptr::from_addr(0),
            world_sectors: Ptr::from_addr(0),
            first: 0,
            count: 65535,
            commands: Buf::new([0; 3]),
            segments: 0,
            mock_worlds: Buf::new([0; 8]),
            mock_world_count: 0,
            moved: false,
        }
    }

    pub fn prepare(part: PreparedDrawsPtr) -> Self {
        let mut result = Self::empty();
        result.part = part;
        result.second_part = part;
        result.offsets = malloc(RACE_PROP_COUNT + 1);
        result.record_ring(part, false);
        let offsets = unsafe { result.offsets.as_u16_array() };
        result.mock_world_count = find_worlds(
            false, offsets[PROP_MOCK_SLOT], offsets[PROP_MOCK_SLOT + 1],
            result.mock_worlds.as_array(),
        );
        result
    }

    pub fn prepare_second(&mut self, part: PreparedDrawsPtr) {
        self.record_ring(part, true);
        self.second_part = part;
        self.world_sectors = malloc(WORLD_CACHE_WORDS * 2);
        self.cache_worlds(false);
        self.cache_worlds(true);
    }

    fn cache_worlds(&self, second: bool) {
        let offsets = unsafe { self.offsets.as_u16_array() };
        let base = self.world_sectors.add((second as u16 * WORLD_CACHE_WORDS) as i16);
        let mut cache = unsafe { base.as_u16_array() };
        let sectors: Buf<u16, 8> = Buf::new([0; 8]);
        let mut end = WORLD_DIRECTORY;
        let mut prop = 0u16;
        while prop < RACE_PROP_COUNT {
            cache[prop] = end;
            let count = find_worlds(second, offsets[prop], offsets[prop + 1], sectors.as_array());
            if count > WORLD_CACHE_WORDS - end {
                halt(0x7e23);
            }
            let mut i = 0u16;
            while i < count {
                cache[end] = sectors[i];
                end += 1;
                i += 1;
            }
            prop += 1;
        }
        cache[prop] = end;
    }

    fn record_ring(&self, part: PreparedDrawsPtr, second: bool) {
        let mut offsets = unsafe { self.offsets.as_u16_array() };
        let bounds: Buf<u16, 26> = Buf::new([0; 26]);
        let pose = bounds.as_array();
        let world = Transform::new(Pose::identity());
        let mut material = Material::new(MaterialDesc::diffuse(Rgba8::white()));
        material.set_unlit(true);
        let world_ptr = world.ptr();
        let material_ptr = material.ptr();
        let mut state = RenderState::new(
            RenderStateDesc::opaque(Lighting::ambient(fix32::one()))
                .with_depth(DepthFunc::LessEqual, true)
                .with_filter(TextureFilter::Trilinear),
        );
        state.set_lod_bias(render_settings::SCENE_LOD_BIAS);
        let mut recorder = part.record();
        if PROP_ATLAS_GRID != 0 {
            recorder.share_state();
        }
        recorder.set_state(state.ptr());
        let mut texture = 0u16;
        let mut view = TextureView::from_native(race_prop_texture(texture), TextureAddressMode::ClampToEdge);
        view.set_atlas_grid(PROP_ATLAS_GRID);
        let entry: Buf<u16, 4> = Buf::new([0; 4]);
        let draw = entry.as_array();
        let mut prop = 0u16;
        while prop < RACE_PROP_COUNT {
            if !gpu_window_asset_read(
                pose,
                PROP_RING_POSES.first_sector,
                prop * POSE_ROW,
                POSE_ROW,
            ) {
                halt(0x7e20);
            }
            world_ptr.set_unlit_world(pose);
            let offset = recorder.mark_slice();
            if second && offsets[prop] != offset {
                halt(0x7e21);
            }
            offsets[prop] = offset;
            let mut at = pose[24u16];
            let end = at + pose[25u16] * 4;
            while at < end {
                if !gpu_window_asset_read(draw, PROP_RING_DRAWS.first_sector, at, 4) {
                    halt(0x7e26);
                }
                let mesh = Mesh::from_native(PROP_MESH.subset(draw[0u16], draw[1u16]));
                let rg = draw[2u16];
                let b = draw[3u16];
                let next = b >> 8;
                if next != texture {
                    texture = next;
                    view = TextureView::from_native(race_prop_texture(texture), TextureAddressMode::ClampToEdge);
                }
                material_ptr.set_uniform_color(Rgba8 {
                    r: rg as u8,
                    g: (rg >> 8) as u8,
                    b: b as u8,
                    a: 255,
                });
                recorder.draw(world_ptr, mesh.ptr(), material_ptr, &view);
                at += 4;
            }
            prop += 1;
        }
        let end = recorder.mark_slice();
        if end > PROP_COMMAND_SECTORS * 32 || (second && offsets[RACE_PROP_COUNT] != end) {
            halt(0x7e21);
        }
        offsets[RACE_PROP_COUNT] = end;
        if PROP_ATLAS_GRID != 0 {
            recorder.finish_with_shared_setup();
        } else {
            recorder.finish();
        }
    }

    pub fn select(&mut self, segment: u16) {
        let mut first = 0u16;
        let mut count = RACE_PROP_COUNT;
        if segment < RING_SEGMENT_COUNT {
            let span: Buf<u16, 2> = Buf::new([0; 2]);
            if !gpu_window_asset_read(
                span.as_array(),
                PROP_RING_ROUTE.first_sector,
                segment * 2,
                2,
            ) {
                halt(0x7e25);
            }
            first = span[0u16];
            count = span[1u16];
        }
        if first == self.first && count == self.count {
            return;
        }
        self.first = first;
        self.count = count;
        self.segments = 0;
        if count != 0 {
            let offsets = unsafe { self.offsets.as_u16_array() };
            let stop = first + count;
            let mut commands = self.commands.as_array();
            commands[0u16] = offsets[first];
            self.segments = 1;
            if stop > RACE_PROP_COUNT {
                commands[1u16] = offsets[RACE_PROP_COUNT];
                commands[2u16] = offsets[stop - RACE_PROP_COUNT];
                self.segments = 2;
            } else {
                commands[1u16] = offsets[stop];
            }
        }
    }

    pub fn segment_count(&self) -> u16 {
        self.segments
    }

    pub fn pending(&self, frame: u16) -> bool {
        ((frame >= PROP_MOCK_FRAME) as u16) != self.moved as u16
    }

    // The frame owner calls this at GPU idle, after recording the other list.
    pub fn apply_mock(&mut self, gpu: &mut Gpu, frame: u16) {
        let pose: Buf<u16, 24> = Buf::new([0; 24]);
        let words = pose.as_array();
        if !gpu_window_asset_read(
            words,
            PROP_RING_POSES.first_sector,
            PROP_MOCK_SLOT * POSE_ROW,
            24,
        ) {
            halt(0x7e22);
        }
        self.moved = frame >= PROP_MOCK_FRAME;
        if self.moved {
            let x = fix32::load_words(words, 6) + fix!(0.5);
            fix32::store_words(words, 6, x);
        }
        let mut i = 0u16;
        while i < self.mock_world_count {
            let sector = self.mock_worlds[i];
            let storage = unsafe { GpuMemory::from_sectors(sector, 1) };
            unsafe { gpu.write_resident_world_position(storage, words) };
            i += 1;
        }
    }
}

pub fn link(props: &RaceProps, cb: &mut CommandBuffer) {
    let part = if cb.slot_index() == 0 { &props.part } else { &props.second_part };
    if props.segments != 0 {
        if PROP_ATLAS_GRID != 0 {
            cb.link_prepared_range_with_state(*part, props.commands[0u16], props.commands[1u16]);
        } else {
            cb.link_prepared_range(*part, props.commands[0u16], props.commands[1u16]);
        }
    }
    if props.segments == 2 {
        cb.link_prepared_range(*part, 0, props.commands[2u16]);
    }
}

// Dirty bits are keyed by the world object ID, independent of ring order.
// The caller owns the selected CB and updates its ring before linking it.
pub fn apply_live(
    props: &RaceProps,
    second: bool,
    world_page: u16,
    dirty: Array<u16>,
    lifetimes: Array<u16>,
    initial: bool,
) -> u16 {
    if !initial && !race_props_dirty(dirty) {
        return 0;
    }
    apply_dirty(props, second, world_page, dirty, lifetimes, initial)
}

#[inline(never)]
fn apply_dirty(
    props: &RaceProps,
    second: bool,
    world_page: u16,
    mut dirty: Array<u16>,
    lifetimes: Array<u16>,
    initial: bool,
) -> u16 {
    let part = if second { &props.second_part } else { &props.part };
    let colliders = unsafe { Ptr::from_addr(0xc000).as_u16_array() };
    let packed: Buf<u16, 24> = Buf::new([0; 24]);
    let mut words = packed.as_array();
    let pose: Buf<u16, 24> = Buf::new([0; 24]);
    let resident: Buf<u16, 24> = Buf::new([0; 24]);
    let cache = unsafe {
        props.world_sectors.add((second as u16 * WORLD_CACHE_WORDS) as i16).as_u16_array()
    };
    let mut updates = 0u16;
    let mut slot = 0u16;
    while slot < RACE_PROP_COUNT {
        let object = PROP_OBJECT_IDS[slot];
        let bit = 1u16 << (object & 15);
        if initial || dirty[object >> 4] & bit != 0 {
            let saved = read_dseg_page(3);
            unsafe { write_dseg_page(3, world_page) };
            let first = object * 60;
            let mut i = 0u16;
            while i < 6 {
                words[i] = colliders[first + 2 + i];
                i += 1;
            }
            let basis = if colliders[first + 58] != 0 { 26 } else { 8 };
            let visible = lifetimes[object * 8 + 7] & 129 == 1;
            while i < 24 {
                words[i] = if visible { colliders[first + basis + i - 6] } else { 0 };
                i += 1;
            }
            unsafe { write_dseg_page(3, saved) };
            live_pose::world_words(pose.as_array(), words, 6, 0);
            let old = resident.as_array();
            let next = pose.as_array();
            let mut changed = false;
            i = cache[slot];
            let end = cache[slot + 1];
            while i < end {
                let memory = unsafe { GpuMemory::from_sectors(cache[i], 1) };
                unsafe { memory.read_words(0, old, 24) };
                let mut word = 0u16;
                while word < 24 && old[word] == next[word] {
                    word += 1;
                }
                if word != 24 {
                    unsafe { (*part).write_resident_world_position(memory, next) };
                    changed = true;
                }
                i += 1;
            }
            updates += changed as u16;
            dirty[object >> 4] &= !bit;
        }
        slot += 1;
    }
    updates
}

fn find_worlds(second: bool, first: u16, end: u16, mut worlds: Array<u16>) -> u16 {
    let sector = race_prop_sector(second);
    let code = unsafe { GpuMemory::from_sectors(sector, PROP_COMMAND_SECTORS) };
    let record: Buf<u16, 16> = Buf::new([0; 16]);
    let mut at = first;
    let mut found = 0u16;
    while at < end {
        let mut count = end - at;
        if count > 8 {
            count = 8;
        }
        unsafe { code.read_words(at * 2, record.as_array(), count * 2) };
        let mut word = 0u16;
        while word < count * 2 {
            let lo = record[word];
            let hi = record[word + 1];
            // DMA_LOCAL of one World sector to local qword 80.
            if hi >> 12 == 1 && lo & 1023 == 644 {
                let push = ((hi & 4095) << 4) | (lo >> 12);
                let base = sector + PROP_COMMAND_SECTORS;
                if push < base || push - base >= PROP_PUSH_SECTORS {
                    halt(0x7e23);
                }
                if found == 0 || worlds[found - 1] != push {
                    if found == 8 {
                        halt(0x7e23);
                    }
                    worlds[found] = push;
                    found += 1;
                }
            }
            word += 2;
        }
        at += count;
    }
    if found == 0 {
        halt(0x7e24);
    }
    found
}
