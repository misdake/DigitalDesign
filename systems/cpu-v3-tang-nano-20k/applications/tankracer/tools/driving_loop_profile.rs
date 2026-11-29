//! Source-bound frame-loop timing and architectural data footprints.
use cpu_v3::{decode, decode_fpu_pair, FpuAuxKind, Instruction, StepOutcome};
use cpu_v3_tang_nano_20k::{
    system_cycle_emu::System,
    system_emu::CpuV3SystemEmu,
    system_sim::{CpuV3SystemSim, VBlankMode},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    path::Path,
    time::{Duration, Instant},
};

mod driving_detail;
mod driving_pool_profile;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
struct Boundary {
    name: &'static str,
    source: String,
    segment: u16,
    pc: u16,
    line: usize,
}
fn bound(app: &Path, manifest: &Value, name: &str) -> Result<Vec<u8>> {
    let path = Path::new(name);
    if path.is_absolute()
        || path
            .components()
            .any(|v| matches!(v, std::path::Component::ParentDir))
    {
        return Err("artifact path must stay within its directory".into());
    }
    let bytes = fs::read(app.join(path))?;
    let record = &manifest["files"][name];
    if record["bytes"].as_u64() != Some(bytes.len() as u64)
        || record["sha256"].as_str() != Some(format!("{:x}", Sha256::digest(&bytes)).as_str())
    {
        return Err(format!("artifact identity differs: {name}").into());
    }
    Ok(bytes)
}
fn segments(manifest: &Value) -> Result<Vec<Value>> {
    let mut rows = vec![
        json!({"cseg":manifest["target"]["code_segment"],"code":manifest["code"],"debug":manifest["debug"]}),
    ];
    rows.extend(
        manifest["code_segments"]
            .as_array()
            .ok_or("code segments missing")?
            .iter()
            .cloned(),
    );
    Ok(rows)
}
fn boundaries(
    app: &Path,
    manifest: &Value,
    stages: bool,
    frame_setup: bool,
    frame_output: bool,
) -> Result<Vec<Boundary>> {
    let inputs = manifest["declared_inputs"]
        .as_array()
        .ok_or("source inputs missing")?;
    let split = inputs.iter().any(|r| {
        r["origin"]["kind"] == "repository"
            && r["origin"]["path"]
                .as_str()
                .is_some_and(|p| p.replace('\\', "/").ends_with("/driving/game_update.rs"))
    });
    let run_file = if inputs.iter().any(|row| {
        row["origin"]["path"]
            .as_str()
            .is_some_and(|path| path.replace('\\', "/").ends_with("/driving/level_run.rs"))
    }) {
        "level_run.rs"
    } else {
        "main.rs"
    };
    let update_file = if split { "game_update.rs" } else { "main.rs" };
    let mut anchors = vec![
        ("frame-setup", run_file, "if !finish_tick {", 1),
        (
            "world-control",
            run_file,
            if split {
                "let vehicles: Buf<tank_response::Vehicle, 3> = Buf::new(["
            } else {
                "let saved_slot = attitude::get(state.runtime.slot, 0);"
            },
            0,
        ),
        ("contact-power", update_file, "mark(2);", 0),
        (
            "scenery-contact",
            update_file,
            if split {
                "if runtime.scenery_enabled {"
            } else {
                "if meta[21u16] != 0 {"
            },
            if split { 0 } else { 1 },
        ),
        (
            "vehicle-contact",
            update_file,
            "effects.frame = attitude::get(data, 26);",
            0,
        ),
        (
            "deformation",
            update_file,
            "let mut contact = deform_contact::Vehicle {",
            0,
        ),
        (
            "ground-response",
            update_file,
            "let mut response = ground_response::State {",
            0,
        ),
        (
            "motion-effects",
            update_file,
            if split {
                "let motion_status ="
            } else {
                "let status = complete_check::advance("
            },
            0,
        ),
        (
            "world-tail",
            update_file,
            "if own == 2 && player.finish_stage != 0 {",
            1,
        ),
        ("end", run_file, "mark(3);", 0),
    ];
    if frame_output {
        *anchors.last_mut().unwrap() = ("frame-output", run_file, "mark(3);", 0);
        anchors.push(("end", run_file, "frame += 1;", 0));
    }
    let mut debug = Vec::new();
    for row in segments(manifest)? {
        debug.push((
            row["cseg"].as_u64().ok_or("CSEG missing")? as u16,
            String::from_utf8(bound(
                app,
                manifest,
                row["debug"].as_str().ok_or("debug missing")?,
            )?)?,
        ));
    }
    let mut result = Vec::new();
    for (name, filename, anchor, occurrence) in anchors {
        if name == "frame-setup" && !frame_setup {
            continue;
        }
        if !stages && name != "world-control" && name != "end" {
            continue;
        }
        let suffix = format!("/driving/{filename}");
        let source = inputs
            .iter()
            .find(|r| {
                r["origin"]["kind"] == "repository"
                    && r["origin"]["path"]
                        .as_str()
                        .is_some_and(|p| p.replace('\\', "/").ends_with(&suffix))
            })
            .ok_or_else(|| format!("source missing: {filename}"))?;
        let text = String::from_utf8(bound(
            app,
            manifest,
            source["file"].as_str().ok_or("source file missing")?,
        )?)?;
        let source_lines: Vec<_> = text.lines().collect();
        let live_views = name == "world-control"
            && source_lines.iter().any(|line| {
                line.trim()
                    .starts_with("peers.hit = integer::from_i16(-1);")
            });
        let mut lines = Vec::new();
        for (index, line) in source_lines.iter().enumerate() {
            let line = line.trim();
            let matches = if live_views {
                line.starts_with("game_update::tick(&mut runtime,")
            } else {
                line.starts_with(anchor)
                    || (name == "world-control"
                        && line.starts_with("let vehicles = car_rows::contacts("))
            };
            if matches {
                lines.push(index + 1);
            }
        }
        let source_line = *lines
            .get(occurrence)
            .ok_or_else(|| format!("source boundary missing: {name}"))?;
        let mut location = None;
        for (segment, text) in &debug {
            let mut ids = BTreeSet::new();
            for row in text.lines() {
                let fields: Vec<_> = row.splitn(3, ' ').collect();
                if fields.len() == 3 && fields[0] == "file" {
                    let path = fields[2].replace('\\', "/");
                    if path == filename || path.ends_with(&suffix) {
                        ids.insert(fields[1]);
                    }
                }
            }
            for row in text.lines() {
                let fields: Vec<_> = row.split_whitespace().collect();
                if fields.len() == 4
                    && fields[0] == "line"
                    && ids.contains(fields[2])
                    && fields[3].parse::<usize>()? == source_line
                {
                    let pc = u16::from_str_radix(fields[1].trim_start_matches("0x"), 16)?;
                    if let Some((old_segment, old_pc)) = location {
                        if *segment != old_segment {
                            return Err("ambiguous boundary segment".into());
                        }
                        location = Some((*segment, pc.min(old_pc)));
                    } else {
                        location = Some((*segment, pc));
                    }
                }
            }
        }
        let (segment, pc) = location.ok_or_else(|| format!("debug boundary missing: {name}"))?;
        result.push(Boundary {
            name,
            source: filename.to_owned(),
            segment,
            pc,
            line: source_line,
        });
    }
    for (i, entry) in result.iter().enumerate() {
        for earlier in &result[..i] {
            if earlier.source == entry.source && earlier.line >= entry.line {
                return Err("source boundaries must follow the update loop".into());
            }
        }
    }
    Ok(result)
}
fn rows_json(
    parts: &[[u64; 4]],
    reads: &[BTreeSet<u32>],
    writes: &[BTreeSet<u32>],
    tags: &[Boundary],
    instruction: bool,
) -> Value {
    let mut result = Vec::new();
    for i in 0..tags.len() - 1 {
        let mut row = json!({"stage":tags[i].name,"ticks":parts[i][0],"retired_words":parts[i][1]});
        if instruction {
            let union: BTreeSet<_> = reads[i].union(&writes[i]).copied().collect();
            let cpu_lines = union.iter().filter(|v| **v < 2048).count();
            row["data_read_words"] = json!(parts[i][2]);
            row["data_write_words"] = json!(parts[i][3]);
            row["data_line_bytes"] = json!(union.len() * 32);
            row["cpu_line_bytes"] = json!(cpu_lines * 32);
        }
        result.push(row);
    }
    json!(result)
}

