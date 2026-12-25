#![rcc_resource_library(
    gpu_schema,
    gpu_config,
    gpu_arena,
    gpu_record,
    gpu_unlit,
    gpu_storage,
    gpu_packet,
    gpu_memcpy,
    gpu_bind,
    gpu_mesh,
    gpu_group,
    gpu_execute,
    gpu_present,
    gpu_api_fault,
    gpu_scene_math,
    gpu_source_revision,
    gpu_target,
    gpu_scene_objects,
    gpu_scene_transforms,
    gpu_ui_grid,
    gpu_ui_packet
)]
//! Explicit recording, submission, retirement and prepared scene resources.
use crate::dsl_rt::*;
mod gpu_layout;
use gpu_layout::*;
mod static_assets;
use static_assets::*;
mod static_buffer;
use static_buffer::*;
mod gpu_api_values;
use gpu_api_values::*;
mod gpu_value_constructors;
use gpu_value_constructors::*;
mod gpu_transform_values;
use gpu_transform_values::*;
mod texture_layout;
use texture_layout::*;
mod surface;
use surface::*;
mod gpu_schema;
use gpu_schema::*;
mod gpu_config;
use gpu_config::*;
mod gpu_arena;
use gpu_arena::*;
mod gpu_record;
use gpu_record::*;
mod gpu_unlit;
use gpu_unlit::*;
mod gpu_storage;
use gpu_storage::*;
mod gpu_window;
use gpu_window::{gpu_memory_faulted, gpu_window_asset_read, gpu_window_cached_span};
mod gpu_packet;
use gpu_packet::*;
mod gpu_bind;
mod gpu_memcpy;
use gpu_bind::*;
mod gpu_mesh;
use gpu_mesh::*;
mod gpu_group;
use gpu_group::*;
mod gpu_execute;
use gpu_execute::*;
mod gpu_present;
use gpu_present::*;
mod gpu_api_fault;
use gpu_api_fault::*;
mod gpu_target;
use gpu_target::*;

/// A sealed single-frame target, independent of transform/material preparation.
#[derive(Copy, Clone)]
pub struct TargetBinding {
    slot: u16,
    generation_low: u16,
    generation_high: u16,
}

impl CommandMemory {
    pub const fn allocate(command_bytes: usize, push_bytes: usize) -> Self {
        assert!(command_bytes <= 65536 && push_bytes <= 65536);
        let commands = StaticBuffer::new(command_bytes, 128);
        let push = StaticBuffer::new(push_bytes, 128);
        Self::new(
            GpuMemory::from_buffer(commands),
            GpuMemory::from_buffer(push),
        )
    }
}
impl PreparedMemory {
    pub const fn allocate(command_bytes: usize, push_bytes: usize) -> Self {
        let commands = StaticBuffer::new(command_bytes, 128);
        let push = StaticBuffer::new(push_bytes, 128);
        Self::new(
            GpuMemory::from_buffer(commands),
            GpuMemory::from_buffer(push),
        )
    }
}

/// Application-owned prepared commands and push data. Keep referenced external
/// inputs unchanged and allocated until every consuming CB is retired and discarded.
#[rcc_resource]
pub struct PreparedDraws {
    slot: u16,
}
impl PreparedDraws {
    pub fn new(memory: PreparedMemory) -> Self {
        let slot = gpu_api_object(false, GpuObjectKind::Prepared);
        gpu_api_checked(gpu_group_new(slot, memory), GpuCheck::Prepared);
        Self { slot }
    }
    pub fn ptr(&self) -> PreparedDrawsPtr {
        PreparedDrawsPtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn record(&mut self) -> PreparedPart {
        gpu_api_checked(gpu_group_part_begin(self.slot), GpuCheck::Prepared);
        PreparedPart {
            slot: GPU_PREPARED_RECORD,
        }
    }
}
impl Drop for PreparedDraws {
    fn drop(&mut self) {
        gpu_api_checked(gpu_group_free(self.slot), GpuCheck::Prepared);
    }
}

#[derive(Copy, Clone)]
pub struct PreparedDrawsPtr {
    handle: GpuObjectHandle,
}
impl PreparedDrawsPtr {
    /// An unbound handle for a disabled Prepared path.
    pub const fn unbound() -> Self {
        Self {
            handle: GPU_OBJECT_UNBOUND,
        }
    }
    fn data(self) -> u16 {
        gpu_arena_resolve(self.handle, GpuObjectKind::Prepared)
    }
    pub fn ready(self) -> bool {
        gpu_group_part_ready(self.data())
    }
    /// Update the affine position words in an unlinked Prepared World sector.
    ///
    /// # Safety
    /// The sector holds an unlit World owned exclusively by this part. Preserve
    /// the response, raster state and other packet fields proven at recording.
    pub unsafe fn write_resident_world_position(self, world: GpuMemory, pose: Array<u16>) {
        let data = gpu_arena_data(self.data());
        let base = data[GPU_PREPARED_PUSH];
        let sector = world.first_sector();
        gpu_api_checked(
            data[GPU_PREPARED_STATE] == PreparedState::Ready as u16
                && gpu_group_mutable(data)
                && world.sector_count() == 1
                && sector >= base
                && sector - base < data[GPU_PREPARED_PUSH_CAPACITY] >> 6,
            GpuCheck::Prepared,
        );
        gpu_api_transfer(world, 0, pose, 24, false);
    }
    pub fn invalidate(self) {
        gpu_api_checked(gpu_group_invalidate(self.data()), GpuCheck::Prepared);
    }
    /// Retire and discard ordinary CBs that reference this part first.
    /// A live command list also prevents recording through this reference.
    pub fn record(self) -> PreparedPart {
        gpu_api_checked(gpu_group_part_begin(self.data()), GpuCheck::Prepared);
        PreparedPart {
            slot: GPU_PREPARED_RECORD,
        }
    }
}

/// Runtime allocation from application-reserved external storage. The pool owns
/// its parts; retire and discard referring CBs before freeing parts or the pool.
#[rcc_resource]
pub struct PreparedPool {
    slot: u16,
}
impl PreparedPool {
    pub fn new(memory: GpuMemory) -> Self {
        let slot = gpu_api_object(false, GpuObjectKind::PreparedPool);
        gpu_api_checked(gpu_group_pool_init(slot, memory), GpuCheck::Prepared);
        Self { slot }
    }
    /// Byte requests round up to 128; 65535 requests the full 64-KiB extent.
    pub fn allocate(&mut self, command_bytes: u16, push_bytes: u16) -> PreparedDrawsPtr {
        let slot = gpu_group_pool_allocate(self.slot, command_bytes, push_bytes);
        gpu_api_checked(slot != 0, GpuCheck::Prepared);
        PreparedDrawsPtr {
            handle: gpu_arena_handle(slot),
        }
    }
    pub fn free(&mut self, part: PreparedDrawsPtr) {
        gpu_api_checked(
            gpu_group_pool_free(self.slot, part.data()),
            GpuCheck::Prepared,
        );
    }
}
impl Drop for PreparedPool {
    fn drop(&mut self) {
        gpu_api_checked(gpu_group_pool_drop(self.slot), GpuCheck::Prepared);
    }
}
impl GpuMemory {
    /// Caller owns both the external bytes and the stable low-memory span for
    /// this transfer. Retire/discard recorded readers and retire Display use
    /// before changing their input bytes; no reference locks are maintained.
    pub unsafe fn write_words(self, offset: u16, source: Array<u16>, count: u16) {
        gpu_api_transfer(self, offset, source, count, false);
    }
    /// Caller has acquired CPU ownership of the source and supplies count words
    /// of writable low-memory storage. Each transfer is at most 128 CPU words.
    pub unsafe fn read_words(self, offset: u16, destination: Array<u16>, count: u16) {
        gpu_api_transfer(self, offset, destination, count, true);
    }
    pub const fn from_buffer(buffer: StaticBuffer) -> Self {
        Self {
            first_sector: buffer.first_sector(),
            sector_count: buffer.sector_count(),
        }
    }
    pub const fn from_surface(surface: Rgb565Surface) -> Self {
        Self {
            first_sector: surface.first_sector(),
            sector_count: surface.sector_count(),
        }
    }
    /// The caller preserves the placed external allocation and its access lifetime.
    pub const unsafe fn from_asset(asset: AssetBytes) -> Self {
        assert!(asset.sector_count != 0);
        assert!(asset.sector_count - 1 <= 65535 - asset.first_sector);
        Self {
            first_sector: asset.first_sector,
            sector_count: asset.sector_count,
        }
    }
    /// Caller guarantees real allocation, lifetime, and no illegal aliasing.
    pub unsafe fn from_sectors(first_sector: u16, sector_count: u16) -> Self {
        if !gpu_memory_extent_valid(first_sector, sector_count) {
            gpu_api_fail(GpuFault::MemoryExtent, first_sector, sector_count);
        }
        GpuMemory {
            first_sector: first_sector,
            sector_count: sector_count,
        }
    }
}
fn gpu_api_transfer(memory: GpuMemory, offset: u16, data: Array<u16>, count: u16, read: bool) {
    if count == 0 {
        return;
    }
    let relative = offset >> 6;
    if count > GPU_API_PUSH_CHUNK_WORDS
        || relative >= memory.sector_count
        || ((offset & 63) + count - 1) >> 6 >= memory.sector_count - relative
    {
        gpu_api_fail(GpuFault::MemoryRange, offset, count);
    }
    if !gpu_storage_copy_owned(data, memory.first_sector, offset, count, read) {
        gpu_api_fail(GpuFault::MemoryTransfer, offset, count);
    }
}
impl TextureDesc {
    pub const fn from_memory(memory: GpuMemory, layout: TextureLayout) -> Self {
        debug_assert!(memory.first_sector & 1 == 0);
        debug_assert!(memory.sector_count >= layout.required_sectors());
        Self {
            memory,
            size_log2: layout.size_log2,
            full_mip: layout.full_mip,
            format: layout.format,
        }
    }
    /// Bind immutable placed bytes. Layout validates the complete native footprint.
    pub const unsafe fn from_asset(asset: AssetBytes, layout: TextureLayout) -> Self {
        let required = layout.required_sectors();
        let high = required >> 9;
        let low = (required & 511) << 7;
        debug_assert!(
            asset.byte_len_hi > high || (asset.byte_len_hi == high && asset.byte_len_lo >= low)
        );
        let memory = unsafe { GpuMemory::from_asset(asset) };
        Self::from_memory(memory, layout)
    }
}
impl MeshDesc {
    /// Word offset within the supplied native package, not an absolute address.
    pub const fn from_memory(
        memory: GpuMemory,
        directory_offset_words: u16,
        meshlets: u16,
    ) -> Self {
        debug_assert!(meshlets <= 5460);
        let relative = directory_offset_words >> 6;
        let word = directory_offset_words & 63;
        debug_assert!(relative < memory.sector_count);
        debug_assert!((word + meshlets * 2 + 63) >> 6 <= memory.sector_count - relative);
        Self {
            directory_sector: memory.first_sector + relative,
            directory_word: word,
            meshlet_count: meshlets,
            storage: memory,
        }
    }
    /// Compile-time byte offset supports directories anywhere in a placed package.
    pub const unsafe fn from_asset(
        asset: AssetBytes,
        directory_offset_bytes: usize,
        meshlets: u16,
    ) -> Self {
        let length = ((asset.byte_len_hi as usize) << 16) | asset.byte_len_lo as usize;
        debug_assert!(meshlets <= 5460 && directory_offset_bytes & 1 == 0);
        debug_assert!(directory_offset_bytes < length);
        debug_assert!(directory_offset_bytes + (meshlets as usize) * 4 <= length);
        let memory = unsafe { GpuMemory::from_asset(asset) };
        Self {
            directory_sector: memory.first_sector + (directory_offset_bytes / 128) as u16,
            directory_word: ((directory_offset_bytes % 128) / 2) as u16,
            meshlet_count: meshlets,
            storage: memory,
        }
    }
}
#[derive(Copy, Clone)]
pub struct Rgb565 {
    pub raw: u16,
}
impl Rgb565 {
    pub const fn from_raw(raw: u16) -> Self {
        Rgb565 { raw: raw }
    }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::from_raw((((r as u16) >> 3) << 11) | (((g as u16) >> 2) << 5) | ((b as u16) >> 3))
    }
    pub const fn gray(value: u8) -> Self {
        Self::rgb(value, value, value)
    }
}
#[repr(u16)]
#[derive(Copy, Clone, PartialEq, Eq)]
pub enum LoadOp {
    Load,
    Clear,
}
pub struct ColorLoad {
    pub op: LoadOp,
    pub value: Rgb565,
}
impl ColorLoad {
    pub const fn load() -> Self {
        ColorLoad {
            op: LoadOp::Load,
            value: Rgb565 { raw: 0 },
        }
    }
    pub const fn clear(value: Rgb565) -> Self {
        ColorLoad {
            op: LoadOp::Clear,
            value: value,
        }
    }
}
pub struct DepthLoad {
    pub op: LoadOp,
    pub value: u16,
}
impl DepthLoad {
    pub const fn clear_far() -> Self {
        Self::clear(65535)
    }
    pub const fn load() -> Self {
        DepthLoad {
            op: LoadOp::Load,
            value: 0,
        }
    }
    pub const fn clear(value: u16) -> Self {
        DepthLoad {
            op: LoadOp::Clear,
            value: value,
        }
    }
}

#[rcc_resource]
pub struct Gpu {
    identity: u16,
}
#[rcc_resource]
pub struct CommandBuffer {
    slot: u16,
}
/// An ordered submission table stored directly in CPU-visible SDRAM.
#[rcc_resource]
pub struct CommandList {
    allocation: u16,
}
#[rcc_resource(parent=CommandBuffer)]
pub struct Pass {
    slot: u16,
}
/// A transient prepared recorder with an exclusive recording state.
#[rcc_resource]
pub struct PreparedPart {
    slot: u16,
}
#[rcc_resource]
pub struct ColorBuffer {
    slot: u16,
}
#[rcc_resource]
pub struct DepthBuffer {
    slot: u16,
}
#[rcc_resource]
pub struct Mesh {
    slot: u16,
}
#[rcc_resource]
pub struct Display {
    identity: u16,
}

impl Gpu {
    pub fn init(config: GpuConfig) -> Self {
        if !gpu_config_init(config) {
            gpu_api_fail(GpuFault::Initialization, 0, 0);
        }
        GPU_RESIDENT[0u16] = 0;
        Gpu { identity: 1 }
    }
    /// Install the resident profile before creating any prepared draws.
    ///
    /// # Safety
    /// Requires DRAW reuse hardware and the complete resident_program image.
    /// Do not replace it while using this context. A mesh range must have
    /// homogeneous vertex layout and billboard facing.
    pub unsafe fn install_resident_program(&mut self, program: AssetBytes) {
        gpu_api_checked(program.byte_len_lo == 4096, GpuCheck::GeometryProgram);
        let mut commands = self.command_buffer();
        unsafe { commands.upload_program(0, program); }
        self.submit(commands);
        // An ordinary CommandBuffer drop retires the configured slot. Return
        // this bootstrap recording to the pool just like a completed list.
        let completed = self.wait();
        let slot = completed.slot;
        resource_disarm(completed);
        if !gpu_record_reset(slot) {
            gpu_api_fail(GpuFault::RecorderReset, slot, 0);
        }
        GPU_EXECUTION.taken_slots &= 65535 ^ (1u16 << slot);
        GPU_RESIDENT[0u16] = GPU_DRAW_UNLIT;
    }

    pub fn command_buffer(&mut self) -> CommandBuffer {
        let slot = gpu_config_take_buffer();
        if slot == 65535 {
            gpu_api_fail(GpuFault::CommandBufferUnavailable, 0, 0);
        }
        CommandBuffer { slot: slot }
    }
    pub fn submit(&mut self, buffer: CommandBuffer) {
        let slot = buffer.slot;
        gpu_api_checked(GPU_CB_LISTS[slot * 2] == 0, GpuCheck::Prepared);
        resource_disarm(buffer);
        gpu_api_submit(slot);
    }
    /// Consume and submit the list as an ordered batch.
    pub fn submit_list(&mut self, list: CommandList) {
        let allocation = list.allocation;
        let meta = gpu_api_list_metadata(allocation);
        let count = meta[GPU_LIST_COUNT];
        if meta[GPU_LIST_USED] != count {
            gpu_api_fail(GpuFault::CommandList, meta[GPU_LIST_USED], count);
        }
        resource_disarm(list);
        if !gpu_execute_submit_list(allocation, count) {
            gpu_api_fail(
                GpuFault::SubmissionRejected,
                GPU_EXECUTION.error as u16,
                count,
            );
        }
    }
    /// Replace the 24 Q16.16 position words of a resident World while idle.
    ///
    /// # Safety
    /// `world` owns exactly one World sector referenced by Prepared commands.
    /// Supply its final affine position and preserve every other packet field,
    /// including the response and raster state proven at recording.
    /// Use this with unlit geometry whose normal matrix stays constant.
    pub unsafe fn write_resident_world_position(&mut self, world: GpuMemory, pose: Array<u16>) {
        gpu_api_checked(
            GPU_EXECUTION.phase == ExecutionPhase::Idle && world.sector_count == 1,
            GpuCheck::Prepared,
        );
        gpu_api_transfer(world, 0, pose, 24, false);
    }
    pub fn try_wait(&mut self) -> Option<CommandBuffer> {
        if GPU_EXECUTION.owner == GPU_LIST_OWNER {
            return None;
        }
        let completed = gpu_execute_poll();
        if completed == 65535 {
            gpu_api_fail(
                GpuFault::ExecutionFault,
                GPU_EXECUTION.error as u16,
                GPU_EXECUTION.owner,
            );
        }
        if completed == 0 {
            return None;
        }
        let buffer = CommandBuffer {
            slot: completed - 1,
        };
        Some(buffer)
    }
    pub fn wait(&mut self) -> CommandBuffer {
        if GPU_EXECUTION.phase == ExecutionPhase::Fault {
            gpu_api_fail(
                GpuFault::ExecutionFault,
                GPU_EXECUTION.error as u16,
                GPU_EXECUTION.owner,
            );
        }
        if GPU_EXECUTION.phase != ExecutionPhase::Running || GPU_EXECUTION.owner == GPU_LIST_OWNER {
            gpu_api_fail(
                GpuFault::WaitWithoutSubmission,
                GPU_EXECUTION.phase as u16,
                GPU_EXECUTION.owner,
            );
        }
        let mut completed = gpu_execute_poll();
        while completed == 0 {
            gpu_api_watch_busy();
            completed = gpu_execute_poll();
        }
        if completed == 65535 {
            gpu_api_fail(
                GpuFault::ExecutionFault,
                GPU_EXECUTION.error as u16,
                GPU_EXECUTION.owner,
            );
        }
        CommandBuffer {
            slot: completed - 1,
        }
    }
    /// Reclaim a completed list and make any consumed CB slots available again.
    pub fn try_wait_list(&mut self) -> bool {
        gpu_api_poll_list()
    }
    pub fn wait_list(&mut self) {
        if GPU_EXECUTION.owner != GPU_LIST_OWNER {
            gpu_api_fail(
                GpuFault::WaitWithoutSubmission,
                GPU_EXECUTION.phase as u16,
                GPU_EXECUTION.owner,
            );
        }
        while !gpu_api_poll_list() {
            gpu_api_watch_busy();
        }
    }
}
// A changed status releases the CPU even when completion races watch setup.
fn gpu_api_watch_busy() {
    dev_send(
        SYSTEM_CONTROL_DEVICE,
        SYSCTL_WATCH_TARGET,
        sysctl_watch_target(GPU_DEVICE, GPU_STATUS),
    );
    dev_send(SYSTEM_CONTROL_DEVICE, SYSCTL_WATCH_EXPECTED, GPU_STATUS_BUSY);
}
fn gpu_api_submit(slot: u16) {
    if !gpu_execute_submit(slot) {
        gpu_api_fail(
            GpuFault::SubmissionRejected,
            GPU_EXECUTION.error as u16,
            slot,
        );
    }
}
fn gpu_api_poll_list() -> bool {
    if GPU_EXECUTION.owner != GPU_LIST_OWNER {
        return false;
    }
    let completed = gpu_execute_poll();
    if completed == 65535 {
        gpu_api_fail(
            GpuFault::ExecutionFault,
            GPU_EXECUTION.error as u16,
            GPU_EXECUTION.owner,
        );
    }
    if completed == 0 {
        return false;
    }
    gpu_api_release_list(GPU_EXECUTION.list_allocation);
    GPU_EXECUTION.list_allocation = 0;
    true
}
fn gpu_api_release_list(allocation: u16) {
    let meta = gpu_api_list_metadata(allocation);
    let slots = meta[GPU_LIST_SLOTS];
    let mut slot: u16 = 0;
    while slot < 2 {
        let mask: u16 = 1 << slot;
        if slots & mask != 0 {
            if !gpu_record_reset(slot) {
                gpu_api_fail(GpuFault::RecorderReset, slot, 0);
            }
            GPU_EXECUTION.taken_slots &= 65535 ^ mask;
        }
        slot += 1;
    }
    gpu_record_release_list_parts(allocation);
}

