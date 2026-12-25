//! Bounded execution of the current native command ABI, without RTL timing.
//!
//! Uses physical halfwords directly; successful completion means every write is
//! done. Geometry and shading follow the selected native integer contracts.
use super::command::{self as abi, Command, CommandSlice, DeviceSubmission};
use super::scratch::{self, BLOCK_WORDS, PAGE_BLOCKS, VIEW, WORLD_RESULT};
use std::{fmt, ops::Range};
#[path = "functional/write_set.rs"]
mod write_set;
pub use write_set::{PotentialWrites, WriteSet};
#[path = "functional/geometry.rs"]
mod geometry;
#[path = "functional/lighting.rs"]
mod lighting;
#[path = "functional/shading.rs"]
mod shading;
#[path = "functional/texture_probe.rs"]
mod texture_probe;
pub use texture_probe::{TextureProbe, TextureSample, TextureSampleProbe, TextureTap, TextureUse};

#[cfg(feature = "functional-batch")]
pub use geometry::batch::{BatchStats, RebinMode};

pub const PLANE_WORDS: usize = 400 * 256;
const MEMORY_WORDS: usize = 0x400000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionError {
    pub byte_pc: u32,
    pub word: u32,
    pub reason: String,
    pub effects: Effects,
}
impl fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "GPU command at {:#x} ({:#010x}): {}",
            self.byte_pc, self.word, self.reason
        )
    }
}
impl std::error::Error for ExecutionError {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects {
    /// Conservative physical byte envelope [first, end) of completed writes.
    /// Gaps inside this envelope need not have changed; memory is authoritative.
    pub written_bytes: Option<(u32, u32)>,
    /// Last successfully bound color/depth byte addresses, not a new target ID.
    pub target: Option<[u32; 2]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    work: usize,
    pub effects: Effects,
    /// Opt-in observations of real shaded fragments and nonzero-weight taps.
    pub textures: Option<TextureProbe>,
    pub samples: Option<TextureSampleProbe>,
    probe_meshlet: u32,
    probe_xy: [u16; 2],
    probe_target: u32,
    probe_uniform: u32,
    probe_unlit: bool,
    probe_sample: Option<usize>,
}
impl Report {
    fn charge(&mut self, work: usize, maximum: usize) -> Result<(), String> {
        self.work = self.work.checked_add(work).ok_or("work overflow")?;
        if self.work > maximum {
            return Err("functional GPU work limit".into());
        }
        Ok(())
    }
}
fn column_offset(x: usize, y: usize) -> usize {
    ((x >> 4) * 16 + (y >> 4)) * 256 + (y & 15) * 16 + (x & 15)
}

/// Work is counted in commands and halfwords touched, never GPU cycles.
#[derive(Clone)]
pub struct Executor {
    #[cfg(feature = "geometry-control-upload")]
    program: Option<Box<ProgramUpload>>,
    resident: bool,
    short_unlit: bool,
    raw_vertex: bool,
    maximum_work: usize,
    texture_probe: bool,
    texture_samples: Option<(u8, usize)>,
    #[cfg(feature = "functional-batch")]
    batch_stats: BatchStats,
    #[cfg(feature = "functional-batch")]
    rebin_mode: RebinMode,
}
/// Uploaded control pages survive CB boundaries. Resident images use the
/// direct transform. Explicit vertex-only schedules use the real GP core.
#[cfg(feature = "geometry-control-upload")]
#[derive(Clone)]
struct ProgramUpload {
    words: [u16; 2048],
    pages: u32,
}

#[cfg(feature = "geometry-control-upload")]
impl ProgramUpload {
    fn vertex_kernel(&self) -> Option<Box<geometry::VertexKernel>> {
        // Triangle setup must still match the functional rasterizer.
        if self.pages & 0xf00 != 0 {
            return None;
        }
        let mut kernel = Box::<geometry::VertexKernel>::default();
        for (pc, row) in self.words.as_chunks::<4>().0.iter().enumerate() {
            if self.pages & (1 << (pc / 16)) != 0 {
                kernel.write_control(pc as u16, geometry::row_value(row));
            }
        }
        Some(kernel)
    }

    fn signature(&self) -> u64 {
        if self.pages != u32::MAX {
            return 0;
        }
        self.words
            .iter()
            .fold(0u64, |h, &v| h.wrapping_mul(0x100000001b3) ^ u64::from(v))
    }
}

impl Default for Executor {
    fn default() -> Self {
        Self::new(64_000_000)
    }
}
impl Executor {
    pub fn new(maximum_work: usize) -> Self {
        Self {
            #[cfg(feature = "geometry-control-upload")]
            program: None,
            resident: false,
            short_unlit: false,
            raw_vertex: false,
            maximum_work,
            texture_probe: false,
            texture_samples: None,
            #[cfg(feature = "functional-batch")]
            batch_stats: BatchStats::default(),
            #[cfg(feature = "functional-batch")]
            rebin_mode: RebinMode::default(),
        }
    }

