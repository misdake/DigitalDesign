//! A route-indexed command ring over resident, independently posed opaque props.
use crate::dsl_rt::*;
mod boot_resources;
mod gpu_api;
mod gpu_window;
use boot_resources::*;
use gpu_api::*;
use gpu_window::gpu_window_asset_read;

const POSE_ROW: u16 = 26;

pub struct RaceProps {
    part: PreparedDrawsPtr,
    offsets: Ptr,
    first: u16,
    count: u16,
    commands: Buf<u16, 3>,
    segments: u16,
    mock_worlds: Buf<u16, 8>,
    mock_world_count: u16,
    moved: bool,
}

pub fn backing() -> PreparedMemory {
    let start = race_prop_sector();
    let codes = unsafe { GpuMemory::from_sectors(start, PROP_COMMAND_SECTORS) };
    let push = unsafe { GpuMemory::from_sectors(start + PROP_COMMAND_SECTORS, PROP_PUSH_SECTORS) };
    PreparedMemory::new(codes, push)
}

impl RaceProps {
    pub fn empty() -> Self {
        Self {
            part: PreparedDrawsPtr::unbound(),
            offsets: Ptr::from_addr(0),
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
        result.offsets = malloc(RACE_PROP_COUNT + 1);
        let mut offsets = unsafe { result.offsets.as_u16_array() };
        let bounds: Buf<u16, 26> = Buf::new([0; 26]);
        let pose = bounds.as_array();
        let world = Transform::new(Pose::identity());
        let mut material = Material::new(MaterialDesc::diffuse(Rgba8::white()));
        material.set_unlit(true);
        let world_ptr = world.ptr();
        let material_ptr = material.ptr();
        let state = RenderState::new(
            RenderStateDesc::opaque(Lighting::ambient(fix32::one()))
                .with_depth(DepthFunc::LessEqual, true)
                .with_filter(TextureFilter::Trilinear),
        );
        let mut recorder = part.record();
        recorder.share_state();
        recorder.set_state(state.ptr());
        let mut view = TextureView::from_native(race_prop_atlas(), TextureAddressMode::ClampToEdge);
        view.set_atlas_grid(PROP_ATLAS_GRID);
        let draws = PROP_RING_DRAWS.as_array();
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
            offsets[prop] = recorder.mark_slice();
            let mut at = pose[24u16];
            let end = at + pose[25u16] * 4;
            while at < end {
                let mesh = Mesh::from_native(PROP_MESH.subset(draws[at], draws[at + 1]));
                let rg = draws[at + 2];
                let b = draws[at + 3];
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
        offsets[RACE_PROP_COUNT] = recorder.mark_slice();
        recorder.finish_with_shared_setup();
        if offsets[RACE_PROP_COUNT] > PROP_COMMAND_SECTORS * 32 {
            halt(0x7e21);
        }
        result.mock_world_count = find_worlds(
            offsets[PROP_MOCK_SLOT],
            offsets[PROP_MOCK_SLOT + 1],
            result.mock_worlds.as_array(),
        );
        result
    }

    pub fn select(&mut self, segment: u16) {
        let mut first = 0u16;
        let mut count = RACE_PROP_COUNT;
        if segment < RING_SEGMENT_COUNT {
            first = PROP_RING_SPANS[segment * 2];
            count = PROP_RING_SPANS[segment * 2 + 1];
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

    pub fn link(&self, cb: &mut CommandBuffer) {
        if self.segments != 0 {
            cb.link_prepared_range_with_state(self.part, self.commands[0u16], self.commands[1u16]);
        }
        if self.segments == 2 {
            cb.link_prepared_range(self.part, 0, self.commands[2u16]);
        }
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

fn find_worlds(first: u16, end: u16, mut worlds: Array<u16>) -> u16 {
    let sector = race_prop_sector();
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