impl CommandList {
    /// Declare the final segment count so entries can be placed right-aligned
    /// as they are added. The table can then be submitted without a copy.
    pub fn new(segment_count: u16) -> Self {
        if segment_count == 0 || segment_count > GPU_LIST_MAX_SEGMENTS {
            gpu_api_fail(GpuFault::CommandList, segment_count, GPU_LIST_MAX_SEGMENTS);
        }
        let words = GPU_LIST_METADATA_WORDS + 2 * GPU_LIST_TABLE_WORDS - 1 + segment_count;
        let allocation = try_malloc(words).addr();
        if allocation == 0 {
            gpu_api_fail(GpuFault::CommandList, segment_count, 0);
        }
        let mut meta = gpu_api_list_metadata(allocation);
        meta[GPU_LIST_COUNT] = segment_count;
        meta[GPU_LIST_USED] = 0;
        meta[GPU_LIST_SLOTS] = 0;
        meta[GPU_LIST_SCENE_SLOT] = 0;
        meta[GPU_LIST_SHARED_STATE_VALID] = 0;
        Self { allocation }
    }

    /// Consume one recorded CB. It must fit in one segment (8 KiB).
    pub fn push(&mut self, buffer: CommandBuffer) {
        let slot = buffer.slot;
        gpu_api_checked(GPU_CB_LISTS[slot * 2] == 0, GpuCheck::Prepared);
        if !gpu_record_seal(slot) {
            gpu_api_fail(GpuFault::CommandList, slot, 0);
        }
        let record = gpu_record_data(slot);
        let memory = GpuMemory {
            first_sector: record[GPU_RECORD_COMMAND_BASE],
            sector_count: record[GPU_RECORD_COMMAND_CAPACITY] >> 6,
        };
        gpu_api_list_append(
            self.allocation,
            memory,
            0,
            record[GPU_RECORD_COMMAND_USED] >> 1,
            0,
        );
        let mut meta = gpu_api_list_metadata(self.allocation);
        meta[GPU_LIST_SLOTS] |= 1u16 << slot;
        meta[GPU_LIST_SCENE_SLOT] = if record[GPU_RECORD_TARGET_WORD] != 0
            && record[GPU_CB_VIEW_WORD] != 0
            && gpu_bind_scene_current(slot)
        {
            slot + 1
        } else {
            0
        };
        meta[GPU_LIST_SHARED_STATE_VALID] =
            record[GPU_RECORD_VALID] & (2 | GPU_BIND_RESPONSE_VALID);
        resource_disarm(buffer);
    }

    /// Append a raw command span. Offsets and lengths count 32-bit commands.
    /// The caller supplies valid commands, entry state, synchronization and END
    /// for the final span, and retains all backing data until list retirement.
    pub unsafe fn push_slice(&mut self, commands: GpuMemory, first: u16, length: u16) {
        gpu_api_list_append(self.allocation, commands, first, length, 0);
        let mut meta = gpu_api_list_metadata(self.allocation);
        meta[GPU_LIST_SCENE_SLOT] = 0;
        meta[GPU_LIST_SHARED_STATE_VALID] = 0;
    }

    /// Replay whole marked draw groups in `[first, end)` from a finished part.
    /// A recorded CB establishes Target and View before the range, and a later
    /// segment ends the batch. The list protects the part until it retires or is dropped.
    pub fn push_prepared_range(&mut self, part: PreparedDrawsPtr, first: u16, end: u16) {
        gpu_api_list_prepared_range(self.allocation, part.data(), first, end);
    }
}
impl Drop for CommandList {
    fn drop(&mut self) {
        gpu_api_release_list(self.allocation);
    }
}
fn gpu_api_list_prepared_range(
    allocation: u16,
    owner: u16,
    first: u16,
    end: u16,
) {
    let mut data = gpu_arena_data(owner);
    let part_meta = unsafe { Ptr::from_addr(data[GPU_PREPARED_META]).as_u16_array() };
    let mut meta = gpu_api_list_metadata(allocation);
    if meta[GPU_LIST_USED] + 1 >= meta[GPU_LIST_COUNT]
        || !gpu_group_slice_valid(data, part_meta, first, end, meta[GPU_LIST_SCENE_SLOT])
    {
        gpu_api_fail(GpuFault::CommandList, first, end);
    }
    let shared = part_meta[3u16];
    let known = meta[GPU_LIST_SHARED_STATE_VALID];
    if (shared != 0 && known & 2 == 0)
        || (shared == GPU_GROUP_SHARE_RESPONSE && known & GPU_BIND_RESPONSE_VALID == 0)
    {
        gpu_api_fail(GpuFault::CommandList, first, end);
    }
    let commands = GpuMemory {
        first_sector: data[GPU_PREPARED_COMMAND],
        sector_count: data[GPU_PREPARED_COMMAND_CAPACITY] >> 6,
    };
    gpu_api_list_append(allocation, commands, first, end - first, owner);
    data[GPU_PREPARED_LIST_REFS] += 1;
    if shared == 0 {
        meta[GPU_LIST_SHARED_STATE_VALID] = 0;
    } else if shared == GPU_GROUP_SHARE_MATERIAL {
        meta[GPU_LIST_SHARED_STATE_VALID] &= 2;
    }
}
fn gpu_api_list_append(allocation: u16, commands: GpuMemory, first: u16, length: u16, owner: u16) {
    let mut meta = gpu_api_list_metadata(allocation);
    let count = meta[GPU_LIST_COUNT];
    let used = meta[GPU_LIST_USED];
    let first_sector = first >> 5;
    let first_slot = first & 31;
    if used >= count || length == 0 || length > 2048 || first_sector >= commands.sector_count {
        gpu_api_fail(GpuFault::CommandList, first, length);
    }
    let last = first_slot + length - 1;
    let sectors_minus_one = last >> 5;
    if sectors_minus_one >= 64 || sectors_minus_one >= commands.sector_count - first_sector {
        gpu_api_fail(GpuFault::CommandList, first, length);
    }
    let base = Ptr::from_addr(gpu_list_table_address(allocation));
    let mut table = unsafe { base.as_u16_array() };
    let index = (GPU_LIST_MAX_SEGMENTS - count + used) << 1;
    table[index] = commands.first_sector + first_sector;
    table[index + 1] = first_slot | ((last & 31) << 5) | (sectors_minus_one << 10);
    let mut parts = unsafe { base.add(GPU_LIST_TABLE_WORDS as i16).as_u16_array() };
    parts[used] = owner;
    meta[GPU_LIST_USED] = used + 1;
}
impl Drop for Gpu {
    // No implicit wait, context reset or reclamation of a driver-owned CB.
    fn drop(&mut self) {
        GPU_EXECUTION.controller = 0;
    }
}
fn gpu_api_new_surface(memory: GpuMemory, kind: GpuObjectKind) -> u16 {
    let slot = gpu_arena_alloc(false, kind);
    if slot == 0 {
        gpu_api_fail(GpuFault::SurfaceAllocation, kind as u16, 0);
    }
    if !gpu_surface_init(gpu_arena_data(slot), memory) {
        gpu_api_fail(
            GpuFault::SurfaceDescription,
            memory.first_sector(),
            memory.sector_count(),
        );
    }
    slot
}
impl ColorBuffer {
    pub fn from_surface(surface: Rgb565Surface) -> Self {
        Self::from_memory(GpuMemory::from_surface(surface))
    }
    pub fn from_memory(memory: GpuMemory) -> Self {
        ColorBuffer {
            slot: gpu_api_new_surface(memory, GpuObjectKind::Color),
        }
    }

    pub fn texture_view(&self) -> TextureView {
        let source = gpu_arena_data(self.slot);
        let memory = unsafe { GpuMemory::from_sectors(source[0u16], source[1u16]) };
        let view = TextureView {
            words: Buf::new([0; 6]),
        };
        gpu_api_checked(gpu_scene_color_view(view.data(), memory), GpuCheck::View);
        view
    }

    pub fn ptr(&self) -> ColorBufferPtr {
        ColorBufferPtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl DepthBuffer {
    pub fn from_surface(surface: DepthSurface) -> Self {
        Self::from_memory(GpuMemory::from_buffer(surface.storage))
    }
    pub fn from_memory(memory: GpuMemory) -> Self {
        DepthBuffer {
            slot: gpu_api_new_surface(memory, GpuObjectKind::Depth),
        }
    }

    pub fn ptr(&self) -> DepthBufferPtr {
        DepthBufferPtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for ColorBuffer {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, false, GpuObjectKind::Color) {
            gpu_api_fail(
                GpuFault::SurfaceRelease,
                GpuObjectKind::Color as u16,
                self.slot,
            );
        }
    }
}
impl Drop for DepthBuffer {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, false, GpuObjectKind::Depth) {
            gpu_api_fail(
                GpuFault::SurfaceRelease,
                GpuObjectKind::Depth as u16,
                self.slot,
            );
        }
    }
}
/// Two packed copies of the mesh directory runs that change between slots.
pub struct MeshSectorRuns {
    pub memory: GpuMemory,
    pub ranges: Array<u16>,
    pub range_count: u16,
    pub meshlet_count: u16,
}

impl Mesh {
    /// Pack the native directory entries for both sets of mutable meshlets.
    ///
    /// # Safety
    /// The table has a four-word row per meshlet in the run order: index,
    /// two relative sectors, padding. Each copy lies within the mesh storage
    /// and has the original packet span. The caller exclusively owns the packed
    /// backing and keeps the ranges and packed entries immutable while in use.
    pub unsafe fn pack_meshlet_sectors(&self, table: AssetBytes, runs: &MeshSectorRuns) {
        let mesh = gpu_arena_data(self.slot);
        let directory = unsafe { Ptr::from_addr(mesh[GPU_MESH_DIRECTORY_CACHE]).as_u16_array() };
        let base = mesh[GPU_MESH_STORAGE];
        let sectors = mesh[GPU_MESH_STORAGE_COUNT];
        let directory_offset = mesh[GPU_MESH_DIRECTORY] - base;
        let meshlets = mesh[GPU_MESH_COUNT];
        let directory_sectors = (mesh[GPU_MESH_DIRECTORY_WORD] + meshlets * 2 + 63) >> 6;
        let count = runs.meshlet_count;
        gpu_api_checked(
            count <= meshlets
                && (count + 15) / 16 <= runs.memory.sector_count
                && (count + 15) / 16 <= table.sector_count
                && (table.byte_len_hi != 0 || count * 8 <= table.byte_len_lo),
            GpuCheck::Mesh,
        );
        let raw: Buf<u16, 128> = Buf::new([0; 128]);
        let entries = raw.as_array();
        let a: Buf<u16, 64> = Buf::new([0; 64]);
        let b: Buf<u16, 64> = Buf::new([0; 64]);
        let mut first = a.as_array();
        let mut second = b.as_array();
        let mut row = 0u16;
        while row < count {
            let mut chunk = count - row;
            if chunk > 32 {
                chunk = 32;
            }
            gpu_api_checked(gpu_window_asset_read(entries, table.first_sector, row * 4, chunk * 4),
                GpuCheck::Mesh);
            let mut i = 0u16;
            while i < chunk * 2 {
                let meshlet = entries[i * 2];
                gpu_api_checked(meshlet < meshlets, GpuCheck::Mesh);
                let flags = directory[meshlet * 2] & 4095;
                let span = (flags >> 1) + 2;
                let primary_offset = entries[i * 2 + 1];
                let alternate_offset = entries[i * 2 + 2];
                // Each draw registers this mesh's original storage as its read
                // extent. Both copies must fit, including the packet header.
                gpu_api_checked(
                    primary_offset < sectors && span <= sectors - primary_offset
                        && alternate_offset < sectors && span <= sectors - alternate_offset
                        && !gpu_record_overlap(primary_offset, span, directory_offset, directory_sectors)
                        && !gpu_record_overlap(alternate_offset, span, directory_offset, directory_sectors),
                    GpuCheck::Mesh,
                );
                let primary = base + primary_offset;
                let alternate = base + alternate_offset;
                first[i] = flags | (primary << 12);
                first[i + 1] = 0x2000 | (primary >> 4);
                second[i] = flags | (alternate << 12);
                second[i + 1] = 0x2000 | (alternate >> 4);
                i += 2;
            }
            let start = runs.memory.first_sector;
            gpu_api_checked(gpu_window_write_words(start, row * 2, first, chunk * 2)
                && gpu_window_write_words(start, (count + row) * 2, second, chunk * 2),
                GpuCheck::Mesh);
            row += chunk;
        }
    }

    /// Select packed directory entries for future recording. Existing draw
    /// commands retain the physical addresses they already encoded.
    ///
    /// # Safety
    /// The backing was packed for this mesh. Ranges contain consecutive
    /// meshlet indices as pairs of first index and length, in packing order.
    pub unsafe fn select_meshlet_sectors(&mut self, runs: &MeshSectorRuns, second: bool) {
        let mesh = gpu_arena_data(self.slot);
        let directory = Ptr::from_addr(mesh[GPU_MESH_DIRECTORY_CACHE]);
        let mut word = runs.meshlet_count * 2 * second as u16;
        let mut range = 0u16;
        while range < runs.range_count * 2 {
            let first = runs.ranges[range] * 2;
            let words = runs.ranges[range + 1] * 2;
            gpu_api_checked(gpu_window_cached_span(
                directory.add(first as i16), runs.memory.first_sector + (word >> 6),
                word & 63, words, true), GpuCheck::Mesh);
            word += words;
            range += 2;
        }
    }

    /// Refresh only directory descriptors for future recording. Previously
    /// recorded commands retain their snapshots; retire payload users first.
    pub fn refresh_directory(&mut self) {
        gpu_api_checked(
            gpu_mesh_refresh_directory(gpu_arena_data(self.slot)),
            GpuCheck::Mesh,
        );
    }
    pub fn from_native(desc: MeshDesc) -> Self {
        let slot = gpu_arena_alloc(false, GpuObjectKind::Mesh);
        if slot == 0 {
            gpu_api_fail(GpuFault::MeshAllocation, 0, 0);
        }
        if !gpu_mesh_init(gpu_arena_data(slot), desc) {
            gpu_api_fail(GpuFault::MeshDescription, 0, 0);
        }
        Mesh { slot: slot }
    }
    pub fn subset(&self, first: u16, count: u16) -> Mesh {
        let slot = gpu_arena_alloc(false, GpuObjectKind::Mesh);
        if slot == 0 {
            gpu_api_fail(GpuFault::MeshAllocation, 0, 0);
        }
        if !gpu_mesh_subset(
            gpu_arena_data(slot),
            gpu_arena_data(self.slot),
            first,
            count,
        ) {
            gpu_api_fail(GpuFault::MeshRange, first, count);
        }
        Mesh { slot: slot }
    }
    pub fn meshlet_count(&self) -> u16 {
        let ptr = self.ptr();
        ptr.meshlet_count()
    }