    /// Observe UV/LOD/tap bounds without changing arithmetic or memory accesses.
    /// Probed execution uses the serial path so every actual sample is observed.
    pub fn with_texture_probe(mut self) -> Self {
        self.texture_probe = true;
        self
    }
    /// Record bounded sampler transactions and track their surviving opaque
    /// DRAW pixels. Partial-alpha overlays are marked, not called unobscured.
    pub fn with_texture_samples(mut self, minimum_lod: u8, maximum_samples: usize) -> Self {
        assert!(minimum_lod <= 80 && maximum_samples != 0 && maximum_samples <= 1_000_000);
        self.texture_probe = true;
        self.texture_samples = Some((minimum_lod, maximum_samples));
        self
    }

    #[cfg(feature = "functional-batch")]
    pub fn batch_stats(&self) -> &BatchStats {
        &self.batch_stats
    }
    #[cfg(feature = "functional-batch")]
    pub fn with_rebin_mode(mut self, mode: RebinMode) -> Self {
        self.rebin_mode = mode;
        self
    }

    pub fn execute(
        &mut self,
        memory: &mut [u16],
        submission: DeviceSubmission,
    ) -> Result<Report, ExecutionError> {
        self.execute_memory(
            &mut Memory {
                words: memory,
                access: None,
                writes: None,
                effects: Effects::default(),
            },
            submission,
        )
    }

    /// Execute normally while recording every written physical halfword, including
    /// same-value writes and writes completed before an execution error.
    pub fn execute_tracking_writes(
        &mut self,
        memory: &mut [u16],
        submission: DeviceSubmission,
        writes: &mut WriteSet,
    ) -> Result<Report, ExecutionError> {
        writes.reset(memory.len().min(MEMORY_WORDS));
        self.execute_memory(
            &mut Memory {
                words: memory,
                access: None,
                writes: Some(writes),
                effects: Effects::default(),
            },
            submission,
        )
    }

    /// Capture flags are per physical byte: bit0 known, bit1 writable.
    /// Successful GPU writes also make their bytes known for later commands.
    pub fn execute_captured(
        &mut self,
        memory: &mut [u16],
        access: &mut [u8],
        submission: DeviceSubmission,
    ) -> Result<Report, ExecutionError> {
        #[cfg(feature = "functional-batch")]
        {
            self.batch_stats = BatchStats::default();
        }
        if access.len() != memory.len() * 2 || access.iter().any(|&flags| flags > 3) {
            return Err(ExecutionError {
                byte_pc: 0,
                word: 0,
                reason: "capture byte access mask".into(),
                effects: Effects::default(),
            });
        }
        self.execute_memory(
            &mut Memory {
                words: memory,
                access: Some(access),
                writes: None,
                effects: Effects::default(),
            },
            submission,
        )
    }

    fn execute_memory(
        &mut self,
        memory: &mut Memory<'_>,
        submission: DeviceSubmission,
    ) -> Result<Report, ExecutionError> {
        #[cfg(feature = "functional-batch")]
        {
            self.batch_stats = BatchStats::default();
        }
        let outcome = self.execute_commands(memory, submission);
        match outcome {
            Ok(mut report) => {
                report.effects = memory.effects;
                Ok(report)
            }
            Err(mut error) => {
                error.effects = memory.effects;
                Err(error)
            }
        }
    }

    #[cfg(feature = "geometry-control-upload")]
    fn upload_page(
        &mut self,
        state: &mut State,
        memory: &Memory<'_>,
        word: u32,
    ) -> Result<(), String> {
        state.fenced(false)?;
        if word & 0xc19 != 0 {
            return Err("invalid program DMA".into());
        }
        state.charge(65, self.maximum_work)?;
        let start = ((word >> 12) & 65535) as usize * 64;
        let page = ((word >> 5) & 31) as usize;
        let data = memory.read(start..start + 64)?;
        let image = self.program.get_or_insert_with(|| {
            Box::new(ProgramUpload {
                words: [0; 2048],
                pages: 0,
            })
        });
        image.words[page * 64..(page + 1) * 64].copy_from_slice(data);
        image.pages |= 1 << page;
        // Only recognize schedules covered by the native RTL fixture.
        let id = image.signature();
        self.raw_vertex = id == 0x5045b0d3ad695ad8;
        self.short_unlit = self.raw_vertex;
        self.resident = self.short_unlit
            || matches!(
                id,
                0x7d66ceab7166f5a9 | 0xa1d0150fefadb33d | 0x4a6077c4e3557989
            );
        state.raw_vertex = self.raw_vertex;
        state.short_unlit = self.short_unlit;
        state.resident = self.resident;
        state.prepared = None;
        Ok(())
    }

