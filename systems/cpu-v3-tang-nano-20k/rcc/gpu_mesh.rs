//! Trusted native uniform20 packages, with a CPU-expanded immutable directory.
use crate::dsl_rt::*;
mod gpu_bind;
use gpu_bind::*;

#[derive(Copy, Clone)]
pub struct MeshDesc {
    pub directory_sector: u16,
    pub directory_word: u16,
    pub meshlet_count: u16,
    pub storage: GpuMemory,
}
impl MeshDesc {
    /// Select native directory entries before registering an owning Mesh.
    pub const fn subset(self, first: u16, count: u16) -> Self {
        assert!(self.directory_word < 64 && self.meshlet_count <= 5460);
        assert!(first <= self.meshlet_count && count <= self.meshlet_count - first);
        let mut result = self;
        result.meshlet_count = count;
        if count != 0 {
            let word = self.directory_word + first * 2;
            assert!((word >> 6) <= 65535 - self.directory_sector);
            result.directory_sector = self.directory_sector + (word >> 6);
            result.directory_word = word & 63;
        }
        result
    }
}
// Directory descriptors are captured and validated at registration/refresh.
// Vertex/index payload bytes remain external and may change after retirement.
fn gpu_mesh_refresh_directory(mut mesh: Array<u16>) -> bool {
    let total = mesh[GPU_MESH_COUNT];
    let mut owner = Ptr::from_addr(0);
    if total != 0 {
        owner = try_malloc(total * 2);
        if owner.addr() == 0 {
            return false;
        }
    }
    let mut first: u16 = 0;
    while first < total {
        let mut count = total - first;
        if count > 64 {
            count = 64;
        }
        let at = unsafe { owner.add((first * 2) as i16).as_u16_array() };
        if !gpu_window_read_words(
            mesh[GPU_MESH_DIRECTORY],
            mesh[GPU_MESH_DIRECTORY_WORD] + first * 2,
            at,
            count * 2,
        ) || !gpu_mesh_prepare_entries(mesh, at, count)
        {
            free(owner);
            return false;
        }
        first += count;
    }
    let old = mesh[GPU_MESH_DIRECTORY_CACHE];
    mesh[GPU_MESH_DIRECTORY_CACHE] = owner.addr();
    if old != 0 {
        free(Ptr::from_addr(old));
    }
    true
}
fn gpu_mesh_release_directory(mesh: Array<u16>) {
    let owner = mesh[GPU_MESH_DIRECTORY_CACHE];
    if owner != 0 {
        free(Ptr::from_addr(owner));
    }
}
fn gpu_mesh_init(mut out: Array<u16>, desc: MeshDesc) -> bool {
    let memory: GpuMemory = desc.storage;
    let first = memory.first_sector();
    let sectors = memory.sector_count();
    if desc.directory_word >= 64
        || desc.meshlet_count > 5460
        || desc.directory_sector < first
        || desc.directory_sector - first >= sectors
    {
        return false;
    }
    if desc.meshlet_count != 0 {
        let last = (desc.directory_word + desc.meshlet_count * 2 - 1) >> 6;
        if last >= sectors - (desc.directory_sector - first) {
            return false;
        }
    }
    let mut i: u16 = 0;
    while i < 16 {
        out[i] = 0;
        i += 1;
    }
    out[GPU_MESH_DIRECTORY] = desc.directory_sector;
    out[GPU_MESH_DIRECTORY_WORD] = desc.directory_word;
    out[GPU_MESH_COUNT] = desc.meshlet_count;
    out[GPU_MESH_STORAGE] = first;
    out[GPU_MESH_STORAGE_COUNT] = sectors;
    gpu_mesh_refresh_directory(out)
}
fn gpu_mesh_subset(mut out: Array<u16>, source: Array<u16>, first: u16, count: u16) -> bool {
    let available = source[GPU_MESH_COUNT];
    if first > available || count > available - first {
        return false;
    }
    let mut owner = Ptr::from_addr(0);
    if count != 0 {
        owner = try_malloc(count * 2);
        if owner.addr() == 0 {
            return false;
        }
    }
    let entries = unsafe { owner.as_u16_array() };
    let input = unsafe { Ptr::from_addr(source[GPU_MESH_DIRECTORY_CACHE]).as_u16_array() };
    if count != 0 {
        gpu_bind_copy(entries, 0, input, first * 2, count * 2);
    }
    gpu_bind_copy(out, 0, source, 0, 16);
    out[GPU_MESH_COUNT] = count;
    out[GPU_MESH_DIRECTORY_CACHE] = owner.addr();
    if count != 0 {
        let word = source[GPU_MESH_DIRECTORY_WORD] + first * 2;
        out[GPU_MESH_DIRECTORY] = source[GPU_MESH_DIRECTORY] + (word >> 6);
        out[GPU_MESH_DIRECTORY_WORD] = word & 63;
    }
    true
}