    pub fn ptr(&self) -> MeshPtr {
        MeshPtr {
            handle: gpu_arena_handle(self.slot),
            first: 0,
            count: gpu_arena_data(self.slot)[GPU_MESH_COUNT],
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for Mesh {
    fn drop(&mut self) {
        gpu_mesh_release_directory(gpu_arena_data(self.slot));
        if !gpu_arena_free(self.slot, false, GpuObjectKind::Mesh) {
            gpu_api_fail(GpuFault::MeshRelease, self.slot, 0);
        }
    }
}
fn gpu_api_copy_plane(slot: u16, s: Array<u16>, d: Array<u16>, kind: ResourceFactKind) {
    gpu_unlit_end(slot);
    if gpu_record_overlap(s[0u16], s[1u16], d[0u16], d[1u16]) {
        gpu_api_fail(GpuFault::RecorderOperation, slot, 0);
    }
    let facts: Buf<u16, 8> = Buf::new([
        s[0u16],
        s[1u16],
        kind as u16,
        GPU_FACT_READ,
        d[0u16],
        d[1u16],
        kind as u16,
        GPU_FACT_WRITE,
    ]);
    let fact_plan: Buf<u16, 2> = Buf::new([0; 2]);
    if !gpu_record_resource_room(slot, facts.as_array(), 2, fact_plan.as_array()) {
        gpu_api_fail(GpuFault::ResourceConflict, slot, 0);
    }
    if !gpu_packet_copy_plane(slot, s[0u16], d[0u16]) {
        gpu_api_fail(GpuFault::RecorderOperation, slot, 0);
    }
    gpu_record_resource_commit(slot, facts.as_array(), 2, fact_plan.as_array());
    let mut c = gpu_record_data(slot);
    c[GPU_RECORD_COPY_FACT] = if kind == ResourceFactKind::Color {
        fact_plan[0u16] + 1
    } else {
        0
    };
}
// Both destinations use 64-bit rows, but DMA always replaces whole sectors.
// Bound the length before rounding it up in 16-bit arithmetic.
fn gpu_upload_fits(asset: AssetBytes, rows: u16) -> bool {
    let bytes = asset.byte_len_lo;
    asset.byte_len_hi == 0 && bytes != 0 && bytes <= rows * 8
        && asset.sector_count == (bytes + 127) >> 7
        && asset.sector_count <= rows >> 4
}

impl CommandBuffer {
    /// Upload a packed GP asset between passes. A final partial block replaces
    /// all 16 instructions, including the asset loader's zero padding.
    ///
    /// # Safety
    /// Requires writable GP hardware. Supply immutable, placed microcode for
    /// this address and preserve every entry used by subsequent draws.
    pub unsafe fn upload_program(&mut self, pc: u16, asset: AssetBytes) {
        gpu_api_checked(GPU_RESIDENT[0u16] == 0, GpuCheck::GeometryProgram);
        gpu_api_checked(
            pc < 512 && pc & 15 == 0 && asset.byte_len_lo & 7 == 0
                && gpu_upload_fits(asset, 512 - pc),
            GpuCheck::GeometryProgram,
        );
        self.upload_sectors(pc, asset, GPU_PACKET_PROGRAM_SIZE);
    }

    /// Upload data between passes at a 64-bit scratch row. Each 128-byte
    /// sector replaces 16 rows, including final asset padding.
    ///
    /// # Safety
    /// The program and driver must agree on live ranges. In particular the
    /// default driver may overwrite rows 264..383 during the next pass.
    pub unsafe fn upload_scratch(&mut self, row: u16, asset: AssetBytes) {
        gpu_api_checked(
            row & 3 == 0 && row >= GPU_LOCAL_FIRST * 4 && row < GPU_LOCAL_END * 4
                && gpu_upload_fits(asset, GPU_LOCAL_END * 4 - row),
            GpuCheck::ScratchData,
        );
        self.upload_sectors(row, asset, GPU_PACKET_SECTOR_SIZE);
        gpu_bind_scratch_written(self.slot, row >> 2, asset.sector_count << 2);
    }

    fn upload_sectors(&mut self, row: u16, asset: AssetBytes, size: u16) {
        let blocks = asset.sector_count;
        let facts: Buf<u16, 4> = Buf::new([
            asset.first_sector,
            blocks,
            ResourceFactKind::Buffer as u16,
            GPU_FACT_READ,
        ]);
        let plan: Buf<u16, 1> = Buf::new([0; 1]);
        if !gpu_record_resource_room(self.slot, facts.as_array(), 1, plan.as_array()) {
            gpu_api_fail(GpuFault::ResourceConflict, self.slot, 0);
        }
        if !gpu_packet_upload(self.slot, row, asset.first_sector, blocks, size) {
            gpu_api_fail(GpuFault::RecorderOperation, self.slot, 0);
        }
        gpu_record_resource_commit(self.slot, facts.as_array(), 1, plan.as_array());
    }

    /// The configured recording slot held by this buffer. Applications can
    /// use it to select resources with the same CPU and GPU ownership lifetime.
    pub fn slot_index(&self) -> u16 {
        self.slot
    }

    /// Start one frame's interleaved dynamic/Prepared list. Dynamic commands
    /// keep this sole writable owner until finish_list consumes it.
    pub fn begin_list(&mut self, segment_count: u16) {
        let c = gpu_record_data(self.slot);
        gpu_api_checked(
            c[GPU_RECORD_PHASE] == RecordPhase::Ready as u16
                && c[GPU_RECORD_COMMAND_USED] == 0
                && GPU_CB_LISTS[self.slot * 2] == 0,
            GpuCheck::Prepared,
        );
        let list = CommandList::new(segment_count);
        GPU_CB_LISTS[self.slot * 2] = list.allocation;
        GPU_CB_LISTS[self.slot * 2 + 1] = 0;
        resource_disarm(list);
    }

    /// Insert immutable marked commands between closed passes without copying.
    /// Prepared storage is pinned immediately, including before submission.
    /// The next dynamic draw reloads World; shared Render/response stay known.
    pub fn link_prepared_range(&mut self, part: PreparedDrawsPtr, first: u16, end: u16) {
        self.link_prepared(part, first, end, false);
    }

    /// Link the part's pre-recorded state setup and its first draw range.
    /// Later ranges over the same part can use the ordinary link operation.
    pub fn link_prepared_range_with_state(&mut self, part: PreparedDrawsPtr, first: u16, end: u16) {
        self.link_prepared(part, first, end, true);
    }

    /// Link a sequence of marked Prepared ranges with one recording boundary.
    /// Each pair encodes the owner index in the high four bits of its first word,
    /// the start in the low twelve bits and the exclusive end in the second word.
    ///
    /// # Safety
    /// The caller supplies part_count readable owners and count readable pairs.
    pub unsafe fn link_prepared_ranges(
        &mut self,
        parts: Array<PreparedDrawsPtr>,
        part_count: u16,
        links: Array<u16>,
        count: u16,
    ) {
        if count == 0 {
            return;
        }
        gpu_api_checked(count < GPU_LIST_MAX_SEGMENTS, GpuCheck::Prepared);
        let allocation = self.begin_prepared_links();
        self.set_prepared_link_state(allocation);
        let mut entry = 0u16;
        let mut prior_page = 65535u16;
        let mut owner = 0u16;
        while entry < count * 2 {
            let start = links[entry];
            let page = start >> 12;
            if page != prior_page {
                gpu_api_checked(page < part_count, GpuCheck::Prepared);
                owner = parts[page].data();
                prior_page = page;
            }
            gpu_api_list_prepared_range(allocation, owner, start & 4095, links[entry + 1]);
            entry += 2;
        }
        self.end_prepared_links(allocation);
    }

    fn link_prepared(&mut self, part: PreparedDrawsPtr, first: u16, end: u16, setup: bool) {
        let allocation = self.begin_prepared_links();
        let mut c = gpu_record_data(self.slot);
        if setup {
            let data = gpu_arena_data(part.data());
            gpu_api_checked(
                data[GPU_PREPARED_STATE] == PreparedState::Ready as u16,
                GpuCheck::Prepared,
            );
            let group = unsafe { Ptr::from_addr(data[GPU_PREPARED_META]).as_u16_array() };
            let entry = group[GPU_GROUP_META_SETUP];
            gpu_api_checked(entry != 0, GpuCheck::Prepared);
            let memory = GpuMemory {
                first_sector: data[GPU_PREPARED_COMMAND],
                sector_count: data[GPU_PREPARED_COMMAND_CAPACITY] >> 6,
            };
            // The draw range immediately below pins the backing for both entries.
            gpu_api_list_append(allocation, memory, entry - 1, 4, 0);
            gpu_bind_copy(c, GPU_CB_RENDER, group, GPU_GROUP_META_EXIT, 12);
            gpu_bind_copy(c, GPU_CB_RESPONSE, group, GPU_GROUP_META_RESPONSE, 4);
            // The setup's full wait leaves the first Draw free to install its response.
            c[GPU_RECORD_VALID] = (c[GPU_RECORD_VALID] | 2 | GPU_BIND_RESPONSE_VALID)
                & (65535 ^ GPU_BIND_TEMPLATE_VALID);
        }
        self.set_prepared_link_state(allocation);
        gpu_api_list_prepared_range(allocation, part.data(), first, end);
        self.end_prepared_links(allocation);
    }

    fn begin_prepared_links(&mut self) -> u16 {
        let allocation = GPU_CB_LISTS[self.slot * 2];
        let c = gpu_record_data(self.slot);
        gpu_api_checked(
            allocation != 0
                && c[GPU_RECORD_PHASE] == RecordPhase::Ready as u16
                && c[GPU_RECORD_TARGET_WORD] != 0
                && c[GPU_CB_VIEW_WORD] != 0
                && c[GPU_RECORD_VALID] & (1 | GPU_BIND_SCENE_DIRTY) == 1,
            GpuCheck::Prepared,
        );
        let at = c[GPU_RECORD_COMMAND_USED] >> 1;
        let previous = GPU_CB_LISTS[self.slot * 2 + 1];
        if at != previous {
            let memory = GpuMemory {
                first_sector: c[GPU_RECORD_COMMAND_BASE],
                sector_count: c[GPU_RECORD_COMMAND_CAPACITY] >> 6,
            };
            gpu_api_list_append(allocation, memory, previous, at - previous, 0);
            GPU_CB_LISTS[self.slot * 2 + 1] = at;
        }
        allocation
    }

    fn set_prepared_link_state(&mut self, allocation: u16) {
        let c = gpu_record_data(self.slot);
        let mut meta = gpu_api_list_metadata(allocation);
        meta[GPU_LIST_SCENE_SLOT] = self.slot + 1;
        meta[GPU_LIST_SHARED_STATE_VALID] = c[GPU_RECORD_VALID] & (2 | GPU_BIND_RESPONSE_VALID);
    }

    fn end_prepared_links(&mut self, allocation: u16) {
        let mut c = gpu_record_data(self.slot);
        let meta = gpu_api_list_metadata(allocation);
        gpu_unlit_end(self.slot);
        c[GPU_RECORD_VALID] = (c[GPU_RECORD_VALID] & (65535 ^ (4 | 2 | GPU_BIND_RESPONSE_VALID)))
            | meta[GPU_LIST_SHARED_STATE_VALID];
        c[GPU_RECORD_INSTANCE_WORD] = 0;
        c[GPU_RECORD_UI_CLEAN] = 0;
        // Linked draws execute after the last dynamic pass's terminal fence.
        c[GPU_RECORD_TERMINAL] = 0;
    }

    /// Seal the last dynamic range and transfer this one CB owner to the list.
    pub fn finish_list(self) -> CommandList {
        let allocation = GPU_CB_LISTS[self.slot * 2];
        gpu_api_checked(allocation != 0, GpuCheck::Prepared);
        gpu_api_checked(gpu_record_seal(self.slot), GpuCheck::Prepared);
        let c = gpu_record_data(self.slot);
        let first = GPU_CB_LISTS[self.slot * 2 + 1];
        let end = c[GPU_RECORD_COMMAND_USED] >> 1;
        let memory = GpuMemory {
            first_sector: c[GPU_RECORD_COMMAND_BASE],
            sector_count: c[GPU_RECORD_COMMAND_CAPACITY] >> 6,
        };
        gpu_api_list_append(allocation, memory, first, end - first, 0);
        let mut meta = gpu_api_list_metadata(allocation);
        gpu_api_checked(
            meta[GPU_LIST_USED] == meta[GPU_LIST_COUNT],
            GpuCheck::Prepared,
        );
        meta[GPU_LIST_SLOTS] = 1u16 << self.slot;
        GPU_CB_LISTS[self.slot * 2] = 0;
        resource_disarm(self);
        CommandList { allocation }
    }

    /// Copy the 400x256 physical RGB565 plane between nonoverlapping surfaces.
    /// Records source-read/destination-write ownership; allocation tails remain
    /// untouched. Call between passes. Submission publication/leases are shared
    /// with drawing. Target-only rebinding can relocate one leading color copy.
    pub fn copy_color(&mut self, source: ColorBufferPtr, destination: ColorBufferPtr) {
        gpu_api_copy_plane(
            self.slot,
            source.data(),
            destination.data(),
            ResourceFactKind::Color,
        );
    }
    /// Copy the physical depth plane without changing its stored values.
    /// The caller retains a completed source until this CB retires.
    pub fn copy_depth(&mut self, source: DepthBufferPtr, destination: DepthBufferPtr) {
        gpu_api_copy_plane(
            self.slot,
            source.data(),
            destination.data(),
            ResourceFactKind::Depth,
        );
    }
    /// Seal one target block, with any immutable draw groups and at most one
    /// leading color copy. No matrices, state or source objects are patched.
    pub fn target_binding(&mut self) -> TargetBinding {
        gpu_api_checked(gpu_target_binding(self.slot), GpuCheck::TargetBinding);
        let c = gpu_record_data(self.slot);
        TargetBinding {
            slot: self.slot,
            generation_low: c[GPU_RECORD_GENERATION_LOW],
            generation_high: c[GPU_RECORD_GENERATION_HIGH],
        }
    }
    /// Change a CPU-owned frame's target and optional copy destination together.
    /// A pending Display swap or overlap with its current Front rejects before
    /// any payload/fact change. Submission publishes writes and checks execution ownership.
    pub fn retarget_target(
        &mut self,
        binding: TargetBinding,
        color: ColorBufferPtr,
        depth: DepthBufferPtr,
    ) {
        gpu_api_checked(self.slot == binding.slot, GpuCheck::TargetBinding);
        gpu_api_checked(
            gpu_target_retarget(
                self.slot,
                binding.generation_low,
                binding.generation_high,
                color.data(),
                depth.data(),
            ),
            GpuCheck::TargetBinding,
        );
    }
    pub fn reset(&mut self) {
        if !gpu_record_reset(self.slot) {
            gpu_api_fail(GpuFault::RecorderReset, self.slot, 0);
        }
    }
    /// Resume draws on the current list target without emitting target loads.
    pub fn continue_list_pass(&mut self) -> Pass {
        gpu_api_checked(
            GPU_CB_LISTS[self.slot * 2] != 0
                && gpu_record_data(self.slot)[GPU_RECORD_TARGET_WORD] != 0
                && gpu_record_begin_pass(self.slot),
            GpuCheck::Prepared,
        );
        Pass { slot: self.slot }
    }

    pub fn pass(
        &mut self,
        color: ColorBufferPtr,
        depth: DepthBufferPtr,
        color_load: ColorLoad,
        depth_load: DepthLoad,
    ) -> Pass {
        let c = color.data();
        let d = depth.data();
        let mut mask: u16 = 0;
        if color_load.op == LoadOp::Clear {
            mask |= 1;
        }
        if depth_load.op == LoadOp::Clear {
            mask |= 2;
        }
        let facts: Buf<u16, 8> = Buf::new([
            c[0u16],
            c[1u16],
            ResourceFactKind::Color as u16,
            GPU_FACT_READ | GPU_FACT_WRITE,
            d[0u16],
            d[1u16],
            ResourceFactKind::Depth as u16,
            GPU_FACT_READ | GPU_FACT_WRITE,
        ]);
        let fact_plan: Buf<u16, 2> = Buf::new([0; 2]);
        if !gpu_record_resource_room(self.slot, facts.as_array(), 2, fact_plan.as_array()) {
            gpu_api_fail(GpuFault::ResourceConflict, self.slot, 0);
        }
        if !gpu_packet_begin(
            self.slot,
            c[0u16],
            d[0u16],
            mask,
            color_load.value.raw,
            depth_load.value,
        ) {
            gpu_api_fail(GpuFault::RecorderOperation, self.slot, mask);
        }
        gpu_record_resource_commit(self.slot, facts.as_array(), 2, fact_plan.as_array());
        let mut record = gpu_record_data(self.slot);
        record[GPU_RECORD_COLOR_FACT] = fact_plan[0u16] + 1;
        record[GPU_RECORD_DEPTH_FACT] = fact_plan[1u16] + 1;
        Pass { slot: self.slot }
    }
    pub fn invalidate_textures(&mut self) {
        if !gpu_packet_invalidate_textures(self.slot) {
            gpu_api_fail(GpuFault::PassPhase, self.slot, 0);
        }
    }
    pub fn command_words(&self) -> u16 {
        gpu_record_data(self.slot)[GPU_RECORD_COMMAND_USED]
    }
    pub fn push_words(&self) -> u16 {
        gpu_record_data(self.slot)[GPU_RECORD_PUSH_USED]
    }

    /// Reserve the bank prefix in an empty CB before opening its Pass.
    pub fn prepare_unlit(
        &mut self,
        bank: &mut UnlitBank,
        camera: CameraPtr,
        transform: TransformPtr,
    ) {
        gpu_api_checked(
            gpu_unlit_prepare(
                self.slot,
                unsafe { Ptr::from_addr(bank.data).as_u16_array() },
                camera.data(),
                transform.data(),
            ),
            GpuCheck::Mesh,
        );
    }
    /// Update View and Target for a completed bank-only recording.
    pub fn patch_unlit(
        &mut self,
        bank: &UnlitBank,
        camera: CameraPtr,
        color: ColorBufferPtr,
        depth: DepthBufferPtr,
    ) {
        gpu_api_checked(
            gpu_unlit_patch(
                self.slot,
                unsafe { Ptr::from_addr(bank.data).as_u16_array() },
                camera.data(),
                color.data(),
                depth.data(),
            ),
            GpuCheck::TargetBinding,
        );
    }
}
impl Drop for CommandBuffer {
    fn drop(&mut self) {
        if !gpu_config_drop_buffer(self.slot) {
            gpu_api_fail(GpuFault::CameraBinding, self.slot, 0);
        }
    }
}
/// 64 uniform words, 16 header words, 14 command words, and the
/// generation that owns the uniform DMA already encoded in the commands.
pub const PARTICLE_TEMPLATE_WORDS: u16 = 96;
const PARTICLE_GENERATION_LOW: u16 = 94;
const PARTICLE_GENERATION_HIGH: u16 = 95;

/// # Safety
/// Supply PARTICLE_TEMPLATE_WORDS writable CPU words and a separate
/// 52-halfword uniform for the resident quad program.
pub unsafe fn init_particle_template(mut packet: Array<u16>, params: Array<u16>) {
    gpu_bind_copy(packet, 0, params, 0, 52);
    let mut index = 52u16;
    while index < 80 {
        packet[index] = 0;
        index += 1;
    }
    packet[60u16] = 65535;
    packet[62u16] = 3 | ((Shininess::S4 as u16) << 2);
    packet[68u16] = 0xffe0;
    let code: Buf<u16, 14> = Buf::new([
        3, 0x4000, 0, 0, 1, 0x4000, 128 | GPU_PACKET_MATERIAL_LOCAL, 0x6000,
        0, 0, 1, 0x4000, 0x1b0, 0x3000,
    ]);
    gpu_bind_copy(packet, 80, code.as_array(), 0, 14);
    packet[PARTICLE_GENERATION_LOW] = 0;
    packet[PARTICLE_GENERATION_HIGH] = 0;
}

impl Pass {
    /// Submit 1..16 consecutive textured quads to resident entry 352.
    ///
    /// # Safety
    /// Keep the initialized template private to this API. Reinitialize it
    /// to change any program constant. The caller owns
    /// sorting, texture compatibility, and 20 words per particle plus index
    /// rows and a readable final lookahead record.
    pub unsafe fn draw_particle_quads(
        &mut self, template: &UnlitMaterial, packet: Array<u16>, payload: Array<u16>,
        n: u16, ba: u16,
    ) {
        let slot = self.slot;
        gpu_api_checked(GPU_RESIDENT[0u16] != 0 && n > 0 && n <= 16, GpuCheck::GeometryProgram);
        gpu_api_begin_unlit_draws(slot);
        if !gpu_bind_scene_current(slot) {
            let native = gpu_native_scratch();
            let plan: Buf<u16, 7> = Buf::new([0; 7]);
            gpu_api_checked(
                gpu_bind_plan_scene(slot, native, plan.as_array())
                    && gpu_record_preflight(slot, plan[GPU_BIND_PLAN_CODE_WORDS], plan[GPU_BIND_PLAN_PUSH_END])
                    && gpu_bind_emit(slot, native, plan.as_array()),
                GpuCheck::Mesh,
            );
        }
        let material = unsafe { template.words.as_ptr().as_u16_array() };
        let reads = gpu_api_reserve_unlit_reads(slot, 0, 0, material[0u16], material[1u16], 1);
        let mut c = gpu_record_data(slot);
        let indices = ((2*n + 2) / 3) * 4;
        let words = 20*n + if indices < 20 { 20 } else { indices };
        let sectors = (words + 63) >> 6;
        let mut uniform = packet;
        let filter = c[GPU_CB_STATE + GPU_STATE_FILTER];
        let sampler = material[2u16] | ((filter & 255) << 5);
        let raster = c[GPU_CB_STATE + GPU_STATE_CONTROL] | 32 | (filter & 65280);
        // Reuse the source sector, never assume the scratchpad is resident.
        // Other draws may intervene without changing this immutable upload.
        let reuse = uniform[PARTICLE_GENERATION_LOW] == c[GPU_RECORD_GENERATION_LOW]
            && uniform[PARTICLE_GENERATION_HIGH] == c[GPU_RECORD_GENERATION_HIGH]
            && uniform[45u16] == ba && uniform[52u16] == material[0u16]
            && uniform[53u16] == sampler && uniform[56u16] == raster
            && c[GPU_GROUP_RECORDING] == 0;
        let base = gpu_record_push_offset(slot, 64, 64);
        let header = if reuse { base } else { base + 64 };
        let end = header + 64 + sectors * 64;
        gpu_api_checked(base != 65535 && gpu_record_preflight(slot, 14, end), GpuCheck::Mesh);
        let sector = c[GPU_RECORD_PUSH_BASE];
        let mut code = unsafe { packet.as_ptr().add(80).as_u16_array() };
        uniform[64u16] = n | (n << 9);
        uniform[65u16] = 20 | ((5*n) << 8);
        if reuse {
            let row = unsafe { packet.as_ptr().add(64).as_u16_array() };
            gpu_api_checked(gpu_window_write_words(sector, header, row, 16), GpuCheck::Mesh);
        } else {
            uniform[45u16] = ba;
            uniform[52u16] = material[0u16];
            uniform[53u16] = sampler;
            uniform[56u16] = raster;
            uniform[61u16] = ba;
            gpu_api_checked(gpu_window_write_words(sector, base, uniform, 80), GpuCheck::Mesh);
            gpu_packet_dma(code, 2, c, base, GPU_PACKET_WORLD_LOCAL, GPU_PACKET_SECTOR_SIZE);
            uniform[PARTICLE_GENERATION_LOW] = c[GPU_RECORD_GENERATION_LOW];
            uniform[PARTICLE_GENERATION_HIGH] = c[GPU_RECORD_GENERATION_HIGH];
        }
        let mut at = 0u16;
        while at < words {
            let chunk = if words-at > 128 { 128 } else { words-at };
            let src = unsafe { payload.as_ptr().add(at as i16).as_u16_array() };
            gpu_api_checked(gpu_window_write_words(sector, header+64+at, src, chunk), GpuCheck::Mesh);
            at += chunk;
        }
        let mesh = sector + (header >> 6);
        code[8u16] = (mesh << 12) | ((sectors-1) << 1);
        code[9u16] = 0x2000 | (mesh >> 4);
        gpu_api_checked(gpu_record_append_reserved(slot, code, 14, code, 0, end), GpuCheck::Mesh);
        c[GPU_RECORD_VALID] &= 65535 ^ (6 | GPU_BIND_TEMPLATE_VALID | GPU_BIND_RESPONSE_VALID);
        c[GPU_RECORD_UI_CLEAN] = 0;
        GPU_NATIVE_TEMPLATE_READY[0u16] = 0;
        if reads != 0 {
            let facts = GPU_DRAW_FACT_WORK.as_array();
            let fact_plan = unsafe { GPU_DRAW_FACT_WORK.as_ptr().add(8).as_u16_array() };
            gpu_record_resource_commit(slot, facts, reads, fact_plan);
        }
    }

    /// Publish the camera and scene for a linked part when this pass has no draw.
    /// Call after setting camera and render state on the list's target.
    pub fn prepare_list_scene(&mut self) {
        let slot = self.slot;
        let c = gpu_record_data(slot);
        gpu_api_checked(
            GPU_CB_LISTS[slot * 2] != 0
                && c[GPU_RECORD_TARGET_WORD] != 0
                && c[GPU_RECORD_PHASE] == RecordPhase::PassOpen as u16
                && c[GPU_RECORD_VALID] & 24 == 24,
            GpuCheck::Prepared,
        );
        if !gpu_bind_scene_current(slot) {
            let native = gpu_native_scratch();
            let plan: Buf<u16, 7> = Buf::new([0; 7]);
            gpu_api_checked(
                gpu_bind_plan_scene(slot, native, plan.as_array())
                    && gpu_record_preflight(
                        slot,
                        plan[GPU_BIND_PLAN_CODE_WORDS],
                        plan[GPU_BIND_PLAN_PUSH_END],
                    )
                    && gpu_bind_emit(slot, native, plan.as_array()),
                GpuCheck::Prepared,
            );
        }
    }

    /// Close a pass inside a command list. The final segment still fences and
    /// flushes at seal time. Intermediate draws keep their normal dependencies.
    pub fn end_for_list(self) {
        let mut c = gpu_record_data(self.slot);
        gpu_api_checked(
            GPU_CB_LISTS[self.slot * 2] != 0 && c[GPU_RECORD_PHASE] == RecordPhase::PassOpen as u16,
            GpuCheck::Prepared,
        );
        c[GPU_RECORD_PHASE] = RecordPhase::Ready as u16;
        resource_disarm(self);
    }

    /// Append an immutable part while retaining the next immediate draw's state.
    pub fn draw_prepared(&mut self, part: PreparedDrawsPtr) {
        gpu_unlit_end(self.slot);
        gpu_api_checked(
            gpu_group_part_append(self.slot, part.data()),
            GpuCheck::Prepared,
        );
    }
    pub fn invalidate_textures(&mut self) {
        gpu_api_checked(
            gpu_record_data(self.slot)[GPU_GROUP_RECORDING] == 0,
            GpuCheck::Prepared,
        );
        if !gpu_packet_invalidate_textures(self.slot) {
            gpu_api_fail(GpuFault::PassPhase, self.slot, 0);
        }
    }

    pub fn set_camera(&mut self, camera: CameraPtr) {
        gpu_api_set_camera(self.slot, camera);
    }
    pub fn set_state(&mut self, state: RenderStatePtr) {
        gpu_api_set_state(self.slot, state);
    }
    pub fn draw(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        material: MaterialPtr,
        view: &TextureView,
    ) {
        gpu_api_draw_textured(self.slot, transform, mesh, material, view, 0);
    }
    /// # Safety
    /// The selected vertex program must be resident and compatible with the
    /// mesh and bindings at execution time, including on every replay.
    pub unsafe fn draw_with_entry(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        material: MaterialPtr,
        view: &TextureView,
        entry: VertexEntry,
    ) {
        gpu_api_draw_textured(self.slot, transform, mesh, material, view, entry.flags);
    }
    pub fn draw_colored(&mut self, transform: TransformPtr, mesh: MeshPtr, material: MaterialPtr) {
        gpu_api_draw_colored(self.slot, transform, mesh, material, 0);
    }
    /// # Safety
    /// Same residency and vertex format requirements as draw_with_entry.
    pub unsafe fn draw_colored_with_entry(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        material: MaterialPtr,
        entry: VertexEntry,
    ) {
        gpu_api_draw_colored(self.slot, transform, mesh, material, entry.flags);
    }
    /// Record one colored mesh using the resident unlit World template.
    ///
    /// # Safety
    /// The uploaded entry must accept this mesh layout, the unlit World ABI
    /// and matrix reuse between meshlets. Billboard entries are not valid.
    pub unsafe fn draw_unlit_colored_with_entry(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        tint: Rgba8,
        entry: VertexEntry,
    ) {
        let previous = GPU_RESIDENT[0u16];
        gpu_api_checked(previous != 0 && entry.flags & 7 == 0, GpuCheck::GeometryProgram);
        // The encoder is synchronous and cannot call back into the application.
        // Scope the entry to this draw, including its slow binding path. Both
        // values are nonzero, so neither changes the residency or reuse proof.
        GPU_RESIDENT[0u16] = entry.flags;
        self.draw_unlit_material(
            transform,
            mesh,
            &UnlitMaterial::colored(),
            tint.r as u16 | ((tint.g as u16) << 8),
            tint.b as u16 | ((tint.a as u16) << 8),
        );
        GPU_RESIDENT[0u16] = previous;
    }
    /// Draw with a fixed unlit material packet. The pass supplies raster state, and
    /// the draw supplies tint and position.
    pub fn draw_unlit_material(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        template: &UnlitMaterial,
        rg: u16,
        ba: u16,
    ) {
        if mesh.count == 0 {
            return;
        }
        gpu_api_begin_unlit_draws(self.slot);
        let material = unsafe { template.words.as_ptr().as_u16_array() };
        let draw = UnlitDraw {
            first: mesh.first,
            length: mesh.count,
            rg,
            ba,
        };
        gpu_api_draw_unlit_material(self.slot, transform.data(), mesh.data(), material, &draw);
    }

    /// Record a fixed unlit material draw by borrowing the live owners.
    /// The draw range is relative to the owning mesh.
    pub fn draw_unlit_material_from_owners(
        &mut self,
        transform: &Transform,
        mesh: &Mesh,
        template: &UnlitMaterial,
        draw: &UnlitDraw,
    ) {
        let data = gpu_unlit_owner_mesh(mesh, draw);
        if draw.length == 0 {
            return;
        }
        let slot = self.slot;
        gpu_api_begin_unlit_draws(slot);
        let material = unsafe { template.words.as_ptr().as_u16_array() };
        gpu_api_draw_unlit_material(slot, gpu_arena_data(transform.slot), data, material, draw);
    }

    /// Record a fixed unlit material draw from live owners and borrowed World data.
    ///
    /// # Safety
    /// Supply 24 readable Q16.16 position words through this call.
    pub unsafe fn draw_unlit_material_at_world_from_owners(
        &mut self,
        scratch: &mut Transform,
        mesh: &Mesh,
        template: &UnlitMaterial,
        draw: &UnlitDraw,
        position: Array<u16>,
    ) {
        let data = gpu_unlit_owner_mesh(mesh, draw);
        if draw.length == 0 {
            return;
        }
        let slot = self.slot;
        gpu_api_begin_unlit_draws(slot);
        let model = gpu_api_stage_unlit_world(slot, scratch, position);
        let material = unsafe { template.words.as_ptr().as_u16_array() };
        gpu_api_draw_unlit_material(slot, model, data, material, draw);
    }

    /// Record one unlit draw with borrowed 24-word Q16.16 World data.
    /// The recorder can update the scratch Transform on the general path.
    ///
    /// # Safety
    /// Supply 24 readable position words for the duration of the call.
    pub unsafe fn draw_unlit_material_at_world(
        &mut self,
        scratch: &mut Transform,
        mesh: MeshPtr,
        template: &UnlitMaterial,
        draw: &UnlitTint,
        position: Array<u16>,
    ) {
        if mesh.count == 0 {
            return;
        }
        let slot = self.slot;
        gpu_api_begin_unlit_draws(slot);
        let model = gpu_api_stage_unlit_world(slot, scratch, position);
        let material = unsafe { template.words.as_ptr().as_u16_array() };
        let row = UnlitDraw { first: mesh.first, length: mesh.count, rg: draw.rg, ba: draw.ba };
        gpu_api_draw_unlit_material(slot, model, mesh.data(), material, &row);
    }

    /// Record consecutive five-word draws (first, count, material, RG, BA)
    /// using one live mesh and transform. All ranges are relative to `mesh`.
    ///
    /// # Safety
    /// `draws` contains `count * 5` readable words, with `count <= 13107`.
    /// Each material index refers to an initialized entry in `materials`.
    /// The rows are read during this call and may change before the next call.
    pub unsafe fn draw_unlit_batch(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        materials: Array<UnlitMaterial>,
        draws: Array<u16>,
        count: u16,
    ) {
        if count != 0 {
            gpu_api_begin_unlit_draws(self.slot);
            gpu_api_draw_unlit_rows(
                self.slot,
                transform.data(),
                &UnlitRowsMesh::resolve(mesh),
                materials,
                draws,
                count,
            );
        }
    }

    /// Record up to eight linked unlit draws from one immutable asset span.
    ///
    /// # Safety
    /// The requested span must contain `count` initialized five-word draw
    /// records (first, length, material, RG and BA). Material indices must
    /// address initialized templates. Mesh ranges are relative to `mesh`.
    /// Keep the source records unchanged from their first use until the command
    /// buffer is reset or released. Use `draw_unlit_batch` for mutable rows.
    pub unsafe fn draw_unlit_asset_batch(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        materials: Array<UnlitMaterial>,
        batch: &UnlitAssetDraws,
    ) {
        if batch.count != 0 {
            gpu_api_begin_unlit_draws(self.slot);
            gpu_api_draw_unlit_asset_rows(
                self.slot,
                transform.data(),
                &UnlitRowsMesh::resolve(mesh),
                materials,
                batch,
            );
        }
    }

    /// Set an unlit position matrix and record its linked draw batch.
    ///
    /// # Safety
    /// The batch follows `draw_unlit_asset_batch` and `position` supplies 24
    /// readable Q16.16 matrix words. Use matching World and normal matrices
    /// before this transform is used with lit shading.
    pub unsafe fn draw_unlit_asset_batch_world(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        materials: Array<UnlitMaterial>,
        batch: &UnlitAssetDraws,
        position: Array<u16>,
    ) {
        let model = transform.data();
        gpu_api_model_set_unlit_world(model, position);
        if batch.count != 0 {
            gpu_api_begin_unlit_draws(self.slot);
            gpu_api_draw_unlit_asset_rows(
                self.slot,
                model,
                &UnlitRowsMesh::resolve(mesh),
                materials,
                batch,
            );
        }
    }

    /// Set the World position matrix and record linked draws from live owners.
    ///
    /// # Safety
    /// The asset rows and position follow the contract of
    /// `draw_unlit_asset_batch_world`, with ranges relative to the owning Mesh.
    pub unsafe fn draw_unlit_asset_batch_world_from_owners(
        &mut self,
        transform: &mut Transform,
        mesh: &Mesh,
        materials: Array<UnlitMaterial>,
        batch: &UnlitAssetDraws,
        position: Array<u16>,
    ) {
        let model = gpu_arena_data(transform.slot);
        gpu_api_model_set_unlit_world(model, position);
        if batch.count != 0 {
            gpu_api_begin_unlit_draws(self.slot);
            let backing = gpu_arena_data(mesh.slot);
            let source = UnlitRowsMesh {
                data: backing.as_ptr().addr(),
                first: 0,
                count: backing[GPU_MESH_COUNT],
            };
            gpu_api_draw_unlit_asset_rows(self.slot, model, &source, materials, batch);
        }
    }

    /// Resolve the World and mesh owners once for an ordinary unlit run.
    ///
    /// # Safety
    /// Keep this pass open and both owners alive through the run. Record only
    /// through this recorder until the run ends. Do not change pass bindings
    /// or start another recording between its calls.
    pub unsafe fn linked_unlit_assets(
        &mut self,
        scratch: &mut Transform,
        mesh: &Mesh,
    ) -> UnlitAssetRecorder {
        let backing = gpu_arena_data(mesh.slot);
        UnlitAssetRecorder {
            slot: self.slot,
            world: gpu_arena_data(scratch.slot).as_ptr().addr(),
            source: UnlitRowsMesh {
                data: backing.as_ptr().addr(),
                first: 0,
                count: backing[GPU_MESH_COUNT],
            },
            started: false,
            position: Ptr::from_addr(0),
        }
    }

    /// Record a transient World position. The recorder may update the scratch
    /// Transform when it needs the general binding path.
    ///
    /// # Safety
    /// The linked spans and position follow `draw_unlit_asset_batch_world`.
    pub unsafe fn draw_unlit_asset_batch_at_world(
        &mut self,
        scratch: &mut Transform,
        mesh: &Mesh,
        materials: Array<UnlitMaterial>,
        batch: &UnlitAssetDraws,
        position: Array<u16>,
    ) {
        if batch.count == 0 {
            return;
        }
        let slot = self.slot;
        gpu_api_begin_unlit_draws(slot);
        let model = gpu_api_stage_unlit_world(slot, scratch, position);
        let backing = gpu_arena_data(mesh.slot);
        let source = UnlitRowsMesh {
            data: backing.as_ptr().addr(),
            first: 0,
            count: backing[GPU_MESH_COUNT],
        };
        if batch.count == 1 {
            gpu_api_draw_unlit_asset_single(slot, model, &source, materials, batch);
        } else {
            gpu_api_draw_unlit_asset_rows(slot, model, &source, materials, batch);
        }
    }

    /// Record successive World positions for one immutable linked draw row.
    ///
    /// # Safety
    /// The row, material and positions satisfy draw_unlit_asset_batch_at_world.
    /// Supply 24 words per following position and keep the arrays readable.
    pub unsafe fn draw_unlit_asset_position_run(
        &mut self,
        scratch: &mut Transform,
        mesh: &Mesh,
        materials: Array<UnlitMaterial>,
        batch: &UnlitAssetDraws,
        run: &UnlitPositions,
    ) {
        gpu_api_checked(run.more < 8 && batch.count == 1, GpuCheck::Mesh);
        unsafe {
            self.draw_unlit_asset_batch_at_world(scratch, mesh, materials, batch, run.first);
        }
        if run.more == 0 {
            return;
        }
        let c = gpu_record_data(self.slot);
        let cache = GPU_UNLIT_ASSET_ROW.as_array();
        let index = self.slot * 8 + 3;
        if GPU_NATIVE_TEMPLATE_READY[0u16] == GPU_NATIVE_TEMPLATE_WORLD
            && gpu_mesh_template_ready(c) && cache[index + 1] == 1
        {
            // The first draw validated this immutable row and its associated read facts.
            let data = gpu_arena_data(mesh.slot);
            let entry = unsafe {
                Ptr::from_addr(data[GPU_MESH_DIRECTORY_CACHE])
                    .add((cache[index] * 2) as i16).as_u16_array()
            };
            let native = unsafe {
                Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520).as_u16_array()
            };
            let result = gpu_mesh_draw_position_run(c, native, entry, run.following, Ptr::from_addr(0), run.more);
            if result != PositionRunResult::NoRoom {
                gpu_api_checked(result == PositionRunResult::Recorded, GpuCheck::Mesh);
                return;
            }
            // Keep the ordinary per-row behavior when the remaining run does
            // not fit as a whole. A failed write poisons the recorder above.
        }
        let mut i = 0u16;
        while i < run.more {
            let pose = unsafe { run.following.as_ptr().add((i * 24) as i16).as_u16_array() };
            unsafe {
                self.draw_unlit_asset_batch_at_world(scratch, mesh, materials, batch, pose);
            }
            i += 1;
        }
    }

    /// Record meshlets in order, each with its own World and a shared material.
    ///
    /// # Safety
    /// The arrays contain one meshlet index per draw and 24 words per World.
    /// The first World is separate; the following Worlds use consecutive slots.
    pub unsafe fn draw_unlit_material_positions(
        &mut self, transform: &mut Transform, mesh: MeshPtr,
        material: &UnlitMaterial, run: &UnlitMeshletPositions,
    ) {
        let more = run.worlds.more;
        gpu_api_checked(more < 8, GpuCheck::Mesh);
        let mut i = 0u16;
        while i <= more {
            gpu_api_checked(run.meshlets[i] < mesh.count, GpuCheck::Mesh);
            i += 1;
        }
        let tint = UnlitTint { rg: 65535, ba: 65535 };
        let first = mesh.slice(run.meshlets[0u16], 1);
        unsafe {
            self.draw_unlit_material_at_world(transform, first, material, &tint, run.worlds.first);
        }
        if more == 0 { return; }
        let c = gpu_record_data(self.slot);
        if GPU_NATIVE_TEMPLATE_READY[0u16] == GPU_NATIVE_TEMPLATE_WORLD && gpu_mesh_template_ready(c)
            && mesh.first == 0
        {
            let data = mesh.data();
            let directory = unsafe { Ptr::from_addr(data[GPU_MESH_DIRECTORY_CACHE]).as_u16_array() };
            let native = unsafe {
                Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520).as_u16_array()
            };
            let result = gpu_mesh_draw_position_run(
                c, native, directory, run.worlds.following, run.meshlets.as_ptr().add(1), more,
            );
            if result != PositionRunResult::NoRoom {
                gpu_api_checked(result == PositionRunResult::Recorded, GpuCheck::Mesh);
                return;
            }
        }
        i = 0;
        while i < more {
            let pose = unsafe { run.worlds.following.as_ptr().add((i * 24) as i16).as_u16_array() };
            let range = mesh.slice(run.meshlets[i + 1], 1);
            unsafe { self.draw_unlit_material_at_world(transform, range, material, &tint, pose); }
            i += 1;
        }
    }

    /// Draw consecutive unlit meshlets with white RGB and a packed binding per
    /// meshlet. Each word holds the material index in the low byte and A8 in the high byte.
    ///
    /// # Safety
    /// `bindings` provides one readable word per meshlet. Every material index
    /// refers to an initialized entry in `materials`.
    pub unsafe fn draw_unlit_meshlets(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        materials: Array<UnlitMaterial>,
        bindings: Array<u16>,
    ) {
        if mesh.count == 0 {
            return;
        }
        gpu_api_begin_unlit_draws(self.slot);
        let data = mesh.data();
        let model = transform.data();
        let mut index: u16 = 0;
        while index < mesh.count {
            let binding = bindings[index];
            let first = index;
            index += 1;
            while index < mesh.count && bindings[index] == binding {
                index += 1;
            }
            let template = &materials[binding & 255];
            let material = unsafe { template.words.as_ptr().as_u16_array() };
            let draw = UnlitDraw {
                first: mesh.first + first,
                length: index - first,
                rg: 65535,
                ba: 255 | (binding & 65280),
            };
            gpu_api_draw_unlit_material(self.slot, model, data, material, &draw);
        }
    }

    /// Record ordered meshlets using a previously prepared unlit World palette.
    ///
    /// # Safety
    /// Meshlet bindings are readable palette indices. The palette's materials,
    /// tint keys, Transform and raster state match its preparation. Its material
    /// count covers every referenced template and is at most eight. Keep the
    /// prepared sectors, mesh and texture backing alive for the complete
    /// recorded GPU use.
    pub unsafe fn draw_unlit_meshlets_with_worlds(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        materials: Array<UnlitMaterial>,
        bindings: Array<u16>,
        worlds: &UnlitWorlds,
    ) {
        if mesh.count == 0 {
            return;
        }
        let slot = self.slot;
        gpu_api_begin_unlit_draws(slot);
        let first_sector = worlds.memory.first_sector;
        let count = worlds.memory.sector_count;
        let data = mesh.data();
        let model = transform.data();
        gpu_api_reserve_world_palette(slot, data, materials, worlds);
        let c = gpu_record_data(slot);
        let mut ready = gpu_mesh_template_ready(c);
        let mut index = 0u16;
        while index < mesh.count {
            let binding = bindings[index];
            gpu_api_checked(binding < count, GpuCheck::Mesh);
            let first = index;
            index += 1;
            while index < mesh.count && bindings[index] == binding {
                index += 1;
            }
            let length = index - first;
            let first = mesh.first + first;
            if ready {
                let entries = unsafe {
                    Ptr::from_addr(data[GPU_MESH_DIRECTORY_CACHE])
                        .add((first * 2) as i16)
                        .as_u16_array()
                };
                let fields = unsafe {
                    worlds
                        .words
                        .as_ptr()
                        .add((binding * 6) as i16)
                        .as_u16_array()
                };
                gpu_api_checked(
                    gpu_mesh_draw_published_world(slot, c, model, entries, length, fields),
                    GpuCheck::Mesh,
                );
            } else {
                let key = worlds.keys[binding];
                let material = unsafe { materials[key & 255].words.as_ptr().as_u16_array() };
                let draw = UnlitDraw {
                    first,
                    length,
                    rg: 65535,
                    ba: 255 | (key & 65280),
                };
                gpu_api_draw_unlit_material(slot, model, data, material, &draw);
                ready = gpu_mesh_template_ready(c);
            }
        }
    }

    /// Draw unlit native Billboard meshlets with offsets in units of 1/512.
    pub fn draw_billboard(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        material: MaterialPtr,
        view: &TextureView,
        facing: BillboardFacing,
    ) {
        gpu_api_draw_textured(
            self.slot,
            transform,
            mesh,
            material,
            view,
            facing as u16 + 1,
        );
    }
    pub fn draw_ui(&mut self, grid: UiGridPtr, clip: CellRect) {
        gpu_unlit_end(self.slot);
        gpu_api_checked(
            gpu_record_data(self.slot)[GPU_GROUP_RECORDING] == 0,
            GpuCheck::Prepared,
        );
        if clip.width == 0 || clip.height == 0 {
            return;
        }
        let data = grid.data();
        let facts: Buf<u16, 8> = Buf::new([
            data[GPU_UI_GRID_BASE],
            data[GPU_UI_GRID_COUNT],
            ResourceFactKind::Grid as u16,
            GPU_FACT_READ,
            data[GPU_UI_GRID_ATLAS_BASE],
            data[GPU_UI_GRID_ATLAS_COUNT],
            ResourceFactKind::Atlas as u16,
            GPU_FACT_READ,
        ]);
        let fact_plan: Buf<u16, 2> = Buf::new([0; 2]);
        gpu_api_checked(
            gpu_record_resource_room(self.slot, facts.as_array(), 2, fact_plan.as_array()),
            GpuCheck::UiGrid,
        );
        let native = unsafe {
            gpu_native_scratch()
                .as_ptr()
                .add(GPU_SCRATCH_UI as i16)
                .as_u16_array()
        };
        gpu_api_checked(gpu_ui_descriptor_prepare(data, native), GpuCheck::UiGrid);
        gpu_api_checked(
            gpu_ui_packet_draw(self.slot, native, clip.x, clip.y, clip.width, clip.height),
            GpuCheck::UiGrid,
        );
        gpu_record_resource_commit(self.slot, facts.as_array(), 2, fact_plan.as_array());
    }

    /// Draw a meshlet range with the prepared Transform and View and a fixed binding.
    /// Ordinary draw, prepared part, UI or copy commands end the bank phase.
    pub fn draw_unlit(&mut self, bank: &UnlitBank, binding: u16, first: u16, count: u16) {
        gpu_api_checked(
            gpu_unlit_draw(
                self.slot,
                unsafe { Ptr::from_addr(bank.data).as_u16_array() },
                binding,
                first,
                count,
                Ptr::from_addr(0),
            ),
            GpuCheck::Mesh,
        );
    }

    /// Draw up to eight individual meshlets with one fixed unlit binding.
    /// The indices are consumed in order and may repeat.
    ///
    /// # Safety
    /// `indices` is a nonzero CPU pointer to `count` readable words.
    pub unsafe fn draw_unlit_indexed(
        &mut self,
        bank: &UnlitBank,
        binding: u16,
        indices: Array<u16>,
        count: u16,
    ) {
        gpu_api_checked(
            gpu_unlit_draw(
                self.slot,
                unsafe { Ptr::from_addr(bank.data).as_u16_array() },
                binding,
                0,
                count,
                indices.as_ptr(),
            ),
            GpuCheck::Mesh,
        );
    }
}
impl Drop for Pass {
    fn drop(&mut self) {
        if !gpu_record_close_pass(self.slot) {
            gpu_api_fail(GpuFault::OpenPassDrop, self.slot, 0);
        }
    }
}
impl Display {
    pub fn open() -> Self {
        Self::open_with_format(DisplayFormat::Rgb565)
    }
    pub fn open_with_format(format: DisplayFormat) -> Self {
        if !gpu_present_open_with_format(format) {
            gpu_api_fail(GpuFault::DisplayOpen, 0, 0);
        }
        Display { identity: 1 }
    }
    pub fn frame_index(&self) -> u16 {
        dev_recv(DISPLAY_DEVICE, DISPLAY_FRAME_INDEX)
    }
    pub fn set_next_swap(&mut self, color: ColorBufferPtr) {
        if !gpu_present_set_next(color.data()[0u16]) {
            gpu_api_fail(GpuFault::DisplaySwap, 0, 0);
        }
    }
    /// Queue a swap and return the VBlank it targets during healthy scanout.
    /// Wait for retirement before reusing the old front buffer.
    pub fn queue_swap_vblank(&mut self, color: ColorBufferPtr) -> u16 {
        let before = self.frame_index();
        self.set_next_swap(color);
        let after = self.frame_index();
        // NEXT_SWAP on the frame edge is processed after the swap logic. If
        // staging crossed the edge, Pending distinguishes the two orderings.
        if before != after && dev_recv(DISPLAY_DEVICE, DISPLAY_SWAP_COMMAND) & 1 == 0 {
            after
        } else {
            after + 1
        }
    }
    /// Stage the pixel interpretation together with its completed framebuffer.
    pub fn set_next_swap_with_format(&mut self, color: ColorBufferPtr, format: DisplayFormat) {
        if !gpu_present_set_next_with_format(color.data()[0u16], format) {
            gpu_api_fail(GpuFault::DisplaySwap, 0, 0);
        }
    }
    pub fn wait_vblank(&mut self) {
        if !gpu_present_wait_vblank() {
            gpu_api_fail(GpuFault::DisplayWait, 0, 0);
        }
    }
    /// Wait until the frame index differs from the caller's last observation.
    /// The caller must retire any queued swap before waiting for a frame edge.
    pub fn wait_vblank_after(&mut self, frame: u16) {
        if GPU_PRESENT.pending != 0 || !gpu_present_wait_frame(frame) {
            gpu_api_fail(GpuFault::DisplayWait, 0, 0);
        }
    }
    // One observation of the queued swap, including old-read retirement.
    // With no owned request this reports stable/idle, not a new frame edge.
    pub fn try_wait_swap(&mut self) -> bool {
        let status = gpu_present_poll();
        if status == PresentPoll::Fault {
            gpu_api_fail(GpuFault::DisplayWait, 0, 0);
        }
        status != PresentPoll::Pending
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        // Keep pending request metadata until hardware retirement is observed.
        GPU_PRESENT.ready = 0;
    }
}

// Read-only capture consumer bridge; this never owns or submits a buffer.
mod gpu_scene_math;
use gpu_scene_math::*;
mod gpu_scene_objects;
use gpu_scene_objects::*;
mod gpu_scene_transforms;
use gpu_scene_transforms::*;
mod gpu_source_revision;
use gpu_source_revision::*;
mod gpu_ui_grid;
use gpu_ui_grid::*;
mod gpu_ui_packet;
use gpu_ui_packet::*;

// Check contexts are wire diagnostics, not arena resource kinds.
#[repr(u16)]
#[derive(Copy, Clone)]
enum GpuCheck {
    Camera = 1,
    Transform = 2,
    Material = 3,
    State = 4,
    Mesh = 5,
    Texture = 6,
    View = 7,
    Color = 8,
    Depth = 9,
    UiAtlas = 10,
    UiGrid = 11,
    TargetBinding = 14,
    Prepared = 15,
    GeometryProgram = 16,
    ScratchData = 17,
}

fn gpu_api_object(large: bool, kind: GpuObjectKind) -> u16 {
    let slot = gpu_arena_alloc(large, kind);
    if slot == 0 {
        gpu_api_fail(GpuFault::ObjectAllocation, kind as u16, 0);
    }
    slot
}
fn gpu_api_checked(ok: bool, context: GpuCheck) {
    if !ok {
        gpu_api_fail(GpuFault::ObjectValidation, context as u16, 0);
    }
}
impl Projection {
    pub const fn from_focal_pixels(focal: fix32, far: fix32) -> Self {
        let result: ProjectionResult = gpu_scene_projection_focal_desc(focal, far);
        assert!(result.valid);
        result.value
    }
    pub const fn from_vertical_fov(angle: fix32, far: fix32) -> Self {
        let result: ProjectionResult = gpu_scene_projection_fov_desc(angle, far, false);
        assert!(result.valid);
        result.value
    }
    pub const fn from_horizontal_fov(angle: fix32, far: fix32) -> Self {
        let result: ProjectionResult = gpu_scene_projection_fov_desc(angle, far, true);
        assert!(result.valid);
        result.value
    }
}

#[rcc_resource]
pub struct Camera {
    slot: u16,
}
impl Camera {
    pub fn new(desc: CameraDesc) -> Self {
        let slot = gpu_api_object(true, GpuObjectKind::Camera);
        gpu_api_checked(
            gpu_scene_camera_init(gpu_arena_data(slot), desc),
            GpuCheck::Camera,
        );
        gpu_api_checked(gpu_camera_revision(gpu_arena_data(slot)), GpuCheck::Camera);
        Camera { slot: slot }
    }

    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3, projection: Projection) -> Self {
        let slot = gpu_api_object(true, GpuObjectKind::Camera);
        gpu_api_checked(
            gpu_scene_camera_init_look_at(gpu_arena_data(slot), eye, target, up, projection),
            GpuCheck::Camera,
        );
        gpu_api_checked(gpu_camera_revision(gpu_arena_data(slot)), GpuCheck::Camera);
        Camera { slot: slot }
    }
    pub fn view(&self) -> Mat3x4 {
        gpu_api_camera_view(gpu_arena_data(self.slot))
    }