    fn execute_commands(
        &mut self,
        memory: &mut Memory<'_>,
        submission: DeviceSubmission,
    ) -> Result<Report, ExecutionError> {
        let error = |byte_pc, word, reason: String| ExecutionError {
            byte_pc,
            word,
            reason,
            effects: Effects::default(),
        };
        let (spans, span_count) = submission_spans(submission, |range| memory.read(range))
            .map_err(|reason| error(0, 0, reason))?;
        let mut state = State {
            resident: self.resident,
            short_unlit: self.short_unlit,
            raw_vertex: self.raw_vertex,
            ..State::default()
        };
        if self.texture_probe {
            state.report.textures = Some(TextureProbe::default());
        }
        if let Some((minimum, maximum)) = self.texture_samples {
            state.report.samples = Some(TextureSampleProbe::new(minimum, maximum));
        }
        let mut pc_base = 0usize;
        #[cfg(feature = "functional-batch")]
        let mut batch_allowed = !self.texture_probe;
        for (index, &(base, count)) in spans[..span_count].iter().enumerate() {
            let last_span = index + 1 == span_count;
            let sector_base = base & !63;
            let padded_words = (base % 64 + count * 2).next_multiple_of(64);
            bounds(memory, sector_base, padded_words)
                .map_err(|reason| error(pc_base as u32, 0, reason.into()))?;
            let mut pc = 0;
            while pc < count {
                let byte_pc = (pc_base + pc * 4) as u32;
                let at = base + pc * 2;
                let instruction = memory
                    .read(at..at + 2)
                    .map_err(|reason| error(byte_pc, 0, reason))?;
                let word = u32::from(instruction[0]) | (u32::from(instruction[1]) << 16);
                #[cfg(feature = "geometry-control-upload")]
                if word >> 28 == 1 && word & 6 == 6 {
                    state.kernel = None;
                    self.upload_page(&mut state, memory, word)
                        .map_err(|reason| error(byte_pc, word, reason))?;
                    pc += 1;
                    continue;
                }
                #[cfg(feature = "geometry-control-upload")]
                if !self.resident && matches!(word >> 28, 2 | 3) && state.kernel.is_none() {
                    if let Some(program) = &self.program {
                        state.kernel = Some(program.vertex_kernel().ok_or_else(|| {
                            error(
                                byte_pc,
                                word,
                                "custom triangle program needs cycle emulation".into(),
                            )
                        })?);
                        #[cfg(feature = "functional-batch")]
                        {
                            batch_allowed = false;
                        }
                    }
                }
                #[cfg(feature = "functional-batch")]
                if batch_allowed && word >> 28 == 3 {
                    match geometry::batch::try_execute(
                        memory,
                        &state,
                        base,
                        pc..count,
                        self.maximum_work,
                        self.rebin_mode,
                        &mut self.batch_stats,
                    ) {
                        geometry::batch::Attempt::Applied(next, next_pc) => {
                            state = *next;
                            pc = next_pc;
                            continue;
                        }
                        geometry::batch::Attempt::Fallback => batch_allowed = false,
                        geometry::batch::Attempt::Skip => {}
                    }
                }
                if word == Command::END.0 && !last_span && pc + 1 == count {
                    break;
                }
                let end = state
                    .command(memory, word, self.maximum_work)
                    .map_err(|reason| error(byte_pc, word, reason))?;
                if end {
                    if pc + 1 == count {
                        return Ok(state.report);
                    }
                    return Err(error(
                        byte_pc,
                        word,
                        "END is not the last instruction".into(),
                    ));
                }
                pc += 1;
            }
            pc_base += count * 4;
        }
        Err(error(pc_base as u32, 0, "missing final END".into()))
    }
}

fn submission_spans<'a>(
    submission: DeviceSubmission,
    read_table: impl FnOnce(Range<usize>) -> Result<&'a [u16], String>,
) -> Result<([(usize, usize); DeviceSubmission::MAX_SEGMENTS], usize), String> {
    let submission =
        DeviceSubmission::from_device_words(submission.count_minus_one, submission.base_sector)?;
    let mut spans = [(0, 0); DeviceSubmission::MAX_SEGMENTS];
    let span_count = if let Some(count) = submission.segment_count() {
        let table_base = usize::from(submission.base_sector) * 64;
        let table = read_table(table_base..table_base + 64)?;
        let entries = table[64 - count * 2..].as_chunks::<2>().0;
        for (span, pair) in spans.iter_mut().zip(entries) {
            let slice = CommandSlice::decode(pair[0], pair[1])?;
            *span = (
                slice.first_byte as usize / 2,
                slice.valid_bytes as usize / 4,
            );
        }
        count
    } else {
        spans[0] = (
            usize::from(submission.base_sector) * 64,
            usize::from(submission.count_minus_one) + 1,
        );
        1
    };
    Ok((spans, span_count))
}

