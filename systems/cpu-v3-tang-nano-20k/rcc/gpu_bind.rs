//! Canonical CPU snapshots and native binding; no scene math or object handles.
use crate::dsl_rt::*;
mod gpu_packet;
use gpu_packet::*;
mod gpu_scene_math;
use gpu_scene_math::*;

// Target and UI are reset at pass start. World and View can survive it.
// Invalidate only cached bindings that alias an explicit scratch DMA.
fn gpu_bind_scratch_written(slot: u16, first: u16, slots: u16) {
    let mut c = gpu_record_data(slot);
    if gpu_record_overlap(first, slots, GPU_PACKET_WORLD_LOCAL, 4) {
        c[GPU_RECORD_VALID] &= 65535 ^ 4;
        c[GPU_RECORD_INSTANCE_WORD] = 0;
    }
    if gpu_record_overlap(first, slots, GPU_PACKET_VIEW_LOCAL, 4) {
        c[GPU_CB_VIEW_WORD] = 0;
    }
}

// Private CPU-owned canonical spans. Forward stores retain overlap order.
fn gpu_bind_copy(c: Array<u16>, dst: u16, data: Array<u16>, src: u16, words: u16) {
    let mut to = c.as_ptr().add(dst as i16);
    let mut from = data.as_ptr().add(src as i16);
    let mut left = words;
    // A forward-overlapping destination observes the earlier scalar writes.
    // Other CPU-owned spans can copy eight raw words at a time.
    if to.addr() <= from.addr() || to.addr() - from.addr() >= words {
        while left >= 8 {
            vec4::export(vec4::import(from), to);
            to = to.add(8);
            from = from.add(8);
            left -= 8;
        }
        if left >= 4 {
            let a = unsafe { from.as_u16_array() };
            let b = unsafe { to.as_u16_array() };
            vec2::store_words(b, 0, vec2::load_words(a, 0));
            from = from.add(4);
            to = to.add(4);
            left -= 4;
        }
    }
    while left != 0 {
        unsafe {
            to.write(0, from.read(0));
        }
        to = to.add(1);
        from = from.add(1);
        left -= 1;
    }
}
fn gpu_bind_world_prepare(model: Array<u16>, native: Array<u16>, template: bool) {
    // Assemble two 64-byte sections from tightly packed source matrices.
    // Transform padding never becomes a GPU coefficient or material value.
    let source = model.as_ptr();
    let world = native.as_ptr().add(GPU_SCRATCH_INSTANCE as i16);
    vec4::export(vec4::import(source), world);
    vec4::export(vec4::import(source.add(8)), world.add(8));
    vec4::export(vec4::import(source.add(16)), world.add(16));
    unsafe {
        world.write(24, 0);
        world.write(25, 1);
    }
    if !template {
        vec4::export(vec4::import(source.add(24)), world.add(32));
        vec4::export(vec4::import(source.add(32)), world.add(40));
        unsafe {
            world.write(48, source.read(40));
            world.write(49, source.read(41));
        }
    }
}