    pub fn set_pose(&mut self, eye: Vec3, angles: Vec3) {
        gpu_api_camera_set_pose(gpu_arena_data(self.slot), eye, angles)
    }

    pub fn set_projection(&mut self, projection: Projection) {
        gpu_api_camera_set_projection(gpu_arena_data(self.slot), projection)
    }

    pub fn set_look_at(&mut self, eye: Vec3, target: Vec3, up: Vec3) {
        gpu_api_camera_set_look_at(gpu_arena_data(self.slot), eye, target, up)
    }

    pub fn set_look_at_y_up(&mut self, eye: Vec3, target: Vec3) {
        gpu_api_camera_set_look_at_y_up(gpu_arena_data(self.slot), eye, target)
    }

    pub fn set_look_to(&mut self, eye: Vec3, direction: Vec3, up: Vec3) {
        gpu_api_camera_set_look_to(gpu_arena_data(self.slot), eye, direction, up)
    }

    pub fn set_view(&mut self, view: Mat3x4) {
        gpu_api_camera_set_view(gpu_arena_data(self.slot), view)
    }

    pub fn ptr(&self) -> CameraPtr {
        CameraPtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for Camera {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, true, GpuObjectKind::Camera) {
            gpu_api_fail(
                GpuFault::ObjectRelease,
                GpuObjectKind::Camera as u16,
                self.slot,
            );
        }
    }
}

