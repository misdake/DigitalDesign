//! Immutable light atlases and ordered geometry feed the native draw path.
use crate::dsl_rt::*;
mod boot_resources;
mod gpu_api;
mod gpu_window;
mod render_settings;
mod static_buffer;
use boot_resources::*;
use gpu_api::*;
use gpu_window::gpu_window_asset_read;
use render_settings::*;
use static_buffer::StaticBuffer;

#[static_buffer]
const EFFECT_WORLDS: StaticBuffer = StaticBuffer::new(
    if FX_WORLD_COUNT == 0 {
        128
    } else {
        FX_WORLD_COUNT as usize * 128
    },
    128,
);

pub struct Effects {
    transform: Transform,
    state: RenderState,
    groups: Array<u16>,
    first: u16,
    count: u16,
    next: u16,
}

impl Effects {
    pub fn new() -> Self {
        let transform = Transform::new(Pose::identity());
        let state = RenderState::new(
            RenderStateDesc::transparent(Lighting::ambient(fix32::one()))
                .with_depth(EFFECT_DEPTH, EFFECT_DEPTH_WRITE)
                .with_blend(EFFECT_BLEND)
                .with_filter(TextureFilter::Bilinear),
        );
        if FX_WORLD_COUNT != 0 {
            unsafe {
                prepare_unlit_worlds(
                    GpuMemory::from_buffer(EFFECT_WORLDS),
                    &transform,
                    state.ptr(),
                    effect_materials(),
                    effect_world_keys(),
                    effect_world_words(),
                );
            }
        }
        let groups = if FX_ENABLED != 0 {
            malloc(192)
        } else {
            Ptr::from_addr(0)
        };
        Self {
            transform,
            state,
            groups: unsafe { groups.as_u16_array() },
            first: 0,
            count: 0,
            next: 0,
        }
    }

    pub fn prepare(&mut self, frame: u16) {
        if FX_ENABLED == 0 {
            return;
        }
        self.next = 0;
        let sample = frame / FX_SAMPLE_STRIDE;
        let header: Buf<u16, 2> = Buf::new([0; 2]);
        let index = header.as_array();
        if !gpu_window_asset_read(index, FX_INDEX.first_sector, sample * 2, 2) {
            halt(0x7d10);
        }
        self.first = index[0u16];
        self.count = index[1u16];
        if self.count > 64
            || self.first > FX_MESH.meshlet_count
            || self.count > FX_MESH.meshlet_count - self.first
        {
            halt(0x7d20);
        }
        if self.count != 0
            && !gpu_window_asset_read(
                self.groups,
                FX_GROUPS.first_sector,
                self.first * 3,
                self.count * 3,
            )
        {
            halt(0x7d21);
        }
    }

    pub fn mesh_desc(&self) -> MeshDesc {
        FX_MESH.subset(self.first, self.count)
    }

    pub fn record_until(&mut self, pass: &mut Pass, depth: fix32, mesh: MeshPtr) -> bool {
        if FX_ENABLED == 0 {
            return false;
        }
        let first = self.next;
        while self.next < self.count {
            let at = self.next * 2;
            let z = fix32::from_words(self.groups[at], self.groups[at + 1]);
            if z < depth {
                break;
            }
            self.next += 1;
        }
        if self.next == first {
            return false;
        }
        pass.set_state(self.state.ptr());
        // The depth scan leaves a contiguous run of immutable linked bindings.
        let groups = self.groups;
        let offset = self.count * 2 + first;
        let bindings = unsafe { groups.as_ptr().add(offset as i16).as_u16_array() };
        let span = mesh.slice(first, self.next - first);
        let transform = self.transform.ptr();
        let materials = effect_materials();
        unsafe {
            if self.count < FX_WORLD_MIN_GROUPS {
                pass.draw_unlit_meshlets(transform, span, materials, bindings);
            } else {
                pass.draw_unlit_meshlets_with_worlds(
                    transform,
                    span,
                    materials,
                    bindings,
                    &UnlitWorlds {
                        memory: GpuMemory::from_buffer(EFFECT_WORLDS),
                        keys: effect_world_keys(),
                        words: effect_world_words(),
                        material_count: FX_ATLAS_COUNT,
                    },
                );
            }
        }
        true
    }
}