struct Memory<'a> {
    words: &'a mut [u16],
    access: Option<&'a mut [u8]>,
    writes: Option<&'a mut WriteSet>,
    effects: Effects,
}

impl Memory<'_> {
    fn read(&self, range: std::ops::Range<usize>) -> Result<&[u16], String> {
        bounds(self, range.start, range.len())?;
        if let Some(access) = &self.access {
            if let Some(offset) = access[range.start * 2..range.end * 2]
                .iter()
                .position(|flags| flags & 1 == 0)
            {
                return Err(format!(
                    "read of uncaptured byte {:#x}",
                    range.start * 2 + offset
                ));
            }
        }
        Ok(&self.words[range])
    }

    fn write(&mut self, range: std::ops::Range<usize>) -> Result<&mut [u16], String> {
        bounds(self, range.start, range.len())?;
        if let Some(access) = &mut self.access {
            let bytes = &mut access[range.start * 2..range.end * 2];
            if let Some(offset) = bytes.iter().position(|flags| flags & 2 == 0) {
                return Err(format!(
                    "write outside captured writable bytes at {:#x}",
                    range.start * 2 + offset
                ));
            }
            for flags in bytes {
                *flags |= 1;
            }
        }
        if let Some(writes) = &mut self.writes {
            writes.record(range.clone());
        }
        let first = (range.start * 2) as u32;
        let end = (range.end * 2) as u32;
        self.effects.written_bytes = Some(match self.effects.written_bytes {
            Some((old_first, old_end)) => (old_first.min(first), old_end.max(end)),
            None => (first, end),
        });
        Ok(&mut self.words[range])
    }

    fn load(&self, address: usize) -> Result<u16, String> {
        let range = bounds(self, address, 1)?;
        Ok(self.read(range)?[0])
    }

    fn byte(&self, address: usize) -> Result<u8, String> {
        bounds(self, address / 2, 1)?;
        if self
            .access
            .as_ref()
            .is_some_and(|access| access[address] & 1 == 0)
        {
            return Err(format!("read of uncaptured byte {address:#x}"));
        }
        Ok((self.words[address / 2] >> ((address & 1) * 8)) as u8)
    }

    fn store(&mut self, address: usize, value: u16) -> Result<(), String> {
        let range = bounds(self, address, 1)?;
        self.write(range)?[0] = value;
        Ok(())
    }

    fn copy(
        &mut self,
        from: std::ops::Range<usize>,
        to: std::ops::Range<usize>,
    ) -> Result<(), String> {
        self.read(from.clone())?;
        self.write(to.clone())?;
        self.words.copy_within(from, to.start);
        Ok(())
    }
}

fn bounds(
    memory: &Memory<'_>,
    start: usize,
    count: usize,
) -> Result<std::ops::Range<usize>, &'static str> {
    let end = start
        .checked_add(count)
        .ok_or("physical address overflow")?;
    if end > memory.words.len().min(MEMORY_WORDS) {
        return Err("physical memory extent");
    }
    Ok(start..end)
}

#[derive(Clone, Copy)]
struct PreparedWorld {
    source_block: usize,
    billboard: bool,
    position_only: bool,
    uniform: [u32; 32],
}

#[derive(Clone)]
struct State {
    resident: bool,
    short_unlit: bool,
    raw_vertex: bool,
    #[cfg(feature = "geometry-control-upload")]
    kernel: Option<Box<geometry::VertexKernel>>,
    prepared: Option<PreparedWorld>,
    local: [u16; 2048],
    loaded: [bool; 128],
    target: Option<[usize; 2]>,
    global: Option<shading::Global>,
    render: Option<shading::RenderState>,
    pages: [Option<geometry::Meshlet>; 2],
    page_sources: [u32; 2],
    all_fence: bool,
    stored: bool,
    report: Report,
    #[cfg(feature = "functional-batch")]
    pending: Option<Vec<geometry::batch::DrawInput>>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            resident: false,
            short_unlit: false,
            raw_vertex: false,
            #[cfg(feature = "geometry-control-upload")]
            kernel: None,
            prepared: None,
            local: [0; 2048],
            loaded: [false; 128],
            target: None,
            global: None,
            render: None,
            pages: [None, None],
            page_sources: [0; 2],
            all_fence: false,
            stored: false,
            report: Report::default(),
            #[cfg(feature = "functional-batch")]
            pending: None,
        }
    }
}
impl State {
    fn programmable(&self) -> bool {
        #[cfg(feature = "geometry-control-upload")]
        {
            self.kernel.is_some()
        }
        #[cfg(not(feature = "geometry-control-upload"))]
        {
            false
        }
    }