#[rcc_resource]
pub struct Transform {
    slot: u16,
}
impl Transform {
    pub fn new(pose: Pose) -> Self {
        let slot = gpu_api_object(true, GpuObjectKind::Transform);
        gpu_api_checked(
            gpu_scene_model_init(gpu_arena_data(slot), pose),
            GpuCheck::Transform,
        );
        gpu_api_checked(
            gpu_model_revision(gpu_arena_data(slot)),
            GpuCheck::Transform,
        );
        Transform { slot: slot }
    }
    pub fn from_matrices(mut world: Mat3x4, mut normal: Mat3x3) -> Self {
        let slot = gpu_api_object(true, GpuObjectKind::Transform);
        gpu_api_checked(
            gpu_scene_model_matrices(
                gpu_arena_data(slot),
                view_of(&mut world),
                view_of(&mut normal),
            ),
            GpuCheck::Transform,
        );
        gpu_api_checked(
            gpu_model_revision(gpu_arena_data(slot)),
            GpuCheck::Transform,
        );
        Transform { slot: slot }
    }

    pub fn world(&self) -> Mat3x4 {
        gpu_api_model_world(gpu_arena_data(self.slot))
    }
    pub fn normal(&self) -> Mat3x3 {
        gpu_api_model_normal(gpu_arena_data(self.slot))
    }

    pub fn set_pose(&mut self, pose: Pose) {
        gpu_api_model_set_pose(gpu_arena_data(self.slot), pose)
    }

    pub fn set_matrices(&mut self, world: Mat3x4, normal: Mat3x3) {
        gpu_api_model_set_matrices(gpu_arena_data(self.slot), world, normal)
    }

    /// Replace the affine World data on the live owner for unlit drawing.
    ///
    /// # Safety
    /// Supply 24 readable Q16.16 position words.
    /// Supply a matching normal matrix before using lit shading.
    pub unsafe fn set_unlit_world(&mut self, words: Array<u16>) {
        gpu_api_model_set_unlit_world(gpu_arena_data(self.slot), words);
    }

    pub fn ptr(&self) -> TransformPtr {
        TransformPtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for Transform {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, true, GpuObjectKind::Transform) {
            gpu_api_fail(
                GpuFault::ObjectRelease,
                GpuObjectKind::Transform as u16,
                self.slot,
            );
        }
    }
}

#[rcc_resource]
pub struct Material {
    slot: u16,
}
impl Material {
    pub fn new(desc: MaterialDesc) -> Self {
        let slot = gpu_api_object(false, GpuObjectKind::Material);
        gpu_api_checked(
            gpu_scene_material_init(gpu_arena_data(slot), desc),
            GpuCheck::Material,
        );
        Material { slot: slot }
    }

    pub fn set_uniform_color(&mut self, color: Rgba8) {
        gpu_api_material_set_uniform_color(gpu_arena_data(self.slot), color)
    }

    pub fn set_specular(&mut self, color: Rgb8, shininess: Shininess) {
        gpu_api_material_set_specular(gpu_arena_data(self.slot), color, shininess)
    }

    pub fn set_response(&mut self, ambient: fix32, directional: fix32) {
        gpu_api_material_set_response(gpu_arena_data(self.slot), ambient, directional)
    }

    pub fn set_unlit(&mut self, unlit: bool) {
        gpu_api_material_set_unlit(gpu_arena_data(self.slot), unlit)
    }

    pub fn ptr(&self) -> MaterialPtr {
        MaterialPtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for Material {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, false, GpuObjectKind::Material) {
            gpu_api_fail(
                GpuFault::ObjectRelease,
                GpuObjectKind::Material as u16,
                self.slot,
            );
        }
    }
}

#[rcc_resource]
pub struct RenderState {
    slot: u16,
}
impl RenderState {
    pub fn new(desc: RenderStateDesc) -> Self {
        let slot = gpu_api_object(false, GpuObjectKind::State);
        gpu_api_checked(
            gpu_scene_state_init(gpu_arena_data(slot), desc),
            GpuCheck::State,
        );
        RenderState { slot: slot }
    }

    pub fn set_depth(&mut self, func: DepthFunc, write: bool) {
        gpu_api_render_state_set_depth(gpu_arena_data(self.slot), func, write)
    }

    pub fn set_blend(&mut self, mode: BlendMode) {
        gpu_api_render_state_set_blend(gpu_arena_data(self.slot), mode)
    }

    pub fn set_filter(&mut self, filter: TextureFilter) {
        gpu_api_render_state_set_filter(gpu_arena_data(self.slot), filter)
    }

    /// Bias mip selection in levels, quantized down to 1/16. Range: [-8, 8).
    pub fn set_lod_bias(&mut self, bias: fix32) {
        gpu_api_render_state_set_lod_bias(gpu_arena_data(self.slot), bias)
    }

    pub fn set_lighting(&mut self, light: Lighting) {
        gpu_api_render_state_set_lighting(gpu_arena_data(self.slot), light)
    }

    pub fn ptr(&self) -> RenderStatePtr {
        RenderStatePtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for RenderState {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, false, GpuObjectKind::State) {
            gpu_api_fail(
                GpuFault::ObjectRelease,
                GpuObjectKind::State as u16,
                self.slot,
            );
        }
    }
}

#[rcc_resource]
pub struct Texture {
    slot: u16,
}
impl Texture {
    pub fn from_native(desc: TextureDesc) -> Self {
        let slot = gpu_api_object(false, GpuObjectKind::Texture);
        gpu_api_checked(
            gpu_scene_texture_init(gpu_arena_data(slot), desc),
            GpuCheck::Texture,
        );
        Texture { slot: slot }
    }

    pub fn view(&self) -> TextureView {
        let view = TextureView {
            words: Buf::new([0; 6]),
        };
        gpu_scene_texture_view(view.data(), gpu_arena_data(self.slot));
        view
    }

    pub fn ptr(&self) -> TexturePtr {
        TexturePtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for Texture {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, false, GpuObjectKind::Texture) {
            gpu_api_fail(
                GpuFault::ObjectRelease,
                GpuObjectKind::Texture as u16,
                self.slot,
            );
        }
    }
}

#[derive(Copy, Clone)]
pub struct UiAtlasDesc {
    pub memory: GpuMemory,
    pub glyph_count: u16,
}
impl UiAtlasDesc {
    /// Caller guarantees immutable, exclusive backing storage for the atlas.
    /// Native records occupy 256 bytes; their base is 64-KiB aligned.
    pub const unsafe fn from_asset(asset: AssetBytes) -> Self {
        debug_assert!(asset.first_sector & 511 == 0);
        debug_assert!(asset.byte_len_hi == 0);
        debug_assert!(asset.byte_len_lo != 0 && asset.byte_len_lo & 255 == 0);
        Self {
            memory: unsafe { GpuMemory::from_asset(asset) },
            glyph_count: asset.byte_len_lo / 256,
        }
    }
}

#[rcc_resource]
pub struct UiAtlas {
    slot: u16,
}
impl UiAtlas {
    /// Caller owns the immutable external allocation for the atlas's lifetime.
    pub fn from_desc(desc: UiAtlasDesc) -> Self {
        Self::from_native(desc.memory, desc.glyph_count)
    }
    pub fn from_native(memory: GpuMemory, glyph_count: u16) -> Self {
        let slot = gpu_api_object(false, GpuObjectKind::UiAtlas);
        gpu_api_checked(
            gpu_ui_atlas_init(gpu_arena_data(slot), memory, glyph_count),
            GpuCheck::UiAtlas,
        );
        UiAtlas { slot: slot }
    }

    pub fn ptr(&self) -> UiAtlasPtr {
        UiAtlasPtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for UiAtlas {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, false, GpuObjectKind::UiAtlas) {
            gpu_api_fail(
                GpuFault::ObjectRelease,
                GpuObjectKind::UiAtlas as u16,
                self.slot,
            );
        }
    }
}

#[rcc_resource]
pub struct UiGrid {
    slot: u16,
}
impl UiGrid {
    pub fn from_storage(storage: UiGridStorage, atlas: &UiAtlas) -> Self {
        Self::from_memory(GpuMemory::from_buffer(storage.storage), atlas)
    }
    pub fn clear(&mut self) {
        let ptr = self.ptr();
        ptr.clear()
    }
    pub fn from_memory(memory: GpuMemory, atlas: &UiAtlas) -> Self {
        let slot = gpu_api_object(false, GpuObjectKind::UiGrid);
        gpu_api_checked(
            gpu_ui_grid_init(gpu_arena_data(slot), memory, gpu_arena_data(atlas.slot)),
            GpuCheck::UiGrid,
        );
        UiGrid { slot: slot }
    }

    pub fn fill(&mut self, glyph: u8) {
        gpu_api_ui_fill(gpu_arena_data(self.slot), glyph)
    }

    /// Write one row without repeating its length in a CellRect.
    pub fn write_text(&mut self, x: u16, y: u16, glyphs: &[u8]) {
        self.write(
            CellRect {
                x: x,
                y: y,
                width: glyphs.len() as u16,
                height: 1,
            },
            glyphs,
        );
    }
    /// Replace exactly one cell, preserving the adjacent packed byte.
    pub fn write_glyph(&mut self, x: u16, y: u16, glyph: u8) {
        gpu_api_ui_write_glyph(gpu_arena_data(self.slot), x, y, glyph)
    }
    pub fn write(&mut self, rect: CellRect, glyphs: &[u8]) {
        gpu_api_ui_write(gpu_arena_data(self.slot), rect, glyphs)
    }

    pub fn ptr(&self) -> UiGridPtr {
        UiGridPtr {
            handle: gpu_arena_handle(self.slot),
        }
    }
    pub fn release(self) {
        drop(self);
    }
}
impl Drop for UiGrid {
    fn drop(&mut self) {
        if !gpu_arena_free(self.slot, false, GpuObjectKind::UiGrid) {
            gpu_api_fail(
                GpuFault::ObjectRelease,
                GpuObjectKind::UiGrid as u16,
                self.slot,
            );
        }
    }
}

/// Native texture binding for an unlit, non-specular draw.
pub struct UnlitMaterial {
    words: Buf<u16, 3>,
}
impl UnlitMaterial {
    pub const fn colored() -> Self {
        Self {
            words: Buf::new([0, 0, 0]),
        }
    }
    pub const fn textured(desc: TextureDesc, address: TextureAddressMode) -> Self {
        let layout = TextureLayout {
            size_log2: desc.size_log2,
            full_mip: desc.full_mip,
            format: desc.format,
        };
        assert!(desc.size_log2 <= 10 && desc.memory.first_sector & 1 == 0);
        assert!(desc.memory.sector_count >= layout.required_sectors());
        Self {
            words: Buf::new([
                desc.memory.first_sector,
                desc.memory.sector_count,
                desc.size_log2
                    | ((desc.full_mip as u16) << 4)
                    | ((desc.format as u16) << 8)
                    | ((address as u16) << 9),
            ]),
        }
    }
}