fn gpu_mesh_prepare_entries(mesh: Array<u16>, mut entries: Array<u16>, count: u16) -> bool {
    let first = mesh[GPU_MESH_STORAGE];
    let sectors = mesh[GPU_MESH_STORAGE_COUNT];
    let directory = mesh[GPU_MESH_DIRECTORY];
    let directory_sectors = (mesh[GPU_MESH_DIRECTORY_WORD] + mesh[GPU_MESH_COUNT] * 2 + 63) >> 6;
    let mut i: u16 = 0;
    while i < count {
        let record = entries[i * 2];
        let payload = entries[i * 2 + 1];
        if record < first || payload == 0 || payload > 8 {
            return false;
        }
        let offset = record - first;
        if offset >= sectors
            || payload >= sectors - offset
            || gpu_record_overlap(record, payload + 1, directory, directory_sectors)
        {
            return false;
        }
        // Store the immutable DMA command in the CPU directory. Draw ranges
        // patch only its input-page bit. The external directory stays intact.
        entries[i * 2] = (record << 12) | ((payload - 1) << 1);
        entries[i * 2 + 1] = 0x2000 | (record >> 4);
        i += 1;
    }
    true
}
fn gpu_mesh_draw(slot: u16, mesh: Array<u16>, model: Array<u16>, native: Array<u16>) -> bool {
    gpu_mesh_draw_range(slot, mesh, model, native, 0, mesh[GPU_MESH_COUNT])
}
fn gpu_mesh_draw_range(
    slot: u16,
    mesh: Array<u16>,
    model: Array<u16>,
    native: Array<u16>,
    first: u16,
    total: u16,
) -> bool {
    if first > mesh[GPU_MESH_COUNT] || total > mesh[GPU_MESH_COUNT] - first {
        return false;
    }
    if total == 0 {
        return slot < GPU_RECORD_COUNT
            && gpu_record_data(slot)[GPU_RECORD_PHASE] == RecordPhase::PassOpen as u16;
    }
    let entries = unsafe {
        Ptr::from_addr(mesh[GPU_MESH_DIRECTORY_CACHE])
            .add((first * 2) as i16)
            .as_u16_array()
    };
    if slot < 2 && native[GPU_SCRATCH_WORLD_MODE] == (1 | GPU_BIND_TEMPLATE_MODE) {
        let c = gpu_record_data(slot);
        if gpu_mesh_template_ready(c) {
            return gpu_mesh_draw_template(slot, c, native, model, entries, total);
        }
        // A raw draw can leave View and Scene resident but invalidate both
        // raster and World. Restore the complete unlit packet in one prefix.
        let valid = c[GPU_RECORD_VALID];
        if c[GPU_RECORD_PHASE] == RecordPhase::PassOpen as u16
            && c[GPU_GROUP_RECORDING] == 0
            && valid & (7 | GPU_BIND_VIEW_DIRTY | GPU_BIND_SCENE_DIRTY) == 1
            && c[GPU_CB_VIEW_WORD] != 0
        {
            if !gpu_mesh_draw_template(slot, c, native, model, entries, total) {
                return false;
            }
            gpu_bind_copy(c, GPU_CB_RENDER, native, GPU_SCRATCH_RENDER, 12);
            gpu_bind_copy(c, GPU_CB_RESPONSE, native, GPU_SCRATCH_INSTANCE + 26, 4);
            let mut current = c;
            current[GPU_RECORD_VALID] = valid | GPU_BIND_TEMPLATE_READY;
            return true;
        }
    }
    let plan: Buf<u16, 7> = Buf::new([0; 7]);
    if !gpu_bind_plan(slot, native, model, plan.as_array())
        || total > (32768 - plan[GPU_BIND_PLAN_CODE_WORDS] - 6) / 6
    {
        return false;
    }
    // A successful binding plan establishes the slot and pass phase. Reserve
    // the complete mesh range before emitting its first binding or command.
    let mut c = gpu_record_data(slot);
    let tail = if c[GPU_GROUP_RECORDING] == 0 {
        6u16
    } else {
        0u16
    };
    let push_end = plan[GPU_BIND_PLAN_PUSH_END];
    if push_end < c[GPU_RECORD_PUSH_USED]
        || push_end > c[GPU_RECORD_PUSH_CAPACITY]
        || !gpu_record_command_room(c, plan[GPU_BIND_PLAN_CODE_WORDS] + total * 6, tail)
    {
        return false;
    }
    if !gpu_bind_payload(slot, native, plan.as_array())
        || !gpu_mesh_emit(slot, native, plan.as_array(), entries, total)
    {
        return false;
    }
    gpu_bind_commit(slot, native, plan.as_array());
    c[GPU_RECORD_UI_CLEAN] = 0;
    true
}