    fn block_loaded(&self, block: usize) -> bool {
        self.loaded[scratch::block_slots(block)].iter().all(|v| *v)
    }

    fn read_uniform(&self, block: usize) -> [u32; 32] {
        let start = block * BLOCK_WORDS;
        std::array::from_fn(|i| {
            u32::from(self.local[start + 2 * i]) | (u32::from(self.local[start + 2 * i + 1]) << 16)
        })
    }

    fn charge(&mut self, work: usize, maximum: usize) -> Result<(), String> {
        self.report.charge(work, maximum)
    }

    fn fenced(&self, stored: bool) -> Result<(), String> {
        if !self.all_fence || (stored && !self.stored) {
            return Err("explicit WAIT(all)/FLUSH boundary required".into());
        }
        Ok(())
    }

    fn object<const N: usize>(&self, word: u32) -> Result<[u8; N], String> {
        let slot = Command(word)
            .object_slot()
            .ok_or("object instruction encoding/range")?;
        if !self.loaded[slot..slot + N.div_ceil(32)]
            .iter()
            .all(|&loaded| loaded)
        {
            return Err("object has not been DMA loaded in this submission".into());
        }
        let mut bytes = [0; N];
        for (out, value) in bytes
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(&self.local[slot * 16..slot * 16 + N / 2])
        {
            out.copy_from_slice(&value.to_le_bytes());
        }
        Ok(bytes)
    }