fn gpu_bind_equal(c: Array<u16>, dst: u16, data: Array<u16>, src: u16, words: u16) -> bool {
    let mut a = c.as_ptr().add(dst as i16);
    let mut b = data.as_ptr().add(src as i16);
    let mut left = words;
    while left >= 8 {
        let equal = unsafe {
            a.read(0) == b.read(0)
                && a.read(1) == b.read(1)
                && a.read(2) == b.read(2)
                && a.read(3) == b.read(3)
                && a.read(4) == b.read(4)
                && a.read(5) == b.read(5)
                && a.read(6) == b.read(6)
                && a.read(7) == b.read(7)
        };
        if !equal {
            return false;
        }
        a = a.add(8);
        b = b.add(8);
        left -= 8;
    }
    while left != 0 {
        let equal = unsafe { a.read(0) == b.read(0) };
        if !equal {
            return false;
        }
        a = a.add(1);
        b = b.add(1);
        left -= 1;
    }
    true
}
fn gpu_bind_desired(slot: u16, camera: bool, data: Array<u16>) -> bool {
    if slot >= GPU_RECORD_COUNT {
        return false;
    }
    let mut c = gpu_record_data(slot);
    if c[GPU_RECORD_PHASE] != RecordPhase::PassOpen as u16 {
        return false;
    }
    if camera {
        if c[GPU_RECORD_VALID] & 8 == 0
            || !gpu_bind_equal(c, GPU_CB_CAMERA_REVISION, data, GPU_CAMERA_REVISION, 4)
        {
            gpu_bind_copy(c, GPU_CB_CAMERA, data, 0, 32);
            gpu_bind_copy(c, GPU_CB_CAMERA_REVISION, data, GPU_CAMERA_REVISION, 4);
            c[GPU_RECORD_VALID] =
                (c[GPU_RECORD_VALID] | GPU_BIND_SCENE_DIRTY | GPU_BIND_VIEW_DIRTY)
                    & (65535 ^ GPU_BIND_LIGHT_VALID);
        } else if !gpu_bind_equal(c, GPU_CB_CAMERA + GPU_CAMERA_FAR, data, GPU_CAMERA_FAR, 6) {
            // Far/rays can change without changing the View-matrix revision.
            gpu_bind_copy(c, GPU_CB_CAMERA + GPU_CAMERA_FAR, data, GPU_CAMERA_FAR, 6);
            c[GPU_RECORD_VALID] |= GPU_BIND_SCENE_DIRTY;
        }
        c[GPU_RECORD_VALID] |= 8;
    } else {
        if c[GPU_RECORD_VALID] & 16 == 0
            || !gpu_bind_equal(c, GPU_CB_STATE, data, 0, GPU_STATE_CONTROL)
        {
            // The snapshot itself is the dependency key; only changing its
            // light direction invalidates the already encoded direction.
            if c[GPU_RECORD_VALID] & 16 == 0 || !gpu_bind_equal(c, GPU_CB_STATE, data, 0, 6) {
                c[GPU_RECORD_VALID] &= 65535 ^ GPU_BIND_LIGHT_VALID;
            }
            c[GPU_RECORD_VALID] |= GPU_BIND_SCENE_DIRTY;
        }
        gpu_bind_copy(c, GPU_CB_STATE, data, 0, 16);
        c[GPU_RECORD_VALID] |= 16;
    }
    true
}
fn gpu_bind_view_changed(slot: u16) -> bool {
    let c = gpu_record_data(slot);
    c[GPU_CB_VIEW_WORD] == 0 || c[GPU_RECORD_VALID] & GPU_BIND_VIEW_DIRTY != 0
}
// Direction quantization belongs to the view, not to each model or material.
fn gpu_bind_prepare_scene(slot: u16, native: Array<u16>) -> bool {
    let c = gpu_record_data(slot);
    let desired = unsafe { c.as_ptr().add(GPU_CB_CAMERA as i16).as_u16_array() };
    if c[GPU_RECORD_VALID] & GPU_BIND_LIGHT_VALID != 0 {
        gpu_bind_copy(native, 2, c, GPU_CB_GLOBAL + 2, 3);
    } else {
        let state = unsafe { c.as_ptr().add(GPU_CB_STATE as i16).as_u16_array() };
        if !gpu_scene_encode_view_light(desired, state, native) {
            return false;
        }
    }
    gpu_bind_copy(native, 12, c, GPU_CB_GLOBAL + 12, 4);
    gpu_scene_pass_fields(desired, native);
    true
}
fn gpu_bind_scene_current(slot: u16) -> bool {
    let valid = gpu_record_data(slot)[GPU_RECORD_VALID];
    valid & (1 | GPU_BIND_SCENE_DIRTY) == 1
}
// Seven caller-local words: changes, borrowed Transform pointer, View/Scene offset,
// World offset, push end, command words and DRAW mode (zero for scene-only).
// Full View and its Scene tail are one mutually exclusive upload decision.
const GPU_BIND_PLAN_VIEW: u16 = 16;
const GPU_BIND_PLAN_MATERIAL: u16 = 32;
const GPU_BIND_PLAN_RESPONSE: u16 = 64;
const GPU_BIND_PLAN_TEMPLATE: u16 = 128;
const GPU_BIND_TEMPLATE_VALID: u16 = 1024;
const GPU_BIND_TEMPLATE_MODE: u16 = 4;
const GPU_BIND_TEMPLATE_READY: u16 = 7 | GPU_BIND_RESPONSE_VALID | GPU_BIND_TEMPLATE_VALID;
fn gpu_bind_plan_fields(
    slot: u16,
    native: Array<u16>,
    model: Array<u16>,
    mut plan: Array<u16>,
    scene_only: bool,
) -> bool {
    if slot >= GPU_RECORD_COUNT {
        return false;
    }
    let c = gpu_record_data(slot);
    if c[GPU_RECORD_PHASE] != RecordPhase::PassOpen as u16 {
        return false;
    }
    let part = c[GPU_GROUP_RECORDING] != 0;
    let valid = c[GPU_RECORD_VALID];
    let mode = native[GPU_SCRATCH_WORLD_MODE];
    let world = mode & 3;
    #[cfg(gpu_debug)]
    {
        let base = mode & (65535 ^ GPU_DRAW_ENTRY_MASK);
        if !scene_only && base != 1 && base != 3 && mode != 1 | GPU_BIND_TEMPLATE_MODE {
            return false;
        }
    }
    let mut changes: u16 = 0;
    if !part && (valid & 1 == 0 || valid & GPU_BIND_SCENE_DIRTY != 0) {
        changes |= 1;
    }
    if !scene_only {
        let template = mode & GPU_BIND_TEMPLATE_MODE != 0;
        if template {
            changes |= GPU_BIND_PLAN_TEMPLATE;
        }
        // The material template fixes every raster/response word except the
        // texture sector, sampler and raster control. A preceding complete
        // template binding is the proof for comparing just those inputs.
        let fast =
            template && valid & (6 | GPU_BIND_TEMPLATE_VALID) == (6 | GPU_BIND_TEMPLATE_VALID);
        let raster_changed = if fast {
            c[GPU_CB_RENDER] != native[GPU_SCRATCH_RENDER]
                || c[GPU_CB_RENDER + 1] != native[GPU_SCRATCH_RENDER + 1]
                || c[GPU_CB_RENDER + 4] != native[GPU_SCRATCH_RENDER + 4]
        } else {
            valid & 2 == 0
                || !gpu_bind_equal(c, GPU_CB_RENDER, native, GPU_SCRATCH_RENDER, 8)
                || !gpu_bind_equal(c, GPU_CB_RENDER + 10, native, GPU_SCRATCH_RENDER + 10, 2)
        };
        if raster_changed {
            changes |= 2;
        }
        let material_changed = raster_changed
            || c[GPU_CB_RENDER + 8] != native[GPU_SCRATCH_RENDER + 8]
            || c[GPU_CB_RENDER + 9] != native[GPU_SCRATCH_RENDER + 9];
        let response_changed = !fast
            && (valid & 4 == 0
                || c[GPU_CB_RESPONSE] != native[GPU_SCRATCH_INSTANCE + 26]
                || c[GPU_CB_RESPONSE + 1] != native[GPU_SCRATCH_INSTANCE + 27]
                || c[GPU_CB_RESPONSE + 2] != native[GPU_SCRATCH_INSTANCE + 28]
                || c[GPU_CB_RESPONSE + 3] != native[GPU_SCRATCH_INSTANCE + 29]);
        if material_changed {
            changes |= GPU_BIND_PLAN_MATERIAL;
        }
        if response_changed {
            changes |= GPU_BIND_PLAN_RESPONSE;
        }
        // Geometry writes live CP response registers. A Billboard skips that
        // update; an ordinary draw must drain before installing unknown/new data.
        if native[GPU_SCRATCH_BILLBOARD] == 0
            && (valid & GPU_BIND_RESPONSE_VALID == 0 || response_changed)
        {
            changes |= 8;
        }
        if material_changed
            || response_changed
            || !gpu_bind_equal(c, GPU_CB_MODEL_REVISION, model, GPU_MODEL_REVISION, 4)
        {
            changes |= 4;
        }
    }
    let shared = c[GPU_GROUP_SHARED_STATE] & 3;
    if !scene_only && part && shared != 0 {
        if shared == GPU_GROUP_SHARE_RESPONSE && (world != 1 || native[GPU_SCRATCH_BILLBOARD] != 0)
        {
            return false;
        }
        if c[GPU_GROUP_SHARED_STATE] & 4 != 0
            && (!gpu_bind_equal(c, GPU_CB_RENDER, native, GPU_SCRATCH_RENDER, 8)
                || !gpu_bind_equal(c, GPU_CB_RENDER + 10, native, GPU_SCRATCH_RENDER + 10, 2)
                || (shared == GPU_GROUP_SHARE_RESPONSE
                    && !gpu_bind_equal(c, GPU_CB_RESPONSE, native, GPU_SCRATCH_INSTANCE + 26, 4)))
        {
            return false;
        }
        // Entry requires this CP state; every marked range still uploads World.
        changes &= 65535 ^ 2;
        if shared == GPU_GROUP_SHARE_RESPONSE {
            changes &= 65535 ^ 8;
        }
    }
    plan[GPU_BIND_PLAN_MODEL] = 0;
    plan[GPU_BIND_PLAN_VIEW_OFFSET] = 0;
    plan[GPU_BIND_PLAN_WORLD_OFFSET] = 0;
    plan[GPU_BIND_PLAN_DRAW_FLAGS] = 0;
    if !scene_only {
        plan[GPU_BIND_PLAN_MODEL] = model.as_ptr().addr();
        // Entry is a draw field. It never changes the binding residency proof.
        plan[GPU_BIND_PLAN_DRAW_FLAGS] = if mode & GPU_BIND_TEMPLATE_MODE != 0 {
            gpu_unlit_flags()
        } else {
            (world << 1) | (mode & GPU_DRAW_ENTRY_MASK)
        };
    }
    let mut end = c[GPU_RECORD_PUSH_USED];
    let capacity = c[GPU_RECORD_PUSH_CAPACITY];
    let mut commands: u16 = 0;
    // Shading configuration changes retain the whole-pipeline drain boundary.
    if changes & 11 != 0 {
        commands += 2;
    }
    if !part && gpu_bind_view_changed(slot) {
        changes |= GPU_BIND_PLAN_VIEW;
    }
    if changes & (GPU_BIND_PLAN_VIEW | 1) != 0 {
        let mut words: u16 = 16;
        if changes & GPU_BIND_PLAN_VIEW != 0 {
            words = 64;
        }
        let at = gpu_record_align_push(end, words, words, capacity);
        if at == 65535 {
            return false;
        }
        plan[GPU_BIND_PLAN_VIEW_OFFSET] = at;
        end = at + words;
        commands += 2;
    }
    if changes & 4 != 0 {
        let at = gpu_record_align_push(end, 64, 64, capacity);
        if at == 65535 {
            return false;
        }
        plan[GPU_BIND_PLAN_WORLD_OFFSET] = at;
        end = at + 64;
        commands += 2;
    } else if !scene_only {
        if c[GPU_RECORD_INSTANCE_WORD] == 0 {
            return false;
        }
        plan[GPU_BIND_PLAN_WORLD_OFFSET] = c[GPU_RECORD_INSTANCE_WORD] - 1;
    }
    if changes & (GPU_BIND_PLAN_VIEW | 5) != 0 {
        commands += 2;
    }
    if changes & 1 != 0 {
        commands += 2;
    }
    if changes & 2 != 0 {
        commands += 2;
    }
    plan[GPU_BIND_PLAN_CHANGES] = changes;
    plan[GPU_BIND_PLAN_PUSH_END] = end;
    plan[GPU_BIND_PLAN_CODE_WORDS] = commands;
    true
}
fn gpu_bind_plan_scene(slot: u16, mut native: Array<u16>, plan: Array<u16>) -> bool {
    if !gpu_bind_prepare_scene(slot, native) {
        return false;
    }
    native[GPU_SCRATCH_WORLD_MODE] = 1;
    gpu_bind_plan_fields(slot, native, native, plan, true)
}