#[inline]
fn gpu_mesh_template_ready(c: Array<u16>) -> bool {
    c[GPU_RECORD_PHASE] == RecordPhase::PassOpen as u16
        && c[GPU_GROUP_RECORDING] == 0
        && c[GPU_RECORD_VALID]
            & (GPU_BIND_TEMPLATE_READY | GPU_BIND_VIEW_DIRTY | GPU_BIND_SCENE_DIRTY)
            == GPU_BIND_TEMPLATE_READY
        && c[GPU_CB_VIEW_WORD] != 0
}

// A complete unlit template binding keeps View, Scene and response live.
// Reserve once and emit the World prefix and the ordinary mesh stream.
fn gpu_mesh_draw_template(
    slot: u16,
    mut c: Array<u16>,
    native: Array<u16>,
    model: Array<u16>,
    entries: Array<u16>,
    total: u16,
) -> bool {
    let render = GPU_SCRATCH_RENDER;
    let ready = GPU_NATIVE_TEMPLATE_READY[0u16];
    let revision = GPU_MODEL_REVISION;
    let current = GPU_CB_MODEL_REVISION;
    // A raster change includes World. Otherwise a World-only upload shares
    // the first meshlet's data wait. Keep just the prefix length across calls.
    let prefix = if c[GPU_RECORD_VALID] & 2 == 0
        || c[GPU_CB_RENDER] != native[render]
        || c[GPU_CB_RENDER + 1] != native[render + 1]
        || c[GPU_CB_RENDER + 4] != native[render + 4]
    {
        8u16
    } else if ready == GPU_NATIVE_TEMPLATE_POSITION
        || c[GPU_CB_RENDER + 8] != native[render + 8]
        || c[GPU_CB_RENDER + 9] != native[render + 9]
        || (ready != GPU_NATIVE_TEMPLATE_WORLD
            && (c[current] != model[revision]
                || c[current + 1] != model[revision + 1]
                || c[current + 2] != model[revision + 2]
                || c[current + 3] != model[revision + 3]))
    {
        2u16
    } else {
        0u16
    };
    let capacity = c[GPU_RECORD_PUSH_CAPACITY];
    let mut end = c[GPU_RECORD_PUSH_USED];
    if prefix != 0 {
        // The next full 64-word packet starts at the next sector boundary.
        let offset = (end + 63) & 65472;
        if offset > capacity || 64 > capacity - offset {
            return false;
        }
        end = offset + 64;
    } else if c[GPU_RECORD_INSTANCE_WORD] == 0 {
        return false;
    }
    // Validated mesh ranges contain at most 5460 meshlets. Even an
    // eight-word prefix and six-word seal fit in a u16 before the limit check.
    let used = c[GPU_RECORD_COMMAND_USED];
    let capacity_words = c[GPU_RECORD_COMMAND_CAPACITY];
    if end > capacity || used > capacity_words || prefix + total * 6 + 6 > capacity_words - used {
        return false;
    }
    let mut code = unsafe {
        native
            .as_ptr()
            .add(GPU_SCRATCH_COMMAND as i16)
            .as_u16_array()
    };
    if prefix != 0 {
        if ready != GPU_NATIVE_TEMPLATE_WORLD {
            if ready != GPU_NATIVE_TEMPLATE_POSITION {
                gpu_bind_world_prepare(model, native, true);
            }
            GPU_NATIVE_TEMPLATE_READY[0u16] = GPU_NATIVE_TEMPLATE_WORLD;
        }
        let src = native.as_ptr().add(GPU_SCRATCH_INSTANCE as i16);
        let sector = c[GPU_RECORD_PUSH_BASE] + ((end - 64) >> 6);
        if !gpu_window_write_world(sector, src) {
            c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
            return false;
        }
        let mut at = 0u16;
        if prefix == 8 {
            code[0u16] = 3;
            code[1u16] = 0x4000;
            at = 2;
            code[4u16] = 1;
            code[5u16] = 0x4000;
            code[6u16] = 128 | GPU_PACKET_MATERIAL_LOCAL;
            code[7u16] = 0x6000;
        }
        code[at] =
            (sector << 12) | gpu_packet_dma_fields(GPU_PACKET_WORLD_LOCAL, GPU_PACKET_SECTOR_SIZE);
        code[at + 1] = 0x1000 | (sector >> 4);
    }
    if total == 1 {
        if !gpu_window_write_world_meshlet(c[GPU_RECORD_COMMAND_BASE], used, code, prefix, entries)
        {
            c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
            return false;
        }
        c[GPU_RECORD_COMMAND_USED] = used + prefix + 6;
        c[GPU_RECORD_PUSH_USED] = end;
    } else {
        let stream = MeshCommandStream {
            prefix,
            draw: gpu_unlit_flags(),
            push_end: end,
        };
        if !gpu_mesh_stream(slot, code, entries, total, &stream) {
            return false;
        }
    }
    // The prefix records exactly what reached the stream. A raster change
    // always includes World, which carries both tint words.
    if prefix == 8 {
        c[GPU_CB_RENDER] = native[render];
        c[GPU_CB_RENDER + 1] = native[render + 1];
        c[GPU_CB_RENDER + 4] = native[render + 4];
    }
    if prefix != 0 {
        c[GPU_CB_RENDER + 8] = native[render + 8];
        c[GPU_CB_RENDER + 9] = native[render + 9];
        c[GPU_RECORD_INSTANCE_WORD] = end - 63;
        c[GPU_RECORD_INSTANCE_BLOCKS] += 1;
        if ready == GPU_NATIVE_TEMPLATE_POSITION {
            // Borrowed position words have no canonical Transform revision.
            c[current] = 0;
            c[current + 1] = 0;
            c[current + 2] = 0;
            c[current + 3] = 0;
        } else if ready != GPU_NATIVE_TEMPLATE_WORLD {
            c[current] = model[revision];
            c[current + 1] = model[revision + 1];
            c[current + 2] = model[revision + 2];
            c[current + 3] = model[revision + 3];
        }
    }
    c[GPU_RECORD_UI_CLEAN] = 0;
    true
}