    fn command(
        &mut self,
        memory: &mut Memory<'_>,
        word: u32,
        maximum: usize,
    ) -> Result<bool, String> {
        self.charge(1, maximum)?;
        match word >> 28 {
            0 if word == Command::NOP.0 => {}
            1 => {
                let (source, slot, size) = decode_local_dma(word)?;
                let count = size as usize / 2;
                let range = bounds(memory, source as usize / 2, count)?;
                self.charge(count, maximum)?;
                let data = memory.read(range)?;
                // Only aliases of this prepared draw's source, result or View
                // affect reuse. A material-only replacement keeps the transform.
                self.prepared = self.prepared.filter(|prepared| {
                    let first = slot * 16;
                    let last = first + count;
                    let world = prepared.source_block * BLOCK_WORDS;
                    let overlaps = |lo, hi| first < hi && lo < last;
                    !overlaps(WORLD_RESULT * BLOCK_WORDS, (VIEW + 1) * BLOCK_WORDS)
                        && (!overlaps(world, world + 52)
                            || first == world
                                && count == 64
                                && data[..52] == self.local[world..world + 52])
                });
                self.local[slot * 16..slot * 16 + count].copy_from_slice(data);
                self.loaded[slot..slot + size as usize / 32].fill(true);
            }
            2 => {
                let source = (word >> 12) & 65535;
                let slot = (word & 1) as usize;
                let bytes = (((word >> 1) & 7) + 1) * 128;
                if Command::dma_meshlet(source * 128, slot as u8, bytes)?.0 != word {
                    return Err("DMA_MESHLET reserved bits".into());
                }
                let header = bounds(memory, source as usize * 64, 16)?;
                let payload = bounds(memory, source as usize * 64 + 64, bytes as usize / 2)?;
                self.charge(16 + bytes as usize / 2, maximum)?;
                let payload = memory.read(payload)?;
                let mesh = geometry::Meshlet::decode_stream(
                    self.programmable(),
                    self.resident,
                    self.raw_vertex,
                    memory.read(header.clone())?,
                    payload,
                )?;
                let dst = slot * PAGE_BLOCKS * BLOCK_WORDS;
                self.local[dst..dst + payload.len()].copy_from_slice(payload);
                self.loaded[dst / 16..(dst + payload.len()) / 16].fill(true);
                let cfg = 1024 + slot * 16;
                self.local[cfg..cfg + 16].copy_from_slice(memory.read(header)?);
                self.loaded[cfg / 16] = true;
                self.prepared = self
                    .prepared
                    .filter(|p| p.source_block / PAGE_BLOCKS != slot);
                self.pages[slot] = Some(mesh);
                self.page_sources[slot] = source * 128;
            }
            3 => {
                let slot = (word & 1) as usize;
                if self.report.textures.is_some() {
                    self.report.probe_meshlet = self.page_sources[slot];
                }
                let world = word & 2 != 0;
                let entry = word & 0x1f8;
                let reuse = word & 0x200 != 0;
                let custom = self.programmable();
                if custom && (world || entry & 0x100 == 0) {
                    return Err(
                        "custom GP program requires an explicit non-World vertex entry".into(),
                    );
                }
                if (reuse && !world)
                    || (!custom
                        && !matches!(
                            (entry, world),
                            (0, _) | (0x1a0, true) | (0x198 | 0x1a8, true) | (0x1b0, false)
                        ))
                    || (if world {
                        Command::draw_world_meshlet(slot as u8)?
                    } else {
                        Command::draw_meshlet(slot as u8)?
                    })
                    .0 != (if self.resident || custom || entry == 0x1a0 && !reuse {
                        word & !0x3f8
                    } else {
                        word
                    })
                {
                    return Err("DRAW_MESHLET reserved bits".into());
                }
                let mesh = self.pages[slot]
                    .as_ref()
                    .ok_or("DRAW_MESHLET needs a loaded input page")?
                    .clone();
                let block = usize::from(scratch::resolve_block(mesh.uniform_selector, slot != 0));
                if block >= 2 * PAGE_BLOCKS && !self.block_loaded(block) {
                    return Err("DRAW_MESHLET needs a loaded Instance128".into());
                }
                let mut uniform = self.read_uniform(block);
                #[cfg(feature = "geometry-control-upload")]
                let mesh = if let Some(kernel) = &mut self.kernel {
                    let mut mesh = mesh;
                    mesh.execute_vertex(
                        kernel,
                        &mut self.local,
                        &self.loaded,
                        slot,
                        block,
                        (entry as u16 & 0xf8) * 2,
                    )?;
                    mesh
                } else {
                    mesh
                };
                if !custom
                    && ((entry == 0x1a8) != mesh.raw.is_some()
                        || (entry == 0x1a8 && !self.raw_vertex)
                        || (entry == 0x1b0) != mesh.particles.is_some()
                        || ((entry == 0x1a0) != mesh.is_billboard()))
                {
                    return Err("vertex entry does not match input layout".into());
                }
                let position_only = self.short_unlit && matches!(entry, 0x198 | 0x1a8);
                if reuse {
                    let cached = self.prepared.ok_or("no prepared World")?;
                    if cached.source_block != block
                        || cached.billboard != mesh.is_billboard()
                        || (cached.position_only && !position_only)
                    {
                        return Err("incompatible World reuse".into());
                    }
                    let tint = uniform[30];
                    uniform = cached.uniform;
                    uniform[22] = tint;
                } else if world {
                    if matches!(block, WORLD_RESULT | VIEW) || !self.block_loaded(VIEW) {
                        return Err("World draw needs a distinct source and a loaded View23".into());
                    }
                    let view = self.read_uniform(VIEW);
                    uniform = geometry::compose_view_world(&view, &uniform)?;
                    if !position_only {
                        self.global
                            .as_mut()
                            .ok_or("World needs Scene")?
                            .set_response((uniform[24] >> 8) as u16, (uniform[25] >> 8) as u16);
                    }
                    self.loaded[scratch::block_slots(WORLD_RESULT)].fill(false);
                    if mesh.vertex_count() != 0 {
                        self.charge(70, maximum)?;
                        for (i, value) in uniform[..22].iter().copied().enumerate() {
                            if position_only && (12..21).contains(&i) {
                                continue;
                            }
                            let address = WORLD_RESULT * BLOCK_WORDS + 2 * i;
                            self.local[address] = value as u16;
                            self.local[address + 1] = (value >> 16) as u16;
                        }
                    }
                    // Response stores are preparation scratch, not legacy
                    // Vertex inputs. Keep its reserved-word contract intact.
                    if mesh.is_billboard() {
                        // Model operands only. The GP reads these directly from View.
                        uniform[24..28].copy_from_slice(&[view[22], view[23], view[30], view[31]]);
                    } else {
                        uniform[24] = 0;
                        uniform[25] = 0;
                    }
                }
                if world && !reuse && mesh.vertex_count() != 0 {
                    self.prepared = Some(PreparedWorld {
                        source_block: block,
                        billboard: mesh.is_billboard(),
                        position_only,
                        uniform,
                    });
                }
                if !custom && matches!(entry, 0x198 | 0x1a8) {
                    uniform[12..21].fill(0);
                }
                let global = self.global.ok_or("DRAW_MESHLET needs SET_GLOBAL")?;
                let render = self.render.ok_or("DRAW_MESHLET needs SET_RENDER")?;
                let target = self.target.ok_or("DRAW_MESHLET needs SET_TARGET")?;
                render.texture.validate_extent(memory)?;
                self.all_fence = false;
                self.stored = false;
                let state = shading::DrawState {
                    global,
                    render,
                    target,
                    color: uniform[22],
                    rgb: mesh.rgb,
                };
                #[cfg(feature = "functional-batch")]
                if let Some(pending) = &mut self.pending {
                    pending.push(geometry::batch::DrawInput {
                        mesh,
                        uniform,
                        state,
                        pc: 0, // Collector installs the actual command PC.
                    });
                    return Ok(false);
                }
                geometry::draw(memory, &mesh, &uniform, state, &mut self.report, maximum)?;
            }
            4 if word & 0x0fff_fffc == 0 => {
                if word & 2 != 0 {
                    self.all_fence = true;
                }
            }
            5 => {
                self.fenced(false)?;
                self.prepared = None;
                self.global = Some(if word & 128 != 0 {
                    shading::Global::decode_scene(self.object::<16>(word)?, self.global)?
                } else {
                    shading::Global::decode(self.object::<64>(word)?)?
                });
            }
            6 => {
                self.fenced(false)?;
                let object = self.object::<32>(word)?;
                if word & 128 != 0 {
                    let mut legacy = [0u8; 32];
                    legacy[..8].copy_from_slice(&object[8..16]);
                    legacy[8] = object[16];
                    legacy[12] = object[17];
                    if object[16] & 192 != 0 || object[18..24].iter().any(|&v| v != 0) {
                        return Err("Material24 raster reserved fields".into());
                    }
                    self.global
                        .as_mut()
                        .ok_or("Material needs Scene")?
                        .set_material(u32::from_le_bytes(object[28..32].try_into().unwrap()))?;
                    self.render = Some(shading::RenderState::decode(legacy)?);
                } else {
                    self.render = Some(shading::RenderState::decode(object)?);
                }
            }
            7 if word == Command::FLUSH.0 => {
                self.fenced(false)?;
                // All supported writes have already reached physical memory.
                self.stored = true;
            }
            8 if word & 0x0ffe_0000 == 0 => {
                self.fenced(false)?;
                let target = self.target.ok_or("CLEAR requires SET_TARGET")?;
                let plane = usize::from(word & (1 << 16) != 0);
                let range = bounds(memory, target[plane], PLANE_WORDS)?;
                self.charge(PLANE_WORDS, maximum)?;
                memory.write(range)?.fill(word as u16);
                if plane == 0 {
                    if let Some(probe) = &mut self.report.samples {
                        probe.clear(Some(target[0] as u32 * 2));
                    }
                }
            }
            9 if word == Command::TEX_INVALIDATE.0 => {
                self.fenced(false)?;
                // This direct-memory backend retains no Sampling cache lines.
            }
            10 => {
                self.fenced(true)?;
                let object = self.object::<32>(word)?;
                let [color, depth] = decode_target(object)?;
                bounds(memory, color as usize / 2, PLANE_WORDS)?;
                bounds(memory, depth as usize / 2, PLANE_WORDS)?;
                self.target = Some([color as usize / 2, depth as usize / 2]);
                memory.effects.target = Some([color, depth]);
                self.stored = false;
            }
            11 => {
                if let Some(probe) = &mut self.report.samples {
                    probe.clear(None);
                }
                self.fenced(true)?;
                let target = self.target.ok_or("UI_GRID requires SET_TARGET")?;
                let ranged = word & (1 << 27) != 0;
                let object = self.object::<32>(word)?;
                let first = if ranged {
                    ((word >> 7) & 1023) as u16
                } else {
                    0
                };
                let end = if ranged {
                    (((word >> 17) & 1023) + 1) as u16
                } else {
                    750
                };
                if first >= end || end > 750 {
                    return Err("UI cell range".into());
                }
                let descriptor = u64::from_le_bytes(object[..8].try_into().unwrap());
                let grid = (descriptor & 65535) as u32 * 128;
                let atlas = ((descriptor >> 16) & 127) as u32 * 65536;
                if abi::ui_params(grid, atlas)? != object {
                    return Err("UI_GRID reserved data".into());
                }
                let grid_range = bounds(memory, grid as usize / 2, 384)?;
                let atlas_range = bounds(memory, atlas as usize / 2, 32768)?;
                let color = target[0]..target[0] + PLANE_WORDS;
                for asset in [grid_range, atlas_range] {
                    if asset.start < color.end && color.start < asset.end {
                        return Err("UI_GRID asset overlaps the color target".into());
                    }
                }
                for cell in usize::from(first)..usize::from(end) {
                    self.charge(1, maximum)?;
                    let address = grid as usize + cell;
                    let char_id = usize::from(memory.byte(address)?);
                    if char_id == 255 {
                        continue;
                    }
                    for y in 0..16 {
                        for x in 0..8 {
                            self.charge(1, maximum)?;
                            // Odd atlas rows store each group as 2,3,0,1.
                            let stored_x = x ^ if y & 1 != 0 { 2 } else { 0 };
                            let source = atlas as usize / 2 + char_id * 128 + y * 8 + stored_x;
                            let rgba = memory.load(source)?;
                            if rgba & 1 != 0 {
                                self.charge(1, maximum)?;
                                let pixel_x = cell % 50 * 8 + x;
                                let pixel_y = cell / 50 * 16 + y;
                                let offset = column_offset(pixel_x, pixel_y);
                                memory.store(
                                    target[0] + offset,
                                    (rgba & 0xffc0) | ((rgba >> 5) & 32) | ((rgba >> 1) & 31),
                                )?;
                            }
                        }
                    }
                }
                self.pages = [None, None];
            }
            13 => {
                self.fenced(true)?;
                let row = (word & 511) as usize;
                let dest = word & 0x7ffe00;
                if Command::dma_store(row as u16, dest)?.0 != word
                    || !self.loaded[row / 4..row / 4 + 16].iter().all(|&v| v)
                {
                    return Err("DMA_STORE requires a complete initialized block".into());
                }
                self.charge(512, maximum)?;
                let to = bounds(memory, dest as usize / 2, 256)?;
                memory
                    .write(to)?
                    .copy_from_slice(&self.local[4 * row..4 * row + 256]);
            }
            12 => {
                if let Some(probe) = &mut self.report.samples {
                    probe.clear(None);
                }
                self.fenced(true)?;
                let object = self.object::<32>(word)?;
                let (source, destination, bytes) = decode_memcpy(object)?;
                let from = bounds(memory, source as usize / 2, bytes as usize / 2)?;
                let to = bounds(memory, destination as usize / 2, bytes as usize / 2)?;
                self.charge(bytes as usize, maximum)?;
                memory.copy(from, to)?;
            }
            15 if word == Command::END.0 => {
                self.fenced(true)?;
                return Ok(true);
            }
            _ => return Err("unknown opcode or reserved instruction bits".into()),
        }
        Ok(false)
    }
}