fn gpu_bind_plan(slot: u16, native: Array<u16>, model: Array<u16>, plan: Array<u16>) -> bool {
    gpu_bind_plan_fields(slot, native, model, plan, false)
}
// One encoder serves ordinary draws, prepared recording and scene-only replay.
fn gpu_bind_code(slot: u16, plan: Array<u16>, mut code: Array<u16>) -> u16 {
    let c = gpu_record_data(slot);
    let changes = plan[GPU_BIND_PLAN_CHANGES];
    let mut at: u16 = 0;
    if changes & 11 != 0 {
        code[at] = 3;
        code[at + 1] = 0x4000;
        at += 2;
    }
    if changes & (GPU_BIND_PLAN_VIEW | 1) != 0 {
        let mut local: u16 = GPU_PACKET_SCENE_LOCAL;
        let mut size: u16 = 0;
        if changes & GPU_BIND_PLAN_VIEW != 0 {
            local = GPU_PACKET_VIEW_LOCAL;
            size = 2;
        }
        gpu_packet_dma(code, at, c, plan[GPU_BIND_PLAN_VIEW_OFFSET], local, size);
        at += 2;
    }
    if changes & 4 != 0 {
        gpu_packet_dma(
            code,
            at,
            c,
            plan[GPU_BIND_PLAN_WORLD_OFFSET],
            GPU_PACKET_WORLD_LOCAL,
            GPU_PACKET_SECTOR_SIZE,
        );
        at += 2;
    }
    if changes & (GPU_BIND_PLAN_VIEW | 5) != 0 {
        code[at] = 1;
        code[at + 1] = 0x4000;
        at += 2;
    }
    if changes & 1 != 0 {
        code[at] = 128 | GPU_PACKET_SCENE_LOCAL;
        code[at + 1] = 0x5000;
        at += 2;
    }
    if changes & 2 != 0 {
        code[at] = 128 | GPU_PACKET_MATERIAL_LOCAL;
        code[at + 1] = 0x6000;
        at += 2;
    }
    at
}
fn gpu_bind_payload(slot: u16, native: Array<u16>, plan: Array<u16>) -> bool {
    let mut c = gpu_record_data(slot);
    let changes = plan[GPU_BIND_PLAN_CHANGES];
    if changes & (GPU_BIND_PLAN_VIEW | 1) != 0 {
        let mut source = native;
        let mut words: u16 = 16;
        if changes & GPU_BIND_PLAN_VIEW != 0 {
            let desired = unsafe { c.as_ptr().add(GPU_CB_CAMERA as i16).as_u16_array() };
            gpu_scene_view_prepare(desired, native);
            source = unsafe { native.as_ptr().add(GPU_SCRATCH_VIEW as i16).as_u16_array() };
            words = 64;
        }
        if !gpu_window_write_words(
            c[GPU_RECORD_PUSH_BASE],
            plan[GPU_BIND_PLAN_VIEW_OFFSET],
            source,
            words,
        ) {
            c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
            return false;
        }
    }
    if changes & 4 != 0 {
        let model = unsafe { Ptr::from_addr(plan[GPU_BIND_PLAN_MODEL]).as_u16_array() };
        let template = changes & GPU_BIND_PLAN_TEMPLATE != 0;
        if !template || GPU_NATIVE_TEMPLATE_READY[0u16] != GPU_NATIVE_TEMPLATE_WORLD {
            gpu_bind_world_prepare(model, native, template);
            if template {
                GPU_NATIVE_TEMPLATE_READY[0u16] = GPU_NATIVE_TEMPLATE_WORLD;
            }
        }
        let instance = native.as_ptr().add(GPU_SCRATCH_INSTANCE as i16);
        let sector = c[GPU_RECORD_PUSH_BASE] + (plan[GPU_BIND_PLAN_WORLD_OFFSET] >> 6);
        if !gpu_window_write_world(sector, instance) {
            c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
            return false;
        }
    }
    true
}
fn gpu_bind_commit(slot: u16, native: Array<u16>, plan: Array<u16>) {
    let mut c = gpu_record_data(slot);
    let changes = plan[GPU_BIND_PLAN_CHANGES];
    if c[GPU_GROUP_RECORDING] != 0 && c[GPU_GROUP_SHARED_STATE] != 0 {
        c[GPU_GROUP_SHARED_STATE] |= 4;
        c[GPU_RECORD_VALID] |= 2;
    }
    if changes & 1 != 0 {
        gpu_bind_copy(c, GPU_CB_GLOBAL, native, 0, 16);
        c[GPU_RECORD_GLOBAL_WORD] = if changes & GPU_BIND_PLAN_VIEW != 0 {
            plan[GPU_BIND_PLAN_VIEW_OFFSET] + 49
        } else {
            plan[GPU_BIND_PLAN_VIEW_OFFSET] + 1
        };
        c[GPU_RECORD_VALID] |= GPU_BIND_LIGHT_VALID;
        c[GPU_RECORD_GLOBAL_BLOCKS] += 1;
        c[GPU_RECORD_VALID] &= 65535 ^ GPU_BIND_SCENE_DIRTY;
    }
    if changes & GPU_BIND_PLAN_MATERIAL != 0 {
        gpu_bind_copy(c, GPU_CB_RENDER, native, GPU_SCRATCH_RENDER, 12);
    }
    if changes & GPU_BIND_PLAN_RESPONSE != 0 {
        gpu_bind_copy(c, GPU_CB_RESPONSE, native, GPU_SCRATCH_INSTANCE + 26, 4);
    }
    if changes & 4 != 0 {
        c[GPU_RECORD_INSTANCE_WORD] = plan[GPU_BIND_PLAN_WORLD_OFFSET] + 1;
        c[GPU_RECORD_INSTANCE_BLOCKS] += 1;
        let model = unsafe { Ptr::from_addr(plan[GPU_BIND_PLAN_MODEL]).as_u16_array() };
        gpu_bind_copy(c, GPU_CB_MODEL_REVISION, model, GPU_MODEL_REVISION, 4);
    }
    c[GPU_RECORD_VALID] |= changes & 7;
    if plan[GPU_BIND_PLAN_DRAW_FLAGS] != 0 {
        if changes & GPU_BIND_PLAN_TEMPLATE != 0 {
            c[GPU_RECORD_VALID] |= GPU_BIND_TEMPLATE_VALID;
        } else {
            c[GPU_RECORD_VALID] &= 65535 ^ GPU_BIND_TEMPLATE_VALID;
        }
    }
    if plan[GPU_BIND_PLAN_DRAW_FLAGS] != 0 && changes & 13 != 0 {
        if native[GPU_SCRATCH_BILLBOARD] == 0 {
            c[GPU_RECORD_VALID] |= GPU_BIND_RESPONSE_VALID;
        } else {
            c[GPU_RECORD_VALID] &= 65535 ^ GPU_BIND_RESPONSE_VALID;
        }
    }
    if changes & GPU_BIND_PLAN_VIEW != 0 {
        gpu_bind_copy(c, GPU_CB_GLOBAL + 12, native, 12, 4);
        c[GPU_CB_VIEW_WORD] = plan[GPU_BIND_PLAN_VIEW_OFFSET] + 1;
        c[GPU_CB_VIEW_BLOCKS] += 1;
        c[GPU_RECORD_VALID] &= 65535 ^ GPU_BIND_VIEW_DIRTY;
    }
}
fn gpu_bind_emit(slot: u16, native: Array<u16>, plan: Array<u16>) -> bool {
    let code = unsafe {
        native
            .as_ptr()
            .add(GPU_SCRATCH_COMMAND as i16)
            .as_u16_array()
    };
    if !gpu_bind_payload(slot, native, plan) {
        return false;
    }
    let words = gpu_bind_code(slot, plan, code);
    if !gpu_record_append_reserved(slot, code, words, code, 0, plan[GPU_BIND_PLAN_PUSH_END]) {
        return false;
    }
    gpu_bind_commit(slot, native, plan);
    true
}
fn gpu_bind_install(slot: u16, native: Array<u16>, model: Array<u16>) -> bool {
    let plan: Buf<u16, 7> = Buf::new([0; 7]);
    gpu_bind_plan(slot, native, model, plan.as_array())
        && gpu_record_preflight(
            slot,
            plan[GPU_BIND_PLAN_CODE_WORDS],
            plan[GPU_BIND_PLAN_PUSH_END],
        )
        && gpu_bind_emit(slot, native, plan.as_array())
}