// Each linked row supplies two DMA words and two tint words. Reserve a
// fresh World per row, with one raster prefix if the binding changes.
fn gpu_mesh_draw_linked_tints(
    mut c: Array<u16>,
    native: Array<u16>,
    rows: Array<u16>,
    count: u16,
) -> bool {
    let render = GPU_SCRATCH_RENDER;
    let raster = c[GPU_CB_RENDER] != native[render]
        || c[GPU_CB_RENDER + 1] != native[render + 1]
        || c[GPU_CB_RENDER + 4] != native[render + 4];
    let used = c[GPU_RECORD_COMMAND_USED];
    let capacity = c[GPU_RECORD_COMMAND_CAPACITY];
    let words = count * 8 + if raster { 6 } else { 0 };
    let offset = (c[GPU_RECORD_PUSH_USED] + 63) & 65472;
    let limit = c[GPU_RECORD_PUSH_CAPACITY];
    if used > capacity || words + 6 > capacity - used
        || offset > limit || count * 64 > limit - offset
    {
        return false;
    }
    let sector = c[GPU_RECORD_PUSH_BASE] + (offset >> 6);
    if count > 256 - (sector & 255) {
        return false;
    }

    let source = native.as_ptr().add(GPU_SCRATCH_INSTANCE as i16);
    if !gpu_window_write_tint_worlds(sector, source, rows, count)
        || !gpu_mesh_write_linked_tint_commands(c, native, rows, sector, count, raster)
    {
        c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
        return false;
    }
    if raster {
        c[GPU_CB_RENDER] = native[render];
        c[GPU_CB_RENDER + 1] = native[render + 1];
        c[GPU_CB_RENDER + 4] = native[render + 4];
    }
    GPU_NATIVE_TEMPLATE_READY[0u16] = GPU_NATIVE_TEMPLATE_WORLD;
    gpu_mesh_commit_positions(c, native, used + words, offset + count * 64, count);
    true
}