#[derive(Clone, Default)]
struct SegmentCounts {
    // CSEG followed by the four data page registers. Each pair is writes/changes.
    pages: [[u64; 2]; 5],
    instructions: u64,
}

impl SegmentCounts {
    fn json(&self) -> Value {
        let rows: Vec<_> = ["CSEG", "DSEG0", "DSEG1", "DSEG2", "DSEG3"]
            .iter()
            .zip(self.pages)
            .map(|(name, [writes, changes])| {
                json!({"register":name,"writes":writes,"changes":changes,
                    "same_page_writes":writes-changes})
            })
            .collect();
        json!({"instructions":self.instructions,"registers":rows})
    }
}

fn plane_fingerprint(memory: &[u16], base: usize) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for y in 0..240 {
        for x in 0..400 {
            let word = ((x / 16) * 16 + y / 16) * 256 + (y % 16) * 16 + x % 16;
            hash = (hash ^ u64::from(memory[base + word])).wrapping_mul(0x100000001b3);
        }
    }
    hash
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() < 6 {
        return Err("usage: tankracer-driving-loop-profile ARTIFACT native|native-state|system|instruction|state|pools MAX_TICKS MAX_HOST_SECONDS OUTPUT [--frames N] [--detail] [--frame-setup] [--sim-start] [--segments-only] [--call-graph] [--frame-output] [--vblank-period TICKS]".into());
    }
    if args[2] == "pools" {
        if args.len() != 6 {
            return Err("pool tracing requires the complete trajectory".into());
        }
        return driving_pool_profile::run(&args);
    }
    let mut prefix_frames = None;
    let mut detailed = false;
    let mut frame_setup = false;
    let mut sim_start = false;
    let mut segments_only = false;
    let mut call_graph = false;
    let mut frame_output = false;
    let mut vblank_period = None;
    let mut option = 6;
    while option < args.len() {
        match args[option].as_str() {
            "--frames" if prefix_frames.is_none() && option + 1 < args.len() => {
                option += 1;
                prefix_frames = Some(args[option].parse::<u64>()?);
            }
            "--detail" if !detailed => detailed = true,
            "--frame-setup" if !frame_setup => frame_setup = true,
            "--sim-start" if !sim_start => sim_start = true,
            "--segments-only" if !segments_only => segments_only = true,
            "--call-graph" if !call_graph => call_graph = true,
            "--frame-output" if !frame_output => frame_output = true,
            "--vblank-period" if vblank_period.is_none() && option + 1 < args.len() => {
                option += 1;
                let period = args[option].parse::<u64>()?;
                if period == 0 || args[2] == "system" {
                    return Err(
                        "synthetic vblank requires a positive period and a functional-GPU backend"
                            .into(),
                    );
                }
                vblank_period = Some(period);
            }
            _ => return Err("unknown or repeated profiling option".into()),
        }
        option += 1;
    }
    let instruction = match args[2].as_str() {
        "instruction" | "state" => true,
        "native" | "native-state" | "system" => false,
        _ => return Err("unknown backend".into()),
    };
    let budget = args[3].parse::<u64>()?;
    if segments_only && !instruction {
        return Err("segments-only requires the instruction backend".into());
    }
    if call_graph && !instruction {
        return Err("call-graph requires the instruction backend".into());
    }
    if frame_output && (!segments_only || !frame_setup) {
        return Err("frame-output requires --frame-setup --segments-only".into());
    }
    if sim_start && !matches!(args[2].as_str(), "native" | "native-state") {
        return Err("sim-start requires the native CPU/cache/SDRAM backend".into());
    }
    let limit = Duration::from_secs(args[4].parse()?);
    let output = Path::new(&args[5]);
    if budget == 0 || limit.is_zero() || output.exists() {
        return Err("positive bounds and a fresh report are required".into());
    }
    let captures = output.with_extension("state");
    if matches!(args[2].as_str(), "state" | "native-state" | "system") {
        fs::create_dir(&captures)?;
    }
    let app = Path::new(&args[1]);
    let manifest: Value = serde_json::from_slice(&fs::read(app.join("application.build.json"))?)?;
    let assets: Value = serde_json::from_slice(&bound(
        app,
        &manifest,
        "tankracer-driving-assets/assets.json",
    )?)?;
    if frame_output && (assets["rendering"].is_null() || assets["validation"] != false) {
        return Err("frame-output requires a combined runtime artifact".into());
    }
    let cases = assets["cases"].as_array().ok_or("cases missing")?;
    if cases.len() != 1
        && !(assets["qualification_scope"] == "recording"
            && cases
                .iter()
                .all(|c| c["cars"] == 1 && c["world_pass"] == false))
    {
        return Err("select one driving trajectory".into());
    }
    let authored_frames = if cases[0]["world_pass"] == true {
        assets["world_frames"].as_u64()
    } else {
        assets["updates"].as_u64()
    }
    .ok_or("frame count missing")?;
    if prefix_frames.is_some_and(|count| count == 0 || count > authored_frames) {
        return Err("frame prefix must stay within the authored trajectory".into());
    }
    if prefix_frames.is_some()
        && assets
            .get("validation")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    {
        return Err("frame-prefix sampling requires a recorded-I/O runtime".into());
    }
    let expected = prefix_frames.unwrap_or(authored_frames);
    let tags = boundaries(app, &manifest, true, frame_setup, frame_output)?;
    let mut detail = if detailed {
        Some(driving_detail::Detail::new(app, &manifest)?)
    } else {
        None
    };
    let package = bound(
        app,
        &manifest,
        manifest["package"].as_str().ok_or("package missing")?,
    )?;
    let mut planes = Vec::new();
    if args[2] == "system" && assets["rendering"].is_object() {
        let debug = String::from_utf8(bound(
            app,
            &manifest,
            manifest["debug"].as_str().ok_or("debug missing")?,
        )?)?;
        for name in [
            "GPU_COLOR_A_SECTOR",
            "GPU_COLOR_B_SECTOR",
            "GPU_DEPTH_SECTOR",
        ] {
            let prefix = format!("const {name} u16 ");
            let sector = debug
                .lines()
                .find_map(|line| line.strip_prefix(&prefix))
                .ok_or("GPU plane constant missing")?
                .parse::<usize>()?;
            planes.push(sector * 64);
        }
    }
    let mut code = vec![Vec::new(); 8];
    if instruction {
        for row in segments(&manifest)? {
            let segment = row["cseg"].as_u64().ok_or("CSEG missing")? as usize;
            if segment >= code.len() {
                return Err("CSEG outside profiling range".into());
            }
            let bytes = bound(app, &manifest, row["code"].as_str().ok_or("code missing")?)?;
            if bytes.len() & 1 != 0 {
                return Err("odd code size".into());
            }
            for word in bytes.chunks_exact(2) {
                code[segment].push(u16::from_le_bytes([word[0], word[1]]));
            }
        }
    }
    let mut parts = vec![[0u64; 4]; tags.len()];
    let mut segment_counts = vec![SegmentCounts::default(); tags.len()];
    let mut segment_sites = BTreeMap::<(u16, u16), u64>::new();
    let mut code_destinations = BTreeMap::<(u16, u16, u16), u64>::new();
    let mut transfers = BTreeMap::<(u16, u16, u16, u16), u64>::new();
    let mut reads = vec![BTreeSet::<u32>::new(); tags.len()];
    let mut writes = reads.clone();
    let mut active: Option<usize> = None;
    let mut stage_first = (0u64, 0u64);
    let mut frame_first = stage_first;
    let mut frame_stack_low = u16::MAX;
    let mut previous = None;
    let mut prefix = None;
    let mut frames = Vec::new();
    let mut halted = false;
    let mut ticks = 0;
    let started = Instant::now();
    let mut native = None;
    let mut sim = None;
    let mut system = None;
    let mut gpu_starts = Vec::new();
    let mut gpu_commands = Vec::new();
    let mut next_progress = 1_000_000;
    let mut next_vblank = vblank_period.unwrap_or(u64::MAX);
    let mut checkpoint = None;
    if instruction {
        sim = Some(
            CpuV3SystemSim::from_single_flash(&package, 0xd00d, VBlankMode::Manual)?
                .with_functional_gpu(),
        );
    } else if args[2] == "system" {
        system = Some(
            System::from_preloaded_cold(&package, 0xd00d)
                .map_err(|error| format!("system startup: {error:?}"))?,
        );
    } else if sim_start {
        let mut setup = CpuV3SystemSim::from_single_flash(&package, 0xd00d, VBlankMode::Manual)?
            .with_functional_gpu();
        let begin = &tags[0];
        let mut steps = 0u64;
        while (setup.cpu().code_segment(), setup.cpu().pc()) != (begin.segment, begin.pc) {
            if steps >= budget || started.elapsed() >= limit {
                return Err("sim-start did not reach the requested frame boundary".into());
            }
            if setup.waiting_for_vblank() || setup.blocked_on_vblank() {
                setup.advance_vblank();
            }
            if let StepOutcome::Halted { signal } = setup
                .step()
                .map_err(|error| format!("sim-start: {error:?}"))?
            {
                return Err(format!("sim-start halted before the frame: {signal:#x}").into());
            }
            steps += 1;
        }
        let digest = Sha256::digest(
            setup
                .cpu()
                .physical_memory_slice()
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect::<Vec<_>>(),
        );
        checkpoint = Some(json!({
            "steps":steps,"cseg":begin.segment,"pc":begin.pc,
            "registers":setup.cpu().registers(),"dseg":setup.cpu().data_segments(),
            "memory_sha256":format!("{digest:x}"),"cache_start":"cold",
        }));
        native = Some(CpuV3SystemEmu::from_instruction_sim(setup)?);
    } else {
        native = Some(
            CpuV3SystemEmu::from_single_flash(&package, 0xd00d, VBlankMode::Manual)?
                .with_functional_gpu(),
        );
    }
    while ticks < budget && started.elapsed() < limit {
        if ticks >= next_vblank {
            if let Some(s) = &mut sim {
                s.advance_vblank();
            }
            if let Some(s) = &mut native {
                s.advance_vblank();
            }
            next_vblank = next_vblank.saturating_add(vblank_period.unwrap());
        }
        if let Some(s) = &system {
            if ticks >= next_progress {
                eprintln!(
                    "system progress: logic={ticks} host={:.1}s frames={} gpu={}/{}",
                    started.elapsed().as_secs_f64(),
                    frames.len(),
                    s.statistics.gpu_completed,
                    s.statistics.gpu_submits
                );
                next_progress += 1_000_000;
            }
        }
        let (pc, retired, stack) = if let Some(s) = &sim {
            (
                Some((s.cpu().code_segment(), s.cpu().pc())),
                s.cpu().retired_words(),
                s.cpu().registers()[13],
            )
        } else if let Some(s) = &system {
            let core = s.core();
            (
                core.executing_instruction_address(),
                u64::from(core.retired_words()),
                core.architectural_gprs()[13],
            )
        } else {
            let core = native.as_ref().unwrap().core();
            (
                core.executing_instruction_address(),
                u64::from(core.retired_words()),
                core.architectural_gprs()[13],
            )
        };
        if active.is_some() {
            frame_stack_low = frame_stack_low.min(stack);
        }
        if instruction || pc != previous {
            if let Some((segment, pc)) = pc {
                if let Some(index) = tags.iter().position(|p| p.segment == segment && p.pc == pc) {
                    if index == 0 {
                        if active.is_some() {
                            return Err("overlapping frame boundaries".into());
                        }
                        frame_first = (ticks, retired);
                        frame_stack_low = stack;
                    }
                    if let Some(old) = active.take() {
                        parts[old][0] += ticks - stage_first.0;
                        parts[old][1] += retired - stage_first.1;
                        if index == tags.len() - 1 {
                            if parts.iter().map(|p| p[0]).sum::<u64>() != ticks - frame_first.0
                                || parts.iter().map(|p| p[1]).sum::<u64>()
                                    != retired - frame_first.1
                            {
                                return Err("stage timing coverage differs".into());
                            }
                            let mut row = json!({"serial":frames.len(),"ticks":ticks-frame_first.0,"retired_words":retired-frame_first.1,"stages":rows_json(&parts,&reads,&writes,&tags,instruction && !segments_only)});
                            row["begin_cycle"] = json!(frame_first.0);
                            row["end_cycle"] = json!(ticks);
                            row["minimum_stack_word"] = json!(frame_stack_low);
                            if call_graph {
                                row["transfers"] = json!(transfers
                                    .iter()
                                    .map(|(&(from, site, to, target), &count)| [
                                        u64::from(from),
                                        u64::from(site),
                                        u64::from(to),
                                        u64::from(target),
                                        count
                                    ])
                                    .collect::<Vec<_>>());
                                transfers.clear();
                            }
                            if instruction {
                                let mut total = SegmentCounts::default();
                                for (stage, counts) in segment_counts[..index].iter().enumerate() {
                                    row["stages"][stage]["segments"] = counts.json();
                                    total.instructions += counts.instructions;
                                    for (sum, part) in total.pages.iter_mut().zip(counts.pages) {
                                        sum[0] += part[0];
                                        sum[1] += part[1];
                                    }
                                }
                                row["segments"] = total.json();
                                let mut sites: Vec<_> = segment_sites.iter().collect();
                                sites.sort_by_key(|(address, count)| {
                                    (std::cmp::Reverse(**count), **address)
                                });
                                row["segments"]["top_sites"] = json!(sites.iter().take(32)
                                    .map(|((segment, pc), count)| json!({"cseg":segment,"pc":pc,"instructions":count}))
                                    .collect::<Vec<_>>());
                                let mut destinations: Vec<_> = code_destinations.iter().collect();
                                destinations.sort_by_key(|(address, count)| {
                                    (std::cmp::Reverse(**count), **address)
                                });
                                row["segments"]["top_code_destinations"] = json!(destinations.iter().take(48)
                                    .map(|((from, to, pc), count)| json!({"from":from,"to":to,"pc":pc,"jumps":count}))
                                    .collect::<Vec<_>>());
                                segment_counts.fill(SegmentCounts::default());
                                segment_sites.clear();
                                code_destinations.clear();
                            }
                            if let Some(detail) = &mut detail {
                                let registers = if let Some(s) = &sim {
                                    *s.cpu().registers()
                                } else if let Some(s) = &system {
                                    s.core().architectural_gprs()
                                } else {
                                    native.as_ref().unwrap().core().architectural_gprs()
                                };
                                detail.return_at((segment, pc), &registers, ticks);
                                row["detail"] = detail.finish_frame(ticks - frame_first.0)?;
                            }
                            if let Some(s) = &system {
                                row["system"] = json!({"gpu_submits":s.statistics.gpu_submits,
                                    "gpu_completed":s.statistics.gpu_completed,
                                    "presents":s.statistics.presents_applied,
                                    "three_way_pending":s.statistics.three_way_pending});
                            }
                            if matches!(args[2].as_str(), "state" | "native-state" | "system") {
                                let (bytes, registers, pages) = if let Some(s) = &system {
                                    let registers = s.core().architectural_gprs();
                                    let pages = s.core().data_segments();
                                    let mut bytes = Vec::with_capacity(s.backing().len() * 2);
                                    for address in 0..s.backing().len() {
                                        let word = s
                                            .inspect_cpu_word(address as u32)
                                            .ok_or("coherent CPU snapshot word is unavailable")?;
                                        bytes.extend(word.to_le_bytes());
                                    }
                                    (bytes, registers, pages)
                                } else if let Some(s) = &native {
                                    let words =
                                        s.inspect_cpu_words(0, s.physical_memory().len())?;
                                    let bytes =
                                        words.iter().flat_map(|word| word.to_le_bytes()).collect();
                                    (
                                        bytes,
                                        s.core().architectural_gprs(),
                                        s.core().data_segments(),
                                    )
                                } else {
                                    let cpu = sim.as_ref().unwrap().cpu();
                                    let bytes = cpu
                                        .physical_memory_slice()
                                        .iter()
                                        .flat_map(|word| word.to_le_bytes())
                                        .collect();
                                    (bytes, *cpu.registers(), cpu.data_segments())
                                };
                                let file = format!("frame-{:03}.bin", frames.len());
                                fs::write(captures.join(&file), &bytes)?;
                                row["capture"] = json!({"file":file,"bytes":bytes.len(),
                                    "sha256":format!("{:x}",Sha256::digest(&bytes)),
                                    "registers":registers,"data_segments":pages,
                                    "code_segment":segment,"pc":pc});
                            }
                            println!("{row}");
                            frames.push(row);
                            parts.fill([0; 4]);
                            for r in &mut reads {
                                r.clear();
                            }
                            for w in &mut writes {
                                w.clear();
                            }
                        } else {
                            active = Some(index);
                        }
                    } else if index == 0 {
                        active = Some(index);
                    }
                    if active.is_some() {
                        stage_first = (ticks, retired);
                    }
                }
            }
        }
        if let Some(detail) = &mut detail {
            let logic_edge = system.as_ref().is_none_or(|s| s.clock().peek().logic_rise);
            let registers = if pc != previous {
                if let Some(s) = &sim {
                    *s.cpu().registers()
                } else if let Some(s) = &system {
                    s.core().architectural_gprs()
                } else {
                    native.as_ref().unwrap().core().architectural_gprs()
                }
            } else {
                [0; 16]
            };
            detail.observe(
                pc,
                active.is_some(),
                pc != previous,
                ticks,
                frames.len(),
                &registers,
                logic_edge,
            );
        }
        previous = pc;
        if prefix_frames.is_some() && frames.len() as u64 == expected {
            break;
        }
        if let Some(s) = &mut sim {
            if vblank_period.is_none() && s.blocked_on_vblank() {
                s.advance_vblank();
            }
            let mut decoded = None;
            let mut access = None;
            let pages = s.cpu().data_segments();
            if active.is_some() {
                let (segment, pc) = pc.unwrap();
                let word = code[usize::from(segment)][usize::from(pc)];
                let op = if matches!(word >> 12, 12..=14) {
                    decode_fpu_pair(word, code[usize::from(segment)][usize::from(pc) + 1])
                } else {
                    decode(word)
                };
                let registers = s.cpu().registers();
                match op {
                    Instruction::Load { base, offset, .. }
                    | Instruction::Store { base, offset, .. }
                        if !segments_only =>
                    {
                        let offset =
                            prefix.map_or(offset as u16, |v: u16| (v << 4) | (offset as u16 & 15));
                        access = Some((
                            registers[usize::from(base)].wrapping_add(offset),
                            1,
                            matches!(op, Instruction::Store { .. }),
                        ));
                    }
                    Instruction::FpuAux {
                        kind: FpuAuxKind::IntegerRegister,
                        x,
                        subop,
                        mode,
                        ..
                    } if !segments_only && subop <= 1 => {
                        access = Some((
                            registers[usize::from(x)],
                            2 * u16::from(1 + (mode & 3)),
                            subop == 1,
                        ));
                    }
                    Instruction::LineCopy { .. } if !segments_only => {
                        return Err("LCOPY traffic needs a separate measurement".into());
                    }
                    _ => {}
                }
                decoded = Some(op);
            }
            let outcome = s.step().map_err(|e| format!("instruction: {e:?}"))?;
            if pc != Some((s.cpu().code_segment(), s.cpu().pc())) {
                prefix = match decoded {
                    Some(Instruction::Prefix { payload }) => Some(payload),
                    _ => None,
                };
            }
            if s.cpu().retired_words() != retired {
                if let (Some(index), Some((segment, pc)), Some(op)) = (active, pc, decoded) {
                    let counters = &mut segment_counts[index];
                    if call_graph
                        && matches!(
                            op,
                            Instruction::JumpRelative { .. }
                                | Instruction::JumpAndLinkRegister { .. }
                                | Instruction::JumpRegister { target: 0..=12 }
                                | Instruction::JumpSegment { .. }
                        )
                    {
                        *transfers
                            .entry((segment, pc, s.cpu().code_segment(), s.cpu().pc()))
                            .or_default() += 1;
                    }
                    match op {
                        Instruction::JumpSegment { .. } => {
                            counters.instructions += 1;
                            counters.pages[0][0] += 1;
                            let destination = s.cpu().code_segment();
                            counters.pages[0][1] += u64::from(destination != segment);
                            *segment_sites.entry((segment, pc)).or_default() += 1;
                            *code_destinations
                                .entry((segment, destination, s.cpu().pc()))
                                .or_default() += 1;
                        }
                        Instruction::WriteDataSegment { index, .. } => {
                            counters.instructions += 1;
                            let now = s.cpu().data_segments();
                            for (page, (old, new)) in pages.into_iter().zip(now).enumerate() {
                                if index.is_none_or(|i| usize::from(i) == page) {
                                    counters.pages[page + 1][0] += 1;
                                    counters.pages[page + 1][1] += u64::from(old != new);
                                }
                            }
                            *segment_sites.entry((segment, pc)).or_default() += 1;
                        }
                        _ => {}
                    }
                }
                if let (Some(index), Some((address, count, write))) = (active, access) {
                    parts[index][if write { 3 } else { 2 }] += u64::from(count);
                    for j in 0..count {
                        let logical = address.wrapping_add(j);
                        let physical = u32::from(pages[usize::from(logical >> 14)]) * 16384
                            + u32::from(logical & 16383);
                        if write {
                            writes[index].insert(physical >> 4);
                        } else {
                            reads[index].insert(physical >> 4);
                        }
                    }
                }
            }
            ticks += 1;
            if let StepOutcome::Halted { signal } = outcome {
                if signal != 0x600d {
                    return Err(format!("halt {signal:#x}").into());
                }
                halted = true;
                break;
            }
        } else if let Some(s) = &mut system {
            let step = s.step().map_err(|error| format!("system: {error:?}"))?;
            ticks = s.clock().logic_edges;
            while gpu_starts.len() < s.statistics.gpu_submits as usize {
                gpu_starts.push(ticks);
            }
            while gpu_commands.len() < s.statistics.gpu_completed as usize {
                let index = gpu_commands.len();
                let start = *gpu_starts
                    .get(index)
                    .ok_or("GPU completion before submission")?;
                let mut command =
                    json!({"submit_cycle":start,"complete_cycle":ticks,"cycles":ticks-start});
                if planes.len() == 3 {
                    let color = planes[usize::from(index % 2 == 0)];
                    command["rgb565_fingerprint"] =
                        json!(format!("{:016x}", plane_fingerprint(s.backing(), color)));
                    command["d16_fingerprint"] = json!(format!(
                        "{:016x}",
                        plane_fingerprint(s.backing(), planes[2])
                    ));
                }
                gpu_commands.push(command);
            }
            if let Some(cpu) = step.cpu {
                if cpu.fault {
                    return Err(format!("CPU fault {} at {}", cpu.fault_code, cpu.fault_pc).into());
                }
                if cpu.halted {
                    if cpu.halt_signal != 0x600d {
                        return Err(format!("halt {:#x}", cpu.halt_signal).into());
                    }
                    halted = true;
                    break;
                }
            }
        } else {
            let s = native.as_mut().unwrap();
            if vblank_period.is_none() && (s.waiting_for_vblank() || s.blocked_on_vblank()) {
                s.advance_vblank();
            }
            let cpu = s.step().map_err(|e| format!("native: {e:?}"))?;
            ticks = s.cycles();
            if cpu.fault {
                return Err(format!("CPU fault {} at {}", cpu.fault_code, cpu.fault_pc).into());
            }
            if cpu.halted {
                if cpu.halt_signal != 0x600d {
                    return Err(format!("halt {:#x}", cpu.halt_signal).into());
                }
                halted = true;
                break;
            }
        }
    }
    let passed =
        (halted || prefix_frames.is_some()) && active.is_none() && frames.len() as u64 == expected;
    let scope = if frame_output {
        "Frame preparation, ordered world update and rendering through command submission on the combined runtime. Recorded input installation, loading and the final presentation drain are outside."
    } else if frame_setup && system.is_some() {
        "Frame preparation, raw race clock, ordered world update and Stop drain on the whole-system CPU/GPU/Display/native SDRAM cycle model. The recorded input row is installed before timing; camera inputs and authored world events are installed inside timing. Loading, validation, render recording and presentation are outside. GPU work from the preceding submission may overlap the measured update. Startup is synthetic cold-preloaded."
    } else if frame_setup {
        "Frame preparation, raw race clock, ordered world update and Stop drain. The recorded input row is installed before timing; camera inputs and authored world events are installed inside timing. Loading, validation, rendering and presentation are outside. Native ticks model CPU/cache/SDRAM with functional GPU/Display, without shared GPU memory contention."
    } else if system.is_some() {
        "Ordered update and Stop drain on the whole-system CPU/GPU/Display/native SDRAM cycle model. Recorded input installation, render recording, presentation and loading are outside the measured boundaries. GPU work from the preceding submission may overlap the measured physics. Startup is synthetic cold-preloaded, not a board bootloader checkpoint."
    } else {
        "Ordered update loop and Stop drain. Input installation, clock/camera preparation, assertions and loading are outside. Native ticks use first Execute presence, including boundary holds, with functional GPU/Display; GPU work and shared GPU memory competition are outside CPU cycle costs. Instruction ticks are step calls; load/store words and unique physical 32-byte lines exclude instruction fetch, cache refill and SDRAM bus traffic. A skipped branch remains in its enclosing stage."
    };
    let final_system = system.as_ref().map(|s| {
        json!({
        "gpu_submits":s.statistics.gpu_submits,"gpu_completed":s.statistics.gpu_completed,
        "presents":s.statistics.presents_applied,"three_way_pending":s.statistics.three_way_pending,
        "memory_clients":["display","instruction","data","loader","gpu_ro","fb_refill","fb_clean"],
        "accepts":s.statistics.accepts,"wait_cycles":s.statistics.wait_cycles,
        "response_beats":s.statistics.response_beats,"write_beats":s.statistics.write_beats,
        "stop_pc":s.core().executing_instruction_address()})
    });
    let report = json!({"passed":passed,"execution_complete":halted,"requested_frame_prefix":prefix_frames,"reference_checks":assets.get("validation").and_then(Value::as_bool).unwrap_or(true),"artifact_id":manifest["artifact_id"],"profiling_tool_sha256":format!("{:x}",Sha256::digest(include_bytes!("driving_loop_profile.rs"))),"backend":args[2],"clock_hz":54000000,"case":cases[0]["name"],"cases":cases,"unit":if cases[0]["world_pass"] == true {"world_frame"} else {"vehicle_update"},"host_seconds":started.elapsed().as_secs_f64(),"ticks_with_loading_and_assertions":ticks,"frames":frames,"gpu_commands":gpu_commands,"system":final_system,
        "output_timeline":detail.as_ref().map(|d| &d.events),
        "selection_profile":detail.as_ref().map(|d| &d.selections),
        "synthetic_vblank_period_ticks":vblank_period,
        "includes_frame_setup":frame_setup,
        "instruction_checkpoint":checkpoint,"segments_only":segments_only,"includes_frame_output":frame_output,
        "segment_count_scope":instruction.then_some("Retired JSEG and data-page writes within the frame. A full DSEG write touches four registers. Actual before/after changes exclude same-page writes."),
        "detail_tool_sha256":detailed.then(||format!("{:x}",Sha256::digest(include_bytes!("driving_detail.rs")))),
        "detail_scope":"Exclusive instruction step counts or native/system cycle occupancy at Execute PC; missing Execute addresses are reported separately. Frame-output milestones are passive frozen-source addresses.",
        "scope":scope,
        "boundaries":tags.iter().map(|p| json!({"stage":p.name,"cseg":p.segment,"pc":p.pc,"source_file":p.source,"source_line":p.line})).collect::<Vec<_>>()});
    fs::write(output, serde_json::to_vec_pretty(&report)?)?;
    if !passed {
        return Err("bounded profile or frame coverage is incomplete; see report".into());
    }
    Ok(())
}
fn main() {
    let result = match std::thread::Builder::new()
        .name("tankracer-profile".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| run().map_err(|error| error.to_string()))
    {
        Ok(worker) => worker
            .join()
            .unwrap_or_else(|_| Err("profile worker panicked".into())),
        Err(error) => Err(format!("start profile worker: {error}")),
    };
    if let Err(error) = result {
        eprintln!("tankracer-driving-loop-profile: {error}");
        std::process::exit(1);
    }
}