/// A texture sampling description borrowed only during recording.
pub struct TextureView {
    words: Buf<u16, 6>,
}
impl TextureView {
    /// Prepare a sampling description directly from immutable native storage.
    /// Const asset declarations can keep this six-word template resident.
    pub const fn from_native(desc: TextureDesc, address: TextureAddressMode) -> Self {
        assert!(desc.size_log2 <= 10 && desc.memory.first_sector & 1 == 0);
        let layout = TextureLayout {
            size_log2: desc.size_log2,
            full_mip: desc.full_mip,
            format: desc.format,
        };
        assert!(desc.memory.sector_count >= layout.required_sectors());
        let size = 1u16 << desc.size_log2;
        Self {
            words: Buf::new([
                desc.memory.first_sector,
                desc.memory.sector_count,
                desc.size_log2,
                (desc.full_mip as u16) | ((desc.format as u16) << 2) | ((address as u16) << 3),
                size,
                size,
            ]),
        }
    }
    fn data(&self) -> Array<u16> {
        self.words.as_array()
    }

    pub fn set_address_mode(&mut self, mode: TextureAddressMode) {
        let mut data = self.data();
        gpu_api_checked(data[GPU_VIEW_FLAGS] & 2 == 0, GpuCheck::View);
        data[GPU_VIEW_FLAGS] = (data[GPU_VIEW_FLAGS] & 55) | ((mode as u16) << 3);
    }

    /// Limit the chain to a minimum side of 1, 2, 4 or 8 texels.
    /// ClampToEdge also clamps each selected grid cell independently.
    pub fn set_min_mip_size(&mut self, size_log2: u16) {
        let mut data = self.data();
        gpu_api_checked(
            size_log2 <= 3 && size_log2 <= data[GPU_VIEW_EXPONENT],
            GpuCheck::View,
        );
        gpu_api_checked(
            size_log2 == 0 || data[GPU_VIEW_FLAGS] & 3 == 1,
            GpuCheck::View,
        );
        data[GPU_VIEW_FLAGS] = (data[GPU_VIEW_FLAGS] & 15) | (size_log2 << 4);
    }

    /// Divide each axis into 1, 2, 4 or 8 cells and clamp within the UV's cell.
    /// Full mips are required for nonzero grids. UV endpoints must stay inside
    /// their intended cell; a boundary belongs to the next cell.
    pub fn set_atlas_grid(&mut self, grid_log2: u16) {
        self.set_min_mip_size(grid_log2);
        self.set_address_mode(TextureAddressMode::ClampToEdge);
    }

    pub fn width(&self) -> u16 {
        gpu_scene_view_width(self.data())
    }
    pub fn height(&self) -> u16 {
        gpu_scene_view_height(self.data())
    }
}

fn gpu_api_set_camera(slot: u16, camera: CameraPtr) {
    let camera_slot = gpu_arena_resolve(camera.handle, GpuObjectKind::Camera);
    let data = gpu_arena_data(camera_slot);
    gpu_api_checked(gpu_bind_desired(slot, true, data), GpuCheck::Camera);
}
fn gpu_api_set_state(slot: u16, state: RenderStatePtr) {
    gpu_api_checked(gpu_bind_desired(slot, false, state.data()), GpuCheck::State);
}
#[repr(u16)]
#[derive(Copy, Clone)]
/// Describes the baked layout. Vertical offsets occupy H (bits 29:20);
/// camera-plane offsets occupy S/T (bits 19:0). Both use the same entry.
pub enum BillboardFacing {
    Vertical,
    CameraPlane,
}

/// Select a resident GP entry for a single draw, including all its meshlets.
#[derive(Copy, Clone)]
pub struct VertexEntry {
    flags: u16,
}
impl VertexEntry {
    pub const fn new(pc: u16) -> Self {
        // The compact image has T at 128..192 and Matrix at 192..256
        // and 448..512. A Matrix entry could resume into itself forever.
        assert!(pc & 15 == 0 && (pc < 128 || (pc >= 256 && pc < 448)));
        // Bit 8 distinguishes explicit PC 0 from the automatic entry.
        Self {
            flags: 0x100 | (pc >> 1),
        }
    }
    pub const fn billboard(pc: u16, facing: BillboardFacing) -> Self {
        let entry = Self::new(pc);
        Self {
            flags: entry.flags | (facing as u16 + 1),
        }
    }
}

fn gpu_api_draw_textured(
    slot: u16,
    transform: TransformPtr,
    mesh: MeshPtr,
    material: MaterialPtr,
    view: &TextureView,
    vertex: u16,
) {
    gpu_api_draw(
        slot,
        gpu_arena_resolve(transform.handle, GpuObjectKind::Transform),
        mesh,
        gpu_arena_resolve(material.handle, GpuObjectKind::Material),
        view.words.as_ptr(),
        vertex,
    );
}
fn gpu_api_draw_colored(
    slot: u16,
    transform: TransformPtr,
    mesh: MeshPtr,
    material: MaterialPtr,
    vertex: u16,
) {
    gpu_api_draw(
        slot,
        gpu_arena_resolve(transform.handle, GpuObjectKind::Transform),
        mesh,
        gpu_arena_resolve(material.handle, GpuObjectKind::Material),
        Ptr::from_addr(0),
        vertex,
    );
}

impl Drop for PreparedPart {
    fn drop(&mut self) {
        gpu_group_abandon(self.slot);
    }
}
impl PreparedPart {
    /// Before any draw, require replay in a matching CP material/response state.
    /// The first ordinary World draw defines that state; subsequent draws may
    /// vary transform/tint. Billboards and state changes are rejected. No entry
    /// restoration commands are recorded, and each marked range uploads World.
    pub fn share_state(&mut self) {
        self.set_shared_state(GPU_GROUP_SHARE_RESPONSE);
    }

    /// Require matching CP material at replay. World and geometry responses
    /// remain local to each slice. This also supports Billboard draws.
    pub fn share_material(&mut self) {
        self.set_shared_state(GPU_GROUP_SHARE_MATERIAL);
    }

    fn set_shared_state(&mut self, mode: u16) {
        let mut record = gpu_record_data(self.slot);
        gpu_api_checked(
            record[GPU_RECORD_COMMAND_USED] == 0 && record[GPU_RECORD_PUSH_USED] == 0,
            GpuCheck::Prepared,
        );
        record[GPU_GROUP_SHARED_STATE] = mode;
    }
    /// Mark a range endpoint and return its unpadded instruction offset.
    /// The next draw uploads World. Non-shared parts also install material.
    pub fn mark_slice(&mut self) -> u16 {
        let mut record = gpu_record_data(self.slot);
        let first = record[GPU_RECORD_COMMAND_USED] >> 1;
        gpu_api_checked(
            gpu_group_mark_slice(record[GPU_GROUP_RECORDING], first),
            GpuCheck::Prepared,
        );
        #[cfg(gpu_debug)]
        {
            record[GPU_GROUP_SLICE_START] = first;
        }
        let mode = record[GPU_GROUP_SHARED_STATE] & 3;
        record[GPU_RECORD_VALID] &= 65535 ^ 4;
        if mode != GPU_GROUP_SHARE_RESPONSE {
            record[GPU_RECORD_VALID] &= 65535 ^ GPU_BIND_RESPONSE_VALID;
        }
        if mode == 0 {
            record[GPU_RECORD_VALID] &= 65535 ^ 2;
        }
        first
    }

    /// Publish this part for use in later passes.
    pub fn finish(self) {
        gpu_api_checked(gpu_group_end(self.slot, false), GpuCheck::Prepared);
        resource_disarm(self);
    }

    /// Publish nonempty `share_state` draws with a separate resident setup span.
    pub fn finish_with_shared_setup(self) {
        gpu_api_checked(gpu_group_end(self.slot, true), GpuCheck::Prepared);
        resource_disarm(self);
    }
    pub fn set_state(&mut self, state: RenderStatePtr) {
        gpu_api_set_state(self.slot, state);
    }
    pub fn draw(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        material: MaterialPtr,
        view: &TextureView,
    ) {
        gpu_api_draw_textured(self.slot, transform, mesh, material, view, 0);
    }
    /// # Safety
    /// The selected vertex program must be resident and compatible with the
    /// mesh and bindings at execution time, including on every replay.
    pub unsafe fn draw_with_entry(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        material: MaterialPtr,
        view: &TextureView,
        entry: VertexEntry,
    ) {
        gpu_api_draw_textured(self.slot, transform, mesh, material, view, entry.flags);
    }
    pub fn draw_colored(&mut self, transform: TransformPtr, mesh: MeshPtr, material: MaterialPtr) {
        gpu_api_draw_colored(self.slot, transform, mesh, material, 0);
    }
    /// # Safety
    /// Same residency and vertex format requirements as draw_with_entry.
    pub unsafe fn draw_colored_with_entry(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        material: MaterialPtr,
        entry: VertexEntry,
    ) {
        gpu_api_draw_colored(self.slot, transform, mesh, material, entry.flags);
    }
    pub fn draw_billboard(
        &mut self,
        transform: TransformPtr,
        mesh: MeshPtr,
        material: MaterialPtr,
        view: &TextureView,
        facing: BillboardFacing,
    ) {
        gpu_api_draw_textured(
            self.slot,
            transform,
            mesh,
            material,
            view,
            facing as u16 + 1,
        );
    }
}
fn gpu_api_begin_unlit_draws(slot: u16) {
    gpu_api_checked(slot < 2, GpuCheck::Mesh);
    gpu_unlit_end(slot);
    if GPU_NATIVE_TEMPLATE_READY[0u16] >= GPU_NATIVE_TEMPLATE_WORLD {
        GPU_NATIVE_TEMPLATE_READY[0u16] = 1;
    }
    let c = gpu_record_data(slot);
    if c[GPU_RECORD_PHASE] != RecordPhase::PassOpen as u16 || c[GPU_RECORD_VALID] & 24 != 24 {
        gpu_api_fail(GpuFault::DrawBindings, slot, 0);
    }
}

#[inline]
fn gpu_api_stage_unlit_world(slot: u16, scratch: &mut Transform, position: Array<u16>) -> Array<u16> {
    let model = gpu_arena_data(scratch.slot);
    gpu_api_stage_unlit_world_data(slot, model, position);
    model
}

#[inline]
fn gpu_api_stage_unlit_world_data(slot: u16, model: Array<u16>, position: Array<u16>) {
    if GPU_NATIVE_TEMPLATE_READY[0u16] == 1 && gpu_mesh_template_ready(gpu_record_data(slot)) {
        let native = unsafe {
            Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520).as_u16_array()
        };
        gpu_bind_world_prepare(position, native, true);
        GPU_NATIVE_TEMPLATE_READY[0u16] = GPU_NATIVE_TEMPLATE_POSITION;
    } else {
        gpu_api_model_set_unlit_world(model, position);
    }
}

/// Runtime modulation for a fixed unlit material.
pub struct UnlitTint {
    pub rg: u16,
    pub ba: u16,
}

/// Immutable asset records for one unlit draw batch.
pub struct UnlitAssetDraws {
    pub asset: AssetBytes,
    pub word: u16,
    pub count: u16,
    pub half_color: bool,
}

pub struct UnlitPositions {
    pub first: Array<u16>,
    pub following: Array<u16>,
    pub more: u16,
}

pub struct UnlitMeshletPositions {
    pub worlds: UnlitPositions,
    pub meshlets: Array<u16>,
}

struct UnlitRowsMesh {
    data: u16,
    first: u16,
    count: u16,
}

/// Resolved owners for consecutive ordinary draws in one pass.
pub struct UnlitAssetRecorder {
    slot: u16,
    world: u16,
    source: UnlitRowsMesh,
    started: bool,
    position: Ptr,
}

impl UnlitAssetRecorder {
    /// Get the 24 writable position words for the next batch.
    ///
    /// # Safety
    /// The pass and owners still satisfy the contract of linked_unlit_assets.
    /// Provide a writable 24-word fallback. Fill all 24 returned words before
    /// drawing. Use the returned view only for this position and its draws.
    pub unsafe fn position_words(&mut self, fallback: Array<u16>) -> Array<u16> {
        let slot = self.slot;
        if !self.started {
            gpu_api_begin_unlit_draws(slot);
            self.started = true;
        }
        if self.position.addr() == 0 {
            if GPU_NATIVE_TEMPLATE_READY[0u16] == 0
                || !gpu_mesh_template_ready(gpu_record_data(slot))
            {
                return fallback;
            }
            let base = (GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520;
            self.position = Ptr::from_addr(base + GPU_SCRATCH_INSTANCE);
            // Consecutive linked draws keep the template and its fixed
            // position padding live for the remainder of the run.
            unsafe {
                self.position.write(24, 0);
                self.position.write(25, 1);
            }
        }
        unsafe { self.position.as_u16_array() }
    }

    /// # Safety
    /// The pass and owners still satisfy the contract of linked_unlit_assets.
    /// Record up to eight rows with the filled view from position_words. The draw rows satisfy
    /// draw_unlit_asset_batch_at_world. The caller must keep DSEG3 available
    /// for draw rows and restore its original mapping after the run.
    pub unsafe fn draw(
        &mut self,
        materials: Array<UnlitMaterial>,
        batch: &UnlitAssetDraws,
        position: Array<u16>,
    ) {
        unsafe { self.draw_linked(materials, batch, position, false) };
    }

    /// Record a linked sequence with one meshlet per draw and one material.
    ///
    /// # Safety
    /// Follow the contracts of draw and linked_unlit_assets. Each row must
    /// be one valid meshlet, use the same initialized material, and have a
    /// different tint from the previous row after applying half_color.
    /// The first meshlet must have vertices to establish World for reuse.
    pub unsafe fn draw_tint_run(
        &mut self,
        materials: Array<UnlitMaterial>,
        batch: &UnlitAssetDraws,
        position: Array<u16>,
    ) {
        unsafe { self.draw_linked(materials, batch, position, true) };
    }

    #[inline]
    fn stage_world(&mut self, position: Array<u16>) -> Array<u16> {
        let slot = self.slot;
        let world = unsafe { Ptr::from_addr(self.world).as_u16_array() };
        if self.position.addr() != 0 {
            GPU_NATIVE_TEMPLATE_READY[0u16] = GPU_NATIVE_TEMPLATE_POSITION;
        } else {
            if GPU_NATIVE_TEMPLATE_READY[0u16] >= GPU_NATIVE_TEMPLATE_WORLD {
                GPU_NATIVE_TEMPLATE_READY[0u16] = 1;
            }
            gpu_api_stage_unlit_world_data(slot, world, position);
        }
        world
    }

    /// Record CPU-built five-word rows with the same World template as linked assets.
    ///
    /// # Safety
    /// Fill the view returned by position_words and pass it as position.
    /// Keep the pass and owners valid as for draw. Supply 1..=8 contiguous
    /// rows outside DSEG3 following the draw_unlit_batch layout.
    pub unsafe fn draw_rows(
        &mut self, materials: Array<UnlitMaterial>, rows: Array<u16>,
        count: u16, position: Array<u16>,
    ) {
        gpu_api_checked(count != 0 && count <= 8, GpuCheck::Mesh);
        let world = self.stage_world(position);
        gpu_api_draw_unlit_rows(self.slot, world, &self.source, materials, rows, count);
    }

    #[inline]
    unsafe fn draw_linked(
        &mut self,
        materials: Array<UnlitMaterial>,
        batch: &UnlitAssetDraws,
        position: Array<u16>,
        tint_run: bool,
    ) {
        if batch.count == 0 {
            return;
        }
        let slot = self.slot;
        let world = self.stage_world(position);
        let sector = batch.asset.first_sector;
        let first = sector + (batch.word >> 6);
        let offset = ((first & 255) << 6) | (batch.word & 63);
        let words = batch.count * 5;
        if offset + words > 16384 {
            gpu_api_draw_unlit_asset_rows(slot, world, &self.source, materials, batch);
            return;
        }

        gpu_api_checked(!gpu_memory_faulted(), GpuCheck::Mesh);
        #[cfg(gpu_debug)]
        {
            gpu_api_checked(batch.count <= 8, GpuCheck::Mesh);
            let end = gpu_asset_bank_end(sector);
            let sectors = batch.asset.sector_count;
            let last = (batch.word >> 6) + (((batch.word & 63) + words - 1) >> 6);
            gpu_api_checked(end != 0 && sectors <= end - sector && last < sectors, GpuCheck::Mesh);
        }
        let page = first >> 8;
        if read_dseg_page(3) != page {
            unsafe { write_dseg_page(3, page) };
            gpu_api_checked(read_dseg_page(3) == page, GpuCheck::Mesh);
        }
        let rows = unsafe { Ptr::from_addr(0xc000 | offset).as_u16_array() };
        let control = batch.count | ((batch.half_color as u16) << 15);
        if tint_run && GPU_NATIVE_TEMPLATE_READY[0u16] == GPU_NATIVE_TEMPLATE_POSITION
            && gpu_api_draw_linked_tints(slot, &self.source, materials, rows, control)
        {
            return;
        }
        gpu_api_draw_unlit_rows(slot, world, &self.source, materials, rows, control);
    }
}

impl UnlitRowsMesh {
    fn resolve(mesh: MeshPtr) -> Self {
        Self {
            data: mesh.data().as_ptr().addr(),
            first: mesh.first,
            count: mesh.count,
        }
    }
}

fn gpu_api_draw_unlit_asset_single(
    slot: u16,
    model: Array<u16>,
    mesh: &UnlitRowsMesh,
    materials: Array<UnlitMaterial>,
    batch: &UnlitAssetDraws,
) {
    gpu_api_checked(!gpu_memory_faulted(), GpuCheck::Mesh);
    let sector = batch.asset.first_sector;
    let sectors = batch.asset.sector_count;
    let word = batch.word;
    let half = batch.half_color;
    // The source rows remain immutable for this recording. The material table
    // is read on every call, and a recorder reset clears the cached row tag.
    let index = slot * 8;
    let mut cache = GPU_UNLIT_ASSET_ROW.as_array();
    if sectors == 0 || cache[index + 1] != sectors || cache[index] != sector || cache[index + 2] != word {
        let row = unsafe { cache.as_ptr().add((index + 3) as i16).as_u16_array() };
        let end = gpu_asset_bank_end(sector);
        let last = (word >> 6) + (((word & 63) + 4) >> 6);
        gpu_api_checked(end != 0 && sectors <= end - sector && last < sectors, GpuCheck::Mesh);
        let first = sector + (word >> 6);
        let offset = ((first & 255) << 6) | (word & 63);
        if offset <= 16379 {
            let page = first >> 8;
            let saved = read_dseg_page(3);
            if saved != page {
                unsafe { write_dseg_page(3, page) };
                gpu_api_checked(read_dseg_page(3) == page, GpuCheck::Mesh);
            }
            let source = Ptr::from_addr(0xc000 | offset);
            let target = row.as_ptr();
            unsafe {
                target.write(0, source.read(0));
                target.write(1, source.read(1));
                target.write(2, source.read(2));
                target.write(3, source.read(3));
                target.write(4, source.read(4));
            }
            if saved != page {
                unsafe { write_dseg_page(3, saved) };
                gpu_api_checked(read_dseg_page(3) == saved, GpuCheck::Mesh);
            }
        } else {
            gpu_api_checked(gpu_window_asset_read(row, sector, word, 5), GpuCheck::Mesh);
        }
        cache[index] = sector;
        cache[index + 2] = word;
        cache[index + 1] = sectors;
    }
    let first = cache[index + 3];
    let length = cache[index + 4];
    if first > mesh.count || length > mesh.count - first {
        gpu_api_fail(GpuFault::ObjectValidation, GpuCheck::Mesh as u16, 0);
    }
    if length != 0 {
        let mut rg = cache[index + 6];
        let mut ba = cache[index + 7];
        if half {
            rg = (rg >> 1) & 0x7f7f;
            ba = (ba & 0xff00) | ((ba & 255) >> 1);
        }
        let template = &materials[cache[index + 5]];
        let data = unsafe { Ptr::from_addr(mesh.data).as_u16_array() };
        let material = unsafe { template.words.as_ptr().as_u16_array() };
        let draw = UnlitDraw {
            first: mesh.first + first,
            length,
            rg,
            ba,
        };
        gpu_api_draw_unlit_material(slot, model, data, material, &draw);
    }
}

fn gpu_api_draw_unlit_asset_rows(
    slot: u16,
    model: Array<u16>,
    mesh: &UnlitRowsMesh,
    materials: Array<UnlitMaterial>,
    batch: &UnlitAssetDraws,
) {
    let count = batch.count;
    if count == 0 {
        return;
    }
    gpu_api_checked(count <= 8 && !gpu_memory_faulted(), GpuCheck::Mesh);
    let sector = batch.asset.first_sector;
    let end = gpu_asset_bank_end(sector);
    let start = batch.word >> 6;
    let in_sector = batch.word & 63;
    let words = count * 5;
    let sectors = batch.asset.sector_count;
    // A nonempty batch spans at most 40 words. Its last relative sector
    // fits in u16 even at the maximum asset word offset.
    gpu_api_checked(
        end != 0 && sectors <= end - sector && start + ((in_sector + words - 1) >> 6) < sectors,
        GpuCheck::Mesh,
    );
    let mut control = count;
    if batch.half_color {
        control |= 32768;
    }
    let first = sector + start;
    let offset = ((first & 255) << 6) | in_sector;
    if offset + words > 16384 {
        let copied: Buf<u16, 40> = Buf::new([0; 40]);
        let rows = copied.as_array();
        gpu_api_checked(
            gpu_window_asset_read(rows, sector, batch.word, words),
            GpuCheck::Mesh,
        );
        gpu_api_draw_unlit_rows(slot, model, mesh, materials, rows, control);
        return;
    }
    // This aperture stays borrowed only while encoding the linked rows.
    // The command and World writers restore this page after each write.
    let page = first >> 8;
    let saved = read_dseg_page(3);
    if saved != page {
        unsafe { write_dseg_page(3, page) };
        gpu_api_checked(read_dseg_page(3) == page, GpuCheck::Mesh);
    }
    let rows = unsafe { Ptr::from_addr(0xc000 | offset).as_u16_array() };
    gpu_api_draw_unlit_rows(slot, model, mesh, materials, rows, control);
    if saved != page {
        unsafe { write_dseg_page(3, saved) };
        gpu_api_checked(read_dseg_page(3) == saved, GpuCheck::Mesh);
    }
}

// A streamed World run uses one material, a new tint on every row, and one
// meshlet per draw. Gather from the mapped source before borrowing either
// output page. Other assets use the ordinary per-row encoder.
fn gpu_api_draw_linked_tints(
    slot: u16,
    mesh: &UnlitRowsMesh,
    materials: Array<UnlitMaterial>,
    rows: Array<u16>,
    control: u16,
) -> bool {
    let count = control & 32767;
    let half = control & 32768 != 0;
    let material_id = rows[2u16];
    let native = Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520);
    // These 32 words are idle during linked draws, including the command spill.
    // Each active row is fully written before either output page is borrowed.
    let mut packed = unsafe { native.add(GPU_SCRATCH_UI as i16).as_u16_array() };
    let data = unsafe { Ptr::from_addr(mesh.data).as_u16_array() };
    let directory = Ptr::from_addr(data[GPU_MESH_DIRECTORY_CACHE]);
    let mut last_rg = 0u16;
    let mut last_ba = 0u16;
    let mut row = 0u16;
    while row < count {
        let at = row * 5;
        let first = rows[at];
        #[cfg(gpu_debug)]
        {
            gpu_api_checked(
                rows[at + 1] == 1 && first < mesh.count && rows[at + 2] == material_id,
                GpuCheck::Mesh,
            );
        }
        let mut rg = rows[at + 3];
        let mut ba = rows[at + 4];
        if half {
            rg = (rg >> 1) & 0x7f7f;
            ba = (ba & 0xff00) | ((ba & 255) >> 1);
        }
        #[cfg(gpu_debug)]
        {
            gpu_api_checked(row == 0 || rg != last_rg || ba != last_ba, GpuCheck::Mesh);
            last_rg = rg;
            last_ba = ba;
        }
        let entry = directory.add(((first + mesh.first) * 2) as i16);
        let target = row * 4;
        packed[target] = unsafe { entry.read(0) };
        packed[target + 1] = unsafe { entry.read(1) };
        packed[target + 2] = rg;
        packed[target + 3] = ba;
        #[cfg(gpu_debug)]
        {
            if row == 0 && count > 1 {
                gpu_api_checked(gpu_mesh_nonempty(packed, target), GpuCheck::Mesh);
            }
        }
        row += 1;
    }
    let material = unsafe { materials[material_id].words.as_ptr().as_u16_array() };
    gpu_api_record_linked_tints(slot, data, material, packed, count)
}