fn decode_local_dma(word: u32) -> Result<(u32, usize, u32), &'static str> {
    let source = ((word >> 10) & 0x3ffff) * 32;
    let slot = ((word >> 3) & 127) as usize;
    let size = match (word >> 1) & 3 {
        0 => 32,
        1 => 64,
        2 => 128,
        _ => return Err("DMA_LOCAL size"),
    };
    if Command::dma_local(source, (slot * 4) as u16, size)?.0 != word {
        return Err("DMA_LOCAL reserved bits");
    }
    Ok((source, slot, size))
}

fn decode_target(object: [u8; 32]) -> Result<[u32; 2], String> {
    let descriptor = u64::from_le_bytes(object[..8].try_into().unwrap());
    let color = ((descriptor & 0x3fff) * 512) as u32;
    let depth = (((descriptor >> 14) & 0x3fff) * 512) as u32;
    let surface = crate::framebuffer::ports::MaterializedSurface {
        width: 400,
        height: 240,
        color_base_bytes: color,
        depth_base_bytes: depth,
    };
    if abi::target_params(surface)? != object {
        return Err("SET_TARGET reserved data".into());
    }
    Ok([color, depth])
}

fn decode_memcpy(object: [u8; 32]) -> Result<(u32, u32, u32), &'static str> {
    let descriptor = u64::from_le_bytes(object[..8].try_into().unwrap());
    let source = ((descriptor & 0x3fff) * 512) as u32;
    let destination = (((descriptor >> 14) & 0x3fff) * 512) as u32;
    let bytes = (((descriptor >> 28) & 0x7ff) + 1) as u32 * 512;
    if abi::memcpy_params(source, destination, bytes)? != object {
        return Err("MEMCPY reserved data");
    }
    Ok((source, destination, bytes))
}

#[cfg(all(test, feature = "geometry-control-upload"))]
mod reuse_tests {
    use super::*;

    #[test]
    fn world_refresh_preserves_only_the_raster_suffix() {
        for (destination, changed, survives) in [
            (320, 60, true),  // tint
            (320, 52, true),  // texture
            (320, 0, false),  // position
            (320, 26, false), // light response
            (320, 32, false), // normal
            (352, 60, false), // derived U22
            (368, 60, false), // View
        ] {
            let mut state = State {
                prepared: Some(PreparedWorld {
                    source_block: 20,
                    billboard: false,
                    position_only: true,
                    uniform: [0; 32],
                }),
                ..State::default()
            };
            let mut words = [0; 64];
            words[changed] = 1;
            let mut memory = Memory {
                words: &mut words,
                access: None,
                writes: None,
                effects: Effects::default(),
            };
            let dma = Command::dma_local(0, destination, 128).unwrap();
            state.command(&mut memory, dma.0, 128).unwrap();
            assert_eq!(
                state.prepared.is_some(),
                survives,
                "{destination} {changed}"
            );
        }
    }
}