fn gpu_mesh_write_linked_tint_commands(
    c: Array<u16>,
    native: Array<u16>,
    rows: Array<u16>,
    sector: u16,
    count: u16,
    raster: bool,
) -> bool {
    let base = c[GPU_RECORD_COMMAND_BASE];
    let used = c[GPU_RECORD_COMMAND_USED];
    let words = count * 8 + if raster { 6 } else { 0 };
    let first = base + (used >> 6);
    let offset = ((first & 255) << 6) | (used & 63);
    if words > 16384 - offset {
        let scratch = unsafe { native.as_ptr().add(GPU_SCRATCH_COMMAND as i16).as_u16_array() };
        gpu_mesh_linked_tint_words(scratch, rows, sector, count, raster);
        return gpu_window_write_commands(base, used, scratch, words);
    }
    let page = first >> 8;
    let saved = read_dseg_page(3);
    if saved != page {
        unsafe { write_dseg_page(3, page) };
        if read_dseg_page(3) != page {
            unsafe { write_dseg_page(3, saved) };
            return false;
        }
    }
    // The source rows were resolved before borrowing the command aperture.
    let code = unsafe { Ptr::from_addr(0xc000 | offset).as_u16_array() };
    gpu_mesh_linked_tint_words(code, rows, sector, count, raster);
    if saved != page {
        unsafe { write_dseg_page(3, saved) };
        return read_dseg_page(3) == saved;
    }
    true
}