// Reserve the same read facts as the ordinary first row. The remaining
// rows use identical allocation extents for this synchronous batch.
fn gpu_api_record_linked_tints(
    slot: u16,
    mesh: Array<u16>,
    material: Array<u16>,
    rows: Array<u16>,
    count: u16,
) -> bool {
    let c = gpu_record_data(slot);
    let mut native = unsafe {
        Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520).as_u16_array()
    };
    let mesh_first = mesh[GPU_MESH_STORAGE];
    let mesh_count = mesh[GPU_MESH_STORAGE_COUNT];
    let texture = material[0u16];
    let extent = material[1u16];
    let pair = slot * 4;
    let same_mesh =
        GPU_DRAW_READ_PAIR[pair + 1] == mesh_count && GPU_DRAW_READ_PAIR[pair] == mesh_first;
    let same_texture = extent == 0
        || (GPU_DRAW_READ_PAIR[pair + 3] == extent && GPU_DRAW_READ_PAIR[pair + 2] == texture);
    let mut facts = 0u16;
    if !same_mesh || !same_texture {
        let known = (same_mesh as u16) | ((same_texture as u16) << 1);
        facts = gpu_api_reserve_unlit_reads(slot, mesh_first, mesh_count, texture, extent, known);
    }
    let render = GPU_SCRATCH_RENDER;
    let filter = if extent == 0 { 0 } else { c[GPU_CB_STATE + GPU_STATE_FILTER] };
    native[render] = texture;
    native[render + 1] = material[2u16] | ((filter & 255) << 5);
    native[render + 4] = c[GPU_CB_STATE + GPU_STATE_CONTROL] | 32 | (filter & 65280);
    if !gpu_mesh_draw_linked_tints(c, native, rows, count) {
        // An actual output failure has already poisoned this recording.
        gpu_api_checked(c[GPU_RECORD_PHASE] != RecordPhase::Poisoned as u16, GpuCheck::Mesh);
        return false;
    }
    if facts != 0 {
        let input = GPU_DRAW_FACT_WORK.as_array();
        let plan = unsafe { GPU_DRAW_FACT_WORK.as_ptr().add(8).as_u16_array() };
        gpu_record_resource_commit(slot, input, facts, plan);
    }
    if !same_mesh {
        GPU_DRAW_READ_PAIR[pair] = mesh_first;
        GPU_DRAW_READ_PAIR[pair + 1] = mesh_count;
    }
    if !same_texture {
        GPU_DRAW_READ_PAIR[pair + 2] = texture;
        GPU_DRAW_READ_PAIR[pair + 3] = extent;
    }
    true
}

fn gpu_api_draw_unlit_rows(
    slot: u16,
    model: Array<u16>,
    mesh: &UnlitRowsMesh,
    materials: Array<UnlitMaterial>,
    rows: Array<u16>,
    control: u16,
) {
    let data = unsafe { Ptr::from_addr(mesh.data).as_u16_array() };
    let directory = Ptr::from_addr(data[GPU_MESH_DIRECTORY_CACHE]);
    let words = (control & 32767) * 5;
    let half_color = control & 32768 != 0;
    let mesh_count = mesh.count;
    let mesh_first = mesh.first;
    // Both the copied and the mapped rows are contiguous, including when the
    // last mapped word ends at the aperture boundary.
    let mut next = rows.as_ptr();
    let end = next.add(words as i16).addr();
    let mut prior_material: u16 = 65535;
    while next.addr() != end {
        let row = next;
        next = row.add(5);
        let first = unsafe { row.read(0) };
        let length = unsafe { row.read(1) };
        if first > mesh_count || length > mesh_count - first {
            gpu_api_fail(GpuFault::ObjectValidation, GpuCheck::Mesh as u16, 0);
        }
        if length == 0 {
            continue;
        }
        let first = mesh_first + first;
        let id = unsafe { row.read(2) };
        let mut rg = unsafe { row.read(3) };
        let mut ba = unsafe { row.read(4) };
        if half_color {
            rg = (rg >> 1) & 0x7f7f;
            ba = (ba & 0xff00) | ((ba & 255) >> 1);
        }
        // The template marker is cleared when this synchronous batch begins.
        // A previous matching draw established its raster state and read facts.
        if id == prior_material
            && length == 1
            && GPU_NATIVE_TEMPLATE_READY[0u16] == GPU_NATIVE_TEMPLATE_WORLD
        {
            let c = gpu_record_data(slot);
            let entry = unsafe { directory.add((first * 2) as i16).as_u16_array() };
            gpu_api_checked(gpu_mesh_draw_tinted(c, entry, rg, ba), GpuCheck::Mesh);
            continue;
        }
        let template = &materials[id];
        let material = unsafe { template.words.as_ptr().as_u16_array() };
        let draw = UnlitDraw {
            first,
            length,
            rg,
            ba,
        };
        gpu_api_draw_unlit_material(slot, model, data, material, &draw);
        prior_material = id;
    }
}

/// Meshlet range and packed RGBA tint for one unlit draw.
pub struct UnlitDraw {
    pub first: u16,
    pub length: u16,
    pub rg: u16,
    pub ba: u16,
}

#[inline]
fn gpu_unlit_owner_mesh(mesh: &Mesh, draw: &UnlitDraw) -> Array<u16> {
    let data = gpu_arena_data(mesh.slot);
    let count = data[GPU_MESH_COUNT];
    gpu_api_checked(draw.first <= count && draw.length <= count - draw.first, GpuCheck::Mesh);
    data
}

fn gpu_api_reserve_unlit_reads(
    slot: u16,
    mesh_first: u16,
    mesh_count: u16,
    texture_first: u16,
    texture_count: u16,
    known: u16,
) -> u16 {
    // A mesh and its texture are different fact kinds. They can never
    // duplicate each other, so a lookup can also assign the final slot.
    let c = gpu_record_data(slot);
    let phase = c[GPU_RECORD_PHASE];
    let mut next = c[GPU_RECORD_FACT_COUNT];
    gpu_api_checked(
        (phase == RecordPhase::PassOpen as u16 || phase == RecordPhase::Ready as u16)
            && next <= GPU_RECORD_FACT_LIMIT,
        GpuCheck::Mesh,
    );
    let table = gpu_record_resource_facts(slot);
    let mut work = GPU_DRAW_FACT_WORK.as_array();
    let mut count = 0u16;
    if known & 1 == 0 {
        let kind = ResourceFactKind::Mesh as u16;
        let found = gpu_record_find(c, table, mesh_first, mesh_count, kind);
        if found == 65535 || table[found * 4 + 3] & GPU_FACT_READ == 0 {
            gpu_api_checked(gpu_memory_extent_valid(mesh_first, mesh_count), GpuCheck::Mesh);
            work[0u16] = mesh_first;
            work[1u16] = mesh_count;
            work[2u16] = kind;
            work[3u16] = GPU_FACT_READ;
            if found == 65535 {
                work[8u16] = next;
                next += 1;
            } else {
                work[8u16] = found;
            }
            count = 1;
        }
    }
    if known & 2 == 0 {
        let kind = ResourceFactKind::Texture as u16;
        let found = gpu_record_find(c, table, texture_first, texture_count, kind);
        if found == 65535 || table[found * 4 + 3] & GPU_FACT_READ == 0 {
            gpu_api_checked(gpu_memory_extent_valid(texture_first, texture_count), GpuCheck::Mesh);
            let at = count * 4;
            work[at] = texture_first;
            work[at + 1] = texture_count;
            work[at + 2] = kind;
            work[at + 3] = GPU_FACT_READ;
            if found == 65535 {
                work[8 + count] = next;
                next += 1;
            } else {
                work[8 + count] = found;
            }
            count += 1;
        }
    }
    gpu_api_checked(next <= GPU_RECORD_FACT_LIMIT, GpuCheck::Mesh);
    count
}

// Keep startup staging out of the ordinary dynamic draw hot path.
fn gpu_unlit_staging() -> Array<u16> {
    if GPU_NATIVE_TEMPLATE_READY[0u16] == 0 {
        let mut scratch = gpu_native_scratch();
        let at = GPU_SCRATCH_RENDER;
        scratch[at + 2] = 0;
        scratch[at + 3] = 0;
        scratch[at + 5] = 0;
        scratch[at + 6] = 0;
        scratch[at + 7] = 0;
        scratch[at + 10] = 3 | ((Shininess::S4 as u16) << 2);
        scratch[at + 11] = 0;
        let world = GPU_SCRATCH_INSTANCE;
        scratch[world + 26] = 0;
        scratch[world + 27] = 1;
        scratch[world + 28] = 0;
        scratch[world + 29] = 1;
        scratch[world + 30] = 0;
        scratch[world + 31] = 0;
        let normal = scratch.as_ptr().add((world + 32) as i16);
        let diagonal = vec4::new(fix32::one(), fix32::zero(), fix32::zero(), fix32::zero());
        vec4::export(diagonal, normal);
        vec4::export(diagonal, normal.add(8));
        scratch[world + 48] = 0;
        scratch[world + 49] = 1;
        scratch[world + 50] = 0;
        scratch[world + 51] = 0;
        scratch[GPU_SCRATCH_BILLBOARD] = 0;
        scratch[GPU_SCRATCH_WORLD_MODE] = 1 | GPU_BIND_TEMPLATE_MODE;
        GPU_NATIVE_TEMPLATE_READY[0u16] = 1;
        scratch
    } else {
        unsafe { Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520).as_u16_array() }
    }
}

/// Immutable World sectors and the packed material/opacity key for each sector.
pub struct UnlitWorlds {
    pub memory: GpuMemory,
    pub keys: Array<u16>,
    // Texture sector, layout, raster controls, BA and the two DMA words.
    pub words: Array<u16>,
    pub material_count: u16,
}

/// Fill a palette before recording any draw that points to it.
///
/// # Safety
/// The caller owns the disjoint GPU backing and supplies one readable key and
/// six writable CPU words per sector. Keys address valid materials. Keep the
/// resulting sectors and CPU binding words immutable throughout their use.
/// The sectors must remain alive until recorded users retire or are discarded.
pub unsafe fn prepare_unlit_worlds(
    memory: GpuMemory,
    transform: &Transform,
    state: RenderStatePtr,
    materials: Array<UnlitMaterial>,
    keys: Array<u16>,
    mut words: Array<u16>,
) {
    gpu_api_checked(
        memory.first_sector != 0
            && gpu_memory_extent_valid(memory.first_sector, memory.sector_count),
        GpuCheck::Mesh,
    );
    let model = gpu_arena_data(transform.slot);
    let state = state.data();
    let mut native = gpu_unlit_staging();
    gpu_bind_world_prepare(model, native, true);
    let at = GPU_SCRATCH_RENDER;
    native[at + 8] = 65535;
    let mut i = 0u16;
    while i < memory.sector_count {
        let key = keys[i];
        let material = unsafe { materials[key & 255].words.as_ptr().as_u16_array() };
        let filter = if material[1u16] != 0 {
            state[GPU_STATE_FILTER]
        } else {
            0u16
        };
        native[at] = material[0u16];
        native[at + 1] = material[2u16] | ((filter & 255) << 5);
        native[at + 4] = state[GPU_STATE_CONTROL] | 32 | (filter & 65280);
        native[at + 9] = 255 | (key & 65280);
        gpu_api_checked(
            gpu_window_write_world(
                memory.first_sector + i,
                native.as_ptr().add(GPU_SCRATCH_INSTANCE as i16),
            ),
            GpuCheck::Mesh,
        );
        let row = i * 6;
        let sector = memory.first_sector + i;
        words[row] = native[at];
        words[row + 1] = native[at + 1];
        words[row + 2] = native[at + 4];
        words[row + 3] = native[at + 9];
        words[row + 4] =
            (sector << 12) | gpu_packet_dma_fields(GPU_PACKET_WORLD_LOCAL, GPU_PACKET_SECTOR_SIZE);
        words[row + 5] = 0x1000 | (sector >> 4);
        i += 1;
    }
    // Starting a recording will compute the first World from its own model.
    GPU_NATIVE_TEMPLATE_READY[0u16] = 0;
}

// The dedicated World allocation and its immutable texture set are
// registered together. A different mesh still needs its own read fact.
fn gpu_api_reserve_world_palette(
    slot: u16,
    mesh: Array<u16>,
    materials: Array<UnlitMaterial>,
    worlds: &UnlitWorlds,
) {
    let first = worlds.memory.first_sector;
    let count = worlds.memory.sector_count;
    let mesh_first = mesh[GPU_MESH_STORAGE];
    let mesh_count = mesh[GPU_MESH_STORAGE_COUNT];
    let buffer = ResourceFactKind::Buffer as u16;
    let model = ResourceFactKind::Mesh as u16;
    if gpu_record_has_draw_read(slot, first, count, buffer)
        && gpu_record_has_draw_read(slot, mesh_first, mesh_count, model)
    {
        return;
    }
    gpu_api_checked(worlds.material_count <= 8, GpuCheck::Mesh);
    let facts: Buf<u16, 40> = Buf::new([0; 40]);
    let plan: Buf<u16, 10> = Buf::new([0; 10]);
    let mut rows = facts.as_array();
    rows[0u16] = first;
    rows[1u16] = count;
    rows[2u16] = buffer;
    rows[3u16] = GPU_FACT_READ;
    rows[4u16] = mesh_first;
    rows[5u16] = mesh_count;
    rows[6u16] = model;
    rows[7u16] = GPU_FACT_READ;
    let mut used = 2u16;
    let mut i = 0u16;
    while i < worlds.material_count {
        let material = unsafe { materials[i].words.as_ptr().as_u16_array() };
        if material[1u16] != 0 {
            let at = used * 4;
            rows[at] = material[0u16];
            rows[at + 1] = material[1u16];
            rows[at + 2] = ResourceFactKind::Texture as u16;
            rows[at + 3] = GPU_FACT_READ;
            used += 1;
        }
        i += 1;
    }
    gpu_api_checked(
        gpu_record_resource_room(slot, rows, used, plan.as_array()),
        GpuCheck::Mesh,
    );
    gpu_record_resource_commit(slot, rows, used, plan.as_array());
}

fn gpu_api_draw_unlit_material(
    slot: u16,
    model: Array<u16>,
    mesh: Array<u16>,
    material: Array<u16>,
    draw: &UnlitDraw,
) {
    let c = gpu_record_data(slot);
    let mesh_first = mesh[GPU_MESH_STORAGE];
    let mesh_count = mesh[GPU_MESH_STORAGE_COUNT];
    let texture_first = material[0u16];
    let texture_count = material[1u16];
    let textured = texture_count != 0;
    let pair = slot * 4;
    // The Pass validates its ordinary recording slot before entering the batch.
    let same_mesh =
        GPU_DRAW_READ_PAIR[pair + 1] == mesh_count && GPU_DRAW_READ_PAIR[pair] == mesh_first;
    let same_texture = !textured
        || (GPU_DRAW_READ_PAIR[pair + 3] == texture_count
            && GPU_DRAW_READ_PAIR[pair + 2] == texture_first);
    let mut count: u16 = 0;
    if !same_mesh || !same_texture {
        let known = (same_mesh as u16) | ((same_texture as u16) << 1);
        count = gpu_api_reserve_unlit_reads(
            slot,
            mesh_first,
            mesh_count,
            texture_first,
            texture_count,
            known,
        );
    }
    let ready = GPU_NATIVE_TEMPLATE_READY[0u16];
    let mut native = if ready == 0 {
        gpu_unlit_staging()
    } else {
        unsafe { Ptr::from_addr((GPU_NATIVE_SCRATCH.as_ptr().addr() + 15) & 65520).as_u16_array() }
    };
    // Transient position staging already checked the ordinary template on
    // this record. Reserving read facts does not change those bindings.
    let direct = ready == GPU_NATIVE_TEMPLATE_POSITION;
    if !direct && c[GPU_RECORD_VALID] & (1 | GPU_BIND_SCENE_DIRTY) != 1 {
        gpu_api_checked(gpu_bind_prepare_scene(slot, native), GpuCheck::Mesh);
    }
    let at = GPU_SCRATCH_RENDER;
    native[at] = texture_first;
    native[at + 1] = material[2u16];
    native[at + 4] = c[GPU_CB_STATE + GPU_STATE_CONTROL] | 32;
    if textured {
        let filter = c[GPU_CB_STATE + GPU_STATE_FILTER];
        native[at + 1] |= (filter & 255) << 5;
        native[at + 4] |= filter & 65280;
    }
    native[at + 8] = draw.rg;
    native[at + 9] = draw.ba;
    // The entry points supply nonempty ranges from live mesh slices. Only
    // the unlit initializer can mark this native staging packet ready.
    let finished = if direct || gpu_mesh_template_ready(c) {
        let entries = unsafe {
            Ptr::from_addr(mesh[GPU_MESH_DIRECTORY_CACHE])
                .add((draw.first * 2) as i16)
                .as_u16_array()
        };
        gpu_mesh_draw_template(slot, c, native, model, entries, draw.length)
    } else {
        gpu_mesh_draw_range(slot, mesh, model, native, draw.first, draw.length)
    };
    gpu_api_checked(finished, GpuCheck::Mesh);
    if count != 0 {
        let facts = GPU_DRAW_FACT_WORK.as_array();
        let fact_plan = unsafe { GPU_DRAW_FACT_WORK.as_ptr().add(8).as_u16_array() };
        gpu_record_resource_commit(slot, facts, count, fact_plan);
    }
    // Reload only on a changed owner. Keeping four range words live across
    // the draw would spill them even when both ranges are already cached.
    if !same_mesh {
        GPU_DRAW_READ_PAIR[pair] = mesh[GPU_MESH_STORAGE];
        GPU_DRAW_READ_PAIR[pair + 1] = mesh[GPU_MESH_STORAGE_COUNT];
    }
    if !same_texture {
        GPU_DRAW_READ_PAIR[pair + 2] = material[0u16];
        GPU_DRAW_READ_PAIR[pair + 3] = material[1u16];
    }
}