fn gpu_mesh_linked_tint_words(
    mut code: Array<u16>,
    rows: Array<u16>,
    mut sector: u16,
    count: u16,
    raster: bool,
) {
    let mut next = 0u16;
    let mut row = 0u16;
    let draw = gpu_unlit_flags();
    // A linked run owns one nonempty preparation. World[30] is
    // sampled by the command processor on every DRAW, even on reuse.
    let next_draw = if GPU_RESIDENT[0u16] != 0 { draw | GPU_DRAW_REUSE } else { draw };
    if raster {
        code[0u16] = 3;
        code[1u16] = 0x4000;
        code[2u16] =
            (sector << 12) | gpu_packet_dma_fields(GPU_PACKET_WORLD_LOCAL, GPU_PACKET_SECTOR_SIZE);
        code[3u16] = 0x1000 | (sector >> 4);
        code[4u16] = 1;
        code[5u16] = 0x4000;
        code[6u16] = 128 | GPU_PACKET_MATERIAL_LOCAL;
        code[7u16] = 0x6000;
        code[8u16] = rows[0u16];
        code[9u16] = rows[1u16];
        code[10u16] = 1;
        code[11u16] = 0x4000;
        code[12u16] = draw;
        code[13u16] = 0x3000;
        next = 14;
        row = 1;
        sector += 1;
    }
    while row < count {
        let first = row * 4;
        code[next] =
            (sector << 12) | gpu_packet_dma_fields(GPU_PACKET_WORLD_LOCAL, GPU_PACKET_SECTOR_SIZE);
        code[next + 1] = 0x1000 | (sector >> 4);
        code[next + 2] = rows[first];
        code[next + 3] = rows[first + 1];
        code[next + 4] = 1;
        code[next + 5] = 0x4000;
        code[next + 6] = if row == 0 { draw } else { next_draw };
        code[next + 7] = 0x3000;
        row += 1;
        sector += 1;
        next += 8;
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
#[repr(u16)]
enum PositionRunResult {
    NoRoom,
    Recorded,
    WriteFailed,
}

fn gpu_mesh_draw_position_run(
    c: Array<u16>,
    native: Array<u16>,
    entry: Array<u16>,
    positions: Array<u16>,
    indices: Ptr,
    count: u16,
) -> PositionRunResult {
    let mut used = c[GPU_RECORD_COMMAND_USED];
    let limit = c[GPU_RECORD_COMMAND_CAPACITY];
    let capacity = c[GPU_RECORD_PUSH_CAPACITY];
    let mut offset = (c[GPU_RECORD_PUSH_USED] + 63) & 65472;
    if used > limit || count * 8 + 6 > limit - used
        || offset > capacity || count * 64 > capacity - offset
    {
        return PositionRunResult::NoRoom;
    }
    let mut i = 0u16;
    while i < count {
        let pose = unsafe { positions.as_ptr().add((i * 24) as i16).as_u16_array() };
        gpu_bind_world_prepare(pose, native, true);
        let mut selected = entry;
        if indices.addr() != 0 {
            let at = unsafe { indices.read(i as i16) };
            selected = unsafe { entry.as_ptr().add((at * 2) as i16).as_u16_array() };
        }
        if !gpu_mesh_write_position(c, native, selected, used, offset) {
            return PositionRunResult::WriteFailed;
        }
        used += 8;
        offset += 64;
        i += 1;
    }
    gpu_mesh_commit_positions(c, native, used, offset, count);
    PositionRunResult::Recorded
}

#[inline]
fn gpu_mesh_write_position(
    mut c: Array<u16>, native: Array<u16>, entry: Array<u16>, used: u16, offset: u16,
) -> bool {
    let source = native.as_ptr().add(GPU_SCRATCH_INSTANCE as i16);
    let sector = c[GPU_RECORD_PUSH_BASE] + (offset >> 6);
    if !gpu_window_write_world(sector, source) {
        c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
        return false;
    }
    let mut code = unsafe {
        native.as_ptr().add(GPU_SCRATCH_COMMAND as i16).as_u16_array()
    };
    code[0u16] =
        (sector << 12) | gpu_packet_dma_fields(GPU_PACKET_WORLD_LOCAL, GPU_PACKET_SECTOR_SIZE);
    code[1u16] = 0x1000 | (sector >> 4);
    if !gpu_window_write_world_meshlet(c[GPU_RECORD_COMMAND_BASE], used, code, 2, entry) {
        c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
        return false;
    }
    true
}

#[inline]
fn gpu_mesh_commit_positions(
    mut c: Array<u16>, native: Array<u16>, used: u16, end: u16, count: u16,
) {
    c[GPU_RECORD_COMMAND_USED] = used;
    c[GPU_RECORD_PUSH_USED] = end;
    c[GPU_CB_RENDER + 8] = native[GPU_SCRATCH_RENDER + 8];
    c[GPU_CB_RENDER + 9] = native[GPU_SCRATCH_RENDER + 9];
    c[GPU_RECORD_INSTANCE_WORD] = end - 63;
    c[GPU_RECORD_INSTANCE_BLOCKS] += count;
    let current = GPU_CB_MODEL_REVISION;
    c[current] = 0;
    c[current + 1] = 0;
    c[current + 2] = 0;
    c[current + 3] = 0;
    c[GPU_RECORD_UI_CLEAN] = 0;
}

// The caller owns a live ordinary pass and a previously published World.
fn gpu_mesh_draw_published_world(
    slot: u16,
    mut c: Array<u16>,
    model: Array<u16>,
    entries: Array<u16>,
    total: u16,
    fields: Array<u16>,
) -> bool {
    let raster = c[GPU_CB_RENDER] != fields[0u16]
        || c[GPU_CB_RENDER + 1] != fields[1u16]
        || c[GPU_CB_RENDER + 4] != fields[2u16];
    let rev = GPU_MODEL_REVISION;
    let current = GPU_CB_MODEL_REVISION;
    let world = raster
        || c[GPU_CB_RENDER + 8] != 65535
        || c[GPU_CB_RENDER + 9] != fields[3u16]
        || c[current] != model[rev]
        || c[current + 1] != model[rev + 1]
        || c[current + 2] != model[rev + 2]
        || c[current + 3] != model[rev + 3];
    if !world && c[GPU_RECORD_INSTANCE_WORD] == 0 {
        return false;
    }
    let prefix = if raster {
        8u16
    } else if world {
        2u16
    } else {
        0u16
    };
    let used = c[GPU_RECORD_COMMAND_USED];
    let cap = c[GPU_RECORD_COMMAND_CAPACITY];
    if used > cap || prefix + total * 6 + 6 > cap - used {
        return false;
    }
    let mut code = unsafe {
        Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520)
            .add(GPU_SCRATCH_COMMAND as i16)
            .as_u16_array()
    };
    if raster {
        code[0u16] = 3;
        code[1u16] = 0x4000;
        code[2u16] = fields[4u16];
        code[3u16] = fields[5u16];
        code[4u16] = 1;
        code[5u16] = 0x4000;
        code[6u16] = 128 | GPU_PACKET_MATERIAL_LOCAL;
        code[7u16] = 0x6000;
    } else if world {
        code[0u16] = fields[4u16];
        code[1u16] = fields[5u16];
    }
    if total == 1 {
        if !gpu_window_write_world_meshlet(c[GPU_RECORD_COMMAND_BASE], used, code, prefix, entries)
        {
            c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
            return false;
        }
        c[GPU_RECORD_COMMAND_USED] = used + prefix + 6;
    } else {
        let stream = MeshCommandStream {
            prefix,
            draw: gpu_unlit_flags(),
            push_end: c[GPU_RECORD_PUSH_USED],
        };
        if !gpu_mesh_stream(slot, code, entries, total, &stream) {
            return false;
        }
    }
    if raster {
        c[GPU_CB_RENDER] = fields[0u16];
        c[GPU_CB_RENDER + 1] = fields[1u16];
        c[GPU_CB_RENDER + 4] = fields[2u16];
    }
    if world {
        c[GPU_CB_RENDER + 8] = 65535;
        c[GPU_CB_RENDER + 9] = fields[3u16];
        // A live World with no offset in this CB's transient push allocation.
        c[GPU_RECORD_INSTANCE_WORD] = 65535;
        c[current] = model[rev];
        c[current + 1] = model[rev + 1];
        c[current + 2] = model[rev + 2];
        c[current + 3] = model[rev + 3];
    }
    c[GPU_RECORD_UI_CLEAN] = 0;
    true
}

// Within one synchronous batch the previous draw established the same
// World matrices, raster state and resource facts. Only the tint can change.
fn gpu_mesh_draw_tinted(mut c: Array<u16>, entry: Array<u16>, rg: u16, ba: u16) -> bool {
    let used = c[GPU_RECORD_COMMAND_USED];
    let cap = c[GPU_RECORD_COMMAND_CAPACITY];
    let render = GPU_CB_RENDER;
    let world = c[render + 8] != rg || c[render + 9] != ba;
    let prefix = if world { 2u16 } else { 0u16 };
    // Reserve the six meshlet words and the six-word seal.
    if used > cap || prefix + 12 > cap - used {
        return false;
    }
    let native = Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520);
    let mut code = unsafe { native.add(GPU_SCRATCH_COMMAND as i16).as_u16_array() };
    if world {
        let capacity = c[GPU_RECORD_PUSH_CAPACITY];
        let offset = (c[GPU_RECORD_PUSH_USED] + 63) & 65472;
        if offset > capacity || 64 > capacity - offset {
            return false;
        }
        let mut instance = unsafe { native.add(GPU_SCRATCH_INSTANCE as i16).as_u16_array() };
        instance[60u16] = rg;
        instance[61u16] = ba;
        let src = instance.as_ptr();
        let sector = c[GPU_RECORD_PUSH_BASE] + (offset >> 6);
        if !gpu_window_write_world(sector, src) {
            c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
            return false;
        }
        code[0u16] =
            (sector << 12) | gpu_packet_dma_fields(GPU_PACKET_WORLD_LOCAL, GPU_PACKET_SECTOR_SIZE);
        code[1u16] = 0x1000 | (sector >> 4);
        if !gpu_window_write_world_meshlet(c[GPU_RECORD_COMMAND_BASE], used, code, prefix, entry) {
            c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
            return false;
        }
        c[render + 8] = rg;
        c[render + 9] = ba;
        c[GPU_RECORD_INSTANCE_WORD] = offset + 1;
        c[GPU_RECORD_INSTANCE_BLOCKS] += 1;
        c[GPU_RECORD_PUSH_USED] = offset + 64;
    } else if c[GPU_RECORD_INSTANCE_WORD] == 0 {
        return false;
    } else if !gpu_window_write_world_meshlet(c[GPU_RECORD_COMMAND_BASE], used, code, 0, entry) {
        c[GPU_RECORD_PHASE] = RecordPhase::Poisoned as u16;
        return false;
    }
    c[GPU_RECORD_COMMAND_USED] = used + prefix + 6;
    c[GPU_RECORD_UI_CLEAN] = 0;
    true
}

fn gpu_mesh_emit(
    slot: u16,
    native: Array<u16>,
    plan: Array<u16>,
    entries: Array<u16>,
    total: u16,
) -> bool {
    let code = unsafe {
        native
            .as_ptr()
            .add(GPU_SCRATCH_COMMAND as i16)
            .as_u16_array()
    };
    let at = gpu_bind_code(slot, plan, code);
    let draw = plan[GPU_BIND_PLAN_DRAW_FLAGS];
    let stream = MeshCommandStream {
        prefix: at,
        draw,
        push_end: plan[GPU_BIND_PLAN_PUSH_END],
    };
    gpu_mesh_stream(slot, code, entries, total, &stream)
}

struct MeshCommandStream {
    prefix: u16,
    draw: u16,
    push_end: u16,
}

// The DMA directory does not contain a vertex count. Inspect the first
// header only until a nonempty DRAW has actually prepared U22. Culling
// is later than World, so a bounds reject still makes the result usable.
fn gpu_mesh_nonempty(entries: Array<u16>, at: u16) -> bool {
    let sector = (entries[at] >> 12) | (entries[at + 1] << 4);
    let header: Buf<u16, 1> = Buf::new([0]);
    gpu_window_read_words(sector, 0, header.as_array(), 1) && header[0u16] & 127 != 0
}