fn gpu_api_draw(
    slot: u16,
    transform_slot: u16,
    mesh_ptr: MeshPtr,
    material_slot: u16,
    view_address: Ptr,
    vertex: u16,
) {
    gpu_unlit_end(slot);
    let mesh = mesh_ptr.data();
    gpu_api_checked(
        mesh_ptr.first <= mesh[GPU_MESH_COUNT]
            && mesh_ptr.count <= mesh[GPU_MESH_COUNT] - mesh_ptr.first,
        GpuCheck::Mesh,
    );
    let textured = view_address.addr() != 0;
    if mesh_ptr.count == 0 {
        return;
    }
    let c = gpu_record_data(slot);
    let part = c[GPU_GROUP_RECORDING] != 0;
    let required = if part { 16u16 } else { 24u16 };
    if c[GPU_RECORD_PHASE] != RecordPhase::PassOpen as u16
        || c[GPU_RECORD_VALID] & required != required
    {
        gpu_api_fail(GpuFault::DrawBindings, slot, 0);
    }
    let mut facts: Buf<u16, 8> = Buf::new([
        mesh[GPU_MESH_STORAGE],
        mesh[GPU_MESH_STORAGE_COUNT],
        ResourceFactKind::Mesh as u16,
        GPU_FACT_READ,
        0,
        0,
        0,
        0,
    ]);
    let mut count: u16 = 1;
    let native = gpu_native_scratch();
    let mut view = native;
    if textured {
        view = unsafe { view_address.as_u16_array() };
        facts[4u16] = view[GPU_VIEW_BASE];
        facts[5u16] = view[GPU_VIEW_COUNT];
        facts[6u16] = ResourceFactKind::Texture as u16;
        facts[7u16] = GPU_FACT_READ;
        count = 2;
    }
    let fact_plan: Buf<u16, 2> = Buf::new([0; 2]);
    gpu_api_checked(
        gpu_record_resource_room(slot, facts.as_array(), count, fact_plan.as_array()),
        GpuCheck::Mesh,
    );
    let material = gpu_arena_data(material_slot);
    if !part && !gpu_bind_scene_current(slot) {
        gpu_api_checked(gpu_bind_prepare_scene(slot, native), GpuCheck::Mesh);
    }
    let state = unsafe { c.as_ptr().add(GPU_CB_STATE as i16).as_u16_array() };
    #[cfg(gpu_debug)]
    {
        if part {
            gpu_api_checked(gpu_group_note_responses(slot, material), GpuCheck::Prepared);
        } else {
            gpu_api_checked(
                gpu_scene_responses_valid(
                    state,
                    gpu_scene_fix_read(material, GPU_MATERIAL_AMBIENT),
                    gpu_scene_fix_read(material, GPU_MATERIAL_DIRECTIONAL),
                ),
                GpuCheck::Mesh,
            );
        }
    }
    gpu_api_checked(
        gpu_scene_material_prepare(state, material, view, textured, native),
        GpuCheck::Mesh,
    );
    let transform = gpu_arena_data(transform_slot);
    let mut native = native;
    let billboard = vertex & 3;
    native[GPU_SCRATCH_BILLBOARD] = (billboard != 0) as u16;
    let entry = vertex & GPU_DRAW_ENTRY_MASK;
    native[GPU_SCRATCH_WORLD_MODE] = 1 | if billboard != 0 && entry == 0 {
        GPU_DRAW_BILLBOARD
    } else {
        entry
    };
    if billboard != 0 {
        gpu_api_checked(material[GPU_MATERIAL_FLAGS] & 1 != 0, GpuCheck::Mesh);
    }
    gpu_api_checked(
        gpu_mesh_draw_range(
            slot,
            mesh,
            transform,
            native,
            mesh_ptr.first,
            mesh_ptr.count,
        ),
        GpuCheck::Mesh,
    );

    gpu_record_resource_commit(slot, facts.as_array(), count, fact_plan.as_array());
}

impl Shininess {
    pub fn nearest(exponent: u16) -> Self {
        gpu_scene_shininess_nearest(exponent)
    }
    pub fn exponent(&self) -> u16 {
        gpu_scene_shininess_exponent(*self)
    }
}

// Copy references do not own or release their referent. Keep its resource body alive.

#[derive(Copy, Clone)]
pub struct CameraPtr {
    handle: GpuObjectHandle,
}

impl CameraPtr {
    fn data(self) -> Array<u16> {
        gpu_arena_data(gpu_arena_resolve(self.handle, GpuObjectKind::Camera))
    }
    pub fn view(self) -> Mat3x4 {
        gpu_api_camera_view(self.data())
    }
    pub fn set_pose(self, eye: Vec3, angles: Vec3) {
        gpu_api_camera_set_pose(self.data(), eye, angles)
    }
    pub fn set_projection(self, projection: Projection) {
        gpu_api_camera_set_projection(self.data(), projection)
    }
    pub fn set_look_at(self, eye: Vec3, target: Vec3, up: Vec3) {
        gpu_api_camera_set_look_at(self.data(), eye, target, up)
    }
    pub fn set_look_at_y_up(self, eye: Vec3, target: Vec3) {
        gpu_api_camera_set_look_at_y_up(self.data(), eye, target)
    }
    pub fn set_look_to(self, eye: Vec3, direction: Vec3, up: Vec3) {
        gpu_api_camera_set_look_to(self.data(), eye, direction, up)
    }
    pub fn set_view(self, view: Mat3x4) {
        gpu_api_camera_set_view(self.data(), view)
    }
}

fn gpu_api_camera_view(data: Array<u16>) -> Mat3x4 {
    gpu_scene_camera_get_view(data)
}

fn gpu_api_camera_set_pose(data: Array<u16>, eye: Vec3, angles: Vec3) {
    gpu_api_checked(gpu_scene_camera_pose(data, eye, angles), GpuCheck::Camera);
    gpu_api_checked(gpu_camera_revision(data), GpuCheck::Camera);
}

fn gpu_api_camera_set_projection(data: Array<u16>, projection: Projection) {
    let focal = projection.focal_pixels();
    let changed =
        data[GPU_CAMERA_FOCAL] != focal.lo_bits() || data[GPU_CAMERA_FOCAL + 1] != focal.hi_bits();
    gpu_api_checked(
        gpu_scene_camera_projection(data, projection),
        GpuCheck::Camera,
    );
    if changed {
        gpu_api_checked(gpu_camera_revision(data), GpuCheck::Camera);
    }
}

fn gpu_api_camera_set_look_at(data: Array<u16>, eye: Vec3, target: Vec3, up: Vec3) {
    gpu_api_checked(
        gpu_scene_camera_look_at(data, eye, target, up),
        GpuCheck::Camera,
    );
    gpu_api_checked(gpu_camera_revision(data), GpuCheck::Camera);
}

fn gpu_api_camera_set_look_at_y_up(data: Array<u16>, eye: Vec3, target: Vec3) {
    gpu_api_checked(
        gpu_scene_camera_look_at_y_up(data, eye, target),
        GpuCheck::Camera,
    );
    gpu_api_checked(gpu_camera_revision(data), GpuCheck::Camera);
}

fn gpu_api_camera_set_look_to(data: Array<u16>, eye: Vec3, direction: Vec3, up: Vec3) {
    gpu_api_checked(
        gpu_scene_camera_look_to(data, eye, direction, up),
        GpuCheck::Camera,
    );
    gpu_api_checked(gpu_camera_revision(data), GpuCheck::Camera);
}

fn gpu_api_camera_set_view(data: Array<u16>, mut view: Mat3x4) {
    gpu_api_checked(
        gpu_scene_camera_view(data, view_of(&mut view)),
        GpuCheck::Camera,
    );
    gpu_api_checked(gpu_camera_revision(data), GpuCheck::Camera);
}

#[derive(Copy, Clone)]
pub struct ColorBufferPtr {
    handle: GpuObjectHandle,
}

#[derive(Copy, Clone)]
pub struct DepthBufferPtr {
    handle: GpuObjectHandle,
}

#[derive(Copy, Clone)]
pub struct MaterialPtr {
    handle: GpuObjectHandle,
}

impl MaterialPtr {
    fn data(self) -> Array<u16> {
        gpu_arena_data(gpu_arena_resolve(self.handle, GpuObjectKind::Material))
    }
    pub fn set_uniform_color(self, color: Rgba8) {
        gpu_api_material_set_uniform_color(self.data(), color)
    }
    pub fn set_specular(self, color: Rgb8, shininess: Shininess) {
        gpu_api_material_set_specular(self.data(), color, shininess)
    }
    pub fn set_response(self, ambient: fix32, directional: fix32) {
        gpu_api_material_set_response(self.data(), ambient, directional)
    }
    pub fn set_unlit(self, unlit: bool) {
        gpu_api_material_set_unlit(self.data(), unlit)
    }
}

fn gpu_api_material_set_uniform_color(data: Array<u16>, color: Rgba8) {
    gpu_api_checked(gpu_scene_material_color(data, color), GpuCheck::Material);
}

fn gpu_api_material_set_specular(data: Array<u16>, color: Rgb8, shininess: Shininess) {
    gpu_api_checked(
        gpu_scene_material_specular(data, color, shininess),
        GpuCheck::Material,
    );
}

fn gpu_api_material_set_response(data: Array<u16>, ambient: fix32, directional: fix32) {
    gpu_api_checked(
        gpu_scene_material_response(data, ambient, directional),
        GpuCheck::Material,
    );
}

fn gpu_api_material_set_unlit(data: Array<u16>, unlit: bool) {
    gpu_api_checked(gpu_scene_material_unlit(data, unlit), GpuCheck::Material);
}

#[derive(Copy, Clone)]
pub struct MeshPtr {
    handle: GpuObjectHandle,
    first: u16,
    count: u16,
}

impl MeshPtr {
    /// Select meshlets without allocating or copying a directory. Retains the
    /// same nonowning generation; nested slices are relative to this range.
    pub fn slice(self, first: u16, count: u16) -> Self {
        gpu_api_checked(
            first <= self.count && count <= self.count - first,
            GpuCheck::Mesh,
        );
        Self {
            handle: self.handle,
            first: self.first + first,
            count: count,
        }
    }
    fn data(self) -> Array<u16> {
        gpu_arena_data(gpu_arena_resolve(self.handle, GpuObjectKind::Mesh))
    }
    pub fn meshlet_count(self) -> u16 {
        let data = self.data();
        gpu_api_checked(
            self.first <= data[GPU_MESH_COUNT] && self.count <= data[GPU_MESH_COUNT] - self.first,
            GpuCheck::Mesh,
        );
        self.count
    }
}

#[derive(Copy, Clone)]
pub struct TransformPtr {
    handle: GpuObjectHandle,
}

impl TransformPtr {
    fn data(self) -> Array<u16> {
        gpu_arena_data(gpu_arena_resolve(self.handle, GpuObjectKind::Transform))
    }
    pub fn world(self) -> Mat3x4 {
        gpu_api_model_world(self.data())
    }
    pub fn normal(self) -> Mat3x3 {
        gpu_api_model_normal(self.data())
    }
    pub fn set_pose(self, pose: Pose) {
        gpu_api_model_set_pose(self.data(), pose)
    }
    pub fn set_matrices(self, world: Mat3x4, normal: Mat3x3) {
        gpu_api_model_set_matrices(self.data(), world, normal)
    }
    /// Replace the 24-word affine position matrix. The caller supplies a
    /// matching normal matrix with set_matrices before using lit shading.
    pub fn set_unlit_world(self, words: Array<u16>) {
        gpu_api_model_set_unlit_world(self.data(), words);
    }
}

#[inline]
fn gpu_api_model_set_unlit_world(data: Array<u16>, words: Array<u16>) {
    // Translation x usually differs even when the basis is identical.
    // Matching low words still require an exact comparison of all rows.
    if data[GPU_MODEL_WORLD + 6] != words[6u16]
        || !gpu_bind_equal(data, GPU_MODEL_WORLD, words, 0, 24)
    {
        gpu_bind_copy(data, GPU_MODEL_WORLD, words, 0, 24);
        gpu_api_checked(gpu_model_revision(data), GpuCheck::Transform);
    }
}

fn gpu_api_model_world(data: Array<u16>) -> Mat3x4 {
    gpu_scene_model_world(data)
}

fn gpu_api_model_normal(data: Array<u16>) -> Mat3x3 {
    gpu_scene_model_normal(data)
}

fn gpu_api_model_set_pose(mut data: Array<u16>, pose: Pose) {
    gpu_api_checked(gpu_scene_model_init(data, pose), GpuCheck::Transform);
    gpu_api_checked(gpu_model_revision(data), GpuCheck::Transform);
}

fn gpu_api_model_set_matrices(mut data: Array<u16>, mut world: Mat3x4, mut normal: Mat3x3) {
    let world_words = unsafe { view_of(&mut world).as_ptr().as_u16_array() };
    let normal_words = unsafe { view_of(&mut normal).as_ptr().as_u16_array() };
    if gpu_bind_equal(data, GPU_MODEL_WORLD, world_words, 0, 24)
        && gpu_bind_equal(data, GPU_MODEL_NORMAL, normal_words, 0, 18)
    {
        return;
    }
    gpu_api_checked(
        gpu_scene_model_matrices(data, view_of(&mut world), view_of(&mut normal)),
        GpuCheck::Transform,
    );
    gpu_api_checked(gpu_model_revision(data), GpuCheck::Transform);
}

#[derive(Copy, Clone)]
pub struct RenderStatePtr {
    handle: GpuObjectHandle,
}

impl RenderStatePtr {
    fn data(self) -> Array<u16> {
        gpu_arena_data(gpu_arena_resolve(self.handle, GpuObjectKind::State))
    }
    pub fn set_depth(self, func: DepthFunc, write: bool) {
        gpu_api_render_state_set_depth(self.data(), func, write)
    }
    pub fn set_blend(self, mode: BlendMode) {
        gpu_api_render_state_set_blend(self.data(), mode)
    }
    pub fn set_filter(self, filter: TextureFilter) {
        gpu_api_render_state_set_filter(self.data(), filter)
    }
    pub fn set_lod_bias(self, bias: fix32) {
        gpu_api_render_state_set_lod_bias(self.data(), bias)
    }
    pub fn set_lighting(self, light: Lighting) {
        gpu_api_render_state_set_lighting(self.data(), light)
    }
}

fn gpu_api_render_state_set_depth(data: Array<u16>, func: DepthFunc, write: bool) {
    gpu_api_checked(gpu_scene_state_depth(data, func, write), GpuCheck::State);
}

fn gpu_api_render_state_set_blend(data: Array<u16>, mode: BlendMode) {
    gpu_api_checked(gpu_scene_state_blend(data, mode), GpuCheck::State);
}

fn gpu_api_render_state_set_filter(data: Array<u16>, filter: TextureFilter) {
    gpu_api_checked(gpu_scene_state_filter(data, filter), GpuCheck::State);
}

fn gpu_api_render_state_set_lod_bias(mut data: Array<u16>, bias: fix32) {
    gpu_api_checked(bias >= fix!(-8) && bias < fix!(8), GpuCheck::State);
    let steps = (bias * fix!(16)).to_int() as u16;
    data[GPU_STATE_FILTER] = (data[GPU_STATE_FILTER] & 255) | ((steps & 255) << 8);
}

fn gpu_api_render_state_set_lighting(data: Array<u16>, light: Lighting) {
    gpu_api_checked(gpu_scene_state_lighting(data, light), GpuCheck::State);
}

#[derive(Copy, Clone)]
pub struct TexturePtr {
    handle: GpuObjectHandle,
}

#[derive(Copy, Clone)]
pub struct UiAtlasPtr {
    handle: GpuObjectHandle,
}

#[derive(Copy, Clone)]
pub struct UiGridPtr {
    handle: GpuObjectHandle,
}

impl UiGridPtr {
    fn data(self) -> Array<u16> {
        gpu_arena_data(gpu_arena_resolve(self.handle, GpuObjectKind::UiGrid))
    }
    pub fn clear(self) {
        self.fill(255);
    }
    pub fn fill(self, glyph: u8) {
        gpu_api_ui_fill(self.data(), glyph)
    }
    /// Write one row without repeating its length in a CellRect.
    pub fn write_text(self, x: u16, y: u16, glyphs: &[u8]) {
        self.write(
            CellRect {
                x: x,
                y: y,
                width: glyphs.len() as u16,
                height: 1,
            },
            glyphs,
        );
    }
    /// Replace exactly one cell, preserving the adjacent packed byte.
    pub fn write_glyph(self, x: u16, y: u16, glyph: u8) {
        gpu_api_ui_write_glyph(self.data(), x, y, glyph)
    }
    pub fn write(self, rect: CellRect, glyphs: &[u8]) {
        gpu_api_ui_write(self.data(), rect, glyphs)
    }
}

fn gpu_api_ui_fill(data: Array<u16>, glyph: u8) {
    gpu_api_checked(gpu_ui_grid_fill(data, glyph), GpuCheck::UiGrid);
}

fn gpu_api_ui_write(data: Array<u16>, rect: CellRect, glyphs: &[u8]) {
    gpu_api_checked(gpu_ui_grid_write(data, rect, glyphs), GpuCheck::UiGrid);
}

fn gpu_api_ui_write_glyph(data: Array<u16>, x: u16, y: u16, glyph: u8) {
    gpu_api_checked(gpu_ui_grid_write_glyph(data, x, y, glyph), GpuCheck::UiGrid);
}

impl ColorBufferPtr {
    fn data(self) -> Array<u16> {
        gpu_arena_data(gpu_arena_resolve(self.handle, GpuObjectKind::Color))
    }
}

impl DepthBufferPtr {
    fn data(self) -> Array<u16> {
        gpu_arena_data(gpu_arena_resolve(self.handle, GpuObjectKind::Depth))
    }
}

/// Immutable directory and prevalidated unlit material bindings.
/// Keep the referenced GPU mesh and texture bytes resident through retirement.
/// A bank uses one lighting environment and one Transform snapshot per recording.
#[rcc_resource]
pub struct UnlitBank {
    data: u16,
}
impl UnlitBank {
    pub fn new(mesh: MeshPtr) -> Self {
        Self::with_capacity(mesh, BANK_KEY_LIMIT)
    }
    /// Reserve only the required immutable material keys (1..256).
    pub fn with_capacity(mesh: MeshPtr, capacity: u16) -> Self {
        Self {
            data: gpu_unlit_new(mesh.data(), mesh.first, mesh.count, capacity).addr(),
        }
    }
    /// Register a fixed textured draw before the first preparation.
    pub fn add(
        &mut self,
        state: RenderStatePtr,
        material: MaterialPtr,
        view: &TextureView,
        vertical_billboard: bool,
    ) -> u16 {
        let mut flags: u16 = 1;
        if vertical_billboard {
            flags |= BANK_VERTICAL;
        }
        gpu_unlit_add(
            unsafe { Ptr::from_addr(self.data).as_u16_array() },
            state.data(),
            material.data(),
            view.data(),
            flags,
        )
    }
    pub fn add_colored(&mut self, state: RenderStatePtr, material: MaterialPtr) -> u16 {
        let data = unsafe { Ptr::from_addr(self.data).as_u16_array() };
        gpu_unlit_add(data, state.data(), material.data(), data, 0)
    }
}
impl Drop for UnlitBank {
    fn drop(&mut self) {
        if GPU_UNLIT_OWNER[0u16] == self.data {
            gpu_unlit_end(0);
        }
        if GPU_UNLIT_OWNER[1u16] == self.data {
            gpu_unlit_end(1);
        }
        free(Ptr::from_addr(self.data));
    }
}