fn gpu_mesh_stream(
    slot: u16,
    mut code: Array<u16>,
    entries: Array<u16>,
    total: u16,
    stream: &MeshCommandStream,
) -> bool {
    let mut at = stream.prefix;
    let mut draw = stream.draw;
    let end = stream.push_end;
    if total == 1 {
        code[at] = entries[0u16];
        code[at + 1] = entries[1u16];
        code[at + 2] = 1;
        code[at + 3] = 0x4000;
        code[at + 4] = draw;
        code[at + 5] = 0x3000;
        return gpu_record_append_reserved(slot, code, at + 6, code, 0, end);
    }
    let entry = draw & GPU_DRAW_ENTRY_MASK;
    let mut pending = GPU_RESIDENT[0u16] != 0 && draw & 2 != 0
        && (entry == 0 || entry == GPU_DRAW_UNLIT || entry == GPU_DRAW_BILLBOARD);
    let mut index: u16 = 0;
    while index < total {
        // Leave two words for the final DRAW after the last batch.
        if at + 8 > GPU_API_STORAGE_CHUNK_WORDS {
            if !gpu_record_append_reserved(slot, code, at, code, 0, end) {
                return false;
            }
            at = 0;
        }
        code[at] = entries[index * 2] | (index & 1);
        code[at + 1] = entries[index * 2 + 1];
        at += 2;
        if index != 0 {
            code[at] = ((index - 1) & 1) | draw;
            if pending && gpu_mesh_nonempty(entries, (index - 1) * 2) {
                draw |= GPU_DRAW_REUSE;
                pending = false;
            }
            code[at + 1] = 0x3000;
            at += 2;
        }
        code[at] = 1;
        code[at + 1] = 0x4000;
        at += 2;
        index += 1;
    }
    code[at] = ((total - 1) & 1) | draw;
    code[at + 1] = 0x3000;
    gpu_record_append_reserved(slot, code, at + 2, code, 0, end)
}
